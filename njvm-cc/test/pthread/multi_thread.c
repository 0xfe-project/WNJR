
#include <pthread.h>
#include <stdatomic.h>

#define NTHREADS 4
static pthread_t ths[NTHREADS];
static _Atomic int counter = 0;
static pthread_mutex_t mtx;
static __thread int tls_val;

static void *incr_worker(void *arg) {
    int id = (int)(long)arg;
    tls_val = id * 100;
    for (int i = 0; i < 1000; i++) {
        pthread_mutex_lock(&mtx);
        int cur = atomic_load(&counter);
        atomic_store(&counter, cur + 1);
        pthread_mutex_unlock(&mtx);
    }
    if (tls_val != id * 100) return (void*)(long)-1;
    return (void*)(long)tls_val;
}

int multi_thread_mutex(void) {
    pthread_mutex_init(&mtx, 0);
    for (int i = 0; i < NTHREADS; i++) {
        if (pthread_create(&ths[i], 0, incr_worker, (void*)(long)(i+1)) != 0)
            return -1;
    }
    int bad = 0;
    for (int i = 0; i < NTHREADS; i++) {
        void *ret;
        pthread_join(ths[i], &ret);
        if ((long)ret != (long)(i+1) * 100) bad = 1;
    }
    if (bad) return -2;
    return atomic_load(&counter); // expect NTHREADS * 1000 = 4000
}
