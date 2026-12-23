#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef int32_t v4i32 __attribute__((vector_size(16)));

// Helper that checks 16-byte stack alignment at C function entry and clobbers
// all SysV caller-saved GP (rax,rcx,rdx,rsi,rdi,r8-r11) and XMM0-XMM15 registers.
__attribute__((noinline))
int64_t clobber_and_check_align(int64_t x) {
    // On SysV x86-64, at function entry RSP % 16 == 8 (return address pushed).
    // Verify via aligned 16-byte local variable + SSE movaps.
    volatile __attribute__((aligned(16))) int32_t aligned_buf[4] = {1, 2, 3, 4};
    if (((uintptr_t)&aligned_buf[0] & 15) != 0) {
        fprintf(stderr, "FAIL: stack misaligned: %p\n", (void*)&aligned_buf[0]);
        abort();
    }
    // Actively trash caller-saved GP & XMM registers via inline asm.
#if defined(__x86_64__)
    __asm__ volatile (
        "mov $0x1111111111111111, %%rcx\n\t"
        "mov $0x2222222222222222, %%rdx\n\t"
        "mov $0x3333333333333333, %%rsi\n\t"
        "mov $0x4444444444444444, %%r8\n\t"
        "mov $0x5555555555555555, %%r9\n\t"
        "mov $0x6666666666666666, %%r10\n\t"
        "mov $0x7777777777777777, %%r11\n\t"
        "pcmpeqd %%xmm0, %%xmm0\n\t"
        "pcmpeqd %%xmm1, %%xmm1\n\t"
        "pcmpeqd %%xmm2, %%xmm2\n\t"
        "pcmpeqd %%xmm3, %%xmm3\n\t"
        "pcmpeqd %%xmm4, %%xmm4\n\t"
        "pcmpeqd %%xmm5, %%xmm5\n\t"
        "pcmpeqd %%xmm6, %%xmm6\n\t"
        "pcmpeqd %%xmm7, %%xmm7\n\t"
        "pcmpeqd %%xmm8, %%xmm8\n\t"
        "pcmpeqd %%xmm9, %%xmm9\n\t"
        "pcmpeqd %%xmm10, %%xmm10\n\t"
        "pcmpeqd %%xmm11, %%xmm11\n\t"
        "pcmpeqd %%xmm12, %%xmm12\n\t"
        "pcmpeqd %%xmm13, %%xmm13\n\t"
        "pcmpeqd %%xmm14, %%xmm14\n\t"
        "pcmpeqd %%xmm15, %%xmm15\n\t"
        :
        :
        : "rcx", "rdx", "rsi", "r8", "r9", "r10", "r11",
          "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "xmm6", "xmm7",
          "xmm8", "xmm9", "xmm10", "xmm11", "xmm12", "xmm13", "xmm14", "xmm15",
          "memory"
    );
#elif defined(__aarch64__)
    uintptr_t cur_sp = 0;
    __asm__ volatile ("mov %0, sp" : "=r"(cur_sp));
    if ((cur_sp & 15) != 0) {
        fprintf(stderr, "FAIL: AArch64 SP misaligned: %p\n", (void*)cur_sp);
        abort();
    }
    // Trash AAPCS64 caller-saved GP (x1-x15), full caller-saved SIMD (v0-v7, v16-v31),
    // and the upper 64 bits of v8-v15 (callee-saved only in low 64 bits d8-d15).
    __asm__ volatile (
        "movz x1, #0x1111\n\t"
        "movz x2, #0x2222\n\t"
        "movz x3, #0x3333\n\t"
        "movz x4, #0x4444\n\t"
        "movz x5, #0x5555\n\t"
        "movz x6, #0x6666\n\t"
        "movz x7, #0x7777\n\t"
        "movz x8, #0x8888\n\t"
        "movz x9, #0x9999\n\t"
        "movz x10, #0xaaaa\n\t"
        "movz x11, #0xbbbb\n\t"
        "movz x12, #0xcccc\n\t"
        "movz x13, #0xdddd\n\t"
        "movz x14, #0xeeee\n\t"
        "movz x15, #0xffff\n\t"
        "movi v0.16b, #0x5a\n\t"
        "movi v1.16b, #0x5a\n\t"
        "movi v2.16b, #0x5a\n\t"
        "movi v3.16b, #0x5a\n\t"
        "movi v4.16b, #0x5a\n\t"
        "movi v5.16b, #0x5a\n\t"
        "movi v6.16b, #0x5a\n\t"
        "movi v7.16b, #0x5a\n\t"
        "mov v8.d[1], x1\n\t"
        "mov v9.d[1], x2\n\t"
        "mov v10.d[1], x3\n\t"
        "mov v11.d[1], x4\n\t"
        "mov v12.d[1], x5\n\t"
        "mov v13.d[1], x6\n\t"
        "mov v14.d[1], x7\n\t"
        "mov v15.d[1], x8\n\t"
        "movi v16.16b, #0xa5\n\t"
        "movi v17.16b, #0xa5\n\t"
        "movi v18.16b, #0xa5\n\t"
        "movi v19.16b, #0xa5\n\t"
        "movi v20.16b, #0xa5\n\t"
        "movi v21.16b, #0xa5\n\t"
        "movi v22.16b, #0xa5\n\t"
        "movi v23.16b, #0xa5\n\t"
        "movi v24.16b, #0xa5\n\t"
        "movi v25.16b, #0xa5\n\t"
        "movi v26.16b, #0xa5\n\t"
        "movi v27.16b, #0xa5\n\t"
        "movi v28.16b, #0xa5\n\t"
        "movi v29.16b, #0xa5\n\t"
        "movi v30.16b, #0xa5\n\t"
        "movi v31.16b, #0xa5\n\t"
        :
        :
        : "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8",
          "x9", "x10", "x11", "x12", "x13", "x14", "x15",
          "v0", "v1", "v2", "v3", "v4", "v5", "v6", "v7",
          "v16", "v17", "v18", "v19", "v20", "v21", "v22", "v23",
          "v24", "v25", "v26", "v27", "v28", "v29", "v30", "v31",
          "memory"
    );
#endif
    return x * 3 + 7;
}

extern int64_t stress_spill_reload_int(int64_t a0, int64_t a1, int64_t a2, int64_t a3);
extern int64_t stress_parallel_move_swap(int64_t n, int64_t a, int64_t b, int64_t c, int64_t d);
extern int64_t stress_call_clobber_int_fp_v128(int64_t a, double f, v4i32 v);
extern v4i32 stress_v128_param_overflow(
    v4i32 v0, v4i32 v1, v4i32 v2, v4i32 v3, v4i32 v4,
    v4i32 v5, v4i32 v6, v4i32 v7, v4i32 v8, v4i32 v9
);
extern int64_t sum_loop(int64_t n);

int main(void) {
    // 1. Forced spill/reload with high live GP pressure
    int64_t r1 = stress_spill_reload_int(1, 2, 3, 4);
    // t0=a0+a1=3, t1=a1+a2=5, t2=a2+a3=7
    // sum(a0..a3 + t0..t2) = (1+2+3+4) + (3+5+7) = 25
    if (r1 != 25) {
        fprintf(stderr, "FAIL stress_spill_reload_int: got %lld expected 25\n", (long long)r1);
        return 1;
    }

    // 2. Parallel move cyclic swap (a,b,c,d) <- (b,c,d,a) for n iterations
    // Starting (10, 20, 30, 40), after 5 iterations (5 mod 4 == 1): (20, 30, 40, 10)
    // Returns a*1 + b*10 + c*100 + d*1000 = 20 + 300 + 4000 + 10000 = 14320
    int64_t r2 = stress_parallel_move_swap(5, 10, 20, 30, 40);
    if (r2 != 14320) {
        fprintf(stderr, "FAIL stress_parallel_move_swap: got %lld expected 14320\n", (long long)r2);
        return 2;
    }

    // 3. Call clobber across int + f64 + v128 + stack alignment check
    v4i32 vin = {11, 22, 33, 44};
    // clobber_and_check_align(100) = 307
    // result = 307 + a(100) + (int64_t)(f(12.5) * 2.0) + lane0(11) + lane3(44) = 307 + 100 + 25 + 11 + 44 = 487
    int64_t r3 = stress_call_clobber_int_fp_v128(100, 12.5, vin);
    if (r3 != 487) {
        fprintf(stderr, "FAIL stress_call_clobber_int_fp_v128: got %lld expected 487\n", (long long)r3);
        return 3;
    }

    // 4. V128 parameter overflow (10 V128 args: XMM0..7 + 2 stack-passed V128 args)
    v4i32 v[10];
    for (int i = 0; i < 10; i++) {
        v[i] = (v4i32){i + 1, (i + 1) * 10, (i + 1) * 100, (i + 1) * 1000};
    }
    v4i32 vsum = stress_v128_param_overflow(
        v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9]
    );
    // sum(1..=10) = 55
    if (vsum[0] != 55 || vsum[1] != 550 || vsum[2] != 5500 || vsum[3] != 55000) {
        fprintf(stderr, "FAIL stress_v128_param_overflow: got {%d,%d,%d,%d}\n",
            vsum[0], vsum[1], vsum[2], vsum[3]);
        return 4;
    }

    // 5. Sum loop 0..1000 = 499500
    int64_t r5 = sum_loop(1000);
    if (r5 != 499500) {
        fprintf(stderr, "FAIL sum_loop: got %lld expected 499500\n", (long long)r5);
        return 5;
    }

    return 0;
}
