#include "aot_rt.h"

/* Stand-in for a generated object with an explicit Wasm bounds check. */
int aot_main(int argc, char **argv) {
    static const unsigned char memory[] = {42};
    if (argc != 2)
        return 1;
    unsigned index = argv[1][0] == 't';
    if (index >= sizeof memory)
        aot_trap();
    return memory[index];
}
