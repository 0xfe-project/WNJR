#include "../gc_test.h"
static unsigned char *interior;
__attribute__((noinline)) static int make_object(void) {
    unsigned char *p = GC_malloc(64);
    GC_CHECK(p != 0);
    p[1] = 77;
    interior = p + 1;
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    size_t before = GC_get_free_bytes();
    gc_test_collect_twice();
    GC_CHECK(*interior == 77);
    GC_CHECK(GC_get_free_bytes() == before);
    return 0;
}
