#include <stdlib.h>

typedef struct {
    long value;
} Counter;

Counter *h_counter_new(long long v) {
    Counter *c = (Counter *)malloc(sizeof(Counter));
    c->value = (long)v;
    return c;
}

long long h_counter_get(Counter *c) {
    return (long long)c->value;
}

void h_counter_free(Counter *c) {
    free(c);
}
