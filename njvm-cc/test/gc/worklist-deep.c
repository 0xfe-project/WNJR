#include "gc_test.h"
#define DEPTH 5000
struct node { struct node *next; int value; };
static struct node *head;
int main(void) {
    for (int i = 0; i < DEPTH; i++) {
        struct node *node = GC_malloc(sizeof(*node));
        GC_CHECK(node != 0);
        node->value = i;
        node->next = head;
        head = node;
    }
    size_t live = GC_get_live_bytes();
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() == live);
    int i = DEPTH - 1;
    for (struct node *node = head; node; node = node->next) GC_CHECK(node->value == i--);
    while (head) {
        struct node *next = head->next;
        GC_free(head);
        head = next;
    }
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
