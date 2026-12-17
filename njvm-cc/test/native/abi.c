// System libc: aggregate return and aggregate argument across the ELF boundary.
struct quotient { int quot, rem; };
extern struct quotient div(int, int);
struct in_addr { unsigned int s_addr; };
extern char *inet_ntoa(struct in_addr);
extern int puts(const char *);
int main(void) {
  struct quotient d = div(17, 5);
  struct in_addr addr = {0x0100007f};
  puts(inet_ntoa(addr));
  return d.quot * 10 + d.rem;
}
