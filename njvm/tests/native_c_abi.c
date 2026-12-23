#include <assert.h>
#include <stdint.h>
#include <immintrin.h>

typedef int v4i32 __attribute__((vector_size(16)));

extern int64_t check_int_stack_args(int64_t a, int64_t b, int64_t c, int64_t d, int64_t e, int64_t f, int64_t g, int64_t h);
extern double check_fp_args(float a, double b, float c, double d, float e, double f, float g, double h, double i);
extern v4i32 check_v128_add(v4i32 a, v4i32 b);
extern int check_stack_align_and_callee_saved(int x);
extern int check_store_callc_load(int *p);
extern int check_load_callc_load(int *p);
extern int check_store_memcpy_load(int *dst, const int *src);
extern int check_frame_addr_alias(void);

void c_mutate_i32(int *p) {
    *p = *p + 100;
}

// Called by JIT/AOT code: verifies RSP is 16-byte aligned before call (so RSP % 16 == 8 on entry,
// and local aligned __m128i spill via movaps will SIGSEGV if misaligned).
int c_check_align_helper(int x) {
    volatile __m128i v = _mm_set1_epi32(x + 7);
    int lanes[4];
    _mm_storeu_si128((__m128i *)lanes, v);
    return lanes[0] + lanes[3];
}

int main(void) {
    // 1. 8 integer args (6 in regs + 2 on stack)
    int64_t isum = check_int_stack_args(1, 2, 3, 4, 5, 6, 70, 800);
    assert(isum == 891);

    // 2. 9 float/double args (8 in XMM0..7 + 1 on stack)
    double fsum = check_fp_args(1.0f, 2.0, 3.0f, 4.0, 5.0f, 6.0, 7.0f, 8.0, 90.5);
    assert(fsum == 126.5);

    // 3. V128 parameter and return value (XMM0, XMM1 -> XMM0)
    v4i32 va = {10, 20, 30, 40};
    v4i32 vb = {1, 2, 3, 4};
    v4i32 vc = check_v128_add(va, vb);
    assert(vc[0] == 11 && vc[1] == 22 && vc[2] == 33 && vc[3] == 44);

    // 4. Stack alignment + callee-saved register preservation (RBX, R12..R15)
    uint64_t rbx_before = 0x1111222233334444ULL, r12_before = 0x5555666677778888ULL;
    uint64_t r13_before = 0x9999aaaabbbbccccULL, r14_before = 0xddddeeeeffff0001ULL;
    uint64_t r15_before = 0x123456789abcdef0ULL;
    uint64_t rbx_after, r12_after, r13_after, r14_after, r15_after;
    int align_res = 0;
    __asm__ volatile(
        "mov %[rb], %%rbx\n\t"
        "mov %[r12], %%r12\n\t"
        "mov %[r13], %%r13\n\t"
        "mov %[r14], %%r14\n\t"
        "mov %[r15], %%r15\n\t"
        "mov $15, %%edi\n\t"
        "call check_stack_align_and_callee_saved\n\t"
        "mov %%eax, %[res]\n\t"
        "mov %%rbx, %[rb_out]\n\t"
        "mov %%r12, %[r12_out]\n\t"
        "mov %%r13, %[r13_out]\n\t"
        "mov %%r14, %[r14_out]\n\t"
        "mov %%r15, %[r15_out]\n\t"
        : [res] "=m"(align_res),
          [rb_out] "=m"(rbx_after),
          [r12_out] "=m"(r12_after),
          [r13_out] "=m"(r13_after),
          [r14_out] "=m"(r14_after),
          [r15_out] "=m"(r15_after)
        : [rb] "m"(rbx_before),
          [r12] "m"(r12_before),
          [r13] "m"(r13_before),
          [r14] "m"(r14_before),
          [r15] "m"(r15_before)
        : "rax", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11",
          "rbx", "r12", "r13", "r14", "r15", "memory", "cc"
    );
    assert(align_res == 44);
    assert(rbx_after == rbx_before);
    assert(r12_after == r12_before);
    assert(r13_after == r13_before);
    assert(r14_after == r14_before);
    assert(r15_after == r15_before);

    // 5. Peephole barrier & alias regressions (register-passthrough Native functions)
    int cell1 = 7;
    assert(check_store_callc_load(&cell1) == 107);
    assert(cell1 == 107);

    int cell2 = 12;
    assert(check_load_callc_load(&cell2) == 124);
    assert(cell2 == 112);

    int dst_val = 5, src_val = 99;
    assert(check_store_memcpy_load(&dst_val, &src_val) == 99);
    assert(dst_val == 99);

    assert(check_frame_addr_alias() == 2);
    return 0;
}
