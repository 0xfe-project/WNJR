#include "gc_test.h"

#define CHILD_COUNT 5000
static void **root;

int main(void) {
    root = GC_malloc(CHILD_COUNT * sizeof(void *));
    GC_CHECK(root != 0);
    for (int i = 0; i < CHILD_COUNT; i++) {
        root[i] = GC_malloc(32);
        GC_CHECK(root[i] != 0);
        ((unsigned char *)root[i])[0] = (unsigned char)i;
    }
    size_t before = GC_get_live_bytes();
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() == before);
    for (int i = 0; i < CHILD_COUNT; i++)
        GC_CHECK(((unsigned char *)root[i])[0] == (unsigned char)i);
    return 0;
}
