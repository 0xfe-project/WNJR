#ifndef _WCC_LINUX_DLFCN_H
#define _WCC_LINUX_DLFCN_H

#define RTLD_LAZY   0x00001
#define RTLD_NOW    0x00002
#define RTLD_LOCAL  0x00000
#define RTLD_GLOBAL 0x00100

#define RTLD_DEFAULT ((void *)0)
#define RTLD_NEXT    ((void *)-1)

void *dlopen(const char *filename, int flags);
void *dlsym(void *restrict handle, const char *restrict symbol);
int dlclose(void *handle);
char *dlerror(void);

#endif
