#include <stdio.h>
#include <string.h>

/* S5: Str values crossing into Aegis are `aegis_str*` snapshots. */
struct aegis_str;

typedef struct Order {
    unsigned char is_paid;
    long long __state;
} Order;

typedef struct ListStats {
    long long total;
} ListStats;

typedef struct AegisList {
    long long len;
    void *handle;
} AegisList;

typedef struct Holder {
    long long items_len;
    void *items_handle;
} Holder;

typedef struct ScoreKeeper {
    long long count;
} ScoreKeeper;

extern void aegis_Order_process_payment(Order *self);
extern char aegis_Order_can_ship(Order *self);
extern long long aegis_Order_kind(Order *self);
extern long long aegis_ListStats_sum(ListStats *self, long long xs_len, void *xs_handle);
extern long long aegis_ListStats_avg(ListStats *self, long long xs_len, void *xs_handle);
extern long long aegis_Holder_add(Holder *self, long long v);
extern char aegis_Holder_check(Holder *self, struct aegis_str *name);
extern void aegis_ScoreKeeper_watcher(ScoreKeeper *self);
extern void aegis_ScoreKeeper_bump(ScoreKeeper *self, long long delta);

typedef struct Mapbin {
    long long *scores;
} Mapbin;

extern long long aegis_Mapbin_probe(Mapbin *self);

extern void *aegis_list_alloc(long long n);
extern void aegis_list_set(void *l, long long i, long long v);
extern struct aegis_str *aegis_str_from_cstr(const char *c);

static int fail(const char *msg) {
    printf("FAIL: %s\n", msg);
    return 1;
}

int main(void) {
    Order o = {0, 0};

    /* state: initially Pending -> not shippable, kind 10 */
    if (aegis_Order_can_ship(&o))
        return fail("pending order must not be shippable");
    if (aegis_Order_kind(&o) != 10)
        return fail("pending order kind != 10");

    aegis_Order_process_payment(&o);
    if (o.__state != 1)
        return fail("Paid != 1");
    if (aegis_Order_kind(&o) != 20)
        return fail("paid order kind != 20");
    if (!aegis_Order_can_ship(&o))
        return fail("paid order should be shippable");
    printf("state machine ok (kind=20, can_ship)\n");

    /* lists: literal build, iteration, length, index, append */
    void *xs_handle = aegis_list_alloc(3);
    aegis_list_set(xs_handle, 0, 10);
    aegis_list_set(xs_handle, 1, 20);
    aegis_list_set(xs_handle, 2, 30);
    ListStats st;
    st.total = 0;
    if (aegis_ListStats_sum(&st, 3, xs_handle) != 60)
        return fail("sum != 60");
    if (aegis_ListStats_avg(&st, 3, xs_handle) != 20)
        return fail("avg != 20");
    printf("lists ok (sum=60, avg=20)\n");

    Holder h;
    h.items_len = 0;
    h.items_handle = aegis_list_alloc(0);
    if (aegis_Holder_add(&h, 7) != 1)
        return fail("append length != 1");
    if (aegis_Holder_check(&h, aegis_str_from_cstr("x")))
        return fail("check should be false (len 1 not > 3)");
    if (aegis_Holder_check(&h, aegis_str_from_cstr("y")))
        return fail("check with mismatched name should be false");
    if (aegis_Holder_add(&h, 1) != 2)
        return fail("second append length != 2");
    printf("append/string-equality ok\n");

    /* event payload: on Scored(delta: Int, mut src: ScoreKeeper) mutates src */
    ScoreKeeper k;
    k.count = 0;
    aegis_ScoreKeeper_watcher(&k);
    aegis_ScoreKeeper_bump(&k, 5);
    aegis_ScoreKeeper_bump(&k, 3);
    if (k.count != 8)
        return fail("event handler did not accumulate (count != 8)");
    printf("event payload ok (count=8)\n");

    /* maps: literal with String keys, length, contains, insert, index */
    Mapbin mb;
    mb.scores = NULL;
    if (aegis_Mapbin_probe(&mb) != 60)
        return fail("map probe != 60 (literal/insert/contains/index)");
    printf("maps ok (probe=60)\n");

    printf("ALL TESTS PASSED\n");
    return 0;
}