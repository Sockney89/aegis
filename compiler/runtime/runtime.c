#ifdef _WIN32
#define _CRT_SECURE_NO_WARNINGS
/* M5: winsock2.h must precede windows.h, and windows.h must not pull in the
 * legacy winsock.h or the two headers redefine sockaddr/fd_set. */
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
/* The TCP helpers below need Ws2_32; carry the directive into every object
 * derived from this file so host links (tests, emit_lib) do not have to
 * name the library themselves. */
#pragma comment(lib, "ws2_32.lib")
#endif

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <math.h>
#include <errno.h>
#include <time.h>
#ifdef _WIN32
#include <direct.h>
#include <io.h>
#include <sys/stat.h>
#include <process.h>
#else
#include <unistd.h>
#include <sys/stat.h>
#include <dirent.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <poll.h>
#include <fcntl.h>
#endif

/* L5: Timer support - platform-specific includes */
#ifdef _WIN32
#include <windows.h>
#else
#include <time.h>
#include <dirent.h>
#endif

/* ------------------------------------------------------------------ */
/* Contract assertions                                                 */
/* ------------------------------------------------------------------ */

void aegis_assert_fail(const char *msg) {
    fprintf(stderr, "AEGIS ASSERT FAILED: %s\n", msg);
    fflush(stderr);
    abort();
}

/* ------------------------------------------------------------------ */
/* List[T] runtime                                                     */
/*                                                                     */
/* A list value in Aegis is `{ i64 len, i64* data }`, each element     */
/* occupying one 64-bit slot. Runtime-side structs mirror that layout: */
/*                                                                     */
/*   typedef struct { size_t len; size_t cap; int64_t* data; }         */
/*                                                                     */
/* `aegis_list_from` materialises the runtime bookkeeping around an    */
/* already-built value struct it is handed a pointer to.               */
/* ------------------------------------------------------------------ */

typedef struct {
    size_t len;
    size_t cap;
    int64_t *data;
    int64_t rc;
} aegis_list;

static void list_grow(aegis_list *l, size_t need) {
    if (need <= l->cap)
        return;
    size_t cap = l->cap ? l->cap : 8;
    while (cap < need)
        cap *= 2;
    l->data = (int64_t *)realloc(l->data, cap * sizeof(int64_t));
    if (l->data == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    l->cap = cap;
}

/* Allocate the backing array for a new list literal. The caller owns one
 * reference (rc = 1). */
int64_t *aegis_list_alloc(int64_t n) {
    aegis_list *l = (aegis_list *)malloc(sizeof(aegis_list));
    if (l == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    l->len = (size_t)n;
    l->cap = (size_t)n;
    l->data = (int64_t *)calloc((size_t)n, sizeof(int64_t));
    if (n > 0 && l->data == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    l->rc = 1;
    return (int64_t *)l;
}

/* A heap box for composite values (enum payload structs) that live in
 * container slots. Boxes are intentionally never freed (the value leaks),
 * matching the string-argument leak policy. */
void *aegis_box_alloc(int64_t n) {
    void *p = malloc((size_t)n);
    if (p == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    return p;
}

void aegis_list_free(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL)
        return;
    free(l->data);
    free(l);
}

/* ARC: retain a reference to a shared list handle. */
void aegis_list_retain(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL)
        return;
    l->rc++;
}

/* ARC: drop one reference; free when it reaches zero. */
void aegis_list_release(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL)
        return;
    if (--l->rc <= 0) {
        aegis_list_free(list);
    }
}

/* ARC: current reference count (for tests / diagnostics). */
int64_t aegis_list_rc(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    return l == NULL ? 0 : l->rc;
}

/* Ensure the runtime mirror (in the struct pointed to by `list`) is up
 * to date with the len/data fields the IR wrote directly. */
static void list_resync(aegis_list *l) {
    l->cap = l->len;
    if (l->len > 0 && l->data == NULL) {
        l->data = (int64_t *)calloc(l->len, sizeof(int64_t));
        if (l->data == NULL) {
            fprintf(stderr, "AEGIS OOM\n");
            abort();
        }
    }
}

void aegis_list_set(int64_t *list, int64_t i, int64_t v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    if (i < 0 || (size_t)i >= l->len) {
        fprintf(stderr, "AEGIS LIST INDEX %lld OUT OF BOUNDS (len %zu)\n", (long long)i, l->len);
        abort();
    }
    l->data[i] = v;
}

int64_t aegis_list_get(int64_t *list, int64_t i) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    if (i < 0 || (size_t)i >= l->len) {
        fprintf(stderr, "AEGIS LIST INDEX %lld OUT OF BOUNDS (len %zu)\n", (long long)i, l->len);
        abort();
    }
    return l->data[i];
}

int64_t aegis_list_len(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    return (int64_t)l->len;
}

int64_t aegis_list_append(int64_t *list, int64_t v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    list_grow(l, l->len + 1);
    l->data[l->len] = v;
    l->len++;
    return (int64_t)l->len;
}

int64_t aegis_list_pop(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    if (l->len == 0) {
        return 0;
    }
    l->len--;
    return l->data[l->len];
}

/* L3: whether an element equal to `v` appears in the list (0/1). */
int64_t aegis_list_contains(int64_t *list, int64_t v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    for (size_t i = 0; i < l->len; i++) {
        if (l->data[i] == v)
            return 1;
    }
    return 0;
}

/* L3: index of the first element equal to `v`, or -1 when absent. */
int64_t aegis_list_index_of(int64_t *list, int64_t v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    for (size_t i = 0; i < l->len; i++) {
        if (l->data[i] == v)
            return (int64_t)i;
    }
    return -1;
}

/* Fresh reversed copy of `list`. */
int64_t *aegis_list_reverse(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc((int64_t)l->len);
    aegis_list *o = (aegis_list *)out;
    for (size_t i = 0; i < l->len; i++) {
        o->data[i] = l->data[l->len - 1 - i];
    }
    return out;
}

/* Fresh copy of `list` with duplicate elements removed, keeping the first
 * occurrence (order-preserving). Equality is slot equality, so it dedupes
 * Int/Bool/Handle elements by value and String elements by identity. */
int64_t *aegis_list_dedupe(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc((int64_t)l->len);
    aegis_list *o = (aegis_list *)out;
    size_t n = 0;
    for (size_t i = 0; i < l->len; i++) {
        int seen = 0;
        for (size_t j = 0; j < n; j++) {
            if (o->data[j] == l->data[i]) {
                seen = 1;
                break;
            }
        }
        if (!seen) {
            o->data[n++] = l->data[i];
        }
    }
    o->len = n;
    return out;
}

/* ------------------------------------------------------------------ */
/* L3: closure environments and higher-order list methods.            */
/*                                                                    */
/* A closure value is a pointer to an aegis_env. Slot 0 holds the     */
/* function pointer; slot 1+i holds the i-th capture. A parallel      */
/* `kinds` array tags each capture slot (0 scalar, 1 List, 2 Map,     */
/* 3 String, 4 closure env) so env release can ARC-release captured   */
/* containers (L8: closures may capture List/Map/String) and nested   */
/* closure values.                                                    */
/* Generated closure functions use the C-compatible slot ABI          */
/* `int64_t f(int64_t env, int64_t a, ...)`, so they can be passed    */
/* directly to the combinators below as callbacks.                    */
/* ------------------------------------------------------------------ */

typedef struct {
    int64_t rc;
    int64_t n;
    int64_t *slots;
    int64_t *kinds;
} aegis_env;

static aegis_env *env_of(int64_t *env) {
    return (aegis_env *)env;
}

/* `captures` excludes the function-pointer slot, which is always present. */
int64_t *aegis_env_alloc(int64_t captures) {
    aegis_env *e = (aegis_env *)malloc(sizeof(aegis_env));
    if (e == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    e->n = captures + 1;
    e->slots = (int64_t *)calloc((size_t)e->n, sizeof(int64_t));
    if (e->slots == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    e->kinds = (int64_t *)calloc((size_t)e->n, sizeof(int64_t));
    if (e->kinds == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    e->rc = 1;
    return (int64_t *)e;
}

void aegis_env_retain(int64_t *env) {
    if (env != NULL)
        env_of(env)->rc++;
}

void aegis_map_release(int64_t *map);

void aegis_env_release(int64_t *env) {
    if (env == NULL)
        return;
    aegis_env *e = env_of(env);
    if (--e->rc <= 0) {
        for (int64_t i = 1; i < e->n; i++) {
            int64_t v = e->slots[i];
            if (e->kinds[i] == 1)
                aegis_list_release((int64_t *)(intptr_t)v);
            else if (e->kinds[i] == 2)
                aegis_map_release((int64_t *)(intptr_t)v);
            else if (e->kinds[i] == 4)
                aegis_env_release((int64_t *)(intptr_t)v);
        }
        free(e->slots);
        free(e->kinds);
        free(e);
    }
}

/* Tag capture slot `i` (1 List, 2 Map, 3 String; 0 scalar). */
void aegis_env_tag(int64_t *env, int64_t i, int64_t kind) {
    aegis_env *e = env_of(env);
    if (i < 0 || i >= e->n) {
        fprintf(stderr, "AEGIS CLOSURE SLOT %lld OUT OF RANGE (n %lld)\n", (long long)i, (long long)e->n);
        abort();
    }
    e->kinds[i] = kind;
}

int64_t aegis_env_get(int64_t *env, int64_t i) {
    aegis_env *e = env_of(env);
    if (i < 0 || i >= e->n) {
        fprintf(stderr, "AEGIS CLOSURE SLOT %lld OUT OF RANGE (n %lld)\n", (long long)i, (long long)e->n);
        abort();
    }
    return e->slots[i];
}

void aegis_env_set(int64_t *env, int64_t i, int64_t v) {
    aegis_env *e = env_of(env);
    if (i < 0 || i >= e->n) {
        fprintf(stderr, "AEGIS CLOSURE SLOT %lld OUT OF RANGE (n %lld)\n", (long long)i, (long long)e->n);
        abort();
    }
    e->slots[i] = v;
}

/* ------------------------------------------------------------------ */
/* I5: stable callback registry.                                       */
/*                                                                    */
/* An extern "C" fn may take a C function pointer. Aegis closures are  */
/* marshaled to a generated C-ABI thunk (aegis.cb.N) which recovers    */
/* its closure env from this table, keyed by the thunk's own address.  */
/* Registered envs are never released, so captures safely outlive the  */
/* C call (sqlite3 stores the callback and fires it later).            */
/* ------------------------------------------------------------------ */

#define AEGIS_REGISTRY_MAX 256

static void *aegis_registry_keys[AEGIS_REGISTRY_MAX];
static int64_t *aegis_registry_envs[AEGIS_REGISTRY_MAX];
static int aegis_registry_count = 0;

void aegis_registry_set(void *thunk, int64_t *env) {
    for (int i = 0; i < aegis_registry_count; i++) {
        if (aegis_registry_keys[i] == thunk) {
            aegis_registry_envs[i] = env;
            return;
        }
    }
    if (aegis_registry_count >= AEGIS_REGISTRY_MAX) {
        fprintf(stderr, "AEGIS CALLBACK REGISTRY FULL\n");
        abort();
    }
    aegis_registry_keys[aegis_registry_count] = thunk;
    aegis_registry_envs[aegis_registry_count] = env;
    aegis_registry_count++;
}

int64_t *aegis_registry_get(void *thunk) {
    for (int i = 0; i < aegis_registry_count; i++) {
        if (aegis_registry_keys[i] == thunk)
            return aegis_registry_envs[i];
    }
    return NULL;
}

typedef int64_t (*aegis_call1_fn)(int64_t env, int64_t a);
typedef int64_t (*aegis_call2_fn)(int64_t env, int64_t a, int64_t b);

int64_t *aegis_list_map(int64_t *list, int64_t env, aegis_call1_fn f) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc((int64_t)l->len);
    aegis_list *o = (aegis_list *)out;
    list_resync(o);
    for (size_t i = 0; i < l->len; i++)
        o->data[i] = f(env, l->data[i]);
    return out;
}

int64_t *aegis_list_filter(int64_t *list, int64_t env, aegis_call1_fn pred) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc(0);
    for (size_t i = 0; i < l->len; i++)
        if (pred(env, l->data[i]))
            aegis_list_append(out, l->data[i]);
    return out;
}

int64_t aegis_list_fold(int64_t *list, int64_t init, int64_t env, aegis_call2_fn f) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t acc = init;
    for (size_t i = 0; i < l->len; i++)
        acc = f(env, acc, l->data[i]);
    return acc;
}

/* Returns a fresh sorted copy (value semantics: the input is untouched). */
int64_t *aegis_list_sort_copy(int64_t *list, int64_t env, aegis_call2_fn cmp) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc((int64_t)l->len);
    aegis_list *o = (aegis_list *)out;
    for (size_t i = 0; i < l->len; i++) {
        int64_t key = l->data[i];
        size_t j = i;
        while (j > 0 && cmp(env, o->data[j - 1], key) > 0) {
            o->data[j] = o->data[j - 1];
            j--;
        }
        o->data[j] = key;
    }
    return out;
}

/* ------------------------------------------------------------------ */
/* String helpers (literals are static, so these only compare)        */
/* ------------------------------------------------------------------ */

int64_t aegis_str_eq(const char *a, const char *b) {
    return strcmp(a == NULL ? "" : a, b == NULL ? "" : b) == 0 ? 1 : 0;
}

int64_t aegis_str_lt(const char *a, const char *b) {
    return strcmp(a == NULL ? "" : a, b == NULL ? "" : b) < 0 ? 1 : 0;
}

int64_t aegis_str_gt(const char *a, const char *b) {
    return strcmp(a == NULL ? "" : a, b == NULL ? "" : b) > 0 ? 1 : 0;
}

int64_t aegis_str_len(const char *a) {
    return (int64_t)strlen(a == NULL ? "" : a);
}

/* FNV-1a (64-bit), the same family the Map uses for string keys. The
   result is masked to 63 bits so it is a non-negative Aegis Int. */
static uint64_t fnv1a_bytes(uint64_t h, const unsigned char *p, size_t n) {
    for (size_t i = 0; i < n; i++) {
        h ^= (uint64_t)p[i];
        h *= 1099511628211ULL;
    }
    h ^= h >> 33;
    h *= 0xff51afd7ed558ccdULL;
    h ^= h >> 33;
    return h;
}

int64_t aegis_hash_str(const char *s) {
    const unsigned char *p = (const unsigned char *)(s == NULL ? "" : s);
    return (int64_t)(fnv1a_bytes(1469598103934665603ULL, p, strlen((const char *)p)) &
                     0x7fffffffffffffffULL);
}

int64_t aegis_hash_int(int64_t v) {
    unsigned char b[8];
    uint64_t x = (uint64_t)v;
    for (int i = 0; i < 8; i++)
        b[i] = (unsigned char)((x >> (i * 8)) & 0xFF);
    return (int64_t)(fnv1a_bytes(1469598103934665603ULL, b, 8) & 0x7fffffffffffffffULL);
}

/* ------------------------------------------------------------------ */
/* Map[K, V] runtime                                                   */
/*                                                                     */
/* A map value in Aegis is a single pointer to this bookkeeping        */
/* struct. Keys are slot-encoded as `{ kind, a, b }`:                  */
/*   kind 1 = Int    (value lives in `a`)                              */
/*   kind 2 = Bool   (0/1 in `a`)                                      */
/*   kind 3 = String (`a` = char*, `b` = length)                       */
/* Values are plain 64-bit slots, so Map[Int, Int] / Map[Str, Int]     */
/* / etc. mirror the list slot encoding. Open addressing with linear   */
/* probing; grows when the table exceeds half full.                    */
/* ------------------------------------------------------------------ */

typedef struct {
    int64_t kind;
    int64_t a;
    int64_t b;
} aegis_map_key;

typedef struct {
    size_t len;
    size_t cap;      /* power of two, number of slots */
    aegis_map_key *keys;
    int64_t *vals;
    uint8_t *used;
    int64_t rc;
} aegis_map;

static uint64_t map_hash(const aegis_map_key *k) {
    uint64_t h = 1469598103934665603ULL;
    if (k->kind == 3) {
        const unsigned char *p = (const unsigned char *)k->a;
        size_t n = (size_t)k->b;
        for (size_t i = 0; i < n; i++) {
            h ^= p[i];
            h *= 1099511628211ULL;
        }
    } else {
        h ^= (uint64_t)k->kind;
        h *= 1099511628211ULL;
        h ^= (uint64_t)k->a ^ ((uint64_t)k->b << 32);
        h *= 1099511628211ULL;
    }
    /* mix the low bits out for sparse capacities */
    h ^= h >> 33;
    h *= 0xff51afd7ed558ccdULL;
    h ^= h >> 33;
    return h;
}

static int map_keys_eq(const aegis_map_key *x, const aegis_map_key *y) {
    if (x->kind != y->kind)
        return 0;
    if (x->kind == 3) {
        if (x->b != y->b)
            return 0;
        return memcmp((const void *)x->a, (const void *)y->a, (size_t)x->b) == 0;
    }
    return x->a == y->a;
}

static void map_grow(aegis_map *m, size_t need) {
    size_t cap = m->cap ? m->cap : 4;
    while (cap / 2 < need)
        cap *= 2;
    if (cap == m->cap)
        return;
    aegis_map_key *keys = (aegis_map_key *)calloc(cap, sizeof(aegis_map_key));
    int64_t *vals = (int64_t *)calloc(cap, sizeof(int64_t));
    uint8_t *used = (uint8_t *)calloc(cap, 1);
    if (keys == NULL || vals == NULL || used == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    for (size_t i = 0; i < m->cap; i++) {
        if (!m->used[i])
            continue;
        size_t idx = (size_t)(map_hash(&m->keys[i]) & (uint64_t)(cap - 1));
        while (used[idx])
            idx = (idx + 1) & (cap - 1);
        used[idx] = 1;
        keys[idx] = m->keys[i];
        vals[idx] = m->vals[i];
    }
    free(m->keys);
    free(m->vals);
    free(m->used);
    m->keys = keys;
    m->vals = vals;
    m->used = used;
    m->cap = cap;
}

static void map_resync(aegis_map *m) {
    map_grow(m, m->len + 1);
}

/* Allocate an empty map that can hold at least `n` entries. The caller owns
 * one reference (rc = 1). */
int64_t *aegis_map_alloc(int64_t n) {
    aegis_map *m = (aegis_map *)malloc(sizeof(aegis_map));
    if (m == NULL) {
        fprintf(stderr, "AEGIS OOM\n");
        abort();
    }
    m->len = 0;
    m->cap = 0;
    m->keys = NULL;
    m->vals = NULL;
    m->used = NULL;
    m->rc = 1;
    map_grow(m, (size_t)n);
    return (int64_t *)m;
}

void aegis_map_retain(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL)
        return;
    map->rc++;
}

void aegis_map_release(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL)
        return;
    if (--map->rc <= 0) {
        free(map->keys);
        free(map->vals);
        free(map->used);
        free(map);
    }
}

static int64_t *map_find_slot(aegis_map *m, const aegis_map_key *k) {
    size_t idx = (size_t)(map_hash(k) & (uint64_t)(m->cap - 1));
    while (m->used[idx]) {
        if (map_keys_eq(&m->keys[idx], k))
            return &m->vals[idx];
        idx = (idx + 1) & (m->cap - 1);
    }
    return NULL;
}

int64_t aegis_map_set(int64_t *m, int64_t kind, int64_t a, int64_t b, int64_t v) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL) {
        fprintf(stderr, "AEGIS MAP SET ON NULL\n");
        abort();
    }
    aegis_map_key k = { kind, a, b };
    int64_t *slot = map_find_slot(map, &k);
    if (slot != NULL) {
        *slot = v;
        return (int64_t)map->len;
    }
    map_resync(map);
    size_t idx = (size_t)(map_hash(&k) & (uint64_t)(map->cap - 1));
    while (map->used[idx])
        idx = (idx + 1) & (map->cap - 1);
    map->keys[idx] = k;
    map->vals[idx] = v;
    map->used[idx] = 1;
    map->len++;
    return (int64_t)map->len;
}

int64_t aegis_map_contains(int64_t *m, int64_t kind, int64_t a, int64_t b) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL)
        return 0;
    aegis_map_key k = { kind, a, b };
    return map_find_slot(map, &k) != NULL ? 1 : 0;
}

int64_t aegis_map_get(int64_t *m, int64_t kind, int64_t a, int64_t b) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL) {
        fprintf(stderr, "AEGIS MAP GET ON NULL\n");
        abort();
    }
    aegis_map_key k = { kind, a, b };
    int64_t *slot = map_find_slot(map, &k);
    if (slot == NULL) {
        fprintf(stderr, "AEGIS MAP KEY MISSING\n");
        abort();
    }
    return *slot;
}

int64_t aegis_map_len(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    return map == NULL ? 0 : (int64_t)map->len;
}

int64_t aegis_map_remove(int64_t *m, int64_t kind, int64_t a, int64_t b) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL) {
        fprintf(stderr, "AEGIS MAP REMOVE ON NULL\n");
        abort();
    }
    if (map->cap == 0)
        return 0;
    aegis_map_key k = { kind, a, b };
    size_t cap = map->cap;
    const size_t start = (size_t)(map_hash(&k) & (uint64_t)(cap - 1));
    size_t i = start;
    while (map->used[i]) {
        if (map_keys_eq(&map->keys[i], &k)) {
            map->used[i] = 0;
            map->len--;
            /* Backward-shift deletion: any entry whose probe chain passes
             * through slot i is shifted backwards so the linear-probing
             * invariant (every entry lives at-or-after its home slot) holds. */
            size_t j = i;
            for (;;) {
                j = (j + 1) & (cap - 1);
                if (!map->used[j])
                    break;
                size_t r = (size_t)(map_hash(&map->keys[j]) & (uint64_t)(cap - 1));
                int in_interval =
                    (i < j) ? (r > i && r <= j) : (r > i || r <= j);
                if (!in_interval) {
                    map->keys[i] = map->keys[j];
                    map->vals[i] = map->vals[j];
                    map->used[i] = 1;
                    map->used[j] = 0;
                    i = j;
                }
            }
            return 1;
        }
        i = (i + 1) & (cap - 1);
        if (i == start)
            break;
    }
    return 0;
}

int64_t aegis_map_rc(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    return map == NULL ? 0 : map->rc;
}

/* M5: map enumeration + non-aborting lookup, and list slicing.
 * Keys/values are copied into a fresh list; String keys land in the slot as
 * their pointer, exactly as elsewhere. */
int64_t *aegis_map_keys(int64_t *mp) {
    aegis_map *m = (aegis_map *)mp;
    int64_t *out = aegis_list_alloc(m == NULL ? 0 : (int64_t)m->len);
    if (m == NULL) return out;
    int64_t j = 0;
    for (size_t i = 0; i < m->cap; i++) {
        if (!m->used[i]) continue;
        int64_t slot = (m->keys[i].kind == 3)
            ? (int64_t)(intptr_t)m->keys[i].a
            : m->keys[i].a;
        aegis_list_set(out, j++, slot);
    }
    return out;
}

int64_t *aegis_map_values(int64_t *mp) {
    aegis_map *m = (aegis_map *)mp;
    int64_t *out = aegis_list_alloc(m == NULL ? 0 : (int64_t)m->len);
    if (m == NULL) return out;
    int64_t j = 0;
    for (size_t i = 0; i < m->cap; i++) {
        if (!m->used[i]) continue;
        aegis_list_set(out, j++, m->vals[i]);
    }
    return out;
}

int64_t aegis_map_get_or(int64_t *mp, int64_t kind, int64_t a, int64_t b, int64_t def) {
    aegis_map *m = (aegis_map *)mp;
    if (m == NULL) return def;
    aegis_map_key k = { kind, a, b };
    int64_t *slot = map_find_slot(m, &k);
    return slot != NULL ? *slot : def;
}

/* Half-open [start, end), clamped to the source bounds. */
int64_t *aegis_list_slice(int64_t *list, int64_t start, int64_t end) {
    int64_t n = aegis_list_len(list);
    if (start < 0) start = 0;
    if (end > n) end = n;
    if (end < start) end = start;
    int64_t count = end - start;
    int64_t *out = aegis_list_alloc(count);
    for (int64_t i = 0; i < count; i++)
        aegis_list_set(out, i, aegis_list_get(list, start + i));
    return out;
}

/* ------------------------------------------------------------------ */
/* Event queue                                                         */
/*                                                                     */
/* `emit` normally lowers to a direct synchronous call into the        */
/* generated `aegis_event_<Name>` handler. With an entry point         */
/* (`--main Struct::method`) the compiler instead enqueues a copy of   */
/* the slot-encoded payload, and the generated `aegis_main` drains the */
/* queue through per-event shims, so handlers run after the emitting   */
/* frame has unwound. Handlers that emit in turn append to the same    */
/* queue and are drained by the same loop.                             */
/*                                                                     */
/* Payloads travel as raw int64 slots (codegen does the typing), so    */
/* the queue itself stays type-agnostic.                               */
/* ------------------------------------------------------------------ */

#define AEGIS_EVENT_MAX_ARGS 8

typedef struct {
    int64_t id;
    int64_t target;  /* L5b: actor handle the event is addressed to, -1 otherwise */
    int64_t n;
    int64_t args[AEGIS_EVENT_MAX_ARGS];
} aegis_event;

static aegis_event *event_queue = NULL;
static size_t event_cap = 0;
static size_t event_head = 0;
static size_t event_len = 0;
static aegis_event event_current;
static int64_t event_popped = 0;

/* L5: Timer queue for delayed events */
typedef struct {
    aegis_event event;
    int64_t fire_time_ms;  /* absolute time when event should fire */
} aegis_timer;

static aegis_timer *timer_queue = NULL;
static size_t timer_cap = 0;
static size_t timer_len = 0;

/* Forward declaration for aegis_event_enqueue */
void aegis_event_enqueue(int64_t id, int64_t target, int64_t n, int64_t a0, int64_t a1, int64_t a2, int64_t a3,
                         int64_t a4, int64_t a5, int64_t a6, int64_t a7);

/* Get current time in milliseconds (platform-specific) */
static int64_t aegis_time_ms(void) {
#ifdef _WIN32
    /* Windows: use QueryPerformanceCounter for high resolution */
    LARGE_INTEGER freq, counter;
    QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&counter);
    return (counter.QuadPart * 1000) / freq.QuadPart;
#else
    /* POSIX: use clock_gettime */
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
#endif
}

/* Move ready timers to the event queue */
static void aegis_timer_check(void) {
    if (timer_len == 0) return;
    
    int64_t now = aegis_time_ms();
    size_t i = 0;
    while (i < timer_len) {
        if (timer_queue[i].fire_time_ms <= now) {
            /* Timer is ready, move to event queue */
            aegis_timer ready = timer_queue[i];
            /* Remove from timer queue by swapping with last */
            timer_queue[i] = timer_queue[timer_len - 1];
            timer_len--;
            /* Enqueue the event */
            aegis_event_enqueue(ready.event.id, ready.event.target, ready.event.n,
                               ready.event.args[0], ready.event.args[1],
                               ready.event.args[2], ready.event.args[3],
                               ready.event.args[4], ready.event.args[5],
                               ready.event.args[6], ready.event.args[7]);
        } else {
            i++;
        }
    }
}

void aegis_event_enqueue(int64_t id, int64_t target, int64_t n, int64_t a0, int64_t a1, int64_t a2, int64_t a3,
                         int64_t a4, int64_t a5, int64_t a6, int64_t a7) {
    if (n < 0 || n > AEGIS_EVENT_MAX_ARGS) {
        fprintf(stderr, "AEGIS EVENT PAYLOAD OUT OF RANGE: %lld (max %d)\n", (long long)n,
                AEGIS_EVENT_MAX_ARGS);
        fflush(stderr);
        abort();
    }
    if (event_len == event_cap) {
        size_t ncap = event_cap ? event_cap * 2 : 16;
        aegis_event *grown = (aegis_event *)malloc(ncap * sizeof(aegis_event));
        if (grown == NULL) {
            fprintf(stderr, "AEGIS EVENT QUEUE ALLOC FAILED\n");
            fflush(stderr);
            abort();
        }
        for (size_t i = 0; i < event_len; i++) {
            grown[i] = event_queue[(event_head + i) % event_cap];
        }
        free(event_queue);
        event_queue = grown;
        event_cap = ncap;
        event_head = 0;
    }
    aegis_event *slot = &event_queue[(event_head + event_len) % event_cap];
    slot->id = id;
    slot->target = target;
    slot->n = n;
    slot->args[0] = a0;
    slot->args[1] = a1;
    slot->args[2] = a2;
    slot->args[3] = a3;
    slot->args[4] = a4;
    slot->args[5] = a5;
    slot->args[6] = a6;
    slot->args[7] = a7;
    event_len++;
}

/* L5: Enqueue an event with a delay in milliseconds */
void aegis_event_enqueue_delayed(int64_t id, int64_t target, int64_t n, int64_t a0, int64_t a1, int64_t a2, int64_t a3,
                                  int64_t a4, int64_t a5, int64_t a6, int64_t a7, int64_t delay_ms) {
    if (n < 0 || n > AEGIS_EVENT_MAX_ARGS) {
        fprintf(stderr, "AEGIS EVENT PAYLOAD OUT OF RANGE: %lld (max %d)\n", (long long)n,
                AEGIS_EVENT_MAX_ARGS);
        fflush(stderr);
        abort();
    }
    if (delay_ms < 0) {
        fprintf(stderr, "AEGIS EVENT DELAY OUT OF RANGE: %lld (must be >= 0)\n", (long long)delay_ms);
        fflush(stderr);
        abort();
    }
    
    /* Grow timer queue if needed */
    if (timer_len == timer_cap) {
        size_t ncap = timer_cap ? timer_cap * 2 : 16;
        aegis_timer *grown = (aegis_timer *)malloc(ncap * sizeof(aegis_timer));
        if (grown == NULL) {
            fprintf(stderr, "AEGIS TIMER QUEUE ALLOC FAILED\n");
            fflush(stderr);
            abort();
        }
        for (size_t i = 0; i < timer_len; i++) {
            grown[i] = timer_queue[i];
        }
        free(timer_queue);
        timer_queue = grown;
        timer_cap = ncap;
    }
    
    /* Add timer entry */
    aegis_timer *slot = &timer_queue[timer_len];
    slot->event.id = id;
    slot->event.target = target;
    slot->event.n = n;
    slot->event.args[0] = a0;
    slot->event.args[1] = a1;
    slot->event.args[2] = a2;
    slot->event.args[3] = a3;
    slot->event.args[4] = a4;
    slot->event.args[5] = a5;
    slot->event.args[6] = a6;
    slot->event.args[7] = a7;
    slot->fire_time_ms = aegis_time_ms() + delay_ms;
    timer_len++;
}

/* Pop the front event into the current-event slot; 1 when one was popped. */
int32_t aegis_event_shift(void) {
    /* L5: Check timers first */
    aegis_timer_check();
    
    if (event_len == 0) {
        return 0;
    }
    event_current = event_queue[event_head];
    event_head = (event_head + 1) % event_cap;
    event_len--;
    event_popped++;
    return 1;
}

/* L5: Check if there are pending timers */
int64_t aegis_timer_count(void) {
    return (int64_t)timer_len;
}

/* L5: Sleep for a given number of milliseconds */
void aegis_sleep_ms(int64_t ms) {
    if (ms <= 0) return;
#ifdef _WIN32
    Sleep((DWORD)ms);
#else
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000;
    nanosleep(&ts, NULL);
#endif
}

int64_t aegis_event_id(void) {
    return event_current.id;
}

int64_t aegis_event_arg(int64_t i) {
    if (i < 0 || i >= event_current.n) {
        fprintf(stderr, "AEGIS EVENT ARG OUT OF RANGE: %lld\n", (long long)i);
        fflush(stderr);
        abort();
    }
    return event_current.args[i];
}

/* L5b: actor handle the current event is addressed to, -1 for plain emits. */
int64_t aegis_event_target(void) {
    return event_current.target;
}

/* ------------------------------------------------------------------ */
/* Actor instances (L5b)                                               */
/*                                                                     */
/* `spawn Name { ... }` copies the built struct into a private heap    */
/* instance owned by the runtime; the returned handle is its table     */
/* index. Message handlers fetch it back with aegis_actor_instance.    */
/* ------------------------------------------------------------------ */

#define AEGIS_ACTOR_MAX 256

typedef struct {
    void *instance;
} aegis_actor_slot;

static aegis_actor_slot actor_table[AEGIS_ACTOR_MAX];
static int64_t actor_count = 0;

/* Returns the handle (table index) of a fresh actor instance. The
   runtime takes an owned heap copy so the source frame can unwind. */
int64_t aegis_actor_spawn(void *instance, int64_t size) {
    if (instance == NULL || size <= 0) {
        fprintf(stderr, "AEGIS ACTOR SPAWN INVALID: instance=%p size=%lld\n", instance, (long long)size);
        fflush(stderr);
        abort();
    }
    if (actor_count >= AEGIS_ACTOR_MAX) {
        fprintf(stderr, "AEGIS ACTOR TABLE FULL: %d instances\n", (int)AEGIS_ACTOR_MAX);
        fflush(stderr);
        abort();
    }
    void *copy = malloc((size_t)size);
    if (copy == NULL) {
        fprintf(stderr, "AEGIS ACTOR ALLOC FAILED\n");
        fflush(stderr);
        abort();
    }
    memcpy(copy, instance, (size_t)size);
    actor_table[actor_count].instance = copy;
    return actor_count++;
}

void *aegis_actor_instance(int64_t id) {
    if (id < 0 || id >= actor_count) {
        fprintf(stderr, "AEGIS ACTOR HANDLE OUT OF RANGE: %lld\n", (long long)id);
        fflush(stderr);
        abort();
    }
    return actor_table[id].instance;
}

int64_t aegis_event_count(void) {
    return (int64_t)event_len;
}

/* Total events popped since the last reset: how many the loop dispatched. */
int64_t aegis_event_popped(void) {
    return event_popped;
}

void aegis_event_reset(void) {
    event_head = 0;
    event_len = 0;
    event_popped = 0;
    memset(&event_current, 0, sizeof(event_current));
}

/* ------------------------------------------------------------------ */
/* IO builtins (L1): print family, str() conversions, concat, args    */
/* ------------------------------------------------------------------ */

static int argc_cached = 0;
static char **argv_cached = NULL;

/* Called by the generated `main` shim so argc()/arg(i) see the real
   command line. */
void aegis_set_args(int argc, char **argv) {
    argc_cached = argc;
    argv_cached = argv;
}

int64_t aegis_argc(void) {
    return (int64_t)argc_cached;
}

/* argv[i]; the empty string when out of range (never NULL). */
const char *aegis_arg(int64_t i) {
    if (argv_cached == NULL || i < 0 || i >= (int64_t)argc_cached) {
        return "";
    }
    return argv_cached[i];
}

void aegis_print_int(int64_t v, int64_t nl) {
    printf("%lld", (long long)v);
    if (nl) {
        fputc('\n', stdout);
    }
    fflush(stdout);
}

void aegis_print_bool(int64_t v, int64_t nl) {
    fputs(v ? "true" : "false", stdout);
    if (nl) {
        fputc('\n', stdout);
    }
    fflush(stdout);
}

void aegis_print_float(double v, int64_t nl) {
    printf("%g", v);
    if (nl) {
        fputc('\n', stdout);
    }
    fflush(stdout);
}

void aegis_print_str(const char *s, int64_t nl) {
    fputs(s ? s : "", stdout);
    if (nl) {
        fputc('\n', stdout);
    }
    fflush(stdout);
}

/* str(x) conversions: malloc'd copies. */
char *aegis_str_of_int(int64_t v) {
    char buf[24];
    snprintf(buf, sizeof(buf), "%lld", (long long)v);
    size_t n = strlen(buf) + 1;
    char *out = (char *)malloc(n);
    if (out) {
        memcpy(out, buf, n);
    }
    return out;
}

char *aegis_str_of_bool(int64_t v) {
    const char *s = v ? "true" : "false";
    size_t n = strlen(s) + 1;
    char *out = (char *)malloc(n);
    if (out) {
        memcpy(out, s, n);
    }
    return out;
}

char *aegis_str_of_float(double v) {
    char buf[40];
    snprintf(buf, sizeof(buf), "%g", v);
    size_t n = strlen(buf) + 1;
    char *out = (char *)malloc(n);
    if (out) {
        memcpy(out, buf, n);
    }
    return out;
}

/* String concatenation: fresh buffer; Aegis strings are immutable so no
   aliasing bookkeeping is required. */
char *aegis_str_cat(const char *a, const char *b) {
    if (a == NULL) {
        a = "";
    }
    if (b == NULL) {
        b = "";
    }
    size_t la = strlen(a), lb = strlen(b);
    char *out = (char *)malloc(la + lb + 1);
    if (out == NULL) {
        return NULL;
    }
    memcpy(out, a, la);
    memcpy(out + la, b, lb + 1);
    return out;
}

/* I4 boundary marshaling, inbound: every `-> Str` extern result and every
   out-Str slot readback is copied out of the C string (NULL -> ""). C can
   hand back a transient buffer (sqlite3_column_text is only valid until the
   next call on the statement), so the snapshot becomes a durable Aegis Str. */
char *aegis_str_from_cstr(const char *c) {
    if (c == NULL) {
        c = "";
    }
    size_t n = strlen(c) + 1;
    char *out = (char *)malloc(n);
    if (out) {
        memcpy(out, c, n);
    }
    return out;
}

/* I4 outbound: a fresh NUL-terminated copy to pass a C callee that may keep
   the pointer past the call or scribble on the buffer. Normal Str params are
   otherwise passed zero-copy. */
char *aegis_str_cstr(const char *s) {
    if (s == NULL) {
        s = "";
    }
    size_t n = strlen(s) + 1;
    char *out = (char *)malloc(n);
    if (out) {
        memcpy(out, s, n);
    }
    return out;
}

/* L6 format-spec helpers. `prec >= 0` -> "%.*f", `prec < 0` -> "%g". */
char *aegis_str_fmt_float(double v, int64_t prec) {
    char buf[64];
    if (prec < 0) {
        snprintf(buf, sizeof(buf), "%g", v);
    } else {
        snprintf(buf, sizeof(buf), "%.*f", (int)prec, v);
    }
    size_t n = strlen(buf) + 1;
    char *out = (char *)malloc(n);
    if (out) {
        memcpy(out, buf, n);
    }
    return out;
}

/* Pad `s` to `width` characters: fill char, align 0=left 1=right 2=center.
   Returns a fresh buffer (never a shorter string). */
char *aegis_str_pad(const char *s, int64_t width, int64_t fill, int64_t align) {
    if (s == NULL) {
        s = "";
    }
    size_t len = strlen(s);
    if ((int64_t)len >= width || width < 0) {
        char *out = (char *)malloc(len + 1);
        if (out) {
            memcpy(out, s, len + 1);
        }
        return out;
    }
    size_t pad = (size_t)(width - (int64_t)len);
    size_t left = 0, right = 0;
    if (align == 1) {
        left = pad;
    } else if (align == 2) {
        left = pad / 2;
        right = pad - left;
    } else {
        right = pad;
    }
    char *out = (char *)malloc((size_t)width + 1);
    if (out == NULL) {
        return NULL;
    }
    char *p = out;
    memset(p, (int)(char)fill, left);
    p += left;
    memcpy(p, s, len);
    p += len;
    memset(p, (int)(char)fill, right);
    out[(size_t)width] = '\0';
    return out;
}

/* Pad an Int to `width` with `fill`/`align` (the interp `d`/`g` path). */
char *aegis_str_fmt_int(int64_t v, int64_t width, int64_t fill, int64_t align) {
    char buf[32];
    snprintf(buf, sizeof(buf), "%lld", (long long)v);
    return aegis_str_pad(buf, width, fill, align);
}

/* char at index i as a fresh 1-char string; empty string out of range. */
char *aegis_str_char(const char *s, int64_t i) {
    char *out = (char *)malloc(2);
    if (out == NULL) {
        return NULL;
    }
    out[0] = '\0';
    out[1] = '\0';
    if (s != NULL && i >= 0 && (size_t)i < strlen(s)) {
        out[0] = s[i];
    }
    return out;
}

/* L3: ASCII-only case mapping; fresh copy, other bytes pass through. */
static char *str_case_dup(const char *s, int upper) {
    if (s == NULL) {
        s = "";
    }
    size_t n = strlen(s);
    char *out = (char *)malloc(n + 1);
    if (out == NULL) {
        return NULL;
    }
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (upper) {
            out[i] = (c >= 'a' && c <= 'z') ? (char)(c - 'a' + 'A') : c;
        } else {
            out[i] = (c >= 'A' && c <= 'Z') ? (char)(c - 'A' + 'a') : c;
        }
    }
    out[n] = '\0';
    return out;
}

char *aegis_str_to_upper(const char *s) {
    return str_case_dup(s, 1);
}

char *aegis_str_to_lower(const char *s) {
    return str_case_dup(s, 0);
}

static char *str_copy_n(const char *start, size_t n);

/* Repeat s n times; empty string when n <= 0 or s is empty. */
char *aegis_str_repeat(const char *s, int64_t n) {
    if (s == NULL) {
        s = "";
    }
    if (n <= 0) {
        return str_copy_n("", 0);
    }
    size_t sl = strlen(s);
    if (sl == 0) {
        return str_copy_n("", 0);
    }
    char *out = (char *)malloc(sl * (size_t)n + 1);
    if (out == NULL) {
        return NULL;
    }
    for (int64_t i = 0; i < n; i++) {
        memcpy(out + (size_t)i * sl, s, sl);
    }
    out[sl * (size_t)n] = '\0';
    return out;
}

/* ------------------------------------------------------------------ */
/* L3b math builtins (floor/sqrt are inexpressible in Aegis).          */
/* ------------------------------------------------------------------ */

double aegis_math_floor(double x) {
    return floor(x);
}

double aegis_math_sqrt(double x) {
    if (x < 0.0)
        return NAN; /* Aegis has no NaN handling; the caller owns bad inputs */
    return sqrt(x);
}

/* M1: numeric math builtins — libm wrappers (inexpressible in Aegis). */
double aegis_math_round(double x) { return round(x); }
double aegis_math_ceil(double x) { return ceil(x); }
double aegis_math_trunc(double x) { return trunc(x); }
double aegis_math_pow(double x, double y) { return pow(x, y); }
double aegis_math_sin(double x) { return sin(x); }
double aegis_math_cos(double x) { return cos(x); }
double aegis_math_tan(double x) { return tan(x); }
double aegis_math_log(double x) { return log(x); }
double aegis_math_log10(double x) { return log10(x); }
double aegis_math_exp(double x) { return exp(x); }

/* String.to_float parser. Full-consumption: parses a leading double with
 * strtod, then rejects it unless the remainder is only whitespace. Returns
 * 1 on success (double written to *out) and 0 on failure. Unlike strtod we
 * reject NaN and +/-Inf (Aegis has no NaN/Inf literal, so they can't be
 * stored), and reject empty input. Also rejects ERANGE overflow/underflow. */
#include <errno.h>
int64_t aegis_str_to_float(const char *s, double *out) {
    if (!s) return 0;
    const char *p = s;
    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r') p++;
    if (*p == '\0') return 0; /* empty */
    errno = 0;
    char *end = NULL;
    double v = strtod(p, &end);
    if (end == p) return 0;              /* no conversion */
    if (errno == ERANGE) return 0;       /* overflow/underflow */
    if (!(v == v)) return 0;             /* NaN */
    while (*end == ' ' || *end == '\t' || *end == '\n' || *end == '\r') end++;
    if (*end != '\0') return 0;          /* trailing junk */
    *out = v;
    return 1;
}

/* String.to_int parser. Full-consumption integer parse (optional leading
 * sign, then digits only). Returns 1 on success (int written to *out) and
 * 0 on failure. Rejects empty input, non-digit characters, and overflow. */
int64_t aegis_str_to_int(const char *s, int64_t *out) {
    if (!s || !out) return 0;
    const char *p = s;
    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r') p++;
    if (*p == '\0') return 0;
    int neg = 0;
    if (*p == '+' || *p == '-') { neg = (*p == '-'); p++; }
    if (*p < '0' || *p > '9') return 0;
    errno = 0;
    char *end = NULL;
    unsigned long long v = strtoull(p, &end, 10);
    if (end == p) return 0;
    while (*end == ' ' || *end == '\t' || *end == '\n' || *end == '\r') end++;
    if (*end != '\0') return 0;
    if (errno == ERANGE) return 0;
    /* overflow check for signed range */
    if (!neg && v > ((1ULL << 63) - 1)) return 0;
    if (neg && v > (1ULL << 63)) return 0;
    *out = neg ? -(int64_t)v : (int64_t)v;
    return 1;
}

/* ------------------------------------------------------------------ */
/* M3 file IO + stdin. Strings are malloc'd C strings like the rest of */
/* the runtime; each helper reports success/failure via its return.    */
/* ------------------------------------------------------------------ */

int64_t aegis_file_exists(const char *path) {
    if (!path) return 0;
    FILE *f = fopen(path, "rb");
    if (!f) return 0;
    fclose(f);
    return 1;
}

/* Reads the whole file into a fresh string; 1 on success (written to *out),
 * 0 when the file cannot be opened or read. */
int64_t aegis_file_read(const char *path, char **out) {
    if (!path || !out) return 0;
    FILE *f = fopen(path, "rb");
    if (!f) return 0;
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return 0; }
    long sz = ftell(f);
    if (sz < 0) { fclose(f); return 0; }
    if (fseek(f, 0, SEEK_SET) != 0) { fclose(f); return 0; }
    char *buf = (char *)malloc((size_t)sz + 1);
    if (!buf) { fclose(f); return 0; }
    size_t got = fread(buf, 1, (size_t)sz, f);
    fclose(f);
    buf[got] = '\0';
    *out = buf;
    return 1;
}

/* Writes the whole string; returns the byte count, or -1 on failure. */
int64_t aegis_file_write(const char *path, const char *data) {
    if (!path || !data) return -1;
    FILE *f = fopen(path, "wb");
    if (!f) return -1;
    size_t n = strlen(data);
    size_t w = fwrite(data, 1, n, f);
    fclose(f);
    if (w != n) return -1;
    return (int64_t)w;
}

/* Reads one line from stdin (newline stripped). Returns 1 when a line was
 * read (written to *out), 0 at EOF before any character. */
int64_t aegis_read_line(char **out) {
    if (!out) return 0;
    size_t cap = 128, len = 0;
    char *buf = (char *)malloc(cap);
    if (!buf) return 0;
    int c = EOF;
    int any = 0;
    while ((c = fgetc(stdin)) != EOF) {
        any = 1;
        if (c == '\n') break;
        if (len + 1 >= cap) {
            cap *= 2;
            char *nb = (char *)realloc(buf, cap);
            if (!nb) { free(buf); return 0; }
            buf = nb;
        }
        buf[len++] = (char)c;
    }
    if (!any && c == EOF) { free(buf); return 0; }
    buf[len] = '\0';
    *out = buf;
    return 1;
}

/* ------------------------------------------------------------------ */
/* M4 time + randomness. `now_ms` exposes the monotonic clock already  */
/* used by the timer queue; the RNG is a deterministic xorshift64* so  */
/* seeding makes test sequences reproducible.                          */
/* ------------------------------------------------------------------ */

int64_t aegis_now_ms(void) {
    return aegis_time_ms();
}

static uint64_t aegis_rand_state = 0x9E3779B97F4A7C15ULL;

static uint64_t aegis_rand_next(void) {
    uint64_t x = aegis_rand_state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    aegis_rand_state = x;
    return x * 0x2545F4914F6CDD1DULL;
}

void aegis_rand_seed(int64_t s) {
    aegis_rand_state = (uint64_t)s ? (uint64_t)s : 0x9E3779B97F4A7C15ULL;
}

/* Half-open [lo, hi); returns lo when the range is empty. */
int64_t aegis_rand_int(int64_t lo, int64_t hi) {
    if (hi <= lo) return lo;
    uint64_t span = (uint64_t)(hi - lo);
    return lo + (int64_t)(aegis_rand_next() % span);
}

/* Uniform in [0.0, 1.0). */
double aegis_rand_float(void) {
    return (double)(aegis_rand_next() >> 11) / 9007199254740992.0;
}

/* ------------------------------------------------------------------ */
/* L3c string builtins: trim / split / join (allocation-returning).    */
/* ------------------------------------------------------------------ */

/* Fresh copy of the range [start, start + n). */
static char *str_copy_n(const char *start, size_t n) {
    char *out = (char *)malloc(n + 1);
    if (out == NULL) {
        return NULL;
    }
    memcpy(out, start, n);
    out[n] = '\0';
    return out;
}

static int str_is_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r';
}

/* Trim of leading/trailing ASCII whitespace; empty string if all space. */
char *aegis_str_trim(const char *s) {
    if (s == NULL) {
        s = "";
    }
    const char *start = s;
    const char *end = s + strlen(s);
    while (start < end && str_is_space(*start)) {
        start++;
    }
    while (end > start && str_is_space(end[-1])) {
        end--;
    }
    return str_copy_n(start, (size_t)(end - start));
}

/* Split on a non-empty literal delim into a List[String]. The string pieces
 * are fresh heap ids, so the list elements own their bytes. */
int64_t *aegis_str_split(const char *s, const char *delim) {
    int64_t *out = aegis_list_alloc(0);
    if (s == NULL) {
        s = "";
    }
    if (delim == NULL || *delim == '\0') {
        aegis_list_append(out, (int64_t)str_copy_n(s, strlen(s)));
        return out;
    }
    size_t dl = strlen(delim);
    const char *start = s;
    const char *p = s;
    while ((p = strstr(p, delim)) != NULL) {
        size_t len = (size_t)(p - start);
        aegis_list_append(out, (int64_t)str_copy_n(start, len));
        p += dl;
        start = p;
    }
    size_t len = (size_t)(s + strlen(s) - start);
    aegis_list_append(out, (int64_t)str_copy_n(start, len));
    return out;
}

/* Lists the entry names of a directory (unsorted, `.`/`..` omitted) into a
 * fresh List[String] of heap strings, or NULL when the directory cannot be
 * opened. Names are the leaf components, not full paths. */
int64_t *aegis_list_dir(const char *path) {
    if (path == NULL) {
        return NULL;
    }
#ifdef _WIN32
    size_t plen = strlen(path);
    char *pat = (char *)malloc(plen + 3);
    if (pat == NULL) {
        return NULL;
    }
    memcpy(pat, path, plen);
    if (plen > 0 && (path[plen - 1] == '\\' || path[plen - 1] == '/')) {
        pat[plen] = '*';
        pat[plen + 1] = '\0';
    } else {
        pat[plen] = '\\';
        pat[plen + 1] = '*';
        pat[plen + 2] = '\0';
    }
    WIN32_FIND_DATAA fd;
    HANDLE h = FindFirstFileA(pat, &fd);
    free(pat);
    if (h == INVALID_HANDLE_VALUE) {
        return NULL;
    }
    int64_t *out = aegis_list_alloc(0);
    do {
        if (strcmp(fd.cFileName, ".") == 0 || strcmp(fd.cFileName, "..") == 0) {
            continue;
        }
        aegis_list_append(out, (int64_t)str_copy_n(fd.cFileName, strlen(fd.cFileName)));
    } while (FindNextFileA(h, &fd));
    FindClose(h);
    return out;
#else
    DIR *d = opendir(path);
    if (d == NULL) {
        return NULL;
    }
    int64_t *out = aegis_list_alloc(0);
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) {
            continue;
        }
        aegis_list_append(out, (int64_t)str_copy_n(ent->d_name, strlen(ent->d_name)));
    }
    closedir(d);
    return out;
#endif
}

/* String-join over a List[String]: elements are i8* heap strings. */
char *aegis_list_join(int64_t *list, const char *sep) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL) {
        return str_copy_n("", 0);
    }
    list_resync(l);
    size_t n = l->len;
    size_t selen = (sep == NULL) ? 0 : strlen(sep);
    size_t total = 1;
    for (size_t i = 0; i < n; i++) {
        const char *e = (const char *)l->data[i];
        if (e != NULL) {
            total += strlen(e);
        }
    }
    if (n > 0) {
        total += selen * (n - 1);
    }
    char *out = (char *)malloc(total);
    if (out == NULL) {
        return NULL;
    }
    char *w = out;
    for (size_t i = 0; i < n; i++) {
        const char *e = (const char *)l->data[i];
        if (e != NULL) {
            size_t le = strlen(e);
            memcpy(w, e, le);
            w += le;
        }
        if (i + 1 < n) {
            memcpy(w, sep, selen);
            w += selen;
        }
    }
    *w = '\0';
    return out;
}
/* ------------------------------------------------------------------ */
/* M5 networking (TCP) - minimal cross-platform backend transport.    */
/* Blocking only: the HTTP server accepts, reads and answers one       */
/* connection at a time. Handles are heap structs so SOCKET vs fd      */
/* never leaks into the ABI.                                            */
/* ------------------------------------------------------------------ */

#ifdef _WIN32
typedef struct {
    SOCKET s;
    char *buf;
    size_t cap;
    int is_listener;
    int is_udp;
} aegis_sock;

static int g_wsa_init = 0;

static int aegis_tcp_ensure_wsa(void) {
    if (g_wsa_init) return 0;
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return -1;
    g_wsa_init = 1;
    return 0;
}

static void aegis_sock_close(aegis_sock *k) {
    if (k == NULL) return;
    if (k->s != INVALID_SOCKET) closesocket(k->s);
    free(k->buf);
    free(k);
}
#else
#include <sys/socket.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <unistd.h>

typedef struct {
    int fd;
    char *buf;
    size_t cap;
    int is_listener;
    int is_udp;
} aegis_sock;

static void aegis_sock_close(aegis_sock *k) {
    if (k == NULL) return;
    if (k->fd >= 0) close(k->fd);
    free(k->buf);
    free(k);
}
#endif

static aegis_sock *aegis_sock_new(int is_listener) {
    aegis_sock *k = (aegis_sock *)calloc(1, sizeof(aegis_sock));
    if (k == NULL) return NULL;
#ifdef _WIN32
    k->s = INVALID_SOCKET;
#else
    k->fd = -1;
#endif
    k->is_listener = is_listener;
    return k;
}

int64_t aegis_tcp_init(void) {
#ifdef _WIN32
    return aegis_tcp_ensure_wsa() == 0 ? 0 : -1;
#else
    return 0;
#endif
}

/* Resolve host/port to a sockaddr. Numeric IPv4 is tried first (no resolver
 * round trip for 127.0.0.1), then DNS via getaddrinfo. */
static int aegis_tcp_resolve(const char *host, int64_t port, struct sockaddr_in *out) {
    memset(out, 0, sizeof(*out));
    out->sin_family = AF_INET;
    out->sin_port = htons((unsigned short)port);
    if (host == NULL || host[0] == '\0') {
        out->sin_addr.s_addr = htonl(INADDR_ANY);
        return 0;
    }
    if (inet_pton(AF_INET, host, &out->sin_addr) == 1) return 0;
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    hints.ai_socktype = SOCK_STREAM;
    char portbuf[16];
    snprintf(portbuf, sizeof(portbuf), "%d", (int)port);
    if (getaddrinfo(host, portbuf, &hints, &res) != 0 || res == NULL) return -1;
    memcpy(out, res->ai_addr, sizeof(*out));
    freeaddrinfo(res);
    return 0;
}

/* port 0 asks the OS for an ephemeral port; read it back with aegis_tcp_port. */
void *aegis_tcp_listen(const char *host, int64_t port) {
#ifdef _WIN32
    if (aegis_tcp_ensure_wsa() != 0) return NULL;
#else
    (void)0;
#endif
    aegis_sock *k = aegis_sock_new(1);
    if (k == NULL) return NULL;
#ifdef _WIN32
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
#else
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
#endif
    struct sockaddr_in addr;
    if (aegis_tcp_resolve(host, port, &addr) != 0) { aegis_sock_close(k); return NULL; }
#ifdef _WIN32
    if (bind(k->s, (struct sockaddr *)&addr, sizeof(addr)) != 0) { aegis_sock_close(k); return NULL; }
    if (listen(k->s, SOMAXCONN) != 0) { aegis_sock_close(k); return NULL; }
#else
    if (bind(k->fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) { aegis_sock_close(k); return NULL; }
    if (listen(k->fd, 16) != 0) { aegis_sock_close(k); return NULL; }
#endif
    return k;
}

/* The bound port (useful after listening on port 0); -1 on failure. */
int64_t aegis_tcp_port(void *listener) {
    aegis_sock *k = (aegis_sock *)listener;
    if (k == NULL || !k->is_listener) return -1;
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
#ifdef _WIN32
    int alen = (int)sizeof(addr);
    if (getsockname(k->s, (struct sockaddr *)&addr, &alen) != 0) return -1;
#else
    socklen_t alen = (socklen_t)sizeof(addr);
    if (getsockname(k->fd, (struct sockaddr *)&addr, &alen) != 0) return -1;
#endif
    return (int64_t)ntohs(addr.sin_port);
}

/* Client side: connect to a listener. Same blocking model as accept. */
void *aegis_tcp_connect(const char *host, int64_t port) {
    if (host == NULL || host[0] == '\0') return NULL;
#ifdef _WIN32
    if (aegis_tcp_ensure_wsa() != 0) return NULL;
#endif
    aegis_sock *k = aegis_sock_new(0);
    if (k == NULL) return NULL;
    struct sockaddr_in addr;
    if (aegis_tcp_resolve(host, port, &addr) != 0) { aegis_sock_close(k); return NULL; }
#ifdef _WIN32
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
    if (connect(k->s, (struct sockaddr *)&addr, sizeof(addr)) != 0) { aegis_sock_close(k); return NULL; }
#else
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
    if (connect(k->fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) { aegis_sock_close(k); return NULL; }
#endif
    return k;
}

/* Blocks until a peer arrives; NULL when the listener is dead. */
void *aegis_tcp_accept(void *listener) {
    aegis_sock *k = (aegis_sock *)listener;
    if (k == NULL || !k->is_listener) return NULL;
#ifdef _WIN32
    SOCKET cs = accept(k->s, NULL, NULL);
    if (cs == INVALID_SOCKET) return NULL;
    aegis_sock *c = aegis_sock_new(0);
    if (c == NULL) { closesocket(cs); return NULL; }
    c->s = cs;
    return c;
#else
    int fd = accept(k->fd, NULL, NULL);
    if (fd < 0) return NULL;
    aegis_sock *c = aegis_sock_new(0);
    if (c == NULL) { close(fd); return NULL; }
    c->fd = fd;
    return c;
#endif
}

/* Reads up to `max` bytes. Returns a fresh runtime string ("" on EOF or
 * error) so the I4 `-> Str` snapshot copies it and the scratch buffer stays
 * owned by the connection - no per-read leak in the accept loop. */
char *aegis_tcp_recv(void *conn, int64_t max) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || k->is_listener || max <= 0) return str_copy_n("", 0);
    if (k->cap < (size_t)max + 1) {
        char *nb = (char *)realloc(k->buf, (size_t)max + 1);
        if (nb == NULL) return str_copy_n("", 0);
        k->buf = nb;
        k->cap = (size_t)max + 1;
    }
#ifdef _WIN32
    int n = recv(k->s, k->buf, (int)max, 0);
#else
    ssize_t n = recv(k->fd, k->buf, (size_t)max, 0);
#endif
    if (n <= 0) return str_copy_n("", 0);
    return str_copy_n(k->buf, (size_t)n);
}

/* Sends a NUL-terminated buffer; returns bytes written, -1 on error. */
int64_t aegis_tcp_send(void *conn, const char *data) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || k->is_listener || data == NULL) return -1;
    int64_t len = (int64_t)strlen(data);
    if (len == 0) return 0;
    int64_t sent = 0;
    while (sent < len) {
#ifdef _WIN32
        int n = send(k->s, data + sent, (int)(len - sent), 0);
        if (n == SOCKET_ERROR || n == 0) return sent > 0 ? sent : -1;
#else
#ifdef MSG_NOSIGNAL
        ssize_t n = send(k->fd, data + sent, (size_t)(len - sent), MSG_NOSIGNAL);
#else
        ssize_t n = send(k->fd, data + sent, (size_t)(len - sent), 0);
#endif
        if (n <= 0) return sent > 0 ? sent : -1;
#endif
        sent += n;
    }
    return sent;
}

void aegis_tcp_close_conn(void *conn) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || k->is_listener) return;
    aegis_sock_close(k);
}

void aegis_tcp_close_listener(void *listener) {
    aegis_sock *k = (aegis_sock *)listener;
    if (k == NULL || !k->is_listener) return;
    aegis_sock_close(k);
}

/* Socket options, readiness and addressing (Phase A). */
int64_t aegis_tcp_set_nonblocking(void *sock, int64_t mode) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL) return -1;
#ifdef _WIN32
    u_long m = mode ? 1UL : 0UL;
    if (ioctlsocket(k->s, FIONBIO, &m) != 0) return -1;
#else
    int flags = fcntl(k->fd, F_GETFL, 0);
    if (flags < 0) return -1;
    if (mode) flags |= O_NONBLOCK; else flags &= ~O_NONBLOCK;
    if (fcntl(k->fd, F_SETFL, flags) != 0) return -1;
#endif
    return 0;
}

int64_t aegis_tcp_set_timeout(void *sock, int64_t recv_ms, int64_t send_ms) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL) return -1;
#ifdef _WIN32
    DWORD r = (DWORD)(recv_ms < 0 ? 0 : recv_ms);
    DWORD s = (DWORD)(send_ms < 0 ? 0 : send_ms);
    if (setsockopt(k->s, SOL_SOCKET, SO_RCVTIMEO, (const char *)&r, sizeof(r)) != 0) return -1;
    if (setsockopt(k->s, SOL_SOCKET, SO_SNDTIMEO, (const char *)&s, sizeof(s)) != 0) return -1;
#else
    struct timeval rtv, stv;
    rtv.tv_sec = recv_ms / 1000; rtv.tv_usec = (recv_ms % 1000) * 1000;
    stv.tv_sec = send_ms / 1000; stv.tv_usec = (send_ms % 1000) * 1000;
    if (setsockopt(k->fd, SOL_SOCKET, SO_RCVTIMEO, &rtv, sizeof(rtv)) != 0) return -1;
    if (setsockopt(k->fd, SOL_SOCKET, SO_SNDTIMEO, &stv, sizeof(stv)) != 0) return -1;
#endif
    return 0;
}

int64_t aegis_tcp_poll(void *sock, int64_t events, int64_t timeout_ms) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL) return -1;
#ifdef _WIN32
    fd_set rfds, wfds, efds;
    FD_ZERO(&rfds); FD_ZERO(&wfds); FD_ZERO(&efds);
    if (events & 1) FD_SET(k->s, &rfds);
    if (events & 2) FD_SET(k->s, &wfds);
    FD_SET(k->s, &efds);
    struct timeval tv, *ptv = NULL;
    if (timeout_ms >= 0) { tv.tv_sec = timeout_ms / 1000; tv.tv_usec = (timeout_ms % 1000) * 1000; ptv = &tv; }
    int n = select(0, &rfds, &wfds, &efds, ptv);
    if (n < 0) return -1;
    int64_t ready = 0;
    if (FD_ISSET(k->s, &rfds)) ready |= 1;
    if (FD_ISSET(k->s, &wfds)) ready |= 2;
    if (FD_ISSET(k->s, &efds)) ready |= 4;
    return ready;
#else
    struct pollfd pfd;
    pfd.fd = k->fd;
    pfd.events = 0;
    if (events & 1) pfd.events |= POLLIN;
    if (events & 2) pfd.events |= POLLOUT;
    pfd.revents = 0;
    int n = poll(&pfd, 1, (int)(timeout_ms < 0 ? -1 : timeout_ms));
    if (n < 0) return -1;
    int64_t ready = 0;
    if (pfd.revents & POLLIN) ready |= 1;
    if (pfd.revents & POLLOUT) ready |= 2;
    if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) ready |= 4;
    return ready;
#endif
}

int64_t aegis_tcp_peer_name(void *sock, char **out_host, int64_t *out_port) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL) return -1;
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
#ifdef _WIN32
    int alen = (int)sizeof(addr);
    if (getpeername(k->s, (struct sockaddr *)&addr, &alen) != 0) return -1;
#else
    socklen_t alen = (socklen_t)sizeof(addr);
    if (getpeername(k->fd, (struct sockaddr *)&addr, &alen) != 0) return -1;
#endif
    char buf[64];
    if (inet_ntop(AF_INET, &addr.sin_addr, buf, sizeof(buf)) == NULL) return -1;
    if (out_host) *out_host = str_copy_n(buf, strlen(buf));
    if (out_port) *out_port = (int64_t)ntohs(addr.sin_port);
    return 0;
}

int64_t aegis_tcp_shutdown(void *sock, int64_t how) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL) return -1;
    int h = (how == 0) ? 0 : (how == 1 ? 1 : 2);
#ifdef _WIN32
    int wh = (h == 0) ? SD_RECEIVE : (h == 1 ? SD_SEND : SD_BOTH);
    return shutdown(k->s, wh) == 0 ? 0 : -1;
#else
    int wh = (h == 0) ? SHUT_RD : (h == 1 ? SHUT_WR : SHUT_RDWR);
    return shutdown(k->fd, wh) == 0 ? 0 : -1;
#endif
}

/* Thin listener-typed wrappers so Aegis's Handle[TcpListener] can call the
 * same socket helpers without an unsafe cast. */
int64_t aegis_tcp_listener_set_nonblocking(void *sock, int64_t mode) { return aegis_tcp_set_nonblocking(sock, mode); }
int64_t aegis_tcp_listener_set_timeout(void *sock, int64_t recv_ms, int64_t send_ms) { return aegis_tcp_set_timeout(sock, recv_ms, send_ms); }
int64_t aegis_tcp_listener_poll(void *sock, int64_t events, int64_t timeout_ms) { return aegis_tcp_poll(sock, events, timeout_ms); }

/* UDP (Phase B). */
void *aegis_udp_socket(void) {
#ifdef _WIN32
    if (aegis_tcp_ensure_wsa() != 0) return NULL;
#endif
    aegis_sock *k = aegis_sock_new(0);
    if (k == NULL) return NULL;
#ifdef _WIN32
    SOCKET s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
#else
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
#endif
    k->is_udp = 1;
    return k;
}

int64_t aegis_udp_bind(void *sock, const char *host, int64_t port) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL || !k->is_udp) return -1;
    struct sockaddr_in addr;
    if (aegis_tcp_resolve(host, port, &addr) != 0) return -1;
#ifdef _WIN32
    if (bind(k->s, (struct sockaddr *)&addr, sizeof(addr)) != 0) return -1;
#else
    if (bind(k->fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) return -1;
#endif
    return 0;
}

int64_t aegis_udp_sendto(void *sock, const char *data, const char *host, int64_t port) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL || !k->is_udp || data == NULL) return -1;
    struct sockaddr_in addr;
    if (aegis_tcp_resolve(host, port, &addr) != 0) return -1;
    int64_t len = (int64_t)strlen(data);
    if (len == 0) return 0;
#ifdef _WIN32
    int n = sendto(k->s, data, (int)len, 0, (struct sockaddr *)&addr, sizeof(addr));
    return n == SOCKET_ERROR ? -1 : (int64_t)n;
#else
    ssize_t n = sendto(k->fd, data, (size_t)len, 0, (struct sockaddr *)&addr, sizeof(addr));
    return n < 0 ? -1 : (int64_t)n;
#endif
}

int64_t aegis_udp_set_nonblocking(void *sock, int64_t mode) { return aegis_tcp_set_nonblocking(sock, mode); }
int64_t aegis_udp_set_timeout(void *sock, int64_t recv_ms, int64_t send_ms) { return aegis_tcp_set_timeout(sock, recv_ms, send_ms); }
int64_t aegis_udp_poll(void *sock, int64_t events, int64_t timeout_ms) { return aegis_tcp_poll(sock, events, timeout_ms); }
void aegis_udp_close(void *sock) { aegis_sock *k = (aegis_sock *)sock; if (k == NULL || !k->is_udp) return; aegis_sock_close(k); }

char *aegis_udp_recvfrom(void *sock, int64_t max, char **out_host, int64_t *out_port) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL || !k->is_udp || max <= 0) return str_copy_n("", 0);
    if (k->cap < (size_t)max + 1) {
        char *nb = (char *)realloc(k->buf, (size_t)max + 1);
        if (nb == NULL) return str_copy_n("", 0);
        k->buf = nb; k->cap = (size_t)max + 1;
    }
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    socklen_t alen = sizeof(addr);
#ifdef _WIN32
    int n = recvfrom(k->s, k->buf, (int)max, 0, (struct sockaddr *)&addr, (int *)&alen);
#else
    ssize_t n = recvfrom(k->fd, k->buf, (size_t)max, 0, (struct sockaddr *)&addr, &alen);
#endif
    if (n <= 0) return str_copy_n("", 0);
    char buf[64];
    if (inet_ntop(AF_INET, &addr.sin_addr, buf, sizeof(buf)) == NULL) buf[0] = '\0';
    if (out_host) *out_host = str_copy_n(buf, strlen(buf));
    if (out_port) *out_port = (int64_t)ntohs(addr.sin_port);
    return str_copy_n(k->buf, (size_t)n);
}

/* ------------------------------------------------------------------ */
/* WebSocket helpers (Phase D). SHA-1 + base64 for the handshake, plus */
/* minimal (unmasked server / masked client) frame read/write.          */
/* ------------------------------------------------------------------ */
typedef struct { uint32_t state[5]; uint64_t count; unsigned char buffer[64]; } aegis_sha1_ctx;

static void aegis_sha1_init(aegis_sha1_ctx *c) {
    c->state[0]=0x67452301; c->state[1]=0xEFCDAB89; c->state[2]=0x98BADCFE;
    c->state[3]=0x10325476; c->state[4]=0xC3D2E1F0; c->count=0;
}

static void aegis_sha1_transform(aegis_sha1_ctx *c, const unsigned char *data) {
    uint32_t a,b,cc,d,e,w[80],t;
    int i;
    for (i=0;i<16;i++) w[i]=(uint32_t)data[i*4]<<24 | (uint32_t)data[i*4+1]<<16 | (uint32_t)data[i*4+2]<<8 | (uint32_t)data[i*4+3];
    for (i=16;i<80;i++){ t=w[i-3]^w[i-8]^w[i-14]^w[i-16]; w[i]=(t<<1)|(t>>31); }
    a=c->state[0]; b=c->state[1]; cc=c->state[2]; d=c->state[3]; e=c->state[4];
    for (i=0;i<80;i++){
        if (i<20) t=((b&cc)|((~b)&d))+0x5A827999;
        else if (i<40) t=(b^cc^d)+0x6ED9EBA1;
        else if (i<60) t=((b&cc)|(b&d)|(cc&d))+0x8F1BBCDC;
        else t=(b^cc^d)+0xCA62C1D6;
        t+=((a<<5)|(a>>27))+e+w[i];
        e=d; d=cc; cc=(b<<30)|(b>>2); b=a; a=t;
    }
    c->state[0]+=a; c->state[1]+=b; c->state[2]+=cc; c->state[3]+=d; c->state[4]+=e;
}

static void aegis_sha1_update(aegis_sha1_ctx *c, const unsigned char *data, size_t len) {
    size_t i;
    for (i=0;i<len;i++){
        c->buffer[c->count % 64] = data[i];
        c->count++;
        if (c->count % 64 == 0) aegis_sha1_transform(c, c->buffer);
    }
}

static void aegis_sha1_final(aegis_sha1_ctx *c, unsigned char digest[20]) {
    uint64_t bits = c->count * 8;
    size_t idx = c->count % 64;
    c->buffer[idx++] = 0x80;
    if (idx > 56) {
        while (idx < 64) c->buffer[idx++] = 0;
        aegis_sha1_transform(c, c->buffer);
        idx = 0;
    }
    while (idx < 56) c->buffer[idx++] = 0;
    for (int i=7;i>=0;i--) c->buffer[idx++] = (unsigned char)((bits >> (i*8)) & 0xFF);
    aegis_sha1_transform(c, c->buffer);
    for (int i=0;i<5;i++){
        digest[i*4]=(unsigned char)((c->state[i]>>24)&0xFF);
        digest[i*4+1]=(unsigned char)((c->state[i]>>16)&0xFF);
        digest[i*4+2]=(unsigned char)((c->state[i]>>8)&0xFF);
        digest[i*4+3]=(unsigned char)(c->state[i]&0xFF);
    }
}

static const char *aegis_b64enc(const unsigned char *in, size_t len) {
    static const char t[]="ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t outlen = ((len+2)/3)*4;
    char *out = (char *)malloc(outlen+1);
    if (!out) return "";
    size_t i,j=0;
    for (i=0;i<len;i+=3){
        uint32_t v = (uint32_t)in[i]<<16;
        if (i+1<len) v |= (uint32_t)in[i+1]<<8;
        if (i+2<len) v |= (uint32_t)in[i+2];
        out[j++]=t[(v>>18)&63];
        out[j++]=t[(v>>12)&63];
        out[j++]= (i+1<len) ? t[(v>>6)&63] : '=';
        out[j++]= (i+2<len) ? t[v&63] : '=';
    }
    out[outlen]='\0';
    return out;
}

char *aegis_ws_accept_key(const char *key) {
    if (key == NULL) key = "";
    const char *guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    aegis_sha1_ctx c;
    aegis_sha1_init(&c);
    aegis_sha1_update(&c, (const unsigned char *)key, strlen(key));
    aegis_sha1_update(&c, (const unsigned char *)guid, strlen(guid));
    unsigned char digest[20];
    aegis_sha1_final(&c, digest);
    return (char *)aegis_b64enc(digest, 20);
}

int64_t aegis_ws_send_text(void *conn, const char *text) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || text == NULL) return -1;
    size_t len = strlen(text);
    /* build frame in a buffer */
    size_t cap = len + 16;
    unsigned char *buf = (unsigned char *)malloc(cap);
    if (!buf) return -1;
    size_t pos = 0;
    buf[pos++] = 0x81; /* FIN + text */
    if (len < 126) {
        buf[pos++] = (unsigned char)len;
    } else if (len < 65536) {
        buf[pos++] = 126;
        buf[pos++] = (unsigned char)((len>>8)&0xFF);
        buf[pos++] = (unsigned char)(len&0xFF);
    } else {
        free(buf); return -1;
    }
    memcpy(buf+pos, text, len);
    pos += len;
    /* send all */
    int64_t sent = 0;
    while (sent < (int64_t)pos) {
#ifdef _WIN32
        int n = send(k->s, (const char *)buf + sent, (int)(pos - sent), 0);
        if (n == SOCKET_ERROR || n == 0) { free(buf); return sent > 0 ? sent : -1; }
#else
#ifdef MSG_NOSIGNAL
        ssize_t n = send(k->fd, buf + sent, pos - sent, MSG_NOSIGNAL);
#else
        ssize_t n = send(k->fd, buf + sent, pos - sent, 0);
#endif
        if (n <= 0) { free(buf); return sent > 0 ? sent : -1; }
#endif
        sent += n;
    }
    free(buf);
    return sent;
}

/* Read one (possibly fragmented? no) text frame and return its payload. */
char *aegis_ws_recv_text(void *conn, int64_t max) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || max <= 0) return str_copy_n("", 0);
    unsigned char hdr[2];
    /* read 2-byte header */
    int got = 0;
    while (got < 2) {
#ifdef _WIN32
        int n = recv(k->s, (char *)hdr + got, 2 - got, 0);
#else
        ssize_t n = recv(k->fd, hdr + got, 2 - got, 0);
#endif
        if (n <= 0) return str_copy_n("", 0);
        got += (int)n;
    }
    int opcode = hdr[0] & 0x0F;
    int masked = (hdr[1] & 0x80) != 0;
    uint64_t plen = hdr[1] & 0x7F;
    if (plen == 126) {
        unsigned char ext[2];
        got = 0;
        while (got < 2) {
#ifdef _WIN32
            int n = recv(k->s, (char *)ext + got, 2 - got, 0);
#else
            ssize_t n = recv(k->fd, ext + got, 2 - got, 0);
#endif
            if (n <= 0) return str_copy_n("", 0);
            got += (int)n;
        }
        plen = ((uint64_t)ext[0] << 8) | ext[1];
    } else if (plen == 127) {
        /* not supported for v1 */
        return str_copy_n("", 0);
    }
    unsigned char mask[4];
    if (masked) {
        got = 0;
        while (got < 4) {
#ifdef _WIN32
            int n = recv(k->s, (char *)mask + got, 4 - got, 0);
#else
            ssize_t n = recv(k->fd, mask + got, 4 - got, 0);
#endif
            if (n <= 0) return str_copy_n("", 0);
            got += (int)n;
        }
    }
    if (plen > (uint64_t)max) plen = (uint64_t)max;
    char *payload = (char *)malloc((size_t)plen + 1);
    if (!payload) return str_copy_n("", 0);
    size_t total = 0;
    while (total < plen) {
#ifdef _WIN32
        int n = recv(k->s, payload + total, (int)(plen - total), 0);
#else
        ssize_t n = recv(k->fd, payload + total, plen - total, 0);
#endif
        if (n <= 0) { free(payload); return str_copy_n("", 0); }
        total += (size_t)n;
    }
    if (masked) {
        for (size_t i=0;i<plen;i++) payload[i] ^= mask[i % 4];
    }
    payload[plen] = '\0';
    /* handle close */
    if (opcode == 8) { free(payload); return str_copy_n("", 0); }
    return str_copy_n(payload, (size_t)plen);
}

/* ------------------------------------------------------------------ */
/* OS layer: environment, working directory, filesystem mutations,     */
/* process control. Cross-platform (Win32 / POSIX).                    */
/* ------------------------------------------------------------------ */

const char *aegis_os_env_get(const char *name) {
    if (name == NULL) return "";
    const char *v = getenv(name);
    if (v == NULL) return "";
    return v;
}

int64_t aegis_os_env_set(const char *name, const char *value) {
    if (name == NULL || value == NULL) return -1;
#ifdef _WIN32
    return _putenv_s(name, value) == 0 ? 0 : -1;
#else
    return setenv(name, value, 1) == 0 ? 0 : -1;
#endif
}

int64_t aegis_os_env_unset(const char *name) {
    if (name == NULL) return -1;
#ifdef _WIN32
    return _putenv_s(name, "") == 0 ? 0 : -1;
#else
    return unsetenv(name) == 0 ? 0 : -1;
#endif
}

int64_t aegis_os_getcwd(char **out) {
    if (out == NULL) return 0;
    char buf[4096];
#ifdef _WIN32
    if (_getcwd(buf, (int)sizeof(buf)) == NULL) return 0;
#else
    if (getcwd(buf, sizeof(buf)) == NULL) return 0;
#endif
    *out = str_copy_n(buf, strlen(buf));
    return 1;
}

int64_t aegis_os_chdir(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    return _chdir(path) == 0 ? 0 : -1;
#else
    return chdir(path) == 0 ? 0 : -1;
#endif
}

int64_t aegis_os_mkdir(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    if (_mkdir(path) == 0) return 0;
#else
    if (mkdir(path, 0755) == 0) return 0;
#endif
    return -1;
}

int64_t aegis_os_rmdir(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    if (_rmdir(path) == 0) return 0;
#else
    if (rmdir(path) == 0) return 0;
#endif
    return -1;
}

int64_t aegis_os_remove(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    if (_unlink(path) == 0) return 0;
#else
    if (unlink(path) == 0) return 0;
#endif
    return -1;
}

int64_t aegis_os_rename(const char *oldp, const char *newp) {
    if (oldp == NULL || newp == NULL) return -1;
    if (rename(oldp, newp) == 0) return 0;
    return -1;
}

int64_t aegis_os_copy_file(const char *src, const char *dst) {
    if (src == NULL || dst == NULL) return -1;
    FILE *in = fopen(src, "rb");
    if (in == NULL) return -1;
    FILE *out = fopen(dst, "wb");
    if (out == NULL) { fclose(in); return -1; }
    char buf[8192];
    size_t n;
    int ok = 1;
    while ((n = fread(buf, 1, sizeof(buf), in)) > 0) {
        if (fwrite(buf, 1, n, out) != n) { ok = 0; break; }
    }
    if (ferror(in)) ok = 0;
    fclose(in);
    fclose(out);
    return ok ? 0 : -1;
}

int64_t aegis_os_is_dir(const char *path) {
    if (path == NULL) return 0;
#ifdef _WIN32
    struct _stat st;
    if (_stat(path, &st) != 0) return 0;
    return (st.st_mode & _S_IFDIR) ? 1 : 0;
#else
    struct stat st;
    if (stat(path, &st) != 0) return 0;
    return S_ISDIR(st.st_mode) ? 1 : 0;
#endif
}

int64_t aegis_os_is_file(const char *path) {
    if (path == NULL) return 0;
#ifdef _WIN32
    struct _stat st;
    if (_stat(path, &st) != 0) return 0;
    return (st.st_mode & _S_IFREG) ? 1 : 0;
#else
    struct stat st;
    if (stat(path, &st) != 0) return 0;
    return S_ISREG(st.st_mode) ? 1 : 0;
#endif
}

int64_t aegis_os_file_size(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    struct _stat st;
    if (_stat(path, &st) != 0) return -1;
    return (int64_t)st.st_size;
#else
    struct stat st;
    if (stat(path, &st) != 0) return -1;
    return (int64_t)st.st_size;
#endif
}

int64_t aegis_os_file_mtime(const char *path) {
    if (path == NULL) return -1;
#ifdef _WIN32
    struct _stat st;
    if (_stat(path, &st) != 0) return -1;
    return (int64_t)st.st_mtime;
#else
    struct stat st;
    if (stat(path, &st) != 0) return -1;
    return (int64_t)st.st_mtime;
#endif
}

int64_t aegis_os_getpid(void) {
#ifdef _WIN32
    return (int64_t)GetCurrentProcessId();
#else
    return (int64_t)getpid();
#endif
}

int64_t aegis_os_unix_time(void) {
    return (int64_t)time(NULL);
}

const char *aegis_os_path_separator(void) {
#ifdef _WIN32
    return "\\";
#else
    return "/";
#endif
}

/* ------------------------------------------------------------------ */
/* Process execution: run a program, optionally capturing its output.  */
/* ------------------------------------------------------------------ */

#define AEGIS_OS_EXEC_MAX_CAPTURE (1024u * 1024u)

typedef struct {
    char *data;
    size_t len;
    size_t cap;
} os_buf;

static void os_buf_free(os_buf *b) {
    if (b->data != NULL) free(b->data);
    b->data = NULL;
    b->len = 0;
    b->cap = 0;
}

static int os_buf_append(os_buf *b, const char *src, size_t n) {
    if (b->len + n > AEGIS_OS_EXEC_MAX_CAPTURE) {
        if (b->len >= AEGIS_OS_EXEC_MAX_CAPTURE) return 0;
        n = AEGIS_OS_EXEC_MAX_CAPTURE - b->len;
    }
    if (b->len + n + 1 > b->cap) {
        size_t cap = b->cap ? b->cap : 4096;
        while (cap < b->len + n + 1) cap *= 2;
        char *p = (char *)realloc(b->data, cap);
        if (p == NULL) return -1;
        b->data = p;
        b->cap = cap;
    }
    if (n > 0) memcpy(b->data + b->len, src, n);
    b->len += n;
    b->data[b->len] = '\0';
    return 0;
}

static char *g_exec_stdout = NULL;
static char *g_exec_stderr = NULL;
static char *g_exec_error = NULL;

static void os_exec_reset(void) {
    if (g_exec_stdout != NULL) { free(g_exec_stdout); g_exec_stdout = NULL; }
    if (g_exec_stderr != NULL) { free(g_exec_stderr); g_exec_stderr = NULL; }
    if (g_exec_error != NULL) { free(g_exec_error); g_exec_error = NULL; }
}

static void os_exec_set(char **slot, const char *data, size_t len) {
    if (*slot != NULL) { free(*slot); *slot = NULL; }
    *slot = (char *)malloc(len + 1);
    if (*slot == NULL) { *slot = str_copy_n("", 0); return; }
    if (len > 0) memcpy(*slot, data, len);
    (*slot)[len] = '\0';
}

static void os_exec_set_error(const char *msg) {
    if (g_exec_error != NULL) { free(g_exec_error); g_exec_error = NULL; }
    g_exec_error = str_copy_n(msg != NULL ? msg : "", msg != NULL ? strlen(msg) : 0);
}

const char *aegis_os_exec_stdout(void) {
    return g_exec_stdout != NULL ? g_exec_stdout : "";
}

const char *aegis_os_exec_stderr(void) {
    return g_exec_stderr != NULL ? g_exec_stderr : "";
}

const char *aegis_os_exec_error(void) {
    return g_exec_error != NULL ? g_exec_error : "";
}

/* Splits a newline-separated argument blob into a NULL-terminated argv. The
 * program name is argv[0]; empty lines are dropped. An argument therefore
 * cannot contain a newline. */
static char **os_split_args(const char *program, const char *blob, int *out_n) {
    /* slots = program + one segment per '\n'-delimited piece + the NULL
     * terminator. A blob splits into count('\n') + 1 pieces, so the argv needs
     * count('\n') + 3 entries at most. */
    size_t slots = 3;
    if (blob != NULL) {
        for (const char *p = blob; *p != '\0'; p++) {
            if (*p == '\n') slots++;
        }
    }
    char **argv = (char **)calloc(slots, sizeof(char *));
    if (argv == NULL) return NULL;
    argv[0] = str_copy_n(program != NULL ? program : "", program != NULL ? strlen(program) : 0);
    int n = 1;
    if (blob != NULL) {
        const char *start = blob;
        for (const char *p = blob;; p++) {
            if (*p == '\n' || *p == '\0') {
                if (p > start) {
                    argv[n] = str_copy_n(start, (size_t)(p - start));
                    n++;
                }
                if (*p == '\0') break;
                start = p + 1;
            }
        }
    }
    argv[n] = NULL;
    if (out_n != NULL) *out_n = n;
    return argv;
}

static void os_free_argv(char **argv) {
    if (argv == NULL) return;
    for (int i = 0; argv[i] != NULL; i++) free(argv[i]);
    free(argv);
}

#ifdef _WIN32

/* MSVCRT command-line quoting: an argument is left bare unless it is empty
 * or contains a space, a tab, or a quote. A quoted argument wraps the text in
 * double quotes, doubles the backslash runs that precede a quote or end the
 * argument, and escapes the quotes themselves. */
static char *os_win_quote(const char *arg) {
    size_t n = strlen(arg);
    int needs_quote = n == 0 || strchr(arg, ' ') != NULL || strchr(arg, '\t') != NULL
                      || strchr(arg, '"') != NULL;
    if (!needs_quote) return str_copy_n(arg, n);
    char *out = (char *)malloc(n * 2 + 3);
    if (out == NULL) return NULL;
    size_t k = 0;
    out[k++] = '"';
    size_t slashes = 0;
    for (size_t i = 0; i < n; i++) {
        char c = arg[i];
        if (c == '\\') { slashes++; continue; }
        if (c == '"') {
            for (size_t j = 0; j < slashes * 2 + 1; j++) out[k++] = '\\';
            out[k++] = '"';
            slashes = 0;
            continue;
        }
        for (size_t j = 0; j < slashes; j++) out[k++] = '\\';
        slashes = 0;
        out[k++] = c;
    }
    for (size_t j = 0; j < slashes * 2; j++) out[k++] = '\\';
    out[k++] = '"';
    out[k] = '\0';
    return out;
}

static char *os_win_build_cmdline(char **argv) {
    size_t cap = 256;
    for (int i = 0; argv[i] != NULL; i++) cap += strlen(argv[i]) * 2 + 4;
    char *cmd = (char *)malloc(cap);
    if (cmd == NULL) return NULL;
    size_t k = 0;
    for (int i = 0; argv[i] != NULL; i++) {
        if (i > 0) cmd[k++] = ' ';
        char *q = os_win_quote(argv[i]);
        if (q == NULL) { free(cmd); return NULL; }
        size_t ql = strlen(q);
        memcpy(cmd + k, q, ql);
        k += ql;
        free(q);
    }
    cmd[k] = '\0';
    return cmd;
}

/* CreateProcessA does not honour PATH for a bare lpApplicationName, so the
 * program is resolved here: an explicit path is used as-is, a bare name is
 * looked up in the working directory and then in each PATH entry. */
static char *os_win_find_program(const char *program) {
    if (program == NULL || program[0] == '\0') return NULL;
    if (strchr(program, '/') != NULL || strchr(program, '\\') != NULL) {
        if (GetFileAttributesA(program) == INVALID_FILE_ATTRIBUTES) return NULL;
        return str_copy_n(program, strlen(program));
    }
    if (GetFileAttributesA(program) != INVALID_FILE_ATTRIBUTES) {
        return str_copy_n(program, strlen(program));
    }
    const char *path = getenv("Path");
    if (path == NULL) path = getenv("PATH");
    if (path == NULL) return NULL;
    const char *p = path;
    while (*p != '\0') {
        const char *sep = p;
        while (*sep != '\0' && *sep != ';') sep++;
        size_t dlen = (size_t)(sep - p);
        if (dlen > 0 && dlen < 4000) {
            char cand[4096];
            snprintf(cand, sizeof(cand), "%.*s\\%s", (int)dlen, p, program);
            if (GetFileAttributesA(cand) != INVALID_FILE_ATTRIBUTES) {
                return str_copy_n(cand, strlen(cand));
            }
        }
        if (*sep == '\0') break;
        p = sep + 1;
    }
    return NULL;
}

static int64_t os_run_argv(char **argv, int64_t capture) {
    if (argv == NULL || argv[0] == NULL) { os_exec_set_error("no program to run"); return -1; }
    char *cmdline = os_win_build_cmdline(argv);
    if (cmdline == NULL) { os_exec_set_error("out of memory"); return -1; }

    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    HANDLE rOut = NULL, wOut = NULL, rErr = NULL, wErr = NULL;
    if (capture) {
        if (!CreatePipe(&rOut, &wOut, &sa, 0) || !CreatePipe(&rErr, &wErr, &sa, 0)) {
            os_exec_set_error("could not create a pipe for the child process");
            free(cmdline);
            return -1;
        }
        SetHandleInformation(rOut, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(rErr, HANDLE_FLAG_INHERIT, 0);
    }

    STARTUPINFOA si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));

    if (capture) {
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdOutput = wOut;
        si.hStdError = wErr;
        si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    }

    char *resolved = os_win_find_program(argv[0]);
    BOOL ok = CreateProcessA(resolved, cmdline, NULL, NULL, capture ? TRUE : FALSE,
                             CREATE_NO_WINDOW, NULL, NULL, &si, &pi);
    free(cmdline);
    if (resolved != NULL) free(resolved);
    if (!ok) {
        if (capture) {
            CloseHandle(rOut); CloseHandle(wOut);
            CloseHandle(rErr); CloseHandle(wErr);
        }
        char detail[128];
        snprintf(detail, sizeof(detail), "could not start the program (error %lu)", (unsigned long)GetLastError());
        os_exec_set_error(detail);
        return -1;
    }
    if (capture) {
        CloseHandle(wOut);
        CloseHandle(wErr);
    }

    int64_t status = 0;
    if (capture) {
        os_buf out_buf;
        os_buf err_buf;
        memset(&out_buf, 0, sizeof(out_buf));
        memset(&err_buf, 0, sizeof(err_buf));
        HANDLE handles[2];
        os_buf *bufs[2];
        handles[0] = rOut;
        handles[1] = rErr;
        bufs[0] = &out_buf;
        bufs[1] = &err_buf;
        int open_count = 2;
        while (open_count > 0) {
            DWORD avail = 0;
            for (int i = 0; i < 2; i++) {
                if (handles[i] == NULL) continue;
                if (!PeekNamedPipe(handles[i], NULL, 0, NULL, &avail, NULL)) {
                    CloseHandle(handles[i]);
                    handles[i] = NULL;
                    open_count--;
                    continue;
                }
                if (avail > 0) {
                    char tmp[4096];
                    DWORD to_read = avail < sizeof(tmp) ? avail : (DWORD)sizeof(tmp);
                    DWORD got = 0;
                    if (ReadFile(handles[i], tmp, to_read, &got, NULL) && got > 0) {
                        os_buf_append(bufs[i], tmp, (size_t)got);
                    }
                    continue;
                }
            }
            if (WaitForSingleObject(pi.hProcess, 0) != WAIT_OBJECT_0) {
                Sleep(1);
                continue;
            }
            for (int i = 0; i < 2; i++) {
                if (handles[i] == NULL) continue;
                for (;;) {
                    DWORD avail = 0;
                    if (!PeekNamedPipe(handles[i], NULL, 0, NULL, &avail, NULL)) break;
                    if (avail == 0) break;
                    char tmp[4096];
                    DWORD to_read = avail < sizeof(tmp) ? avail : (DWORD)sizeof(tmp);
                    DWORD got = 0;
                    if (!ReadFile(handles[i], tmp, to_read, &got, NULL) || got == 0) break;
                    os_buf_append(bufs[i], tmp, (size_t)got);
                }
                CloseHandle(handles[i]);
                handles[i] = NULL;
                open_count--;
            }
        }
        os_exec_set(&g_exec_stdout, out_buf.data != NULL ? out_buf.data : "", out_buf.len);
        os_exec_set(&g_exec_stderr, err_buf.data != NULL ? err_buf.data : "", err_buf.len);
        os_buf_free(&out_buf);
        os_buf_free(&err_buf);
    }

    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 0;
    if (GetExitCodeProcess(pi.hProcess, &code)) status = (int64_t)code;
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    return status;
}

#else /* POSIX */

static int64_t os_run_argv(char **argv, int64_t capture) {
    if (argv == NULL || argv[0] == NULL) { os_exec_set_error("no program to run"); return -1; }

    int outp[2] = {-1, -1};
    int errp[2] = {-1, -1};
    // The child reports an exec failure (ENOENT/EACCES) back through this pipe
    // instead of relying on the parent observing a closed capture pipe, which
    // races with the child's own exit. The close-on-exec flag makes the write
    // end disappear atomically on a successful exec.
    int errpipe[2] = {-1, -1};
    if (capture) {
        if (pipe(outp) != 0 || pipe(errp) != 0 || pipe(errpipe) != 0) {
            os_exec_set_error("could not create a pipe for the child process");
            if (outp[0] >= 0) { close(outp[0]); close(outp[1]); }
            if (errp[0] >= 0) { close(errp[0]); close(errp[1]); }
            if (errpipe[0] >= 0) { close(errpipe[0]); close(errpipe[1]); }
            return -1;
        }
        fcntl(errpipe[1], F_SETFD, FD_CLOEXEC);
    }

    pid_t pid = fork();
    if (pid < 0) {
        os_exec_set_error("could not fork a child process");
        if (capture) {
            close(outp[0]); close(outp[1]); close(errp[0]); close(errp[1]);
            close(errpipe[0]); close(errpipe[1]);
        }
        return -1;
    }
    if (pid == 0) {
        if (capture) {
            dup2(outp[1], 1);
            dup2(errp[1], 2);
            close(outp[0]); close(outp[1]);
            close(errp[0]); close(errp[1]);
            close(errpipe[0]);
        }
        execvp(argv[0], argv);
        if (capture) {
            int e = errno;
            (void)!write(errpipe[1], &e, sizeof(e));
        }
        _exit(127);
    }

    if (capture) {
        close(outp[1]);
        close(errp[1]);
    }
    close(errpipe[1]);

    // Read the whole capture pipe set while watching for the exec-error report.
    // If the child wrote an errno, exec never happened: report it as a spawn
    // error instead of a process exit.
    int spawn_errno = 0;
    if (capture) {
        os_buf out_buf;
        os_buf err_buf;
        memset(&out_buf, 0, sizeof(out_buf));
        memset(&err_buf, 0, sizeof(err_buf));
        struct pollfd fds[3];
        fds[0].fd = outp[0];
        fds[1].fd = errp[0];
        fds[2].fd = errpipe[0];
        fds[0].events = fds[1].events = fds[2].events = POLLIN;
        int open_count = 3;
        while (open_count > 0) {
            for (int i = 0; i < 3; i++) {
                if (fds[i].fd < 0) continue;
                fds[i].revents = 0;
            }
            int rc = poll(fds, 3, 100);
            if (rc < 0) {
                if (errno == EINTR) continue;
                break;
            }
            for (int i = 0; i < 3; i++) {
                if (fds[i].fd < 0) continue;
                if (fds[i].revents == 0) continue;
                char tmp[4096];
                ssize_t got = read(fds[i].fd, tmp, sizeof(tmp));
                if (got > 0) {
                    if (i == 0) os_buf_append(&out_buf, tmp, (size_t)got);
                    else if (i == 1) os_buf_append(&err_buf, tmp, (size_t)got);
                    else if ((size_t)got >= sizeof(spawn_errno)) memcpy(&spawn_errno, tmp, sizeof(spawn_errno));
                } else if (got == 0) {
                    close(fds[i].fd);
                    fds[i].fd = -1;
                    open_count--;
                }
            }
        }
        for (int i = 0; i < 3; i++) {
            if (fds[i].fd >= 0) close(fds[i].fd);
        }
        os_exec_set(&g_exec_stdout, out_buf.data != NULL ? out_buf.data : "", out_buf.len);
        os_exec_set(&g_exec_stderr, err_buf.data != NULL ? err_buf.data : "", err_buf.len);
        os_buf_free(&out_buf);
        os_buf_free(&err_buf);
    } else {
        close(errpipe[0]);
    }

    int wstatus = 0;
    while (waitpid(pid, &wstatus, 0) < 0) {
        if (errno != EINTR) { os_exec_set_error("could not wait for the child process"); return -1; }
    }
    if (spawn_errno != 0) {
        os_exec_set_error(strerror(spawn_errno));
        return -1;
    }
    if (WIFEXITED(wstatus)) return (int64_t)WEXITSTATUS(wstatus);
    if (WIFSIGNALED(wstatus)) return 128 + (int64_t)WTERMSIG(wstatus);
    return -1;
}

#endif

int64_t aegis_os_exec(const char *program, const char *args_blob, int64_t capture) {
    os_exec_reset();
    int n = 0;
    char **argv = os_split_args(program, args_blob, &n);
    (void)n;
    if (argv == NULL) { os_exec_set_error("out of memory"); return -1; }
    int64_t status = os_run_argv(argv, capture);
    os_free_argv(argv);
    return status;
}

int64_t aegis_os_shell(const char *command, int64_t capture) {
    os_exec_reset();
    if (command == NULL) { os_exec_set_error("no command to run"); return -1; }
    char **argv = NULL;
#ifdef _WIN32
    argv = (char **)calloc(4, sizeof(char *));
    if (argv != NULL) {
        argv[0] = str_copy_n("cmd.exe", 7);
        argv[1] = str_copy_n("/c", 2);
        argv[2] = str_copy_n(command, strlen(command));
        argv[3] = NULL;
    }
#else
    argv = (char **)calloc(4, sizeof(char *));
    if (argv != NULL) {
        argv[0] = str_copy_n("/bin/sh", 7);
        argv[1] = str_copy_n("-c", 2);
        argv[2] = str_copy_n(command, strlen(command));
        argv[3] = NULL;
    }
#endif
    if (argv == NULL) { os_exec_set_error("out of memory"); return -1; }
    int64_t status = os_run_argv(argv, capture);
    os_free_argv(argv);
    return status;
}
