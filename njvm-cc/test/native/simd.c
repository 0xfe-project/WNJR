#include <wcc_simd.h>
int main(void) {
  int a[4] = {1, 2, 3, 4}, b[4] = {5, 6, 7, 8}, out[4];
  __wcc_add_i32x4(out, a, b);
  return out[0] + 2*out[1] + 3*out[2] + 4*out[3];
}
