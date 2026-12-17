#include <assert.h>
#include <setjmp.h>
#include <stdarg.h>

typedef struct { long a,b; } Pair;
typedef struct { long a,b,c; } Triple;
static Triple rotate(Triple p) { return (Triple){p.c,p.a,p.b+1}; }
extern int aggregate(Triple *, Triple *, Triple (*)(Triple));
int counter;
Pair twice(Pair p) { return (Pair){2*p.a,2*p.b}; }
int sum(int n, ...) {
    va_list ap;
    va_start(ap,n);
    double d = va_arg(ap,double);
    va_end(ap);
    return n + (int)d;
}
extern int dispatch(int), indirect(void), resume(void *), mixed(Pair *, Pair *, int);
int main(void) {
    assert(dispatch(0)==30 && dispatch(1)==5 && dispatch(2)==30);
    assert(dispatch(-1)==-1 && dispatch(3)==-1);
    assert(indirect()==17);
    jmp_buf env;
    assert(resume(env)==23);
    Pair src={7,-4}, dst={0};
    assert(mixed(&src,&dst,0)==34 && counter==34);
    assert(dst.a==14 && dst.b==-8);
    Triple a={5,6,7}, b={0};
    assert(aggregate(&a,&b,rotate)==0);
    assert(b.a==7 && b.b==5 && b.c==7 && a.b==7);
}
