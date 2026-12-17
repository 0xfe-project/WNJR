struct Pair { int x, y; };
static struct Pair swap(struct Pair p) {
  int t = p.x;
  p.x = p.y;
  p.y = t;
  return p;
}
int main(void) {
  struct Pair p = {3, 7};
  struct Pair q = swap(p);
  return q.x * 10 + q.y + p.x;
}
