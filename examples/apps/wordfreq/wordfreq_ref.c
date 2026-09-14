// Reference implementation of the aegis wordfreq CLI, in C. Mirrors the
// aegis algorithm: open-addressing hash map (word -> count), first-seen
// word order, then a selection sort (count desc, ties alphabetical).
// Built with the same static-CRT recipe the aegis --emit-exe link uses.
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define CAP 4096
#define FNV 1469598103934665603ULL
#define PRIME 1099511628211ULL

typedef struct {
    char *keys[CAP];
    int64_t vals[CAP];
    unsigned char used[CAP];
} map_t;

static int64_t hash_str(const char *s) {
    uint64_t h = FNV;
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        h ^= *p;
        h *= PRIME;
    }
    return (int64_t)(h & (CAP - 1));
}

static int64_t map_get(map_t *m, const char *k) {
    int64_t i = hash_str(k);
    while (m->used[i]) {
        if (strcmp(m->keys[i], k) == 0) return m->vals[i];
        i = (i + 1) & (CAP - 1);
    }
    return -1;
}

static void map_put(map_t *m, const char *k, int64_t v) {
    int64_t i = hash_str(k);
    while (m->used[i]) {
        if (strcmp(m->keys[i], k) == 0) { m->vals[i] = v; return; }
        i = (i + 1) & (CAP - 1);
    }
    m->used[i] = 1;
    m->keys[i] = _strdup(k);
    m->vals[i] = v;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        printf("usage: wordfreq <word> [word ...]\n");
        return 0;
    }
    map_t m = {{0}};
    char *words[CAP];
    int n = 0;
    for (int i = 1; i < argc; i++) {
        const char *w = argv[i];
        int64_t c = map_get(&m, w);
        if (c < 0) {
            map_put(&m, w, 1);
            words[n++] = _strdup(w);
        } else {
            map_put(&m, w, c + 1);
        }
    }
    for (int pass = 0; pass < n - 1; pass++) {
        int best = pass;
        for (int j = pass + 1; j < n; j++) {
            int64_t cj = map_get(&m, words[j]);
            int64_t cb = map_get(&m, words[best]);
            if (cj > cb || (cj == cb && strcmp(words[j], words[best]) < 0)) {
                best = j;
            }
        }
        char *tw = words[pass];
        words[pass] = words[best];
        words[best] = tw;
    }
    for (int i = 0; i < n; i++) {
        printf("%s: %lld\n", words[i], (long long)map_get(&m, words[i]));
    }
    printf("----\n");
    printf("tokens=%d unique=%d\n", argc - 1, n);
    return 0;
}