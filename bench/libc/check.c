#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { int x, y; } Pair;
static Pair advance(Pair p) {
  p.x += p.y;
  p.y *= 2;
  return p;
}

int main(void) {
  errno = 0;
  if (fopen("missing", "r") || errno != ENOENT) return 1;
  FILE *f = fopen("result", "wb");
  if (!f || fwrite("12345", 1, 5, f) != 5 || fclose(f)) return 2;
  char *buf = malloc(6);
  if (!buf) return 3;
  f = fopen("result", "rb");
  if (!f || fread(buf, 1, 5, f) != 5 || fclose(f)) return 4;
  buf[5] = 0;
  if (strcmp(buf, "12345")) return 5;
  Pair p = {(int)strlen(buf), 7};
  Pair q = advance(p);
  if (p.x != 5 || p.y != 7 || q.x != 12 || q.y != 14) return 6;
  printf("%s %d %d %.2f\n", buf, q.x, q.y, 1.25);
  free(buf);
  return 0;
}
