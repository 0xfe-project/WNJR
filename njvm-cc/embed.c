#include "chibicc.h"
#include "embed.h"

// The directories the include search reads, and the prefix each one's files
// carry in the table. Registered by add_default_include_paths in main.c, which
// is the only place that knows which directory is which.
static struct {
  char *path;
  char *prefix;
} roots[8];
static int roots_len;

void embed_add_root(const char *path, const char *prefix) {
  if (roots_len == (int)(sizeof(roots) / sizeof(*roots)))
    error("too many embedded roots");
  roots[roots_len].path = strdup(path);
  roots[roots_len].prefix = strdup(prefix);
  roots_len++;
}

// The same file, however the way to it was spelled: "." dropped, ".." resolved
// against what came before it.
static char *normalize(const char *path) {
  char *copy = strdup(path);
  char **parts = calloc(strlen(path) + 1, sizeof(char *));
  int n = 0;

  for (char *p = copy; *p;) {
    if (*p == '/') {
      p++;
      continue;
    }
    char *start = p;
    while (*p && *p != '/')
      p++;
    if (*p == '/') {
      *p = 0;
      p++;
    }
    if (!strcmp(start, "."))
      continue;
    if (!strcmp(start, "..")) {
      if (n > 0)
        n--;
      continue;
    }
    parts[n++] = start;
  }

  int len = 1;
  for (int i = 0; i < n; i++)
    len += strlen(parts[i]) + 1;

  char *out = calloc(1, len);
  for (int i = 0; i < n; i++) {
    if (i)
      strcat(out, "/");
    strcat(out, parts[i]);
  }
  return out;
}

static const char *find(const char *key) {
  for (int i = 0; i < libc_files_len; i++)
    if (!strcmp(libc_files[i].name, key))
      return libc_files[i].text;
  return NULL;
}

const char *embed_lookup(const char *path) {
  bool rooted = false;

  for (int i = 0; i < roots_len; i++) {
    size_t len = strlen(roots[i].path);
    if (strncmp(path, roots[i].path, len) || path[len] != '/')
      continue;
    rooted = true;
    char *key = roots[i].prefix[0]
                    ? format("%s/%s", roots[i].prefix, path + len + 1)
                    : strdup(path + len + 1);
    const char *text = find(normalize(key));
    if (text)
      return text;
  }

  // A path that came out of a registered root has been answered: the root that
  // was searched says which file the name would be, and it is not there. Falling
  // back here would answer a name out of a directory that was searched later,
  // which is how "include/features.h" would stand in for the libc build's
  // "include/musl-src/features.h".
  if (rooted || path[0] == '/')
    return NULL;

  // Not from a root at all: the source of an embedded unit, or a header reached
  // from one by a relative path. Those are table names already.
  return find(normalize(path));
}
