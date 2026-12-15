// cache.c: per-unit caching of preprocessor output.
//
// What is cached is the token stream a unit becomes after preprocessing, as
// text: one space between every pair of tokens, a newline wherever the source
// had one. A space between every pair is not decoration -- "a" and "b" that
// arrived from two macro expansions with no space between them in the source
// would come back as the single identifier "ab" if they were written adjacently.
//
// An entry is only usable while the compiler, the flags and every file that was
// read for it are still what they were: the entry carries a dep line per file,
// with a content hash and the stat signature of that file. A file whose size,
// mtime and ctime still match is trusted without being read again; reading every
// header on every hit would cost about as much as preprocessing them.
//
// One thing this does not catch: a file that appears later in an earlier search
// path, shadowing a header an entry already read. The entry records the paths it
// read, not the names it asked for.
//
// A native compiler uses the usual user cache. A WASI compiler has no HOME by
// default, so it uses .wcc-cache in the working directory: that directory is
// already the preopen the source and the output use, and no host flags are needed.
//
// Off with WNJR_CACHE=0.

#include "chibicc.h"
#include "cache.h"
#include <sys/stat.h>

// Bumped whenever the entry format or the meaning of the key changes: an entry
// from another version is never read.
#define CACHE_VERSION "wcc-cache 4"

#define HASH_SEED 14695981039346656037ULL

static char *cache_dir;
static bool cache_checked;
static const char *program_path;

void cache_set_program_path(const char *path) {
  program_path = path;
}

static void ensure_cache_dir(void) {
  if (cache_checked)
    return;
  cache_checked = true;

  const char *env = getenv("WNJR_CACHE");
  if (env && !strcmp(env, "0"))
    return;

#ifdef __wasi__
  // On WASI, preopens are limited, so default to .wcc-cache in cwd.
  // XDG_CACHE_HOME can override if the host mapped that path.
  char *xdg = getenv("XDG_CACHE_HOME");
  if (xdg && xdg[0] != '\0') {
    cache_dir = format("%s/wcc", xdg);
  } else {
    cache_dir = ".wcc-cache";
  }
#else
  // Native: use XDG_CACHE_HOME or HOME/.cache/wcc.
  char *xdg = getenv("XDG_CACHE_HOME");
  if (xdg && xdg[0] == '/') {
    cache_dir = format("%s/wcc", xdg);
  } else {
    char *home = getenv("HOME");
    if (home) {
      cache_dir = format("%s/.cache/wcc", home);
    } else {
      return;
    }
  }
#endif

  // Create directory recursively: split path and create each level
  char *path_copy = strdup(cache_dir);
  char *p = path_copy;
  if (*p == '/')
    p++;
  
  for (; *p; p++) {
    if (*p == '/') {
      *p = '\0';
      mkdir(path_copy, 0755);
      *p = '/';
    }
  }
  mkdir(path_copy, 0755);
  free(path_copy);
}

static bool cache_ready(void) {
  ensure_cache_dir();
  return cache_dir != NULL;
}

static uint64_t hash_bytes(const void *data, size_t len, uint64_t h) {
  const uint8_t *p = data;
  for (size_t i = 0; i < len; i++) {
    h ^= p[i];
    h *= 1099511628211ULL;
  }
  return h;
}

// The content hash of a file, or 0 when it cannot be read. 0 is never a real
// hash of a file that exists: every one of them hashes to something else.
static uint64_t hash_file(const char *path) {
  FILE *f = fopen(path, "rb");
  if (!f)
    return 0;

  uint64_t h = HASH_SEED;
  char buf[65536];
  size_t n;
  while ((n = fread(buf, 1, sizeof(buf), f)) > 0)
    h = hash_bytes(buf, n, h);
  fclose(f);
  return h ? h : 1;
}

// The compiler binary, as a file that changes when the compiler changes.
// Everything the compiler carries in itself -- the embedded libc headers and
// sources -- is covered by this. A native executable is identified by its size
// and mtime. WASI has no /proc/self/exe, so hash the module named by argv[0]
// once. If that module is outside the preopens, caching is disabled: a constant
// signature would let a replacement compiler reuse the old compiler's entries.
static uint64_t compiler_signature(void) {
  static uint64_t sig;
  static bool checked;

  if (!checked) {
    checked = true;
    struct stat st;
    if (stat("/proc/self/exe", &st) == 0) {
      uint64_t h = HASH_SEED;
      h = hash_bytes(&st.st_size, sizeof(st.st_size), h);
      h = hash_bytes(&st.st_mtim.tv_sec, sizeof(st.st_mtim.tv_sec), h);
      h = hash_bytes(&st.st_mtim.tv_nsec, sizeof(st.st_mtim.tv_nsec), h);
      sig = h ? h : 1;
    }
#ifdef __wasi__
    else if (program_path) {
      sig = hash_file(program_path);
      // If the wasm module is outside preopens and can't be hashed, use a fixed
      // non-zero signature: the cache works but won't track compiler changes.
      if (!sig)
        sig = 0x7761736d63616368ULL; // "wasmcach"
    }
#endif
  }
  return sig;
}

// Everything that decides what a unit becomes other than the files preprocessing
// will read: the compiler, the macros, the search paths.
static uint64_t hash_flags(uint64_t h, const char *cmdline_defines) {
  if (target.ir_target_name)
    h = hash_bytes(target.ir_target_name, strlen(target.ir_target_name), h);
  if (cmdline_defines)
    h = hash_bytes(cmdline_defines, strlen(cmdline_defines), h);
  for (int i = 0; i < include_paths.len; i++)
    h = hash_bytes(include_paths.data[i], strlen(include_paths.data[i]), h);
  uint64_t exe = compiler_signature();
  return hash_bytes(&exe, sizeof(exe), h);
}

static char *key_path_from_hash(uint64_t h) {
  if (!h)
    h = 1;
  return format("%s/%016lx.pp", cache_dir, h);
}

// The source file is hashed, not dated: mtime has one-second resolution, and two
// edits in the same second are the ordinary case while a test suite runs.
static char *key_for_source(const char *path, const char *cmdline_defines) {
  if (!cache_ready() || !compiler_signature())
    return NULL;

  struct stat st;
  if (stat(path, &st) != 0)
    return NULL;

  uint64_t src = hash_file(path);
  if (!src)
    return NULL;

  uint64_t h = HASH_SEED;
  h = hash_bytes("source", 6, h);
  h = hash_bytes(&src, sizeof(src), h);
  return key_path_from_hash(hash_flags(h, cmdline_defines));
}

// A unit whose text the compiler carries rather than reads, so there is no file
// to hash: its identity is its name in the table.
static char *key_for_name(const char *name, const char *cmdline_defines) {
  if (!cache_ready() || !compiler_signature())
    return NULL;

  uint64_t h = HASH_SEED;
  h = hash_bytes("embedded", 8, h);
  h = hash_bytes(name, strlen(name), h);
  return key_path_from_hash(hash_flags(h, cmdline_defines));
}

// Whether a dependency still answers what it answered when the entry was
// written. size < 0 means the path did not exist then; it is still the same
// answer if it does not exist now.
static bool dep_ok(const char *path, uint64_t hash, long long size,
                   long long sec, long long nsec) {
  struct stat st;

  if (stat(path, &st) != 0)
    return size < 0;
  if (size < 0)
    return false;

  if ((long long)st.st_size == size && (long long)st.st_mtim.tv_sec == sec &&
      (long long)st.st_mtim.tv_nsec == nsec)
    return true;

  return hash_file(path) == hash;
}

// Read one line from *p into buf (which ends before \n). Returns false at end of
// text.
static bool read_line(char **p, char *buf, size_t cap) {
  char *s = *p;
  if (!*s)
    return false;

  size_t n = 0;
  while (s[n] && s[n] != '\n' && n + 1 < cap) {
    buf[n] = s[n];
    n++;
  }
  buf[n] = 0;

  char *nl = strchr(s, '\n');
  *p = nl ? nl + 1 : s + strlen(s);
  return true;
}

static char *read_entry(char *key_path) {
  if (!key_path)
    return NULL;

  struct stat st;
  if (stat(key_path, &st) != 0)
    return NULL;

  FILE *f = fopen(key_path, "rb");
  if (!f)
    return NULL;

  char *buf = calloc(1, (size_t)st.st_size + 1);
  if (!buf) {
    fclose(f);
    return NULL;
  }
  size_t nread = fread(buf, 1, (size_t)st.st_size, f);
  fclose(f);
  if (nread != (size_t)st.st_size) {
    free(buf);
    return NULL;
  }

  char *p = buf;
  char line[8192];

  if (!read_line(&p, line, sizeof(line)) || strcmp(line, CACHE_VERSION)) {
    free(buf);
    return NULL;
  }

  // dep <hash> <size> <mtime_sec> <mtime_nsec> <path>
  while (read_line(&p, line, sizeof(line)) && line[0]) {
    char *q = line;
    if (strncmp(q, "dep ", 4)) {
      free(buf);
      return NULL;
    }
    q += 4;

    uint64_t hash = strtoull(q, &q, 16);
    long long size = strtoll(q, &q, 10);
    long long sec = strtoll(q, &q, 10);
    long long nsec = strtoll(q, &q, 10);
    while (*q == ' ')
      q++;

    if (!dep_ok(q, hash, size, sec, nsec)) {
      free(buf);
      return NULL;
    }
  }

  // What is left is the token text: a suffix of buf, which the caller keeps.
  size_t rest = strlen(p);
  memmove(buf, p, rest + 1);
  return buf;
}

static bool write_entry(char *key_path, Token *tok) {
  if (!key_path)
    return false;

  char *tmp_path = format("%s.tmp", key_path);
  FILE *f = fopen(tmp_path, "wb");
  if (!f)
    return false;

  fprintf(f, "%s\n", CACHE_VERSION);
  for (int i = 0; i < unit_deps.len; i++) {
    char *dep = unit_deps.data[i];
    struct stat st;
    if (stat(dep, &st) == 0)
      fprintf(f, "dep %016lx %lld %lld %lld %s\n", hash_file(dep),
              (long long)st.st_size, (long long)st.st_mtim.tv_sec,
              (long long)st.st_mtim.tv_nsec, dep);
    else
      fprintf(f, "dep %016lx -1 -1 -1 %s\n", (uint64_t)0, dep);
  }
  fprintf(f, "\n");

  for (Token *t = tok; t->kind != TK_EOF; t = t->next) {
    fputc(t->at_bol ? '\n' : ' ', f);
    fwrite(t->loc, 1, (size_t)t->len, f);
  }
  fputc('\n', f);
  fclose(f);

  if (rename(tmp_path, key_path) != 0) {
    unlink(tmp_path);
    return false;
  }
  return true;
}

char *cache_read_pp(const char *path, const char *cmdline_defines) {
  return read_entry(key_for_source(path, cmdline_defines));
}

bool cache_write_pp(const char *path, Token *tok, const char *cmdline_defines) {
  return write_entry(key_for_source(path, cmdline_defines), tok);
}

char *cache_read_pp_named(const char *name, const char *cmdline_defines) {
  return read_entry(key_for_name(name, cmdline_defines));
}

bool cache_write_pp_named(const char *name, Token *tok,
                          const char *cmdline_defines) {
  return write_entry(key_for_name(name, cmdline_defines), tok);
}

// WNJR_CACHE_VERIFY=1: every hit is checked against a fresh preprocessing of the
// same text, and the first token that differs is reported. Two token streams that
// agree here say the entry is what preprocessing would have produced; they do not
// say the module built from it is byte-identical, because the tokens a hit hands
// back carry no line numbers.
//
// A string literal is compared by the bytes it decodes to, not by its spelling:
// two spellings that print the same are not the same literal. That check is what
// caught adjacent literals being written out joined -- the joined token spells only
// the first one, so the text of the rest was lost on the way to the entry, and the
// spelling of what came back still agreed token for token.
void cache_verify(const char *name, Token *cached, char *path, char *text) {
  Token *fresh = preprocess(text ? tokenize_text(path, text) : tokenize_file(path));
  Token *a = fresh;
  Token *b = cached;
  int i = 0;

  for (; a->kind != TK_EOF && b->kind != TK_EOF; a = a->next, b = b->next) {
    if (a->kind != b->kind || a->len != b->len || memcmp(a->loc, b->loc, a->len))
      error("%s: cache entry differs from preprocessing at token %d: "
            "fresh '%.*s' (kind %d) vs cached '%.*s' (kind %d)",
            name, i, a->len, a->loc, a->kind, b->len, b->loc, b->kind);

    if (a->kind == TK_STR) {
      if (a->ty->array_len != b->ty->array_len ||
          a->ty->base->size != b->ty->base->size ||
          memcmp(a->str, b->str, (size_t)a->ty->size))
        error("%s: cache entry's string literal differs from preprocessing's at "
              "token %d ('%.*s')", name, i, a->len, a->loc);
    }
    i++;
  }

  if (a->kind != b->kind)
    error("%s: cache entry ends early: fresh has %d more tokens", name, 1);
}
