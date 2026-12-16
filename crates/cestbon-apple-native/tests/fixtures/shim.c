#include <pthread.h>
#include <stdint.h>
#include <unistd.h>

static pthread_t owner;
__attribute__((constructor)) static void remember_owner(void) { owner = pthread_self(); }
struct Report { uint32_t version, pid, string, http, exception; };
#ifndef OMIT_PROBE
int cestbon_apple_abi_probe(struct Report *report) {
    *report = (struct Report){1, (uint32_t)getpid(), (uint32_t)pthread_equal(owner, pthread_self()), 1, 1};
    return 0;
}
#endif
