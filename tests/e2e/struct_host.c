#include <stddef.h>

typedef struct pnt_s { long long x; long long y; } pnt_s;
typedef struct box_s { struct pnt_s origin; long long w; long long h; } box_s;
typedef struct node_s { long long data; void *next; } node_s;
typedef struct stats_s { long long size; unsigned mode; long long mtime; } stats_s;

long long pnt_sum(pnt_s a, pnt_s b) { return a.x + a.y + b.x + b.y; }
long long box_area(box_s b) { return b.w * b.h; }
void pnt_mul(pnt_s *p, long long k) {
    /* the Aegis out-slot is a fresh binding; C is expected to fill it */
    p->x = k * 2;
    p->y = k * 3;
}
long long node_scale(node_s n, long long k) { return n.data * k; }
long long node_has_next(node_s n) { return n.next == (void *)0 ? 1 : 0; }
void *node_ring(void) { return (void *)0x10; }
long long file_info(const char *path, stats_s *st) {
    (void)path;
    st->size = 4096;
    st->mode = 0755;
    st->mtime = 1699999999;
    return 0;
}

/* I9: structs returned by value (aggregate ABI). */
pnt_s pnt_make(long long x, long long y) {
    pnt_s p;
    p.x = x;
    p.y = y;
    return p;
}
box_s box_make(pnt_s origin, long long w, long long h) {
    box_s b;
    b.origin = origin;
    b.w = w;
    b.h = h;
    return b;
}
stats_s stats_make(void) {
    stats_s st;
    st.size = 2048;
    st.mode = 0644;
    st.mtime = 1700000000;
    return st;
}