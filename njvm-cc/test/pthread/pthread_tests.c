
#include <pthread.h>

#define NTHREADS 8

static pthread_t ths[NTHREADS];
static int atomic_counter = 0;

/* test 1: lockless atomic increments via gcc builtin */
static void *atomic_worker(void *arg) {
    for (int i = 0; i < 500; i++)
        __sync_fetch_and_add(&atomic_counter, 1);
    return (void*)(long)42;
}

int test_atomic_counter(void) {
    for (int i = 0; i < NTHREADS; i++)
        if (pthread_create(&ths[i], 0, atomic_worker, 0) != 0) return -1;
    for (int i = 0; i < NTHREADS; i++) {
        void *ret;
        pthread_join(ths[i], &ret);
        if ((long)ret != 42) return -2;
    }
    return atomic_counter; /* expect 8*500 = 4000 */
}

/* test 2: pthread_create with argument; check join return value */
static void *double_arg(void *arg) {
    int v = (int)(long)arg;
    return (void*)(long)(v * 2);
}

int test_join_retval(void) {
    pthread_t t;
    void *ret;
    if (pthread_create(&t, 0, double_arg, (void*)(long)21) != 0) return -1;
    pthread_join(t, &ret);
    return (int)(long)ret; /* expect 42 */
}

/* test 3: sequential spawns (each thread done before next starts) */
static int seq_sum = 0;
static void *seq_worker(void *arg) {
    __sync_fetch_and_add(&seq_sum, (int)(long)arg);
    return 0;
}

int test_sequential(void) {
    for (int i = 1; i <= 10; i++) {
        pthread_t t;
        pthread_create(&t, 0, seq_worker, (void*)(long)i);
        pthread_join(t, 0);
    }
    return seq_sum; /* 1+2+...+10 = 55 */
}
