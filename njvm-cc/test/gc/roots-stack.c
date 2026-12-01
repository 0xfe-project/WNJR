#include "gc_test.h"
__attribute__((noinline)) static int exercise_stack_root(void) {
    unsigned char *p = GC_malloc(64);
    GC_CHECK(p != 0);
    p[0] = 63;
    unsigned char *volatile stack_root = p;
    p = 0;
    GC_gcollect();
    GC_CHECK(stack_root[0] == 63);
    GC_CHECK(GC_get_live_bytes() > 0);
    stack_root = 0;
    return 0;
}
int main(void) {
    GC_CHECK(exercise_stack_root() == 0);
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
