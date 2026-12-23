// njvm-cc: C front-end for WNJR (modes: -E, --dump-ast, --emit-njvm)
// Based on chibicc by Rui Ueyama (MIT license, see LICENSE)

#include "chibicc.h"
#include "embed.h"
#include "njvm.h"
#include "cache.h"

StringArray include_paths;
StringArray deps;
StringArray unit_deps;
bool opt_fcommon = true;
bool opt_fpic;
char *base_file;

static char *opt_o;
static char *opt_target;
static bool opt_E;
static bool opt_dump_ast;
static bool opt_emit_njvm;
static bool explicit_ir;
bool native_link;
static bool opt_deps;
// Print, for every local variable of the unit, whether its address escapes. That
// answer is the only thing the escape analysis produces, so printing it is how
// the analysis is tested; codegen reads the same field.
static bool opt_dump_escapes;
bool opt_import_memory;
bool opt_shared_memory;

static void usage(int status) {
  fprintf(stderr,
          "njvm-cc <file>... [-o <path>] [--target=<spec>] [-I<dir>] [-D<m>] [-U<m>]\n"
          "  A file that has a main and no _start is a whole program: the libc\n"
          "  this compiler carries is linked into it, and the result is written\n"
          "  to <file>.mp unless -o says otherwise.\n"
          "  -E, --dump-ast, --deps and --dump-escapes take one file and report\n"
          "  what it became.\n");
  exit(status);
}

bool file_exists(char *path) {
  struct stat st;
  return !stat(path, &st);
}

// The headers this compiler reads without being told: its own, then the libc it
// targets. wcc has one target and one libc, so the layout is a constant, not a
// set of flags. The libc tree sits beside the compiler's directory, which is
// what a checkout of this repository already looks like.
// One directory the include search reads. It answers from disk when it is there
// and from the embedded table when it is not (see embed.h): `embed_prefix` is
// the name its files carry in that table, and nothing at all for a directory
// that belongs to the host.
static void add_include_path(char *path, char *embed_prefix) {
  strarray_push(&include_paths, path);
  if (embed_prefix)
    embed_add_root(path, embed_prefix);
}

static void add_default_include_paths(char *argv0) {
  char *dir = dirname(strdup(argv0));

  // wcc's own headers win: they are the ones that agree with this front end
  // (stddef.h, and the stubs chibicc's suite expects to shadow the libc's).
  add_include_path(format("%s/include", dir), "own");

  // The libc, in the order its own build reads it. include/musl-src holds the
  // headers musl's own sources see first: they wrap the public ones in
  // include/ and reach them by a relative path, so they must come first.
  //
  // These are pushed whether or not the tree is there: an installed compiler
  // carries every header it needs in its own binary, so a path that answers
  // nothing on disk is still the path whose name the table answers to.
  if (target.link_embedded_libc) {
    static const char *libc_dirs[] = {"include/musl-src", "include"};
    for (unsigned i = 0; i < sizeof(libc_dirs) / sizeof(*libc_dirs); i++)
      add_include_path(format("%s/../njvm-cc-libc/%s", dir, libc_dirs[i]),
                       (char *)libc_dirs[i]);
  } else if (target.sys_include_subdir) {
    add_include_path(format("%s/include/sys/%s", dir, target.sys_include_subdir),
                     format("own/sys/%s", target.sys_include_subdir));
    if (target.kind == TGT_LINUX_X86_64 || target.kind == TGT_LINUX_ARM64)
      add_include_path(format("%s/include/sys/linux", dir), "own/sys/linux");
  }

  // Standard include paths (match chibicc ordering)
  add_include_path(strdup("/usr/local/include"), NULL);
  add_include_path(strdup("/usr/include"), NULL);
}

static FILE *open_file(char *path) {
  if (!path || strcmp(path, "-") == 0)
    return stdout;

  FILE *out = fopen(path, "w");
  if (!out)
    error("cannot open output file: %s: %s", path, strerror(errno));
  return out;
}

// -E prints the tokens the unit became: one line per source line, a space
// wherever the source had one.
static void print_tokens(Token *tok) {
  FILE *out = open_file(opt_o);

  int line = 1;
  for (; tok->kind != TK_EOF; tok = tok->next) {
    if (line > 1 && tok->at_bol)
      fprintf(out, "\n");
    if (tok->has_space && !tok->at_bol)
      fprintf(out, " ");
    fprintf(out, "%.*s", tok->len, tok->loc);
    line++;
  }
  fprintf(out, "\n");
  if (out != stdout)
    fclose(out);
}

// The macros given on the command line and the ones it undefines, in the order
// they were written. Every translation unit starts from the same set, so both
// are replayed before each one.
static StringArray cmdline_defs;
static StringArray cmdline_undefs;

static void apply_define(char *str) {
  char *eq = strchr(str, '=');
  if (eq)
    define_macro(strndup(str, eq - str), eq + 1);
  else
    define_macro(str, "1");
}

static void define(char *str) {
  strarray_push(&cmdline_defs, str);
}

// What every unit begins with: the predefined macros, then the command line.
// config_only takes only the names that begin with an underscore: the libc is
// compiled with those from the command line, because that is what a libc is
// configured by (_REENTRANT, _GNU_SOURCE, _FILE_OFFSET_BITS). A program's own
// -DFOO must not reach libc source, where FOO is an ordinary identifier.
static void start_unit_filtered(bool config_only) {
  dep_begin_unit();
  init_macros();
  for (int i = 0; i < cmdline_defs.len; i++)
    if (!config_only || cmdline_defs.data[i][0] == '_')
      apply_define(cmdline_defs.data[i]);
  for (int i = 0; i < cmdline_undefs.len; i++)
    if (!config_only || cmdline_undefs.data[i][0] == '_')
      undef_macro(cmdline_undefs.data[i]);
}

static void start_unit(void) {
  start_unit_filtered(false);
}

// The command line as the cache keys on it: every -D and -U in order, in the
// form "D:name=val;U:name;". config_only keeps the names that begin with an
// underscore, which is the set the libc units are compiled with.
static char *serialize_cmdline_defines(bool config_only) {
  char *result = strdup("");
  for (int i = 0; i < cmdline_defs.len; i++)
    if (!config_only || cmdline_defs.data[i][0] == '_')
      result = format("%sD:%s;", result, cmdline_defs.data[i]);
  for (int i = 0; i < cmdline_undefs.len; i++)
    if (!config_only || cmdline_undefs.data[i][0] == '_')
      result = format("%sU:%s;", result, cmdline_undefs.data[i]);
  return result;
}

// Every .c on the command line is one translation unit of one program. A single
// unit is the common case; the wasi C library is a few hundred.
static StringArray inputs;

static void parse_args(int argc, char **argv) {
  for (int i = 1; i < argc; i++) {
    if (!strcmp(argv[i], "--help"))
      usage(0);

    if (!strcmp(argv[i], "-o")) {
      if (i + 1 >= argc)
        usage(1);
      opt_o = argv[++i];
      continue;
    }

    if (!strncmp(argv[i], "-o", 2)) {
      opt_o = argv[i] + 2;
      continue;
    }

    if (!strcmp(argv[i], "-E")) {
      opt_E = true;
      continue;
    }

    if (!strcmp(argv[i], "--dump-ast")) {
      opt_dump_ast = true;
      continue;
    }

    if (!strcmp(argv[i], "--emit-njvm")) {
      explicit_ir = true;
      opt_emit_njvm = true;
      continue;
    }

    // The third way to stop early: say which files this unit depended on.
    if (!strcmp(argv[i], "--deps")) {
      opt_deps = true;
      continue;
    }

    if (!strcmp(argv[i], "--dump-escapes")) {
      opt_dump_escapes = true;
      continue;
    }

    if (!strcmp(argv[i], "--import-memory")) {
      opt_import_memory = true;
      continue;
    }

    if (!strcmp(argv[i], "--shared-memory")) {
      opt_shared_memory = true;
      continue;
    }

    if (!strcmp(argv[i], "--target")) {
      if (i + 1 >= argc)
        usage(1);
      opt_target = argv[++i];
      continue;
    }

    if (!strncmp(argv[i], "--target=", 9)) {
      opt_target = argv[i] + 9;
      continue;
    }


    if (!strcmp(argv[i], "-I")) {
      if (i + 1 >= argc)
        usage(1);
      strarray_push(&include_paths, argv[++i]);
      continue;
    }

    if (!strncmp(argv[i], "-I", 2)) {
      strarray_push(&include_paths, argv[i] + 2);
      continue;
    }

    if (!strcmp(argv[i], "-D")) {
      if (i + 1 >= argc)
        usage(1);
      define(argv[++i]);
      continue;
    }

    if (!strncmp(argv[i], "-D", 2)) {
      define(argv[i] + 2);
      continue;
    }

    if (!strcmp(argv[i], "-U")) {
      if (i + 1 >= argc)
        usage(1);
      strarray_push(&cmdline_undefs, argv[++i]);
      continue;
    }

    if (!strncmp(argv[i], "-U", 2)) {
      strarray_push(&cmdline_undefs, argv[i] + 2);
      continue;
    }

    if (!strcmp(argv[i], "-cc1-input")) {
      if (i + 1 >= argc)
        usage(1);
      base_file = argv[++i];
      continue;
    }

    if (argv[i][0] == '-' && argv[i][1] != '\0')
      error("unknown argument: %s", argv[i]);

    strarray_push(&inputs, argv[i]);
  }

  if (inputs.len == 0)
    error("no input files");
  // Emitting the module is what a compiler does; -E and --dump-ast are the two
  // ways to ask it to stop early instead. So a bare "wcc a.c -o a.bin" needs no
  // mode word, and --emit-njvm is still accepted for a reader who wants to say
  // it out loud.
  if (!opt_E && !opt_dump_ast && !opt_deps && !opt_dump_escapes)
    opt_emit_njvm = true;
  if ((int)opt_E + (int)opt_dump_ast + (int)opt_deps + (int)opt_dump_escapes +
        (int)opt_emit_njvm != 1)
    error("exactly one of -E, --dump-ast, --deps, --dump-escapes or --emit-njvm"
          " is required");
  // The inspection modes show what one file became; there is nothing to show for
  // a program made of several.
  if ((opt_E || opt_dump_ast || opt_deps || opt_dump_escapes) && inputs.len > 1)
    error("-E, --dump-ast, --deps and --dump-escapes take one file; %d were"
          " given", inputs.len);
}

// The escape answer for every local variable of every function in the unit. A
// variable that says "value" is one whose address nothing took, so code
// generation may hold it in a register instead of a frame slot; "escapes" is
// everything else, including the objects the compiler puts in the frame itself.
//
// This is the analysis' only output, so this is what tests it: the names in the
// list, and which side of that line each one lands on.
static void dump_escapes(Obj *prog, FILE *out) {
  for (Obj *fn = prog; fn; fn = fn->next) {
    if (!fn->is_function || !fn->body)
      continue;
    fprintf(out, "function %s\n", fn->name);
    for (Obj *var = fn->locals; var; var = var->next)
      fprintf(out, "  %s %s\n", var->name[0] ? var->name : "<temporary>",
              var->in_frame ? "frame" : "register");
  }
}

// Links a unit's object list after `tail` and returns the tail of the result, so
// that the next unit follows this one. Order is the order the units were given
// on the command line; nothing depends on it except the addresses in the data
// area.
static Obj *append_program(Obj *tail, Obj *unit) {
  if (!unit)
    return tail;
  if (tail)
    tail->next = unit;
  while (unit->next)
    unit = unit->next;
  return unit;
}

// A function this program defines, if it has one under that name.
static Obj *find_function(Obj *prog, char *name) {
  for (Obj *obj = prog; obj; obj = obj->next)
    if (obj->is_function && !strcmp(obj->name, name))
      return obj;
  return NULL;
}

// Whether the units named on the command line are the libc's own sources. A
// build that names them has said what it wants, down to which crt it links and
// what its entry point is called; adding this compiler's copy as well would
// define every symbol twice.
static bool inputs_include_libc(void) {
  for (int i = 0; i < inputs.len; i++)
    if (strstr(inputs.data[i], "njvm-cc-libc/"))
      return true;
  return false;
}

int main(int argc, char **argv) {
  cache_set_program_path(argv[0]);
  parse_args(argc, argv);
  init_target(opt_target);
#if defined(__linux__)
  // Preserve the .mp and .njvm conventions used by existing IR consumers.
  native_link = opt_emit_njvm && !explicit_ir && opt_target && !strcmp(opt_target, "native") &&
                !(opt_o && strlen(opt_o) >= 3 && !strcmp(opt_o + strlen(opt_o) - 3, ".mp")) &&
                !(opt_o && strlen(opt_o) >= 5 && !strcmp(opt_o + strlen(opt_o) - 5, ".njvm"));
  if (native_link && !opt_o)
    opt_o = "a.out";
#endif
  init_macros();
  // The command line is replayed per unit by start_unit; what parse_args did is
  // only for the modes that never reach a unit.


  add_default_include_paths(argv[0]);

  // What the cache keys on. The libc units see only the configuration macros.
  char *defines_str = serialize_cmdline_defines(false);
  char *defines_config = serialize_cmdline_defines(true);
  bool verify_cache = getenv("WNJR_CACHE_VERIFY") != NULL;

  if (!base_file)
    base_file = inputs.data[0];

  // The two modes that show one file's preprocessing or syntax stop at the first
  // (and only) unit.
  if (opt_E || opt_dump_ast || opt_deps || opt_dump_escapes) {
    start_unit();
    base_file = inputs.data[0];
    record_dep(inputs.data[0]);
    Token *tok = tokenize_file(inputs.data[0]);
    if (!tok)
      error("%s: cannot open file: %s", inputs.data[0], strerror(errno));
    tok = preprocess(tok);
    if (opt_deps) {
      FILE *out = open_file(opt_o);
      for (int i = 0; i < deps.len; i++)
        fprintf(out, "%s\n", deps.data[i]);
      if (out != stdout)
        fclose(out);
      return 0;
    }
    if (opt_E) {
      if (opt_o && !freopen(opt_o, "w", stdout))
        error("cannot open output file: %s: %s", opt_o, strerror(errno));
      print_tokens(tok);
      return 0;
    }
    if (opt_dump_escapes) {
      FILE *out = open_file(opt_o);
      dump_escapes(parse(tok, 0), out);
      if (out != stdout)
        fclose(out);
      return 0;
    }
    FILE *out = open_file(opt_o);
    dump_ast(parse(tok, 0), out);
    if (out != stdout)
      fclose(out);
    return 0;
  }

  // Preprocess and parse every unit, splicing them into one program. The
  // preprocessing state is per unit (macros are), so it runs per unit.
  Obj *prog = NULL;
  Obj *tail = NULL;
  for (int i = 0; i < inputs.len; i++) {
    start_unit();
    base_file = inputs.data[i];
    record_dep(inputs.data[i]);
    Token *tok = tokenize_file(inputs.data[i]);
    if (!tok)
      error("%s: cannot open file: %s", inputs.data[i], strerror(errno));

    char *cached_pp = cache_read_pp(inputs.data[i], defines_str);
    if (cached_pp) {
      tok = tokenize_text(inputs.data[i], cached_pp);
      convert_pp_tokens(tok);
      join_adjacent_string_literals(tok);
      if (verify_cache)
        cache_verify(inputs.data[i], tok, inputs.data[i], NULL);
    } else {
      // The cache holds the stream before adjacent string literals are joined:
      // a joined token's text is not all in its loc, so writing it would lose the
      // pieces after the first.
      tok = preprocess_to_join(tok);
      cache_write_pp(inputs.data[i], tok, defines_str);
      join_adjacent_string_literals(tok);
    }

    Obj *unit = parse(tok, i);
    if (!prog)
      prog = unit;
    tail = append_program(tail, unit);
  }

  // A unit that defines main and no entry point is the ordinary case: one .c
  // file with a main, compiled by a compiler that carries the libc. The crt
  // links against __main_argc_argv — the name wasi-sdk builds get by passing
  // -Dmain=__main_argc_argv — so that is the name it is given here.
  //
  // Renaming the object and not the token: this unit is already parsed, so its
  // own calls to main are resolved to this object and do not need the name, and
  // the preprocessor state of the next unit stays what it was.
  bool link_libc = false;
  // The program's own main took no arguments, so the libc's __main_void.c — the
  // thing that fetches argv and calls __main_argc_argv — is not part of it.
  bool main_void = false;
  if (opt_emit_njvm && target.link_embedded_libc && !inputs_include_libc()) {
    Obj *main_fn = find_function(prog, "main");
    if (main_fn && !find_function(prog, "_start")) {
      // Two names, because there are two shapes: the crt calls __main_void(),
      // and __main_void.c calls __main_argc_argv(argc, argv). A main that takes
      // arguments is the second, and a main that takes none stands in for the
      // first.
      main_void = main_fn->ty->params == NULL;
      main_fn->name = strdup(main_void ? "__main_void" : "__main_argc_argv");

      // It keeps its name outside the module. A host that was calling "main"
      // before the libc was linked in is calling the same function afterwards.
      if (!main_fn->export_name)
        main_fn->export_name = strdup("main");

      link_libc = true;
    }
  }

  // The libc is C source, like the units named, and is parsed the same way: this
  // front end is its own linker. It goes after them, so that a program's own
  // symbols are the ones that are already in the table when it arrives.
  if (link_libc) {
    for (int i = 0; i < libc_units_len; i++) {
      if (main_void && !strcmp(libc_units[i].name, "src/__main_void.c"))
        continue;
      start_unit_filtered(true);
      base_file = (char *)libc_units[i].name;
      Token *tok;
      char *cached_pp = cache_read_pp_named(libc_units[i].name, defines_config);
      if (cached_pp) {
        tok = tokenize_text(base_file, cached_pp);
        convert_pp_tokens(tok);
        join_adjacent_string_literals(tok);
        if (verify_cache)
          cache_verify(libc_units[i].name, tok, base_file,
                       (char *)libc_units[i].text);
      } else {
        tok = preprocess_to_join(tokenize_text(base_file, (char *)libc_units[i].text));
        cache_write_pp_named(libc_units[i].name, tok, defines_config);
        join_adjacent_string_literals(tok);
      }
      tail = append_program(tail, parse(tok, inputs.len + i));
    }
  }

  // No -o: the module is named after the first unit, so "wcc main.c" is a
  // complete command. A ".c" becomes ".mp"; any other name gets ".mp" appended.
  if (opt_emit_njvm && !opt_o) {
    char *name = inputs.data[0];
    int len = strlen(name);
    if (len > 2 && !strcmp(name + len - 2, ".c"))
      len -= 2;
    opt_o = format("%.*s.mp", len, name);
  }

  if (opt_emit_njvm) {
    Mp mp;
    mp_init(&mp);
    njvm_emit_module(prog, &mp);
#if defined(__linux__)
    if (native_link) {
      // Hand the IR to the sibling driver without a shell.
      char path[4096];
      ssize_t n = readlink("/proc/self/exe", path, sizeof(path)-1);
      if (n < 0 || n == sizeof(path)-1)
        error("cannot locate wcc executable");
      path[n] = 0;
      char *driver = format("%s/wcc-aot", dirname(path));
      FILE *ir = tmpfile();
      if (!ir)
        error("cannot create temporary IR: %s", strerror(errno));
      mp_write_file(&mp, ir);
      if (fseek(ir, 0, SEEK_SET) || dup2(fileno(ir), STDIN_FILENO) < 0)
        error("cannot pass IR to wcc-aot: %s", strerror(errno));
      execl(driver, driver, opt_o, (char *)NULL);
      error("cannot execute %s: %s (run make -C njvm-cc native)", driver, strerror(errno));
    }
#endif
    FILE *out = stdout;
    if (opt_o) {
      out = fopen(opt_o, "wb");
      if (!out)
        error("cannot open output file: %s: %s", opt_o, strerror(errno));
    }
    mp_write_file(&mp, out);
    if (out != stdout)
      fclose(out);
    mp_free(&mp);
    return 0;
  }

  return 0;
}
