#include "../gc_test.h"
__attribute__((noinline)) static int make_large(void) {
    void *p = GC_malloc(1024 * 1024 + 64);
    GC_CHECK(p != 0);
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_large() == 0);
    size_t before = GC_get_free_bytes();
    gc_test_collect_twice();
    GC_CHECK(GC_get_free_bytes() > before);
    return 0;
}
