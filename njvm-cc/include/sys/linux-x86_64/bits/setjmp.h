#ifndef _WCC_LINUX_X86_64_BITS_SETJMP_H
#define _WCC_LINUX_X86_64_BITS_SETJMP_H

// glibc x86_64 jmp_buf: 8 longs (64B) + int/pad (8B) + sigset_t (128B) = 200 bytes, align 8.
// musl x86_64 jmp_buf is 64 bytes, so 200 bytes safely covers both.
typedef long __jmp_buf_storage[25];

#endif
