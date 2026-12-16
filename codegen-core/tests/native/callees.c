#include <stdarg.h>
typedef struct {
  double d;
  long n;
} S;
typedef struct {
  long a, b, c;
} B;
long scalar(long *p, short x, double d) { return *p + x + (long)d; }
S small(S s) {
  s.d += 1;
  s.n += 2;
  return s;
}
B large(B b, long x) {
  b.a += x;
  b.b++;
  b.c--;
  return b;
}
double variadic(int n, ...) {
  va_list v;
  va_start(v, n);
  double a = va_arg(v, double);
  double b = va_arg(v, double);
  va_end(v);
  return n + a + b;
}