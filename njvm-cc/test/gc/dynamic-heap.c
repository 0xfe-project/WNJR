#include "gc_test.h"

#define BLOCK_COUNT 12
#define BLOCK_SIZE (1024 * 1024)
static unsigned char *blocks[BLOCK_COUNT];

int main(void) {
    GC_CHECK(GC_malloc(0) == 0);
    GC_CHECK(GC_malloc(SIZE_MAX) == 0);

    for (int i = 0; i < BLOCK_COUNT; i++) {
        blocks[i] = GC_malloc(BLOCK_SIZE);
        GC_CHECK(blocks[i] != 0);
        blocks[i][0] = (unsigned char)i;
        blocks[i][BLOCK_SIZE - 1] = (unsigned char)(i + 1);
    }
    GC_CHECK(GC_get_heap_size() >= BLOCK_COUNT * BLOCK_SIZE);
    for (int i = 0; i < BLOCK_COUNT; i++) {
        GC_CHECK(blocks[i][0] == (unsigned char)i);
        GC_CHECK(blocks[i][BLOCK_SIZE - 1] == (unsigned char)(i + 1));
    }
    return 0;
}
