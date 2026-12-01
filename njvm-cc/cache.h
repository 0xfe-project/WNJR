// cache.h: the per-unit cache of preprocessor output.
//
// The key is the unit (its content, or its name when the compiler carries its
// text), the -D/-U list, the search paths and the compiler itself. An entry also
// records every file the unit read, with a content hash, so an edited header
// invalidates it.

#ifndef CACHE_H
#define CACHE_H

#include "chibicc.h"

// argv[0], used on WASI to identify the compiler module itself.
void cache_set_program_path(const char *path);

char *cache_read_pp(const char *path, const char *cmdline_defines);
bool cache_write_pp(const char *path, Token *tok, const char *cmdline_defines);

// A unit the compiler carries instead of reading, named by its table entry.
char *cache_read_pp_named(const char *name, const char *cmdline_defines);
bool cache_write_pp_named(const char *name, Token *tok,
                          const char *cmdline_defines);

// WNJR_CACHE_VERIFY=1: check every hit against a fresh preprocessing.
void cache_verify(const char *name, Token *cached, char *path, char *text);

#endif
