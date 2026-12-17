#ifndef WCC_SIMD_H
#define WCC_SIMD_H
// --target=native: four packed 32-bit sums modulo 2^32. Pointers need not
// be 16-byte aligned. Both input vectors are read before the output is stored.
void __wcc_add_i32x4(int *dst, const int *lhs, const int *rhs);
#endif
