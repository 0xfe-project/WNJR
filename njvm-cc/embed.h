// Files this compiler carries inside itself: the libc headers a unit may
// include, and the libc sources a complete program is linked from.
//
// The point is a compiler that works with no libc tree beside it: one file, one
// command, and nothing to install. The two generated tables (libc_files.c,
// libc_src.c) hold the text; this is how the include search and the linker find
// it.
//
// A table name is a path relative to the tree the file came from, so that the
// same name answers the same file however the search spelled the way to it:
//
//   own/stddef.h            njvm-cc/include/stddef.h, this front end's own
//   include/stdio.h         njvm-cc-libc/include/stdio.h
//   include/musl-src/errno.h  the wrapper the libc build sees first
//   src/printf.c            a libc unit
//
// A header reached through a wrapper reaches the real one by a relative path
// ("../../include/errno.h"), so a name is normalised before it is looked up:
// "." and ".." are resolved, not compared.

#ifndef WNJR_EMBED_H
#define WNJR_EMBED_H

typedef struct {
  const char *name; // table name, as described above
  const char *text; // the file, byte for byte
} EmbedFile;

// The text of the file the search found at `path`, or NULL. `path` is a path
// the include search built (absolute or relative to the working directory) or a
// table name already; a registered root is stripped and the rest normalised
// before the lookup.
const char *embed_lookup(const char *path);

// A directory the include search reads, and the prefix its files carry in the
// table. Registering it is what lets a name be stripped off a path: the search
// builds "/some/where/njvm-cc-libc/include/stdio.h" and the table calls that
// "include/stdio.h", with "include" being the prefix the search path registered.
void embed_add_root(const char *path, const char *prefix);

extern const EmbedFile libc_files[];
extern const int libc_files_len;

// The units one program is made of, in link order: crt1-command.c and
// __main_void.c first, then the rest of the libc.
extern const EmbedFile libc_units[];
extern const int libc_units_len;

#endif
