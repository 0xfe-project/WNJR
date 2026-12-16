# aot_rt

Build with `make -C aot_rt`. Run `make -C aot_rt check` on Linux to audit
archive symbols and link a C stand-in for a generated object. The runtime
build uses C11 and ar independently of Cargo.

Link the generated object **before** the archive:

    cc program.o aot_rt/target/libaot_rt.a -o program

The system CRT supplies _start. Export aot_main (see aot_rt.h) to use the
archive's main, which forwards argc, argv and the return status. Objects
that define main directly can use the trap without pulling in the stub.

Wasm code generation must check every access before touching memory and
call aot_trap on failure. The trap calls libc _Exit(125) without flushing
stdio or running exit handlers. No fault handler or guard page is installed.
