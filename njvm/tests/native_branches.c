#include <assert.h>

extern int taken(void), untaken(void), dynamic(int);

int main(void) {
    assert(taken() == 42);
    assert(untaken() == 73);
    assert(dynamic(0) == 73);
    assert(dynamic(-1) == 42);
}
