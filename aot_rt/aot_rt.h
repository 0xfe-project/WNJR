#ifndef WNJR_AOT_RT_H
#define WNJR_AOT_RT_H

/* The generated object supplies this entry when using the main stub. */
int aot_main(int argc, char **argv);

/* Explicit check failure. Terminates the process without running cleanup. */
_Noreturn void aot_trap(void);

#endif
