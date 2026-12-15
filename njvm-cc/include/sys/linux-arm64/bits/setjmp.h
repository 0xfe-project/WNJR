#ifndef _WCC_LINUX_ARM64_BITS_SETJMP_H
#define _WCC_LINUX_ARM64_BITS_SETJMP_H

// glibc aarch64 jmp_buf: 22 longs (176B) + int/pad (8B) + sigset_t (128B) = 312 bytes, align 8.
// musl aarch64 jmp_buf is 176 bytes, so 312 bytes safely covers both.
typedef long __jmp_buf_storage[39];

#endif
