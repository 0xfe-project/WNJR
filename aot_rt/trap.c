#include "aot_rt.h"
#include <stdlib.h>

_Noreturn void aot_trap(void) {
    _Exit(125);
}
