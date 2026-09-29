#include <stdint.h>
#include <stdlib.h>

struct db_s {
    long tag;
};

static struct db_s *db_make(long tag) {
    struct db_s *d = (struct db_s *)malloc(sizeof(struct db_s));
    d->tag = tag;
    return d;
}

int out_open(const char *path, struct db_s **out) {
    (void)path;
    *out = db_make(42);
    return 0;
}

int out_make_pair(const char *a, const char *b, struct db_s **first, struct db_s **second) {
    (void)a;
    (void)b;
    *first = db_make(1);
    *second = db_make(2);
    return 0;
}

int out_tag(struct db_s *d) {
    return (int)d->tag;
}

void out_free(struct db_s *d) {
    free(d);
}

int out_read32(uint32_t *out) {
    *out = 7;
    return 0;
}

int out_last_error(char **msg) {
    static const char *m = "boom";
    *msg = (char *)m;
    return 0;
}