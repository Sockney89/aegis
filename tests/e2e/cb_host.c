#include <inttypes.h>
#include <stdio.h>

typedef int64_t (*cb2_int)(int64_t, int64_t);

int64_t cb_apply(cb2_int f, int64_t a, int64_t b) {
    return f(a, b);
}

typedef int64_t (*cb1_int)(int64_t);

int64_t cb_sum3(cb1_int f) {
    return f(1) + f(2) + f(3);
}

static cb1_int g_store = 0;

void cb_store(cb1_int f) {
    g_store = f;
}

int64_t cb_fire(int64_t x) {
    if (!g_store)
        return -1;
    return g_store(x);
}

typedef double (*cb2_f64)(double, double);

double cb_f64(cb2_f64 f, double a, double b) {
    return f(a, b);
}

typedef int64_t (*cb_str_fn)(const char *);

int64_t cb_str_cb(cb_str_fn f, const char *s) {
    return f(s);
}

/* S5: a closure may return a Str; the thunk hands C the borrowed
   NUL-terminated buffer of the returned aegis_str. */
typedef const char *(*cb1_str_fn)(const char *);

const char *cb_str_identity(cb1_str_fn f, const char *s) {
    const char *r = f(s);
    return r != NULL ? r : "";
}