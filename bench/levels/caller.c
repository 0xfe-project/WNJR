#include <stdio.h>
#include <time.h>
extern int calc(int,int);
__asm__(".text\n.globl calc\ncalc:\n.incbin \"calc.bin\"\n");
static long now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC,&t);
    return t.tv_sec*1000000000L+t.tv_nsec;
}
int main(void) {
    if (calc(9,7)!=256) return 1;
    long sum=0, start=now();
    for(int i=0;i<1000000;i++) sum+=calc(i&255,7);
    printf("%ld %ld\n",now()-start,sum);
}
