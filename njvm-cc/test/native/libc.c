#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
  printf("%s:%lu:%d\n", argv[1], strlen(argv[1]), argc);
  return 0;
}
