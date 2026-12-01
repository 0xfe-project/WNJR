#ifndef NJVM_GC_TEST_H
#define NJVM_GC_TEST_H

#include <gc.h>
#include <stdint.h>
#include <stdio.h>

static int gc_test_check_id;
#define GC_CHECK(cond) do { \
    gc_test_check_id++; \
    if (!(cond)) { \
        printf("FAIL check %d\n", gc_test_check_id); \
        return 1; \
    } \
} while (0)

/* Overwrite stale pointer copies left in earlier stack frames. */
__attribute__((noinline)) static void gc_test_scrub_stack(void) {
    volatile uintptr_t words[4096];
    for (int i = 0; i < 4096; i++) words[i] = 0;
}

/* Two cycles reclaim objects retained by finalization in the first cycle. */
__attribute__((noinline)) static void gc_test_collect_twice(void) {
    gc_test_scrub_stack();
    GC_gcollect();
    gc_test_scrub_stack();
    GC_gcollect();
}

#endif
