#ifndef GC_H
#define GC_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Conservative garbage collector for C, Boehm subset.
 *
 * Pointer model: 32-bit addresses in an 8-byte slot (LP64).
 * Scanning: GC_malloc blocks' bodies are scanned conservatively for
 *   pointer-like values (8-byte words whose low 32 bits identify an object
 *   body); unaligned interior addresses are accepted. Atomic blocks are NOT scanned.
 * Interior pointers: &arr[i], &obj->field keep the whole block alive.
 * Roots: non-TLS globals, each thread's TLS and active stack, and in-use
 *   dlmalloc allocations. GC internal metadata and weak-link slots are excluded.
 * Multithreading: cooperative stop-the-world mark + sweep with epoch-based
 *   safepoints. Finalizer callbacks run after mutators resume.
 * Finalizers: run with object alive (can resurrect); freed next cycle if still dead.
 * Disappearing links: cleared before finalizers run when object is reclaimed.
 */

typedef uintptr_t GC_word;
typedef void (*GC_finalization_proc)(void *obj, void *client_data);

/* Initialize the collector. Idempotent; safe to call multiple times.
 * Called automatically on first allocation if not called explicitly. */
void GC_init(void);

/* Allocate size bytes, cleared to zero. Body scanned for pointers. */
void *GC_malloc(size_t size);

/* Allocate size bytes, cleared to zero. Body NOT scanned (for strings, arrays
 * of non-pointer data). Use when you know the block contains no pointers. */
void *GC_malloc_atomic(size_t size);

/* Allocate size bytes (cleared, scanned), but never automatically collected.
 * Must be freed via GC_free. Use for objects with known lifetime. */
void *GC_malloc_uncollectable(size_t size);

/* Resize allocation. Contents up to min(old_size, new_size) are preserved.
 * If ptr is NULL, equivalent to GC_malloc(size). If size is zero, frees ptr and
 * returns NULL. Failure leaves ptr allocated and unchanged. Atomic and
 * uncollectable kind is preserved from ptr's block. */
void *GC_realloc(void *ptr, size_t size);

/* Explicitly free a block. Safe to call on any GC_malloc'd pointer or NULL.
 * Not required for normal GC_malloc/atomic; useful for large uncollectable. */
void GC_free(void *ptr);

/* Force a full garbage collection (stop-the-world mark + sweep). */
void GC_gcollect(void);

/* Temporarily disable automatic collections. Nesting count. */
void GC_disable(void);
/* Re-enable automatic collections. */
void GC_enable(void);

/* Query current heap statistics. */
size_t GC_get_heap_size(void);    /* Total bytes in GC heap chunks */
size_t GC_get_free_bytes(void);   /* Free blocks plus unused chunk space */

/* Register a finalizer for obj. When obj becomes unreachable, fn is called
 * with (obj, client_data) in the collecting thread without gc_lock held,
 * after the collection sweep retained the object. If obj is reachable again
 * after fn returns, it survives; otherwise it becomes eligible for the next
 * collection. ofn/ocd receive the previous finalizer, including on unregister.
 * To unregister, call with fn=NULL. The API returns no status: if metadata
 * allocation fails, a new registration is not installed. Replacing an existing
 * registration does not allocate. Uncollectable objects are not finalized. */
void GC_register_finalizer(
    void *obj,
    GC_finalization_proc fn, void *client_data,
    GC_finalization_proc *ofn, void **ocd);

/* Register a disappearing link: when obj is about to be reclaimed, *link is
 * set to NULL (happens before any finalizer for obj runs).
 * link must point to a location that itself is reachable (stack/global/heap).
 * Returns 0 on success, non-zero on failure (e.g., link or obj outside valid range).
 * To unregister: call GC_unregister_disappearing_link(link). */
int GC_general_register_disappearing_link(void **link, const void *obj);

/* Unregister a disappearing link previously registered for link.
 * Returns 1 if found and removed, 0 if not registered. */
int GC_unregister_disappearing_link(void **link);

/* Conservative-scanning limits: an integer whose low 32 bits equal an object's
 * interior address can retain that object. Root scans are limited to actual
 * runtime regions, registered weak links and internal metadata are excluded,
 * and addresses outside an object body are rejected. Page black-listing cannot
 * be applied to allocated bodies because unaligned interior pointers are
 * supported; doing so could reclaim a live object. False retention is therefore
 * reduced, not eliminated. The collector is non-incremental. Empty chunks are
 * returned to dlmalloc, but Wasm linear memory can remain at its high-water mark.
 */

/* Safepoint macro for long-running non-allocating loops in multithreaded programs.
 * Expands to a call that checks for pending GC and cooperates if needed.
 * Without periodic safepoints, a thread that never allocates will block collection. */
#define GC_SAFEPOINT() __gc_safepoint()
void __gc_safepoint(void);
/* Internal thread and blocking hooks. Allocation and GC_init register
 * automatically. pthread start/exit and pthread_join use these hooks. Other
 * potentially indefinite waits must call __gc_blocking_begin/end around the wait
 * or call GC_SAFEPOINT periodically so they cannot deadlock a collector. */
void __gc_thread_register(void);
void __gc_thread_unregister(void);
void __gc_blocking_begin(void);
void __gc_blocking_end(void);
void GC_noop1(int);

/* Test/debug API.  Implementations are always linked so tests can use them
 * with the embedded libc; declarations require GC_TEST. */
#ifdef GC_TEST
size_t GC_get_live_bytes(void);
void GC_test_set_allocation_failure(int countdown);
#endif

#ifdef __cplusplus
}
#endif

#endif /* GC_H */
