
#include <pthread.h>
#include <stdio.h>

static void *worker(void *arg) {
    // just return, do nothing
    return (void*)42;
}

int simple_thread(void) {
    pthread_t t;
    int r = pthread_create(&t, 0, worker, 0);
    if (r != 0) return -1;
    void *retval;
    int r2 = pthread_join(t, &retval);
    if (r2 != 0) return -2;
    return (int)(long)retval;
}
