#include "../loader_api.h"
#include "../shim/api.h"
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

typedef int (*Initialize)(int, const char *, const char *, const char *, const char *,
                          char *, size_t);
typedef void *(*Open)(const char *, int);
typedef void *(*Symbol)(void *, const char *);
typedef int (*Probe)(struct AppleAbiReport *);
int main(int argc, char **argv) {
    if (argc != 6) return 2;
    void *host = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!host) { fprintf(stderr, "%s\n", dlerror()); return 3; }
    Initialize initialize = (Initialize)dlsym(host, "cestbon_hybris_initialize");
    if (!initialize) return 4;
    char error[1024] = {0};
    /* The owned fixture needs no Android data directories; empty roots keep the
     * hooked getenv answering only what this runtime was given. */
    int status = initialize(23, argv[2], argv[3], "/nonexistent-data",
                            "/nonexistent-system", error, sizeof(error));
    if (strcmp(argv[5], "failure") == 0) {
        if (status == 0 || !error[0]) return 5;
        printf("failure_returned=%s\nhost_alive=1\n", error);
        return 0;
    }
    if (status) { fprintf(stderr, "%s\n", error); return 6; }
    Open open_android = (Open)dlsym(host, "hybris_dlopen");
    Symbol symbol = (Symbol)dlsym(host, "hybris_dlsym");
    if (!open_android || !symbol) return 7;
    void *fixture = open_android(argv[4], RTLD_NOW);
    if (!fixture) return 8;
    Probe probe = (Probe)symbol(fixture, "cestbon_apple_abi_probe");
    struct AppleAbiReport report = {0};
    if (!probe || probe(&report) || report.process_id != (unsigned)getpid()) return 9;
    if (initialize(23, argv[2], argv[3], "/nonexistent-data", "/nonexistent-system",
                   error, sizeof(error)) == 0) return 10;
    puts("same_pid=1 explicit_configuration=1 reinitialization_refused=1");
    return 0;
}
