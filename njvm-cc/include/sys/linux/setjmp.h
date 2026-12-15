#ifndef _WCC_LINUX_SETJMP_H
#define _WCC_LINUX_SETJMP_H

#include <bits/setjmp.h>

typedef __jmp_buf_storage jmp_buf;
typedef __jmp_buf_storage sigjmp_buf;

int setjmp(jmp_buf env);
_Noreturn void longjmp(jmp_buf env, int val);
int _setjmp(jmp_buf env);
_Noreturn void _longjmp(jmp_buf env, int val);
int sigsetjmp(sigjmp_buf env, int savemask);
_Noreturn void siglongjmp(sigjmp_buf env, int val);

#endif
