#ifndef _WCC_LINUX_STDIO_H
#define _WCC_LINUX_STDIO_H

#include <stddef.h>
#include <stdarg.h>

#ifndef _WCC_OFF_T_DEFINED
#define _WCC_OFF_T_DEFINED
typedef long off_t;
#endif

#ifndef _WCC_SSIZE_T_DEFINED
#define _WCC_SSIZE_T_DEFINED
typedef long ssize_t;
#endif

// Opaque FILE handle; host glibc/musl allocates and manages FILE objects.
typedef struct _IO_FILE FILE;

// glibc fpos_t is 16 bytes (off_t + mbstate_t); musl fpos_t is 16 bytes.
typedef struct {
  long __pos;
  long __state;
} fpos_t;

#define EOF          (-1)
#define BUFSIZ       8192
#define FILENAME_MAX 4096
#define FOPEN_MAX    16
#define TMP_MAX      238328
#define L_tmpnam     20

#define _IOFBF 0
#define _IOLBF 1
#define _IONBF 2

#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2

// Linux glibc/musl ABI: standard streams are exported global FILE * pointers.
extern FILE *stdin;
extern FILE *stdout;
extern FILE *stderr;
#define stdin  stdin
#define stdout stdout
#define stderr stderr

int remove(const char *pathname);
int rename(const char *oldpath, const char *newpath);
FILE *tmpfile(void);
char *tmpnam(char *s);

int fclose(FILE *stream);
int fflush(FILE *stream);
FILE *fopen(const char *restrict pathname, const char *restrict mode);
FILE *freopen(const char *restrict pathname, const char *restrict mode, FILE *restrict stream);
FILE *fdopen(int fd, const char *mode);
FILE *open_memstream(char **ptr, size_t *sizeloc);
void setbuf(FILE *restrict stream, char *restrict buf);
int setvbuf(FILE *restrict stream, char *restrict buf, int mode, size_t size);

int fprintf(FILE *restrict stream, const char *restrict format, ...);
int fscanf(FILE *restrict stream, const char *restrict format, ...);
int printf(const char *restrict format, ...);
int scanf(const char *restrict format, ...);
int snprintf(char *restrict str, size_t size, const char *restrict format, ...);
int sprintf(char *restrict str, const char *restrict format, ...);
int sscanf(const char *restrict str, const char *restrict format, ...);
int dprintf(int fd, const char *restrict format, ...);
int asprintf(char **restrict strp, const char *restrict fmt, ...);

int vfprintf(FILE *restrict stream, const char *restrict format, va_list ap);
int vfscanf(FILE *restrict stream, const char *restrict format, va_list ap);
int vprintf(const char *restrict format, va_list ap);
int vscanf(const char *restrict format, va_list ap);
int vsnprintf(char *restrict str, size_t size, const char *restrict format, va_list ap);
int vsprintf(char *restrict str, const char *restrict format, va_list ap);
int vsscanf(const char *restrict str, const char *restrict format, va_list ap);
int vdprintf(int fd, const char *restrict format, va_list ap);
int vasprintf(char **restrict strp, const char *restrict fmt, va_list ap);

int fgetc(FILE *stream);
char *fgets(char *restrict s, int size, FILE *restrict stream);
int fputc(int c, FILE *stream);
int fputs(const char *restrict s, FILE *restrict stream);
int getc(FILE *stream);
int getchar(void);
int putc(int c, FILE *stream);
int putchar(int c);
int puts(const char *s);
int ungetc(int c, FILE *stream);

size_t fread(void *restrict ptr, size_t size, size_t nmemb, FILE *restrict stream);
size_t fwrite(const void *restrict ptr, size_t size, size_t nmemb, FILE *restrict stream);

int fgetpos(FILE *restrict stream, fpos_t *restrict pos);
int fseek(FILE *stream, long offset, int whence);
int fseeko(FILE *stream, off_t offset, int whence);
int fsetpos(FILE *stream, const fpos_t *pos);
long ftell(FILE *stream);
off_t ftello(FILE *stream);
void rewind(FILE *stream);

void clearerr(FILE *stream);
int feof(FILE *stream);
int ferror(FILE *stream);
void perror(const char *s);
int fileno(FILE *stream);

FILE *popen(const char *command, const char *type);
int pclose(FILE *stream);
ssize_t getline(char **restrict lineptr, size_t *restrict n, FILE *restrict stream);
ssize_t getdelim(char **restrict lineptr, size_t *restrict n, int delim, FILE *restrict stream);

#endif
