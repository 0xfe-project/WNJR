#include "gc_test.h"
struct holder { void *weak_link; int value; };
static struct holder *root;
__attribute__((noinline)) static int make_graph(void) {
    root = GC_malloc(sizeof(*root));
    void *target = GC_malloc(64);
    GC_CHECK(root != 0);
    GC_CHECK(target != 0);
    root->value = 81;
    root->weak_link = target;
    GC_CHECK(GC_general_register_disappearing_link(&root->weak_link, target) == 0);
    target = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_graph() == 0);
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(root != 0);
    GC_CHECK(root->value == 81);
    GC_CHECK(root->weak_link == 0);
    GC_free(root);
    root = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
