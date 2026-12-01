/* gc.c - Conservative mark-sweep garbage collector for wasm32.
 * Part of njvm-cc-libc. Boehm GC compatible interface.
 */

#include <gc.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
/* pthread is optional; single-threaded mode uses no-op stubs. */
#ifdef _REENTRANT
#include <pthread.h>
#include "pthread_impl.h"
#else
typedef int pthread_mutex_t;
#define PTHREAD_MUTEX_INITIALIZER 0
#define pthread_mutex_lock(x) ((void)(x))
#define pthread_mutex_unlock(x) ((void)(x))
#endif
#include <__macro_PAGESIZE.h>

extern unsigned char __njvm_data_start;
extern unsigned char __njvm_data_end;
extern unsigned char __njvm_stack_base;
extern unsigned char __njvm_stack_top;
void __njvm_malloc_inspect_all(void (*handler)(void *, void *, size_t, void *), void *arg);

static uintptr_t gc_current_stack_pointer(void) {
    return (uintptr_t)__builtin_wasm_get_stack_pointer();
}

static pthread_mutex_t gc_collect_lock = PTHREAD_MUTEX_INITIALIZER;

#ifdef _REENTRANT
struct gc_thread {
    struct gc_thread *next;
    void *owner;
    uintptr_t tls_base;
    uintptr_t stack_base;
    uintptr_t stack_top;
    uintptr_t sp;
    volatile int ack_epoch;
    volatile int blocked;
    volatile int exiting;
};

static struct gc_thread *gc_threads;
static _Thread_local struct gc_thread *gc_current_thread;
static pthread_mutex_t gc_threads_lock = PTHREAD_MUTEX_INITIALIZER;
static volatile int gc_stop_epoch;
static int gc_next_epoch;

static void gc_wait_at_safepoint(struct gc_thread *thread) {
    for (;;) {
        int epoch = __sync_fetch_and_add(&gc_stop_epoch, 0);
        if (!epoch) return;
        thread->sp = gc_current_stack_pointer();
        __sync_synchronize();
        __sync_lock_test_and_set(&thread->ack_epoch, epoch);
        __wake(&thread->ack_epoch, 1, 0);
        __wait(&gc_stop_epoch, NULL, epoch, 0);
    }
}

void __gc_thread_register(void) {
    pthread_t self = (pthread_t)__get_tp();
    if (gc_current_thread && gc_current_thread->owner == (void *)self) return;
    struct gc_thread *thread = calloc(1, sizeof(*thread));
    if (!thread) abort();
    thread->owner = (void *)self;
    thread->tls_base = (uintptr_t)__builtin_wasm_tls_base();
    thread->stack_base = (uintptr_t)&__njvm_stack_base;
    thread->stack_top = (uintptr_t)&__njvm_stack_top;
    if (self && self->self == self && self->stack) {
        uintptr_t main_stack_top = (uintptr_t)&__njvm_stack_top;
        if ((uintptr_t)self->stack != main_stack_top) {
            thread->stack_top = (uintptr_t)self->stack;
            thread->stack_base = thread->stack_top - self->stack_size;
        }
    }
    thread->sp = gc_current_stack_pointer();
    pthread_mutex_lock(&gc_threads_lock);
    thread->next = gc_threads;
    gc_threads = thread;
    gc_current_thread = thread;
    pthread_mutex_unlock(&gc_threads_lock);
    gc_wait_at_safepoint(thread);
}

void __gc_thread_unregister(void) {
    struct gc_thread *thread = gc_current_thread;
    if (!thread) return;
    __sync_lock_test_and_set(&thread->exiting, 1);
    gc_wait_at_safepoint(thread);

    pthread_mutex_lock(&gc_threads_lock);
    struct gc_thread **link = &gc_threads;
    while (*link && *link != thread) link = &(*link)->next;
    if (*link) *link = thread->next;
    gc_current_thread = NULL;
    pthread_mutex_unlock(&gc_threads_lock);
    free(thread);
}

void __gc_safepoint(void) {
    if (gc_current_thread) gc_wait_at_safepoint(gc_current_thread);
}

void __gc_blocking_begin(void) {
    __gc_thread_register();
    __gc_safepoint();
    struct gc_thread *thread = gc_current_thread;
    if (!thread) return;
    thread->sp = gc_current_stack_pointer();
    __sync_synchronize();
    __sync_lock_test_and_set(&thread->blocked, 1);
    __wake(&thread->ack_epoch, 1, 0);
}

void __gc_blocking_end(void) {
    struct gc_thread *thread = gc_current_thread;
    if (!thread) return;
    __sync_lock_test_and_set(&thread->blocked, 0);
    __sync_synchronize();
    __gc_safepoint();
}

static volatile int gc_collecting;

static void gc_collection_acquire(void) {
    while (__sync_lock_test_and_set(&gc_collecting, 1)) {
        __gc_safepoint();
        __wait(&gc_collecting, NULL, 1, 0);
    }
}

static void gc_collection_release(void) {
    __sync_lock_test_and_set(&gc_collecting, 0);
    __sync_synchronize();
    __wake(&gc_collecting, 0x7fffffff, 0);
}

static void gc_stop_world(void) {
    pthread_mutex_lock(&gc_threads_lock);
    int epoch = ++gc_next_epoch;
    __sync_lock_test_and_set(&gc_stop_epoch, epoch);
    __sync_synchronize();
    __wake(&gc_stop_epoch, 0x7fffffff, 0);
    struct gc_thread *self = gc_current_thread;
    if (self) self->sp = gc_current_stack_pointer();
    for (struct gc_thread *thread = gc_threads; thread; thread = thread->next) {
        if (thread == self || thread->exiting || thread->blocked) continue;
        for (;;) {
            if (thread->blocked) break;
            int ack = __sync_fetch_and_add(&thread->ack_epoch, 0);
            if (ack == epoch) break;
            __wait(&thread->ack_epoch, NULL, ack, 0);
        }
    }
}

static void gc_resume_world(void) {
    __sync_lock_test_and_set(&gc_stop_epoch, 0);
    __sync_synchronize();
    __wake(&gc_stop_epoch, 0x7fffffff, 0);
    pthread_mutex_unlock(&gc_threads_lock);
}
#else
void __gc_blocking_begin(void) {}
void __gc_blocking_end(void) {}
static void gc_collection_acquire(void) { pthread_mutex_lock(&gc_collect_lock); }
static void gc_collection_release(void) { pthread_mutex_unlock(&gc_collect_lock); }
void __gc_thread_register(void) {}
void __gc_thread_unregister(void) {}
void __gc_safepoint(void) {}
static void gc_stop_world(void) {}
static void gc_resume_world(void) {}
#endif

/* Linked allocation and STW synchronization will use wasm atomic wait32/notify. */

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 0: Includes, Externs, Constants
   ═════════════════════════════════════════════════════════════════════════ */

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
    size_t live_blocks; /* Blocks not on a free list */
};

/* Block header - precedes allocated object. */
struct block_header {
    size_t size;        /* Block size including header */
    uint8_t kind;       /* BLK_NORMAL, BLK_ATOMIC, BLK_UNCOLLECTABLE */
    uint8_t mark;       /* Mark bit for GC */
    struct block_header *free_next;
    size_t body_size;   /* Requested bytes, excluding alignment padding */
};

#define BLK_NORMAL 0
#define BLK_ATOMIC 1
#define BLK_UNCOLLECTABLE 2
#define BLK_FREE 3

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

/* Allocate a non-moving chunk through dlmalloc.  dlmalloc backs this with
 * sbrk/memory.grow and rounds the actual growth to Wasm pages. */
static struct chunk *new_chunk(size_t min_size) {
    size_t first = (sizeof(struct chunk) + BLOCK_ALIGN - 1) & ~(BLOCK_ALIGN - 1);
    if (min_size > SIZE_MAX - first) return NULL;
    size_t needed = first + min_size;
    if (needed > SIZE_MAX - (CHUNK_SIZE - 1)) return NULL;
    size_t chunk_sz = (needed < CHUNK_SIZE) ? CHUNK_SIZE :
        ((needed + CHUNK_SIZE - 1) / CHUNK_SIZE) * CHUNK_SIZE;
    if (gc_test_alloc_should_fail()) return NULL;

    void *mem = malloc(chunk_sz);
    if (!mem) return NULL;

    struct chunk *c = (struct chunk *)mem;
    c->next = chunk_list;
    c->base = mem;
    c->size = chunk_sz;
    c->live_blocks = 0;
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
    return h->kind <= BLK_FREE && h->size >= sizeof(struct block_header) &&
           h->size <= end - pos && h->body_size <= h->size - sizeof(struct block_header);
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
        uintptr_t block_end = block_start + h->body_size;

        if ((uintptr_t)addr >= block_start && (uintptr_t)addr < block_end)
            return h->kind == BLK_FREE ? NULL : h;

        pos += h->size;
    }
    return NULL;
}

static void insert_free_block(struct block_header *h) {
    h->kind = BLK_FREE;
    int class = (h->size - 1) / 8;
    if (h->size <= SMALL_THRESHOLD + sizeof(struct block_header) &&
        class < NUM_SMALL_CLASSES) {
        h->free_next = free_small[class];
        free_small[class] = h;
    } else {
        h->free_next = free_large;
        free_large = h;
    }
    free_bytes += h->size;
}

static void *finish_allocation(struct chunk *c, struct block_header *h, int kind,
                               size_t body_size) {
    h->kind = kind;
    h->mark = 0;
    h->free_next = NULL;
    h->body_size = body_size;
    c->live_blocks++;
    live_bytes += h->size;
    void *ptr = header_to_ptr(h);
    memset(ptr, 0, h->size - sizeof(struct block_header));
    return ptr;
}

static void *allocate_block_once(size_t total_size, int kind, size_t body_size) {
    pthread_mutex_lock(&gc_lock);

    int class = (total_size - 1) / 8;
    struct block_header **link = NULL;
    if (total_size <= SMALL_THRESHOLD + sizeof(struct block_header) &&
        class < NUM_SMALL_CLASSES && free_small[class]) {
        link = &free_small[class];
    } else {
        struct block_header **candidate = &free_large;
        while (*candidate) {
            if ((*candidate)->size >= total_size) {
                link = candidate;
                break;
            }
            candidate = &(*candidate)->free_next;
        }
    }

    if (link) {
        struct block_header *h = *link;
        size_t old_size = h->size;
        *link = h->free_next;
        free_bytes -= old_size;
        if (old_size - total_size >= sizeof(struct block_header) + BLOCK_ALIGN) {
            struct block_header *remainder =
                (struct block_header *)((uintptr_t)h + total_size);
            remainder->size = old_size - total_size;
            remainder->mark = 0;
            remainder->free_next = NULL;
            remainder->body_size = 0;
            h->size = total_size;
            insert_free_block(remainder);
        }
        struct chunk *c = find_chunk(h);
        void *ptr = finish_allocation(c, h, kind, body_size);
        pthread_mutex_unlock(&gc_lock);
        return ptr;
    }

    struct chunk *c = chunk_list;
    while (c && (c->used > c->size || total_size > c->size - c->used)) c = c->next;
    if (!c) {
        c = new_chunk(total_size);
        if (!c) {
            pthread_mutex_unlock(&gc_lock);
            return NULL;
        }
    }

    struct block_header *h = (struct block_header *)((uintptr_t)c->base + c->used);
    h->size = total_size;
    c->used += total_size;
    free_bytes -= total_size;
    void *ptr = finish_allocation(c, h, kind, body_size);
    pthread_mutex_unlock(&gc_lock);
    return ptr;
}

/* Allocate a block of given size and kind. */
static void *allocate_block(size_t size, int kind) {
    __gc_thread_register();
    __gc_safepoint();
    if (size == 0 || size > SIZE_MAX - sizeof(struct block_header)) return NULL;
    size_t total_size = size + sizeof(struct block_header);
    if (total_size > SIZE_MAX - (BLOCK_ALIGN - 1)) return NULL;
    if (total_size % BLOCK_ALIGN) total_size += BLOCK_ALIGN - (total_size % BLOCK_ALIGN);

    void *ptr = allocate_block_once(total_size, kind, size);
    if (ptr) return ptr;

    pthread_mutex_lock(&gc_lock);
    int disabled = gc_disabled != 0;
    pthread_mutex_unlock(&gc_lock);
    if (disabled) return NULL;

    GC_gcollect();
    return allocate_block_once(total_size, kind, size);
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 4: Mark-Sweep (conservative GC)
   ═════════════════════════════════════════════════════════════════════════ */

static struct block_header **worklist = NULL;
static size_t worklist_top = 0;
static size_t worklist_capacity = 0;
static int worklist_overflow = 0;
static int gc_defer_worklist_growth = 0;

static void worklist_push(struct block_header *h) {
    if (worklist_top == worklist_capacity) {
        if (gc_defer_worklist_growth) {
            worklist_overflow = 1;
            return;
        }
        if (worklist_capacity > SIZE_MAX / 2 ||
            worklist_capacity * 2 > SIZE_MAX / sizeof(*worklist)) {
            worklist_overflow = 1;
            return;
        }
        size_t new_capacity = worklist_capacity ? worklist_capacity * 2 : 1024;
        if (gc_test_alloc_should_fail()) {
            worklist_overflow = 1;
            return;
        }
        void *memory = realloc(worklist, new_capacity * sizeof(*worklist));
        if (!memory) {
            worklist_overflow = 1;
            return;
        }
        worklist = memory;
        worklist_capacity = new_capacity;
    }
    worklist[worklist_top++] = h;
}

static struct block_header *worklist_pop(void) {
    if (worklist_top == 0) return NULL;
    struct block_header *h = worklist[--worklist_top];
    worklist[worklist_top] = NULL;
    return h;
}

static void mark_block(struct block_header *h) {
    if (!h || h->mark) return;
    h->mark = 1;
    if (h->kind != BLK_ATOMIC) worklist_push(h);
}

static int gc_is_disappearing_link_slot(const void *address);
static int gc_internal_metadata_address(uintptr_t address);

static void scan_block_body(struct block_header *h) {
    uintptr_t *body = (uintptr_t *)header_to_ptr(h);
    size_t body_words = h->body_size / sizeof(uintptr_t);

    for (size_t i = 0; i < body_words; i++) {
        if (gc_is_disappearing_link_slot(&body[i])) continue;
        uintptr_t candidate = body[i];
        uint32_t addr = (uint32_t)candidate;

        struct block_header *target = find_block_containing((void *)(uintptr_t)addr);
        if (target) mark_block(target);
    }
}

static void drain_worklist(void) {
    while (worklist_top > 0) scan_block_body(worklist_pop());
}

/* If the worklist cannot grow, repeatedly rescan marked objects.  This needs
 * no auxiliary storage: newly marked children are scanned by the same pass or
 * by a later pass until no push fails. */
static void recover_worklist_overflow(void) {
    while (worklist_overflow) {
        worklist_overflow = 0;
        for (struct chunk *c = chunk_list; c; c = c->next) {
            uintptr_t base = (uintptr_t)c->base;
            uintptr_t end = base + c->used;
            for (uintptr_t pos = chunk_first_block(c); pos < end; ) {
                struct block_header *h = (struct block_header *)pos;
                if (!valid_block_header(c, pos)) break;
                if (h->mark && h->kind != BLK_ATOMIC) scan_block_body(h);
                pos += h->size;
            }
        }
        drain_worklist();
    }
}

static void scan_range(uintptr_t start, uintptr_t end) {
    if (end <= start || start > UINTPTR_MAX - 7) return;
    for (uintptr_t addr = (start + 7) & ~(uintptr_t)7; addr < end; addr += 8) {
        int in_gc_chunk = 0;
        for (struct chunk *c = chunk_list; c; c = c->next) {
            uintptr_t base = (uintptr_t)c->base;
            if (addr >= base && addr < base + c->used) {
                in_gc_chunk = 1;
                break;
            }
        }
        if (in_gc_chunk || gc_internal_metadata_address(addr) ||
            gc_is_disappearing_link_slot((void *)addr)) continue;

        uintptr_t candidate = *(uintptr_t *)addr;
        uint32_t low32 = (uint32_t)candidate;
        struct block_header *h = find_block_containing((void *)(uintptr_t)low32);
        if (h) mark_block(h);
    }
}

static void scan_dlmalloc_block(void *start, void *end, size_t used, void *arg) {
    (void)end;
    (void)arg;
    if (used) scan_range((uintptr_t)start, (uintptr_t)start + used);
}

static void scan_roots(void) {
    size_t tls_size = (size_t)__builtin_wasm_tls_size();
    uintptr_t data_start = (uintptr_t)&__njvm_data_start;
    uintptr_t data_end = (uintptr_t)&__njvm_data_end;
    if (tls_size <= data_end - data_start) data_start += tls_size;
    scan_range(data_start, data_end);

    uintptr_t tls_base = (uintptr_t)__builtin_wasm_tls_base();
    scan_range(tls_base, tls_base + tls_size);

#ifdef _REENTRANT
    for (struct gc_thread *thread = gc_threads; thread; thread = thread->next) {
        if (thread == gc_current_thread || thread->exiting) continue;
        scan_range(thread->tls_base, thread->tls_base + tls_size);
        uintptr_t sp = thread->sp;
        if (sp < thread->stack_base) sp = thread->stack_base;
        if (sp > thread->stack_top) sp = thread->stack_top;
        scan_range(sp, thread->stack_top);
    }
#endif

    uintptr_t sp = gc_current_stack_pointer();
    uintptr_t stack_base = (uintptr_t)&__njvm_stack_base;
    uintptr_t stack_top = (uintptr_t)&__njvm_stack_top;
    if (sp < stack_base) sp = stack_base;
    if (sp > stack_top) sp = stack_top;
    scan_range(sp, stack_top);

    gc_defer_worklist_growth = 1;
    __njvm_malloc_inspect_all(scan_dlmalloc_block, NULL);
    gc_defer_worklist_growth = 0;
}

static void add_to_free_list(struct chunk *c, struct block_header *h) {
    c->live_blocks--;
    live_bytes -= h->size;
    insert_free_block(h);
}

static void sweep(void) {
    for (struct chunk *c = chunk_list; c; c = c->next) {
        uintptr_t base = (uintptr_t)c->base;
        uintptr_t end = base + c->used;

        for (uintptr_t addr = chunk_first_block(c); addr < end; ) {
            struct block_header *h = (struct block_header *)addr;

            if (!valid_block_header(c, addr)) break;

            if (h->kind == BLK_FREE) {
                /* Already reclaimed by an earlier collection or GC_free. */
            } else if (h->mark) {
                h->mark = 0;
            } else {
                if (h->kind != BLK_UNCOLLECTABLE) add_to_free_list(c, h);
            }

            addr += h->size;
        }
    }
}

static int block_in_chunk(const struct block_header *h, const struct chunk *c) {
    uintptr_t addr = (uintptr_t)h;
    uintptr_t base = (uintptr_t)c->base;
    return addr >= base && addr < base + c->size;
}

static void purge_chunk_from_free_lists(const struct chunk *c) {
    for (int i = 0; i < NUM_SMALL_CLASSES; i++) {
        struct block_header **link = &free_small[i];
        while (*link) {
            if (block_in_chunk(*link, c)) *link = (*link)->free_next;
            else link = &(*link)->free_next;
        }
    }
    struct block_header **link = &free_large;
    while (*link) {
        if (block_in_chunk(*link, c)) *link = (*link)->free_next;
        else link = &(*link)->free_next;
    }
}

static void release_empty_chunks(void) {
    int retained_small_chunk = 0;
    struct chunk **link = &chunk_list;
    while (*link) {
        struct chunk *c = *link;
        uintptr_t first = chunk_first_block(c);
        if (c->live_blocks != 0 || first == (uintptr_t)c->base + c->used ||
            (c->size == CHUNK_SIZE && !retained_small_chunk)) {
            if (c->live_blocks == 0 && c->size == CHUNK_SIZE) retained_small_chunk = 1;
            link = &c->next;
            continue;
        }
        purge_chunk_from_free_lists(c);
        *link = c->next;
        heap_size -= c->size;
        free_bytes -= c->size - (first - (uintptr_t)c->base);
        free(c->base);
    }
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 5: Dynamic Metadata Hash Tables
   ═════════════════════════════════════════════════════════════════════════ */

#define HASH_EMPTY 0
#define HASH_USED 1
#define HASH_TOMBSTONE 2
#define HASH_FINALIZING 3

typedef struct {
    void *key;
    GC_finalization_proc fn;
    void *value;
    uint8_t state;
} gc_hash_entry;

typedef struct {
    gc_hash_entry *entries;
    size_t capacity;
    size_t count;
    size_t occupied;
} gc_hash_table;

static size_t gc_hash_pointer(const void *ptr) {
    uintptr_t x = (uintptr_t)ptr >> 4;
    x ^= x >> 17;
    x *= (uintptr_t)0x9e3779b1;
    x ^= x >> 16;
    return (size_t)x;
}

static size_t gc_hash_find(const gc_hash_table *table, const void *key) {
    if (!table->capacity) return SIZE_MAX;
    size_t mask = table->capacity - 1;
    size_t pos = gc_hash_pointer(key) & mask;
    for (size_t probes = 0; probes < table->capacity; probes++) {
        const gc_hash_entry *entry = &table->entries[pos];
        if (entry->state == HASH_EMPTY) return SIZE_MAX;
        if (entry->state == HASH_USED && entry->key == key) return pos;
        pos = (pos + 1) & mask;
    }
    return SIZE_MAX;
}

static int gc_hash_rehash(gc_hash_table *table, size_t new_capacity) {
    if (new_capacity < 128) new_capacity = 128;
    if (new_capacity > SIZE_MAX / sizeof(gc_hash_entry)) return 0;
    if (gc_test_alloc_should_fail()) return 0;
    gc_hash_entry *entries = calloc(new_capacity, sizeof(gc_hash_entry));
    if (!entries) return 0;

    size_t mask = new_capacity - 1;
    for (size_t i = 0; i < table->capacity; i++) {
        gc_hash_entry old = table->entries[i];
        if (old.state != HASH_USED && old.state != HASH_FINALIZING) continue;
        size_t pos = gc_hash_pointer(old.key) & mask;
        while (entries[pos].state == HASH_USED) pos = (pos + 1) & mask;
        entries[pos] = old;
    }
    free(table->entries);
    table->entries = entries;
    table->capacity = new_capacity;
    table->occupied = table->count;
    return 1;
}

static int gc_hash_reserve(gc_hash_table *table) {
    if (table->capacity && (table->occupied + 1) * 10 < table->capacity * 7)
        return 1;
    size_t new_capacity = table->capacity ? table->capacity : 128;
    if (table->count * 10 >= new_capacity * 7) {
        if (new_capacity > SIZE_MAX / 2) return 0;
        new_capacity *= 2;
    }
    return gc_hash_rehash(table, new_capacity);
}

static int gc_hash_insert(gc_hash_table *table, void *key,
                          GC_finalization_proc fn, void *value,
                          GC_finalization_proc *old_fn, void **old_value) {
    size_t existing = gc_hash_find(table, key);
    if (existing != SIZE_MAX) {
        gc_hash_entry *entry = &table->entries[existing];
        if (old_fn) *old_fn = entry->fn;
        if (old_value) *old_value = entry->value;
        entry->fn = fn;
        entry->value = value;
        return 1;
    }
    if (old_fn) *old_fn = NULL;
    if (old_value) *old_value = NULL;
    if (!gc_hash_reserve(table)) return 0;

    size_t mask = table->capacity - 1;
    size_t pos = gc_hash_pointer(key) & mask;
    size_t tombstone = SIZE_MAX;
    while (table->entries[pos].state != HASH_EMPTY) {
        if (table->entries[pos].state == HASH_TOMBSTONE && tombstone == SIZE_MAX)
            tombstone = pos;
        pos = (pos + 1) & mask;
    }
    if (tombstone != SIZE_MAX) pos = tombstone;
    else table->occupied++;

    gc_hash_entry *entry = &table->entries[pos];
    entry->key = key;
    entry->fn = fn;
    entry->value = value;
    entry->state = HASH_USED;
    table->count++;
    return 1;
}

static void gc_hash_remove(gc_hash_table *table, size_t pos) {
    gc_hash_entry *entry = &table->entries[pos];
    entry->key = NULL;
    entry->fn = NULL;
    entry->value = NULL;
    entry->state = HASH_TOMBSTONE;
    table->count--;
}

static gc_hash_table finalizers;
static pthread_mutex_t finalizers_lock = PTHREAD_MUTEX_INITIALIZER;

void GC_register_finalizer(
    void *obj, GC_finalization_proc fn, void *client_data,
    GC_finalization_proc *ofn, void **ocd) {
    __gc_safepoint();
    if (ofn) *ofn = NULL;
    if (ocd) *ocd = NULL;
    if (!obj) return;

    struct block_header *h = ptr_to_header(obj);
    struct chunk *c = find_chunk(h);
    if (!c || !valid_block_header(c, (uintptr_t)h) ||
        header_to_ptr(h) != obj || h->kind == BLK_FREE) return;

    pthread_mutex_lock(&finalizers_lock);
    if (!fn) {
        size_t pos = gc_hash_find(&finalizers, obj);
        if (pos != SIZE_MAX) {
            gc_hash_entry *entry = &finalizers.entries[pos];
            if (ofn) *ofn = entry->fn;
            if (ocd) *ocd = entry->value;
            gc_hash_remove(&finalizers, pos);
        }
    } else {
        gc_hash_insert(&finalizers, obj, fn, client_data, ofn, ocd);
    }
    pthread_mutex_unlock(&finalizers_lock);
}

static void prepare_finalizers(void) {
    pthread_mutex_lock(&finalizers_lock);
    for (size_t i = 0; i < finalizers.capacity; i++) {
        gc_hash_entry *entry = &finalizers.entries[i];
        if (entry->state != HASH_USED) continue;
        struct block_header *h = find_block_containing(entry->key);
        if (h && !h->mark) {
            h->mark = 1;
            entry->state = HASH_FINALIZING;
        }
    }
    pthread_mutex_unlock(&finalizers_lock);
}

static void run_prepared_finalizers(void) {
    for (;;) {
        pthread_mutex_lock(&finalizers_lock);
        size_t pos = SIZE_MAX;
        for (size_t i = 0; i < finalizers.capacity; i++) {
            if (finalizers.entries[i].state == HASH_FINALIZING) {
                pos = i;
                break;
            }
        }
        if (pos == SIZE_MAX) {
            pthread_mutex_unlock(&finalizers_lock);
            return;
        }
        gc_hash_entry *entry = &finalizers.entries[pos];
        GC_finalization_proc fn = entry->fn;
        void *client_data = entry->value;
        void *obj = entry->key;
        gc_hash_remove(&finalizers, pos);
        pthread_mutex_unlock(&finalizers_lock);

        fn(obj, client_data);
    }
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 6: Disappearing Links
   ═════════════════════════════════════════════════════════════════════════ */

static gc_hash_table dlinks;
static pthread_mutex_t dlinks_lock = PTHREAD_MUTEX_INITIALIZER;

int GC_general_register_disappearing_link(void **link, const void *obj) {
    __gc_safepoint();
    if (!link || !obj || !find_block_containing((void *)obj)) return 1;
    pthread_mutex_lock(&dlinks_lock);
    int ok = gc_hash_insert(&dlinks, link, NULL, (void *)obj, NULL, NULL);
    pthread_mutex_unlock(&dlinks_lock);
    return ok ? 0 : 1;
}

int GC_unregister_disappearing_link(void **link) {
    __gc_safepoint();
    pthread_mutex_lock(&dlinks_lock);
    size_t pos = gc_hash_find(&dlinks, link);
    if (pos != SIZE_MAX) gc_hash_remove(&dlinks, pos);
    pthread_mutex_unlock(&dlinks_lock);
    return pos != SIZE_MAX;
}

static void clear_disappearing_links(void) {
    pthread_mutex_lock(&dlinks_lock);
    for (size_t i = 0; i < dlinks.capacity; i++) {
        gc_hash_entry *entry = &dlinks.entries[i];
        if (entry->state != HASH_USED) continue;
        struct block_header *h = find_block_containing(entry->value);
        if (h && !h->mark) {
            *(void **)entry->key = NULL;
            gc_hash_remove(&dlinks, i);
        }
    }
    pthread_mutex_unlock(&dlinks_lock);
}

static int gc_is_disappearing_link_slot(const void *address) {
    return gc_hash_find(&dlinks, address) != SIZE_MAX;
}

static int gc_address_in_range(uintptr_t address, const void *base, size_t size) {
    uintptr_t start = (uintptr_t)base;
    return size && address >= start && address - start < size;
}

static int gc_internal_metadata_address(uintptr_t address) {
#ifdef _REENTRANT
    for (struct gc_thread *thread = gc_threads; thread; thread = thread->next)
        if (gc_address_in_range(address, thread, sizeof(*thread))) return 1;
#endif
    if (gc_address_in_range(address, worklist,
                            worklist_capacity * sizeof(*worklist))) return 1;
    if (gc_address_in_range(address, finalizers.entries,
                            finalizers.capacity * sizeof(gc_hash_entry))) return 1;
    if (gc_address_in_range(address, dlinks.entries,
                            dlinks.capacity * sizeof(gc_hash_entry))) return 1;
    return 0;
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
    __gc_safepoint();
    if (!ptr) return GC_malloc(size);
    if (size == 0) { GC_free(ptr); return NULL; }

    struct block_header *h = ptr_to_header(ptr);
    int kind = h->kind;

    if (size <= h->body_size)
        return ptr;

    void *new_ptr = allocate_block(size, kind);
    if (!new_ptr) return NULL;

    memcpy(new_ptr, ptr, h->body_size);
    GC_free(ptr);
    return new_ptr;
}

void GC_free(void *ptr) {
    __gc_safepoint();
    if (!ptr) return;
    struct block_header *h = ptr_to_header(ptr);
    pthread_mutex_lock(&gc_lock);
    struct chunk *c = find_chunk(h);
    uintptr_t pos = (uintptr_t)h;
    if (!c || !valid_block_header(c, pos) ||
        ptr != (void *)(pos + sizeof(struct block_header)) || h->kind == BLK_FREE) {
        pthread_mutex_unlock(&gc_lock);
        return;
    }
    add_to_free_list(c, h);
    pthread_mutex_unlock(&gc_lock);
}

/* ═══════════════════════════════════════════════════════════════════════════
   SECTION 8: Public API - Control
   ═════════════════════════════════════════════════════════════════════════ */

void GC_init(void) {
    __gc_thread_register();
    __gc_safepoint();
    pthread_mutex_lock(&gc_lock);
    if (chunk_list == NULL) {
        new_chunk(1);
    }
    pthread_mutex_unlock(&gc_lock);
}

void GC_disable(void) {
    __gc_safepoint();
    pthread_mutex_lock(&gc_lock);
    gc_disabled++;
    pthread_mutex_unlock(&gc_lock);
}

void GC_enable(void) {
    __gc_safepoint();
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
    __gc_thread_register();
    __gc_safepoint();
    gc_collection_acquire();
    gc_stop_world();

    pthread_mutex_lock(&gc_lock);
    worklist_top = 0;

    scan_roots();
    drain_worklist();
    recover_worklist_overflow();

    clear_disappearing_links();
    prepare_finalizers();
    sweep();
    release_empty_chunks();
    pthread_mutex_unlock(&gc_lock);
    gc_resume_world();
    gc_collection_release();

    run_prepared_finalizers();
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
