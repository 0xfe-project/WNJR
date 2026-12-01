/* gc.c - Conservative mark-sweep garbage collector for wasm32.
 * Part of njvm-cc-libc. Boehm GC compatible interface.
 */

#include <gc.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>
/* pthread is optional; single-threaded mode uses no-op stubs. */
#ifdef _REENTRANT
#include <pthread.h>
#else
typedef int pthread_mutex_t;
#define PTHREAD_MUTEX_INITIALIZER 0
#define pthread_mutex_lock(x) ((void)(x))
#define pthread_mutex_unlock(x) ((void)(x))
#endif
#include <__macro_PAGESIZE.h>

/* Linked allocation and STW synchronization will use wasm atomic wait32/notify. */

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 0: Includes, Externs, Constants
   ═════════════════════════════════════════════════════════════════════════ */

/* Static pre-allocated heap for shared-memory environments where sbrk fails. */
#define STATIC_HEAP_SIZE (8 * 1024 * 1024)  /* 8 MB */
static char gc_static_heap[STATIC_HEAP_SIZE] __attribute__((aligned(16)));
static size_t gc_static_used = 0;

/* Test-only failure injection is always linked so embedded libc units do not
 * need the user's -DGC_TEST flags.  A negative countdown disables it. */
static int gc_test_alloc_countdown = -1;

void GC_test_set_allocation_failure(int countdown) {
    gc_test_alloc_countdown = countdown;
}

static int gc_test_alloc_should_fail(void) {
    if (gc_test_alloc_countdown < 0) return 0;
    if (gc_test_alloc_countdown == 0) return 1;
    gc_test_alloc_countdown--;
    return 0;
}

#define CHUNK_SIZE (1024 * 1024)        /* 1 MB per chunk */
#define BLOCK_ALIGN 16                  /* Align blocks to 16 bytes */
#define SMALL_THRESHOLD 256             /* Blocks <= 256 bytes use size-class free lists */
#define NUM_SMALL_CLASSES ((SMALL_THRESHOLD) / 8)
#define MAX_FINALIZERS 1024
#define MAX_DLINKS 1024
#define MAX_GC_THREADS 256
#define WORKLIST_SIZE 4096

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 1: Global Data - Multithreading Atomics (before mark-sweep)
   ═════════════════════════════════════════════════════════════════════════ */

/* GC state machine. */
enum gc_state {
    GC_IDLE = 0,
    GC_MARKING = 1,
    GC_SWEEPING = 2
};

static _Atomic(int) gc_state = GC_IDLE;
static _Atomic(int) gc_epoch = 0;
static _Atomic(int) gc_waiting_count = 0;
static _Atomic(int) gc_total_threads = 0;

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 2: Global Data - Heap Structure
   ═════════════════════════════════════════════════════════════════════════ */

/* Chunk header - tracks allocated blocks within chunk. */
struct chunk {
    struct chunk *next;
    void *base;
    size_t used;        /* Bytes used so far in this chunk */
    size_t size;        /* Total chunk size */
};

/* Block header - precedes allocated object. */
struct block_header {
    size_t size;        /* Block size including header */
    uint8_t kind;       /* BLK_NORMAL, BLK_ATOMIC, BLK_UNCOLLECTABLE */
    uint8_t mark;       /* Mark bit for GC */
    struct block_header *free_next;
};

#define BLK_NORMAL 0
#define BLK_ATOMIC 1
#define BLK_UNCOLLECTABLE 2

static struct chunk *chunk_list = NULL;
static size_t heap_size = 0;
static size_t free_bytes = 0;
static size_t live_bytes = 0;

static struct block_header *free_small[NUM_SMALL_CLASSES];
static struct block_header *free_large = NULL;

static pthread_mutex_t gc_lock = PTHREAD_MUTEX_INITIALIZER;
static int gc_disabled = 0;

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 3: Heap Allocation & Chunk Management
   ═════════════════════════════════════════════════════════════════════════ */

/* Allocate a new chunk from static heap. */
static struct chunk *new_chunk(size_t min_size) {
    if (gc_test_alloc_should_fail()) return NULL;

    size_t chunk_sz = (min_size < CHUNK_SIZE) ? CHUNK_SIZE : ((min_size + CHUNK_SIZE - 1) / CHUNK_SIZE) * CHUNK_SIZE;
    
    if (gc_static_used + chunk_sz > STATIC_HEAP_SIZE)
        return NULL;  /* Out of static heap. */

    void *mem = &gc_static_heap[gc_static_used];
    gc_static_used += chunk_sz;

    struct chunk *c = (struct chunk *)mem;
    c->next = chunk_list;
    c->base = mem;
    c->size = chunk_sz;
    c->used = (sizeof(struct chunk) + BLOCK_ALIGN - 1) & ~(BLOCK_ALIGN - 1);
    chunk_list = c;
    heap_size += chunk_sz;
    free_bytes += chunk_sz - c->used;
    return c;
}

/* Find chunk containing address. */
static struct chunk *find_chunk(void *addr) {
    for (struct chunk *c = chunk_list; c; c = c->next) {
        if (addr >= c->base && addr < (void *)((uintptr_t)c->base + c->size))
            return c;
    }
    return NULL;
}

/* Convert block header to pointer and back. */
static inline void *header_to_ptr(struct block_header *h) {
    return (void *)((uintptr_t)h + sizeof(struct block_header));
}

static inline struct block_header *ptr_to_header(void *ptr) {
    return (struct block_header *)((uintptr_t)ptr - sizeof(struct block_header));
}

static inline uintptr_t chunk_first_block(const struct chunk *c) {
    return (uintptr_t)c->base + ((sizeof(struct chunk) + BLOCK_ALIGN - 1) & ~(BLOCK_ALIGN - 1));
}

static int valid_block_header(const struct chunk *c, uintptr_t pos) {
    uintptr_t base = (uintptr_t)c->base;
    uintptr_t end = base + c->used;
    if (pos < chunk_first_block(c) || pos > end || end - pos < sizeof(struct block_header))
        return 0;
    const struct block_header *h = (const struct block_header *)pos;
    return h->kind < 3 && h->size >= sizeof(struct block_header) &&
           h->size <= end - pos;
}

/* Find block header containing an object or interior body address. */
static struct block_header *find_block_containing(void *addr) {
    struct chunk *c = find_chunk(addr);
    if (!c) return NULL;

    uintptr_t base = (uintptr_t)c->base;
    uintptr_t pos = chunk_first_block(c);

    while (pos < base + c->used) {
        struct block_header *h = (struct block_header *)pos;
        if (!valid_block_header(c, pos)) break;

        uintptr_t block_start = pos + sizeof(struct block_header);
        uintptr_t block_end = pos + h->size;

        if ((uintptr_t)addr >= block_start && (uintptr_t)addr < block_end)
            return h;

        pos += h->size;
    }
    return NULL;
}

/* Allocate a block of given size and kind. */
static void *allocate_block(size_t size, int kind) {
    if (size == 0) return NULL;

    size_t total_size = size + sizeof(struct block_header);
    if (total_size % BLOCK_ALIGN) total_size += BLOCK_ALIGN - (total_size % BLOCK_ALIGN);

    pthread_mutex_lock(&gc_lock);

    struct chunk *c = chunk_list;
    while (c) {
        if (c->base + c->used + total_size <= c->base + c->size) {
            struct block_header *h = (struct block_header *)((uintptr_t)c->base + c->used);
            h->size = total_size;
            h->kind = kind;
            h->mark = 0;
            h->free_next = NULL;
            c->used += total_size;
            free_bytes -= total_size;
            pthread_mutex_unlock(&gc_lock);
            void *ptr = header_to_ptr(h);
            if (kind != BLK_ATOMIC) memset(ptr, 0, size);
            return ptr;
        }
        c = c->next;
    }

    c = new_chunk(total_size);
    if (!c) { pthread_mutex_unlock(&gc_lock); return NULL; }

    struct block_header *h = (struct block_header *)((uintptr_t)c->base + c->used);
    h->size = total_size;
    h->kind = kind;
    h->mark = 0;
    h->free_next = NULL;
    c->used += total_size;
    free_bytes -= total_size;

    pthread_mutex_unlock(&gc_lock);
    void *ptr = header_to_ptr(h);
    if (kind != BLK_ATOMIC) memset(ptr, 0, size);
    return ptr;
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 4: Mark-Sweep (conservative GC)
   ═════════════════════════════════════════════════════════════════════════ */

static struct block_header *worklist[WORKLIST_SIZE];
static int worklist_top = 0;

static void worklist_push(struct block_header *h) {
    if (worklist_top < WORKLIST_SIZE)
        worklist[worklist_top++] = h;
}

static struct block_header *worklist_pop(void) {
    if (worklist_top <= 0) return NULL;
    struct block_header *h = worklist[--worklist_top];
    worklist[worklist_top] = NULL;
    return h;
}

static void mark_block(struct block_header *h) {
    if (!h || h->mark) return;
    h->mark = 1;
    live_bytes += h->size;
    if (h->kind != BLK_ATOMIC)
        worklist_push(h);
}

static void scan_block_body(struct block_header *h) {
    uintptr_t *body = (uintptr_t *)header_to_ptr(h);
    size_t body_words = (h->size - sizeof(struct block_header)) / sizeof(uintptr_t);

    for (size_t i = 0; i < body_words; i++) {
        uintptr_t candidate = body[i];
        uint32_t addr = (uint32_t)candidate;

        struct block_header *target = find_block_containing((void *)(uintptr_t)addr);
        if (target) mark_block(target);
    }
}

static void scan_roots(void) {
    uintptr_t scan_end = 0;
    for (struct chunk *c = chunk_list; c; c = c->next) {
        uintptr_t end = (uintptr_t)c->base + c->size;
        if (end > scan_end) scan_end = end;
    }

    for (uintptr_t addr = 8; addr < scan_end; addr += 8) {
        int in_gc_chunk = 0;
        for (struct chunk *c = chunk_list; c; c = c->next) {
            uintptr_t base = (uintptr_t)c->base;
            if (addr >= base && addr < base + c->used) {
                in_gc_chunk = 1;
                break;
            }
        }
        if (in_gc_chunk) continue;

        uintptr_t candidate = *(uintptr_t *)addr;
        uint32_t low32 = (uint32_t)candidate;

        struct block_header *h = find_block_containing((void *)(uintptr_t)low32);
        if (h) mark_block(h);
    }
}

static void sweep(void) {
    for (struct chunk *c = chunk_list; c; c = c->next) {
        uintptr_t base = (uintptr_t)c->base;
        uintptr_t end = base + c->used;

        for (uintptr_t addr = chunk_first_block(c); addr < end; ) {
            struct block_header *h = (struct block_header *)addr;

            if (!valid_block_header(c, addr)) break;

            if (h->mark) {
                h->mark = 0;
                live_bytes -= h->size;
            } else {
                if (h->kind != BLK_UNCOLLECTABLE) {
                    if (h->size <= SMALL_THRESHOLD + sizeof(struct block_header)) {
                        int class = (h->size - 1) / 8;
                        if (class < NUM_SMALL_CLASSES) {
                            h->free_next = free_small[class];
                            free_small[class] = h;
                            free_bytes += h->size;
                        }
                    } else {
                        h->free_next = free_large;
                        free_large = h;
                        free_bytes += h->size;
                    }
                }
            }

            addr += h->size;
        }
    }
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 5: Finalizer Management
   ═════════════════════════════════════════════════════════════════════════ */

typedef struct {
    void *obj;
    GC_finalization_proc fn;
    void *client_data;
} finalizer_entry;

static finalizer_entry finalizers[MAX_FINALIZERS];
static int finalizers_count = 0;
static pthread_mutex_t finalizers_lock = PTHREAD_MUTEX_INITIALIZER;

void GC_register_finalizer(
    void *obj, GC_finalization_proc fn, void *client_data,
    GC_finalization_proc *ofn, void **ocd) {
    
    if (!obj || !fn) return;

    pthread_mutex_lock(&finalizers_lock);

    for (int i = 0; i < finalizers_count; i++) {
        if (finalizers[i].obj == obj) {
            if (ofn) *ofn = finalizers[i].fn;
            if (ocd) *ocd = finalizers[i].client_data;
            finalizers[i].fn = fn;
            finalizers[i].client_data = client_data;
            pthread_mutex_unlock(&finalizers_lock);
            return;
        }
    }

    if (finalizers_count < MAX_FINALIZERS) {
        finalizers[finalizers_count].obj = obj;
        finalizers[finalizers_count].fn = fn;
        finalizers[finalizers_count].client_data = client_data;
        finalizers_count++;
        if (ofn) *ofn = NULL;
        if (ocd) *ocd = NULL;
    }

    pthread_mutex_unlock(&finalizers_lock);
}

static void run_finalizers(void) {
    pthread_mutex_lock(&finalizers_lock);

    for (int i = 0; i < finalizers_count; ) {
        struct block_header *h = ptr_to_header(finalizers[i].obj);
        if (!h->mark) {
            GC_finalization_proc fn = finalizers[i].fn;
            void *client_data = finalizers[i].client_data;
            void *obj = finalizers[i].obj;

            h->mark = 1;
            live_bytes += h->size;

            finalizers[i] = finalizers[--finalizers_count];

            pthread_mutex_unlock(&finalizers_lock);
            fn(obj, client_data);
            pthread_mutex_lock(&finalizers_lock);
        } else {
            i++;
        }
    }

    pthread_mutex_unlock(&finalizers_lock);
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 6: Disappearing Links
   ═════════════════════════════════════════════════════════════════════════ */

typedef struct {
    void **link;
    const void *obj;
} dlink_entry;

static dlink_entry dlinks[MAX_DLINKS];
static int dlinks_count = 0;
static pthread_mutex_t dlinks_lock = PTHREAD_MUTEX_INITIALIZER;

int GC_general_register_disappearing_link(void **link, const void *obj) {
    if (!link || !obj) return 1;
    if (!find_block_containing(obj)) return 1;

    pthread_mutex_lock(&dlinks_lock);

    for (int i = 0; i < dlinks_count; i++) {
        if (dlinks[i].link == link) {
            dlinks[i].obj = obj;
            pthread_mutex_unlock(&dlinks_lock);
            return 0;
        }
    }

    if (dlinks_count < MAX_DLINKS) {
        dlinks[dlinks_count].link = link;
        dlinks[dlinks_count].obj = obj;
        dlinks_count++;
        pthread_mutex_unlock(&dlinks_lock);
        return 0;
    }

    pthread_mutex_unlock(&dlinks_lock);
    return 1;
}

int GC_unregister_disappearing_link(void **link) {
    pthread_mutex_lock(&dlinks_lock);
    for (int i = 0; i < dlinks_count; i++) {
        if (dlinks[i].link == link) {
            dlinks[i] = dlinks[--dlinks_count];
            pthread_mutex_unlock(&dlinks_lock);
            return 1;
        }
    }
    pthread_mutex_unlock(&dlinks_lock);
    return 0;
}

static void clear_disappearing_links(void) {
    pthread_mutex_lock(&dlinks_lock);
    for (int i = 0; i < dlinks_count; ) {
        struct block_header *h = find_block_containing(dlinks[i].obj);
        if (h && !h->mark) {
            *(dlinks[i].link) = NULL;
            dlinks[i] = dlinks[--dlinks_count];
        } else {
            i++;
        }
    }
    pthread_mutex_unlock(&dlinks_lock);
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 7: Public API - Allocation
   ═════════════════════════════════════════════════════════════════════════ */

void *GC_malloc(size_t size) {
    return allocate_block(size, BLK_NORMAL);
}

void *GC_malloc_atomic(size_t size) {
    return allocate_block(size, BLK_ATOMIC);
}

void *GC_malloc_uncollectable(size_t size) {
    return allocate_block(size, BLK_UNCOLLECTABLE);
}

void *GC_realloc(void *ptr, size_t size) {
    if (!ptr) return GC_malloc(size);
    if (size == 0) { GC_free(ptr); return NULL; }

    struct block_header *h = ptr_to_header(ptr);
    int kind = h->kind;

    if (size <= h->size - sizeof(struct block_header))
        return ptr;

    void *new_ptr = allocate_block(size, kind);
    if (!new_ptr) return NULL;

    memcpy(new_ptr, ptr, h->size - sizeof(struct block_header));
    return new_ptr;
}

void GC_free(void *ptr) {
    if (!ptr) return;
    struct block_header *h = ptr_to_header(ptr);
    
    pthread_mutex_lock(&gc_lock);
    
    if (h->size <= SMALL_THRESHOLD + sizeof(struct block_header)) {
        int class = (h->size - 1) / 8;
        if (class < NUM_SMALL_CLASSES) {
            h->free_next = free_small[class];
            free_small[class] = h;
            free_bytes += h->size;
        }
    } else {
        h->free_next = free_large;
        free_large = h;
        free_bytes += h->size;
    }
    
    pthread_mutex_unlock(&gc_lock);
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 8: Public API - Control
   ═════════════════════════════════════════════════════════════════════════ */

void GC_init(void) {
    pthread_mutex_lock(&gc_lock);
    if (chunk_list == NULL) {
        new_chunk(CHUNK_SIZE);
    }
    pthread_mutex_unlock(&gc_lock);
}

void GC_disable(void) {
    pthread_mutex_lock(&gc_lock);
    gc_disabled++;
    pthread_mutex_unlock(&gc_lock);
}

void GC_enable(void) {
    pthread_mutex_lock(&gc_lock);
    if (gc_disabled > 0) gc_disabled--;
    pthread_mutex_unlock(&gc_lock);
}

size_t GC_get_heap_size(void) {
    return heap_size;
}

size_t GC_get_free_bytes(void) {
    return free_bytes;
}

void GC_gcollect(void) {
    pthread_mutex_lock(&gc_lock);

    if (gc_disabled) {
        pthread_mutex_unlock(&gc_lock);
        return;
    }

    live_bytes = 0;
    worklist_top = 0;

    scan_roots();
    while (worklist_top > 0) {
        struct block_header *h = worklist_pop();
        scan_block_body(h);
    }

    clear_disappearing_links();
    run_finalizers();
    sweep();

    pthread_mutex_unlock(&gc_lock);
}

static void collect_if_needed(void) {
    if (gc_disabled) return;
    if (heap_size > (2 * 1024 * 1024) || (free_bytes * 10 < heap_size)) {
        GC_gcollect();
    }
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 9: Utilities
   ═════════════════════════════════════════════════════════════════════════ */

void GC_noop1(int x) {
    (void)x;
}

size_t GC_get_live_bytes(void) {
    return live_bytes;
}
