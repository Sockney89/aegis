static _Thread_local int ws_last_close_code = -1;
#ifdef _WIN32
#define _CRT_RAND_S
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
/* SChannel + Crypt32 back the TLS helpers; carry the directives into every
 * object derived from this file as well. */
#pragma comment(lib, "secur32.lib")
#pragma comment(lib, "crypt32.lib")
#pragma comment(lib, "advapi32.lib")
#endif

#include <stdio.h>
#include <stdlib.h>
#ifndef _WIN32
#include <sys/random.h>
#endif
#include <string.h>
#include <stdint.h>
#include <limits.h>
#include <math.h>
#include <errno.h>
#include <time.h>
#ifdef _WIN32
#include <direct.h>
#include <io.h>
#include <sys/stat.h>
#include <process.h>
#else
#include <pthread.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <dirent.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <poll.h>
#include <fcntl.h>
#include <sys/file.h>
#include <sys/inotify.h>
#endif

/* ------------------------------------------------------------------ */
/* S9: SIMD ASCII fast paths. SSE2 is the x86_64 baseline; other       */
/* targets keep the scalar path. Only byte-wise ASCII work is         */
/* vectorized - multi-byte code points still go through utf8_decode.  */
/* ------------------------------------------------------------------ */
#if defined(__SSE2__) || defined(_M_X64) || defined(_M_AMD64)
#include <emmintrin.h>
#define AEGIS_HAVE_SSE2 1
#else
#define AEGIS_HAVE_SSE2 0
#endif

/* Length of the ASCII prefix of p[0..n) (bytes with the high bit clear). */
static size_t ascii_prefix_len(const char *p, size_t n) {
    size_t i = 0;
#if AEGIS_HAVE_SSE2
    for (; i + 16 <= n; i += 16) {
        __m128i v = _mm_loadu_si128((const __m128i *)(const void *)(p + i));
        unsigned m = (unsigned)_mm_movemask_epi8(v);
        if (m != 0) return i + (size_t)__builtin_ctz(m);
    }
#endif
    while (i < n && ((unsigned char)p[i] & 0x80) == 0) i++;
    return i;
}

/* Does an ASCII run contain any byte the case map would change? */
static int ascii_needs_case(const char *p, size_t n, int upper) {
    size_t i = 0;
#if AEGIS_HAVE_SSE2
    const __m128i lo = _mm_set1_epi8((char)(upper ? 'a' - 1 : 'A' - 1));
    const __m128i hi = _mm_set1_epi8((char)(upper ? 'z' + 1 : 'Z' + 1));
    for (; i + 16 <= n; i += 16) {
        __m128i v = _mm_loadu_si128((const __m128i *)(const void *)(p + i));
        __m128i m = _mm_and_si128(_mm_cmpgt_epi8(v, lo), _mm_cmpgt_epi8(hi, v));
        if (_mm_movemask_epi8(m) != 0) return 1;
    }
#endif
    for (; i < n; i++) {
        unsigned char c = (unsigned char)p[i];
        if (upper ? (c >= 'a' && c <= 'z') : (c >= 'A' && c <= 'Z')) return 1;
    }
    return 0;
}

/* Copy an ASCII run applying simple case mapping (0 = lower, 1 = upper). */
static void ascii_copy_case(const char *src, char *dst, size_t n, int upper) {
    size_t i = 0;
#if AEGIS_HAVE_SSE2
    const __m128i bit = _mm_set1_epi8(0x20);
    const __m128i lo = _mm_set1_epi8((char)(upper ? 'a' - 1 : 'A' - 1));
    const __m128i hi = _mm_set1_epi8((char)(upper ? 'z' + 1 : 'Z' + 1));
    for (; i + 16 <= n; i += 16) {
        __m128i v = _mm_loadu_si128((const __m128i *)(const void *)(src + i));
        __m128i m = _mm_and_si128(_mm_cmpgt_epi8(v, lo), _mm_cmpgt_epi8(hi, v));
        v = _mm_xor_si128(v, _mm_and_si128(m, bit));
        _mm_storeu_si128((__m128i *)(void *)(dst + i), v);
    }
#endif
    for (; i < n; i++) {
        char c = src[i];
        if (upper) {
            if (c >= 'a' && c <= 'z') c = (char)(c - 32);
        } else {
            if (c >= 'A' && c <= 'Z') c = (char)(c + 32);
        }
        dst[i] = c;
    }
}

/* ------------------------------------------------------------------ */
/* S5: string type (aegis_str). 24-byte header {len, hash} with the    */
/* bytes inline at (char *)(s + 1) - one allocation per string, no     */
/* SSO (the struct itself is always heap-allocated, so a tail buffer   */
/* dominates an inline buf). len makes .length() O(1); hash caches the */
/* 64-bit FNV-1a the Map uses for string keys; data is always          */
/* NUL-terminated at data[len] for the C ABI. Strings are never freed. */
/* Foundation only in S5.1: struct + helpers coexist with the legacy   */
/* char* API; codegen switches over in S5.2.                           */
/* ------------------------------------------------------------------ */
typedef struct aegis_str {
    uint64_t len;   /* byte length */
    uint64_t hash;  /* cached fnv1a_bytes result; 0 = uncomputed */
    char    *data;  /* len bytes + NUL at data[len] (bytes at s+1) */
} aegis_str;
_Static_assert(sizeof(aegis_str) == 24, "aegis_str header must be 24 bytes");

static uint64_t fnv1a_bytes(uint64_t h, const unsigned char *p, size_t n);

/* R-5.1 prototype: thread-local arena stack. While a region is active,
   string, view and box allocations are bump-allocated from it and freed in
   one shot at pop. Nothing in the stdlib exposes push/pop - only benchmark
   fixtures that consume every region value declare the externs, so no
   escaping value can dangle. */
static void fault_report(const char *kind, const char *detail);

typedef struct aegis_region_block {
    struct aegis_region_block *next;
    size_t used;
    size_t cap;
} aegis_region_block;

typedef struct aegis_region {
    struct aegis_region *prev;
    aegis_region_block *head;
    size_t block_size;
    size_t bytes;
} aegis_region;

static _Thread_local aegis_region *g_region = NULL;

#define AEGIS_REGION_DEFAULT_BLOCK (64 * 1024)
#define AEGIS_REGION_MAX_BYTES ((size_t)1 << 32)

static void *region_alloc(size_t n) {
    aegis_region *r = g_region;
    if (r == NULL) return NULL;
    if (n == 0) n = 1;
    n = (n + 15) & ~(size_t)15;
    if (r->bytes + n > AEGIS_REGION_MAX_BYTES) {
        fault_report("oom", "region limit exceeded");
        abort();
    }
    aegis_region_block *b = r->head;
    if (b == NULL || b->cap - b->used < n) {
        size_t cap = r->block_size;
        if (cap < n) cap = n;
        aegis_region_block *nb =
            (aegis_region_block *)malloc(sizeof(aegis_region_block) + cap);
        if (nb == NULL) {
            fault_report("oom", "region block alloc failed");
            abort();
        }
        nb->next = b;
        nb->used = 0;
        nb->cap = cap;
        r->head = nb;
        b = nb;
    }
    void *p = (char *)(b + 1) + b->used;
    b->used += n;
    r->bytes += n;
    return p;
}

int64_t aegis_region_push(void) {
    aegis_region *r = (aegis_region *)malloc(sizeof(aegis_region));
    if (r == NULL) {
        fault_report("oom", "region alloc failed");
        abort();
    }
    r->prev = g_region;
    r->head = NULL;
    r->block_size = AEGIS_REGION_DEFAULT_BLOCK;
    r->bytes = 0;
    g_region = r;
    return 1;
}

int64_t aegis_region_pop(void) {
    aegis_region *r = g_region;
    if (r == NULL) {
        fault_report("contract", "region pop without push");
        abort();
    }
    g_region = r->prev;
    aegis_region_block *b = r->head;
    while (b != NULL) {
        aegis_region_block *next = b->next;
        free(b);
        b = next;
    }
    free(r);
    return 0;
}

int64_t aegis_region_bytes(void) {
    return g_region != NULL ? (int64_t)g_region->bytes : 0;
}

/* R-5.3 promotion: while a value is deep-copied out of a region, suspend the
   arena so every allocation in the copy lands on the global heap. */
void *aegis_region_suspend(void) {
    void *prev = g_region;
    g_region = NULL;
    return prev;
}

void aegis_region_resume(void *prev) {
    g_region = (aegis_region *)prev;
}

/* Shared empty string: NULL/empty producers return this instead of
   allocating. hash writes on it are benign (idempotent). */
static aegis_str g_aegis_str_empty = {0, 0, ""};

static aegis_str *aegis_str_alloc(size_t n) {
    if (n > SIZE_MAX - sizeof(aegis_str) - 1) {
        fprintf(stderr, "AEGIS: string size overflow\n");
        return NULL;
    }
    aegis_str *s = g_region != NULL
        ? (aegis_str *)region_alloc(sizeof(aegis_str) + n + 1)
        : (aegis_str *)malloc(sizeof(aegis_str) + n + 1);
    if (s == NULL) return NULL;
    s->len = n;
    s->hash = 0;
    s->data = (char *)(s + 1);
    s->data[n] = '\0';
    return s;
}

size_t aegis_str_len2(const aegis_str *s) {
    if (s == NULL) return 0;
    return (size_t)s->len;
}

uint64_t aegis_str_hash2(aegis_str *s) {
    if (s == NULL) s = &g_aegis_str_empty;
    uint64_t cached = __atomic_load_n(&s->hash, __ATOMIC_RELAXED);
    if (cached != 0) return cached;
    uint64_t h = fnv1a_bytes(1469598103934665603ULL,
                             (const unsigned char *)(s->data ? s->data : ""),
                             (size_t)s->len);
    if (h == 0) h = 1;
    __atomic_store_n(&s->hash, h, __ATOMIC_RELAXED);
    return h;
}

/* Kept as a no-op symbol: strings are immutable and never freed (S5/S6
   policy - views borrow their parent's bytes), so freeing one would
   invalidate every alias. */
void aegis_str_free(aegis_str *s) {
    (void)s;
}

aegis_str *aegis_str_from_bytes(const char *src, size_t n) {
    if (n == 0) return &g_aegis_str_empty;
    aegis_str *s = aegis_str_alloc(n);
    if (s == NULL) return NULL;
    if (src != NULL) memcpy(s->data, src, n);
    s->data[n] = '\0';
    return s;
}

/* R-5.3: deep-copy a string (or view) out of the active region. Views copy
   their bytes, never the parent header - the parent may live in the region.
   Always returns a fresh global string; NULL stays NULL. */
aegis_str *aegis_str_promote(aegis_str *s) {
    if (s == NULL) return NULL;
    void *prev = aegis_region_suspend();
    aegis_str *out = aegis_str_from_bytes(s->data, (size_t)s->len);
    aegis_region_resume(prev);
    return out;
}

aegis_str *aegis_str_from_cstr2(const char *c) {
    if (c == NULL || c[0] == '\0') return &g_aegis_str_empty;
    return aegis_str_from_bytes(c, strlen(c));
}

/* Raw byte pointer for length-based ops: no copy, no termination check.
   Callers must use s->len (or str_bytes + len) and never walk to NUL. */
static const char *str_bytes(const aegis_str *s) {
    return (s != NULL && s->data != NULL) ? s->data : "";
}

/* Termination-guaranteeing view for NUL-walking consumers (C boundary via
   codegen, fopen paths, strtod, regex, fprintf). Owned strings and suffix
   views are already terminated and return borrowed bytes; an interior view
   (S6) has a foreign byte at data[len], so a NUL-terminated snapshot is
   materialized (leaked like every other string, per the never-free policy). */
const char *aegis_str_data(const aegis_str *s) {
    if (s == NULL || s->data == NULL) return "";
    if (s->data[s->len] == '\0') return s->data;
    aegis_str *copy = aegis_str_from_bytes(s->data, s->len);
    return (copy != NULL) ? copy->data : "";
}

/* S6.2: zero-copy view over `base[0..len)`. The header is a fresh 24-byte
   allocation, the bytes are borrowed from the parent - safe because strings
   are never freed, so every parent outlives its views (views of views keep
   pointing into the original allocation). The byte at data[len] may be
   foreign (interior slice), which is why NUL consumers must go through
   aegis_str_data. */
static aegis_str *str_view(const char *base, size_t len) {
    if (len == 0) return &g_aegis_str_empty;
    aegis_str *v = g_region != NULL
        ? (aegis_str *)region_alloc(sizeof(aegis_str))
        : (aegis_str *)malloc(sizeof(aegis_str));
    if (v == NULL) return NULL;
    v->len = len;
    v->hash = 0;
    v->data = (char *)base;
    return v;
}

/* Lexicographic byte order over known lengths (strcmp semantics for
   NUL-terminated content; embedded NULs compare by full length, which
   matches what map_keys_eq already did). NULL reads as empty. */
static int aegis_str_cmp(const aegis_str *a, const aegis_str *b) {
    const char *ad = a && a->data ? a->data : "";
    const char *bd = b && b->data ? b->data : "";
    size_t an = a ? (size_t)a->len : 0;
    size_t bn = b ? (size_t)b->len : 0;
    size_t n = an < bn ? an : bn;
    int c = n == 0 ? 0 : memcmp(ad, bd, n);
    if (c != 0) return c < 0 ? -1 : 1;
    if (an == bn) return 0;
    return an < bn ? -1 : 1;
}

static int aegis_str_eq_content(const aegis_str *a, const aegis_str *b) {
    return aegis_str_cmp(a, b) == 0;
}

/* Interned one-byte strings: s[i] / chr(n) hand these out instead of
   allocating. Strings are immutable and never freed, so static storage is
   safe; the lazy init writes identical values from any thread (benign race,
   same policy as the lazy hash cache). Storage is (byte, NUL) pairs so the
   data[len] == '\0' invariant holds even for byte 0. */
static char g_byte_chars[512];
static aegis_str g_byte_strs[256];
static int g_byte_strs_state = 0; /* 0 uninit, 1 initializing, 2 ready (accessed atomically) */

static aegis_str *byte_str(unsigned char b) {
    if (__atomic_load_n(&g_byte_strs_state, __ATOMIC_ACQUIRE) != 2) {
        int expected = 0;
        if (__atomic_compare_exchange_n(&g_byte_strs_state, &expected, 1, 0,
                                       __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
            for (int i = 0; i < 256; i++) {
                g_byte_chars[i * 2] = (char)i;
                g_byte_chars[i * 2 + 1] = '\0';
                g_byte_strs[i].len = 1;
                g_byte_strs[i].hash = 0;
                g_byte_strs[i].data = &g_byte_chars[i * 2];
            }
            __atomic_store_n(&g_byte_strs_state, 2, __ATOMIC_RELEASE);
        } else {
            while (__atomic_load_n(&g_byte_strs_state, __ATOMIC_ACQUIRE) != 2) { }
        }
    }
    return &g_byte_strs[b];
}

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

/* ------------------------------------------------------------------ */
/* Contract assertions and fault reporting                             */
/*                                                                    */
/* Every fatal runtime path funnels through fault_report so the       */
/* report is consistent and still works under OOM (fixed buffers).    */
/* A fault never resumes: the process (or supervised worker) dies.    */
/* ------------------------------------------------------------------ */

static _Thread_local volatile int g_fault_reported = 0;
static _Thread_local char g_fault_context[512];

/* Optional request/operation context printed with a fault. */
void aegis_fault_context(const char *s) {
    size_t n = 0;
    if (s != NULL) {
        while (s[n] != '\0' && n + 1 < sizeof(g_fault_context)) n++;
        memcpy(g_fault_context, s, n);
    }
    g_fault_context[n] = '\0';
}

static void fault_report(const char *kind, const char *detail) {
    g_fault_reported = 1;
    fflush(stdout);
    fprintf(stderr, "AEGIS FAULT [%s] %s\n", kind, detail);
    if (g_fault_context[0] != '\0') fprintf(stderr, "  context: %s\n", g_fault_context);
    fflush(stderr);
}

void aegis_fault_div_zero(void) {
    fault_report("division_by_zero", "integer division by zero");
    abort();
}

void aegis_print_exit_error_str(const aegis_str *s) {
    fprintf(stderr, "AEGIS MAIN ERROR: %s\n", aegis_str_data(s));
    fflush(stderr);
}

void aegis_print_exit_error_int(int64_t v) {
    fprintf(stderr, "AEGIS MAIN ERROR: %lld\n", (long long)v);
    fflush(stderr);
}

void aegis_fault_div_overflow(void) {
    fault_report("overflow", "integer overflow in INT_MIN / -1");
    abort();
}

/* One checked integer division/remainder for every integer width. `l`/`r`
   arrive sign- or zero-extended to 64 bits; `width` and `is_signed` describe
   the original type so the overflow edge is detected at that width. */
int64_t aegis_checked_div(int64_t l, int64_t r, int64_t width, int64_t is_signed, int64_t is_rem) {
    if (r == 0) {
        fault_report("division_by_zero", "integer division by zero");
        abort();
    }
    if (is_signed) {
        int64_t min = (width >= 64) ? INT64_MIN : -((int64_t)1 << (width - 1));
        if (width >= 1 && width <= 64 && l == min && r == -1) {
            fault_report("overflow", "integer overflow in INT_MIN / -1");
            abort();
        }
        return is_rem ? (l % r) : (l / r);
    }
    uint64_t ul = (uint64_t)l, ur = (uint64_t)r;
    return (int64_t)(is_rem ? (ul % ur) : (ul / ur));
}

#ifdef _WIN32
static LONG WINAPI aegis_crash_filter(EXCEPTION_POINTERS *ep) {
    if (!g_fault_reported) {
        DWORD code = (ep != NULL && ep->ExceptionRecord != NULL) ? ep->ExceptionRecord->ExceptionCode : 0;
        void *addr = (ep != NULL && ep->ExceptionRecord != NULL) ? ep->ExceptionRecord->ExceptionAddress : NULL;
        fprintf(stderr, "AEGIS RUNTIME CRASH: exception 0x%08lx at %p\n", (unsigned long)code, addr);
        void *frames[32];
        USHORT n = CaptureStackBackTrace(0, 32, frames, NULL);
        for (USHORT i = 0; i < n; i++) fprintf(stderr, "  #%u %p\n", (unsigned)i, frames[i]);
        if (g_fault_context[0] != '\0') fprintf(stderr, "  context: %s\n", g_fault_context);
        fflush(stderr);
    }
    return EXCEPTION_EXECUTE_HANDLER;
}

void aegis_install_crash_handler(void) {
    SetUnhandledExceptionFilter(aegis_crash_filter);
}
#else
#include <signal.h>
#include <execinfo.h>

static void aegis_crash_handler(int sig) {
    if (!g_fault_reported) {
        const char *name = sig == SIGSEGV ? "SIGSEGV"
            : sig == SIGFPE ? "SIGFPE"
            : sig == SIGABRT ? "SIGABRT"
            : sig == SIGBUS ? "SIGBUS"
            : sig == SIGILL ? "SIGILL" : "signal";
        char head[192];
        int n = snprintf(head, sizeof(head), "AEGIS RUNTIME CRASH: %s (%d)\n", name, sig);
        if (n > 0) {
            ssize_t w = write(2, head, (size_t)n);
            (void)w;
        }
        if (g_fault_context[0] != '\0') {
            ssize_t w = write(2, "  context: ", 11);
            (void)w;
            w = write(2, g_fault_context, strlen(g_fault_context));
            (void)w;
            w = write(2, "\n", 1);
            (void)w;
        }
        void *frames[32];
        int fn = backtrace(frames, 32);
        backtrace_symbols_fd(frames, fn, 2);
    }
    signal(sig, SIG_DFL);
    raise(sig);
}

void aegis_install_crash_handler(void) {
    static char altstack[32768];
    stack_t ss;
    memset(&ss, 0, sizeof(ss));
    ss.ss_sp = altstack;
    ss.ss_size = sizeof(altstack);
    sigaltstack(&ss, NULL);
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = aegis_crash_handler;
    sa.sa_flags = SA_ONSTACK | SA_RESETHAND;
    sigemptyset(&sa.sa_mask);
    sigaction(SIGSEGV, &sa, NULL);
    sigaction(SIGFPE, &sa, NULL);
    sigaction(SIGABRT, &sa, NULL);
    sigaction(SIGBUS, &sa, NULL);
    sigaction(SIGILL, &sa, NULL);
}
#endif

void aegis_assert_fail(const aegis_str *msg) {
    fault_report("contract", aegis_str_data(msg));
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
    int64_t elem_kind; /* 0 none, 1 List, 2 Map, 3 String, 4 Env, 5 Box */
} aegis_list;

/* Slot element kinds, shared by containers and closure environments.
   Releasing a slot dispatches on the kind so a container can be destroyed
   recursively. Unknown kinds (0) are never released - leaks, never a
   double free. */
#define AEGIS_SLOT_NONE   0
#define AEGIS_SLOT_LIST   1
#define AEGIS_SLOT_MAP    2
#define AEGIS_SLOT_STR    3
#define AEGIS_SLOT_ENV    4
#define AEGIS_SLOT_BOX    5

void aegis_list_release(int64_t *list);
void aegis_list_retain(int64_t *list);
void aegis_map_release(int64_t *map);
void aegis_map_retain(int64_t *map);
void aegis_env_release(int64_t *env);
void aegis_env_retain(int64_t *env);
void aegis_box_retain(void *p);
void aegis_box_release(void *p);

static void slot_retain(int64_t kind, int64_t v) {
    if (v == 0) return;
    if (kind == AEGIS_SLOT_LIST) aegis_list_retain((int64_t *)(intptr_t)v);
    else if (kind == AEGIS_SLOT_MAP) aegis_map_retain((int64_t *)(intptr_t)v);
    else if (kind == AEGIS_SLOT_ENV) aegis_env_retain((int64_t *)(intptr_t)v);
    else if (kind == AEGIS_SLOT_BOX) aegis_box_retain((void *)(intptr_t)v);
}

static void slot_release(int64_t kind, int64_t v) {
    if (v == 0) return;
    if (kind == AEGIS_SLOT_LIST) aegis_list_release((int64_t *)(intptr_t)v);
    else if (kind == AEGIS_SLOT_MAP) aegis_map_release((int64_t *)(intptr_t)v);
    else if (kind == AEGIS_SLOT_ENV) aegis_env_release((int64_t *)(intptr_t)v);
    else if (kind == AEGIS_SLOT_BOX) aegis_box_release((void *)(intptr_t)v);
}

static void list_grow(aegis_list *l, size_t need) {
    if (need <= l->cap)
        return;
    size_t cap = l->cap ? l->cap : 8;
    while (cap < need)
        cap *= 2;
    int64_t *nd = (int64_t *)realloc(l->data, cap * sizeof(int64_t));
    if (nd == NULL) {
        fault_report("oom", "list grow failed");
        abort();
    }
    l->data = nd;
    l->cap = cap;
}

/* Allocate the backing array for a new list. The caller owns one
 * reference (rc = 1). `kind` describes what the slots hold so the list
 * can release them when it dies (0 = unknown, never released). */
int64_t *aegis_list_alloc_typed(int64_t n, int64_t kind) {
    if (n < 0) {
        char detail[64];
        snprintf(detail, sizeof(detail), "negative list size %lld", (long long)n);
        fault_report("invalid_handle", detail);
        abort();
    }
    aegis_list *l = (aegis_list *)malloc(sizeof(aegis_list));
    if (l == NULL) {
        fault_report("oom", "list alloc failed");
        abort();
    }
    l->len = (size_t)n;
    l->cap = (size_t)n;
    if (n == 0) {
        l->data = NULL;
    } else {
        l->data = (int64_t *)calloc((size_t)n, sizeof(int64_t));
        if (l->data == NULL) {
            fault_report("oom", "list data alloc failed");
            abort();
        }
    }
    l->rc = 1;
    l->elem_kind = kind;
    return (int64_t *)l;
}

int64_t *aegis_list_alloc(int64_t n) {
    return aegis_list_alloc_typed(n, AEGIS_SLOT_NONE);
}

/* Set (or correct) the element kind after a runtime helper produced the
 * list. Conservative: only called with a kind the static type proves. */
void aegis_list_set_kind(int64_t *list, int64_t kind) {
    aegis_list *l = (aegis_list *)list;
    if (l != NULL) l->elem_kind = kind;
}

/* Composite values (Named structs and enum payloads) stored in slots are
 * heap-boxed so the box outlives the source frame. Boxes are refcounted and
 * carry the generated drop function for their payload, so a box dies when
 * its last slot reference dies. */
#define AEGIS_BOX_MAGIC 0x4145474953424F58ULL /* "AEGISBOX" */

typedef struct {
    uint64_t magic;
    int64_t rc;
    void (*drop)(void *payload);
    int64_t arena; /* 1 when the region owns the storage (never free it here) */
    /* R-5.3: deep-copy of the payload for region promotion (NULL = the
       frontend proved this payload can never be promoted). */
    void (*copy)(void *payload);
    int64_t size;
} aegis_box_hdr;

void *aegis_box_alloc(int64_t n, void (*drop)(void *), void (*copy)(void *)) {
    aegis_box_hdr *h;
    int64_t arena = 0;
    if (g_region != NULL) {
        h = (aegis_box_hdr *)region_alloc(sizeof(aegis_box_hdr) + (size_t)n);
        arena = 1;
    } else {
        h = (aegis_box_hdr *)malloc(sizeof(aegis_box_hdr) + (size_t)n);
    }
    if (h == NULL) {
        fault_report("oom", "box alloc failed");
        abort();
    }
    h->magic = AEGIS_BOX_MAGIC;
    h->rc = 1;
    h->drop = drop;
    h->arena = arena;
    h->copy = copy;
    h->size = n;
    return (void *)(h + 1);
}

/* A pointer without the box magic is a stack struct handed in as an rvalue;
 * the slot borrows it exactly as before, so nothing is retained. */
void aegis_box_retain(void *p) {
    if (p == NULL) return;
    aegis_box_hdr *h = (aegis_box_hdr *)p - 1;
    if (h->magic != AEGIS_BOX_MAGIC) return;
#ifdef _WIN32
    InterlockedIncrement64((LONGLONG *)&h->rc);
#else
    __atomic_add_fetch(&h->rc, 1, __ATOMIC_SEQ_CST);
#endif
}

void aegis_box_release(void *p) {
    if (p == NULL) return;
    aegis_box_hdr *h = (aegis_box_hdr *)p - 1;
    if (h->magic != AEGIS_BOX_MAGIC) return;
    int64_t rc;
#ifdef _WIN32
    rc = InterlockedDecrement64((LONGLONG *)&h->rc);
#else
    rc = __atomic_sub_fetch(&h->rc, 1, __ATOMIC_SEQ_CST);
#endif
    if (rc == 0) {
        h->magic = 0;
        if (h->drop != NULL) h->drop(p);
        if (!h->arena) free(h);
    } else if (rc < 0) {
        fault_report("invalid_handle", "box double release");
    }
}

/* Releases the list's own slot array and bookkeeping, plus one reference
   per slot element (by elem_kind). Callers retain ownership of anything they
   copied out; unknown kinds are never released. */
void aegis_list_free(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL)
        return;
    if (l->data != NULL) {
        for (size_t i = 0; i < l->len; i++)
            slot_release(l->elem_kind, l->data[i]);
    }
    free(l->data);
    free(l);
}

/* ARC: retain a reference to a shared list handle. */
void aegis_list_retain(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL)
        return;
#ifdef _WIN32
    InterlockedIncrement64((LONGLONG *)&l->rc);
#else
    __atomic_add_fetch(&l->rc, 1, __ATOMIC_SEQ_CST);
#endif
}

/* ARC: drop one reference; free when it reaches zero. */
void aegis_list_release(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL)
        return;
    int64_t rc;
#ifdef _WIN32
    rc = InterlockedDecrement64((LONGLONG *)&l->rc);
#else
    rc = __atomic_sub_fetch(&l->rc, 1, __ATOMIC_SEQ_CST);
#endif
    if (rc == 0) {
        l->rc = -1; /* poison to catch double-release */
        aegis_list_free(list);
    } else if (rc < 0) {
        fprintf(stderr, "AEGIS: list double-release detected\n");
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
    if (l == NULL) {
        fault_report("null_handle", "list is null");
        abort();
    }
    if (l->data == NULL) {
        if (l->len == 0) {
            l->cap = 0;
            return;
        }
        l->data = (int64_t *)calloc(l->len, sizeof(int64_t));
        if (l->data == NULL) {
            fault_report("oom", "list resync alloc failed");
            abort();
        }
        l->cap = l->len;
        return;
    }
    if (l->cap < l->len) {
        size_t cap = l->cap ? l->cap : 8;
        while (cap < l->len)
            cap *= 2;
        int64_t *nd = (int64_t *)realloc(l->data, cap * sizeof(int64_t));
        if (nd == NULL) {
            fault_report("oom", "list resync grow failed");
            abort();
        }
        /* zero-initialise the new slots */
        for (size_t i = l->cap; i < cap; i++)
            nd[i] = 0;
        l->data = nd;
        l->cap = cap;
    }
}

void aegis_list_set(int64_t *list, int64_t i, int64_t v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    if (i < 0 || (size_t)i >= l->len) {
        char detail[128];
        snprintf(detail, sizeof(detail), "list index %lld out of bounds (len %zu)",
                 (long long)i, l->len);
        fault_report("bounds", detail);
        abort();
    }
    slot_release(l->elem_kind, l->data[i]);
    l->data[i] = v;
}

int64_t aegis_list_get(int64_t *list, int64_t i) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    if (i < 0 || (size_t)i >= l->len) {
        char detail[128];
        snprintf(detail, sizeof(detail), "list index %lld out of bounds (len %zu)",
                 (long long)i, l->len);
        fault_report("bounds", detail);
        abort();
    }
    return l->data[i];
}

/* Non-aborting index: writes the element and returns 1 when in bounds. */
int64_t aegis_list_try_get(int64_t *list, int64_t i, int64_t *out) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL || out == NULL || i < 0)
        return 0;
    list_resync(l);
    if ((size_t)i >= l->len)
        return 0;
    *out = l->data[i];
    return 1;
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

/* Content-based membership for List[Str]: a slot is an aegis_str*, and
   pointer equality would only match interned literals (split/trim views
   would never match an equal literal). */
int64_t aegis_list_contains_str(int64_t *list, const aegis_str *v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    for (size_t i = 0; i < l->len; i++) {
        if (aegis_str_eq_content((const aegis_str *)(intptr_t)l->data[i], v))
            return 1;
    }
    return 0;
}

int64_t aegis_list_index_of_str(int64_t *list, const aegis_str *v) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    for (size_t i = 0; i < l->len; i++) {
        if (aegis_str_eq_content((const aegis_str *)(intptr_t)l->data[i], v))
            return (int64_t)i;
    }
    return -1;
}

/* Fresh reversed copy of `list`. */
int64_t *aegis_list_reverse(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc_typed((int64_t)l->len, l->elem_kind);
    aegis_list *o = (aegis_list *)out;
    for (size_t i = 0; i < l->len; i++) {
        int64_t v = l->data[l->len - 1 - i];
        slot_retain(l->elem_kind, v);
        o->data[i] = v;
    }
    return out;
}

/* Forward decls: dedupe uses the map runtime as a seen-set (W3.2); the
   definitions live in the Map section below. */
int64_t *aegis_map_alloc(int64_t n);
int64_t aegis_map_set(int64_t *m, int64_t kind, int64_t a, int64_t b, int64_t v);
int64_t aegis_map_contains(int64_t *m, int64_t kind, int64_t a, int64_t b);
void aegis_map_release(int64_t *m);

/* Fresh copy of `list` with duplicate elements removed, keeping the first
 * occurrence (order-preserving, O(n)). Equality is slot equality - the
 * map's kind-1 keys compare `a` bitwise, exactly the previous nested-loop
 * semantics for Int/Bool/Handle elements. */
int64_t *aegis_list_dedupe(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc_typed((int64_t)l->len, l->elem_kind);
    aegis_list *o = (aegis_list *)out;
    int64_t *seen = aegis_map_alloc(0);
    size_t n = 0;
    for (size_t i = 0; i < l->len; i++) {
        int64_t slot = l->data[i];
        if (aegis_map_contains(seen, 1, slot, 0)) continue;
        aegis_map_set(seen, 1, slot, 0, 1);
        slot_retain(l->elem_kind, slot);
        o->data[n++] = slot;
    }
    o->len = n;
    aegis_map_release(seen);
    return out;
}

/* Dedupe a List[Str] by string content (not pointer identity), O(n): the
   map's kind-3 keys hash through the cached aegis_str hash and compare
   with aegis_str_eq_content - the same equality the nested loop used.
   Keys borrow the element strings (strings are never freed). */
int64_t *aegis_list_dedupe_str(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc_typed((int64_t)l->len, l->elem_kind);
    aegis_list *o = (aegis_list *)out;
    int64_t *seen = aegis_map_alloc(0);
    size_t n = 0;
    for (size_t i = 0; i < l->len; i++) {
        const aegis_str *s = (const aegis_str *)l->data[i];
        int64_t len = s ? (int64_t)s->len : 0;
        if (aegis_map_contains(seen, 3, (int64_t)(intptr_t)s, len)) continue;
        aegis_map_set(seen, 3, (int64_t)(intptr_t)s, len, 1);
        o->data[n++] = l->data[i];
    }
    o->len = n;
    aegis_map_release(seen);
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
    if (captures < 0) {
        char detail[64];
        snprintf(detail, sizeof(detail), "negative env captures %lld", (long long)captures);
        fault_report("invalid_handle", detail);
        abort();
    }
    aegis_env *e = (aegis_env *)malloc(sizeof(aegis_env));
    if (e == NULL) {
        fault_report("oom", "closure env alloc failed");
        abort();
    }
    e->n = captures + 1;
    e->slots = (int64_t *)calloc((size_t)e->n, sizeof(int64_t));
    if (e->slots == NULL) {
        fault_report("oom", "closure env slots alloc failed");
        abort();
    }
    e->kinds = (int64_t *)calloc((size_t)e->n, sizeof(int64_t));
    if (e->kinds == NULL) {
        fault_report("oom", "closure env kinds alloc failed");
        abort();
    }
    e->rc = 1;
    return (int64_t *)e;
}

void aegis_env_retain(int64_t *env) {
    if (env != NULL) {
#ifdef _WIN32
        InterlockedIncrement64((LONGLONG *)&env_of(env)->rc);
#else
        __atomic_add_fetch(&env_of(env)->rc, 1, __ATOMIC_SEQ_CST);
#endif
    }
}

void aegis_map_release(int64_t *map);

void aegis_env_release(int64_t *env) {
    if (env == NULL)
        return;
    aegis_env *e = env_of(env);
    int64_t rc;
#ifdef _WIN32
    rc = InterlockedDecrement64((LONGLONG *)&e->rc);
#else
    rc = __atomic_sub_fetch(&e->rc, 1, __ATOMIC_SEQ_CST);
#endif
    if (rc == 0) {
        for (int64_t i = 1; i < e->n; i++) {
            int64_t v = e->slots[i];
            if (e->kinds[i] == 1)
                aegis_list_release((int64_t *)(intptr_t)v);
            else if (e->kinds[i] == 2)
                aegis_map_release((int64_t *)(intptr_t)v);
            else if (e->kinds[i] == 4)
                aegis_env_release((int64_t *)(intptr_t)v);
            else if (e->kinds[i] == 5)
                aegis_box_release((void *)(intptr_t)v);
        }
        free(e->slots);
        free(e->kinds);
        free(e);
    } else if (rc < 0) {
        fault_report("invalid_handle", "closure env double release");
    }
}

/* Tag capture slot `i` (1 List, 2 Map, 3 String/never-freed, 4 closure; 0 scalar).
   Strings need no retain/release; env release drops references for kinds 1, 2, 4. */
void aegis_env_tag(int64_t *env, int64_t i, int64_t kind) {
    aegis_env *e = env_of(env);
    if (i < 0 || i >= e->n) {
        char detail[96];
        snprintf(detail, sizeof(detail), "closure slot %lld out of range (n %lld)", (long long)i, (long long)e->n);
        fault_report("closure_slot", detail);
        abort();
    }
    e->kinds[i] = kind;
}

int64_t aegis_env_get(int64_t *env, int64_t i) {
    aegis_env *e = env_of(env);
    if (i < 0 || i >= e->n) {
        char detail[96];
        snprintf(detail, sizeof(detail), "closure slot %lld out of range (n %lld)", (long long)i, (long long)e->n);
        fault_report("closure_slot", detail);
        abort();
    }
    return e->slots[i];
}

void aegis_env_set(int64_t *env, int64_t i, int64_t v) {
    aegis_env *e = env_of(env);
    if (i < 0 || i >= e->n) {
        char detail[96];
        snprintf(detail, sizeof(detail), "closure slot %lld out of range (n %lld)", (long long)i, (long long)e->n);
        fault_report("closure_slot", detail);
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

static void **aegis_registry_keys = NULL;
static int64_t **aegis_registry_envs = NULL;
static size_t aegis_registry_cap = 0;
static size_t aegis_registry_count = 0;

#ifdef _WIN32
static SRWLOCK g_registry_lock = SRWLOCK_INIT;
static void registry_lock(void) { AcquireSRWLockExclusive(&g_registry_lock); }
static void registry_unlock(void) { ReleaseSRWLockExclusive(&g_registry_lock); }
#else
static pthread_mutex_t g_registry_lock = PTHREAD_MUTEX_INITIALIZER;
static void registry_lock(void) { pthread_mutex_lock(&g_registry_lock); }
static void registry_unlock(void) { pthread_mutex_unlock(&g_registry_lock); }
#endif

void aegis_registry_set(void *thunk, int64_t *env) {
    registry_lock();
    for (size_t i = 0; i < aegis_registry_count; i++) {
        if (aegis_registry_keys[i] == thunk) {
            aegis_registry_envs[i] = env;
            registry_unlock();
            return;
        }
    }
    if (aegis_registry_count == aegis_registry_cap) {
        size_t ncap = aegis_registry_cap ? aegis_registry_cap * 2 : 64;
        void **nk = (void **)realloc(aegis_registry_keys, ncap * sizeof(*nk));
        int64_t **ne = (int64_t **)realloc(aegis_registry_envs, ncap * sizeof(*ne));
        if (nk == NULL || ne == NULL) {
            registry_unlock();
            fault_report("oom", "callback registry grow failed");
            abort();
        }
        aegis_registry_keys = nk;
        aegis_registry_envs = ne;
        aegis_registry_cap = ncap;
    }
    aegis_registry_keys[aegis_registry_count] = thunk;
    aegis_registry_envs[aegis_registry_count] = env;
    aegis_registry_count++;
    registry_unlock();
}

int64_t *aegis_registry_get(void *thunk) {
    registry_lock();
    for (size_t i = 0; i < aegis_registry_count; i++) {
        if (aegis_registry_keys[i] == thunk) {
            int64_t *env = aegis_registry_envs[i];
            registry_unlock();
            return env;
        }
    }
    registry_unlock();
    return NULL;
}

typedef int64_t (*aegis_call1_fn)(int64_t env, int64_t a);
typedef int64_t (*aegis_call2_fn)(int64_t env, int64_t a, int64_t b);

int64_t *aegis_list_map(int64_t *list, int64_t env, aegis_call1_fn f) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    /* The result element type is the closure's return type; codegen sets
       the kind after the call when it is a releasable class. */
    int64_t *out = aegis_list_alloc_typed((int64_t)l->len, AEGIS_SLOT_NONE);
    aegis_list *o = (aegis_list *)out;
    for (size_t i = 0; i < l->len; i++)
        o->data[i] = f(env, l->data[i]);
    return out;
}

int64_t *aegis_list_filter(int64_t *list, int64_t env, aegis_call1_fn pred) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    int64_t *out = aegis_list_alloc_typed(0, l->elem_kind);
    for (size_t i = 0; i < l->len; i++) {
        if (pred(env, l->data[i])) {
            slot_retain(l->elem_kind, l->data[i]);
            aegis_list_append(out, l->data[i]);
        }
    }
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

/* Returns a fresh sorted copy (value semantics: the input is untouched).
   Stable bottom-up mergesort with the comparator as a parameter: a
   comparator may itself sort another list, so no shared state. */
static void sort_merge(const int64_t *src, int64_t *dst, size_t lo, size_t mid,
                       size_t hi, int64_t env, aegis_call2_fn cmp) {
    size_t i = lo, j = mid, k = lo;
    while (i < mid && j < hi) {
        if (cmp(env, src[j], src[i]) < 0) dst[k++] = src[j++];
        else dst[k++] = src[i++];
    }
    while (i < mid) dst[k++] = src[i++];
    while (j < hi) dst[k++] = src[j++];
}

int64_t *aegis_list_sort_copy(int64_t *list, int64_t env, aegis_call2_fn cmp) {
    aegis_list *l = (aegis_list *)list;
    list_resync(l);
    size_t n = l->len;
    int64_t *out = aegis_list_alloc_typed((int64_t)n, l->elem_kind);
    aegis_list *o = (aegis_list *)out;
    for (size_t i = 0; i < n; i++) {
        slot_retain(l->elem_kind, l->data[i]);
        o->data[i] = l->data[i];
    }
    if (n < 2 || cmp == NULL) return out;
    int64_t *tmp = (int64_t *)malloc(n * sizeof(int64_t));
    if (tmp == NULL) {
        fault_report("oom", "sort scratch alloc failed");
        abort();
    }
    int64_t *src = o->data;
    int64_t *dst = tmp;
    for (size_t width = 1; width < n; width *= 2) {
        for (size_t lo = 0; lo < n; lo += 2 * width) {
            size_t mid = lo + width < n ? lo + width : n;
            size_t hi = lo + 2 * width < n ? lo + 2 * width : n;
            if (mid >= hi) {
                memcpy(dst + lo, src + lo, (hi - lo) * sizeof(int64_t));
            } else {
                sort_merge(src, dst, lo, mid, hi, env, cmp);
            }
        }
        int64_t *t = src;
        src = dst;
        dst = t;
    }
    if (src != o->data) memcpy(o->data, src, n * sizeof(int64_t));
    free(tmp);
    return out;
}

/* ------------------------------------------------------------------ */
/* String helpers (literals are static, so these only compare)        */
/* ------------------------------------------------------------------ */

int64_t aegis_str_eq(const aegis_str *a, const aegis_str *b) {
    return aegis_str_eq_content(a, b) ? 1 : 0;
}

int64_t aegis_str_lt(const aegis_str *a, const aegis_str *b) {
    return aegis_str_cmp(a, b) < 0 ? 1 : 0;
}

int64_t aegis_str_gt(const aegis_str *a, const aegis_str *b) {
    return aegis_str_cmp(a, b) > 0 ? 1 : 0;
}

int64_t aegis_str_len(const aegis_str *a) {
    if (a == NULL) return 0;
    return (int64_t)a->len;
}

/* ord: byte value of the first character (0 for empty / NULL). */
int64_t aegis_str_ord(const aegis_str *a) {
    if (a == NULL || a->len == 0 || a->data == NULL) return 0;
    return (int64_t)(unsigned char)a->data[0];
}

/* chr: a one-character string holding byte n (clamped to 0..255). */
aegis_str *aegis_str_chr(int64_t n) {
    if (n < 0) n = 0;
    if (n > 255) n = 255;
    return byte_str((unsigned char)n);
}

/* SHA-256 + HMAC-SHA256 (minimal, self-contained). Returns hex strings. */
/* SHA-256 (standard implementation) */
/* SHA-256 (reference implementation) */
#ifdef _WIN32
#include <bcrypt.h>
#pragma comment(lib, "bcrypt.lib")
#endif

/* Cross-platform one-shot SHA-256 / HMAC-SHA256. Implemented below (the
   Windows BCrypt and POSIX OpenSSL paths live together in the H5 section);
   declared here so the crypto builtins above can use them. */
static int aegis_sha256_bytes(const void *data, size_t len, unsigned char out[32]);
static int aegis_hmac_sha256_bytes(const void *key, size_t klen, const void *data, size_t dlen, unsigned char out[32]);

static aegis_str *hex_str32(const unsigned char *bytes) {
    static const char hex[] = "0123456789abcdef";
    char out[65];
    for (int i = 0; i < 32; i++) {
        out[i*2] = hex[bytes[i] >> 4];
        out[i*2+1] = hex[bytes[i] & 0x0f];
    }
    out[64] = '\0';
    return aegis_str_from_bytes(out, 64);
}

aegis_str *aegis_sha256_hex(const aegis_str *data) {
    const char *d = str_bytes(data);
    size_t dlen = data ? (size_t)data->len : 0;
    unsigned char hash[32];
    if (aegis_sha256_bytes(d, dlen, hash) != 0) return aegis_str_from_bytes("", 0);
    return hex_str32(hash);
}

aegis_str *aegis_hmac_sha256_hex(const aegis_str *key, const aegis_str *data) {
    const char *kd = str_bytes(key);
    const char *dd = str_bytes(data);
    size_t klen = key ? (size_t)key->len : 0;
    size_t dlen = data ? (size_t)data->len : 0;
    unsigned char mac[32];
    if (aegis_hmac_sha256_bytes(kd, klen, dd, dlen, mac) != 0) return aegis_str_from_bytes("", 0);
    return hex_str32(mac);
}

/* AES-GCM: BCrypt on Windows, OpenSSL EVP (dlopen'd) on POSIX. */
#ifndef _WIN32
#include <dlfcn.h>

/* Defined later in the file; the POSIX GCM path needs random nonces. */
int64_t aegis_secure_rand(void);

static void *g_gcm_lib = NULL;
static void *(*g_EVP_CIPHER_CTX_new)(void) = NULL;
static void (*g_EVP_CIPHER_CTX_free)(void *) = NULL;
static const void *(*g_EVP_aes_256_gcm)(void) = NULL;
static int (*g_EVP_EncryptInit_ex)(void *, const void *, void *, const unsigned char *, const unsigned char *) = NULL;
static int (*g_EVP_EncryptUpdate)(void *, unsigned char *, int *, const unsigned char *, int) = NULL;
static int (*g_EVP_EncryptFinal_ex)(void *, unsigned char *, int *) = NULL;
static int (*g_EVP_DecryptInit_ex)(void *, const void *, void *, const unsigned char *, const unsigned char *) = NULL;
static int (*g_EVP_DecryptUpdate)(void *, unsigned char *, int *, const unsigned char *, int) = NULL;
static int (*g_EVP_DecryptFinal_ex)(void *, unsigned char *, int *) = NULL;
static int (*g_EVP_CIPHER_CTX_ctrl)(void *, int, int, void *) = NULL;

#define EVP_CTRL_GCM_SET_IVLEN 0x9
#define EVP_CTRL_GCM_GET_TAG 0x10
#define EVP_CTRL_GCM_SET_TAG 0x11

/* Resolve the EVP entry points once; 0 when libcrypto is unavailable. */
static int gcm_ready(void) {
    if (g_gcm_lib == (void *)-1) return 0;
    if (g_gcm_lib != NULL) return 1;
    g_gcm_lib = dlopen("libcrypto.so.3", RTLD_NOW | RTLD_LOCAL);
    if (g_gcm_lib == NULL) g_gcm_lib = dlopen("libcrypto.so.1.1", RTLD_NOW | RTLD_LOCAL);
    if (g_gcm_lib == NULL) g_gcm_lib = dlopen("libcrypto.so", RTLD_NOW | RTLD_LOCAL);
    if (g_gcm_lib == NULL) {
        g_gcm_lib = (void *)-1;
        return 0;
    }
    g_EVP_CIPHER_CTX_new = (void *(*)(void))dlsym(g_gcm_lib, "EVP_CIPHER_CTX_new");
    g_EVP_CIPHER_CTX_free = (void (*)(void *))dlsym(g_gcm_lib, "EVP_CIPHER_CTX_free");
    g_EVP_aes_256_gcm = (const void *(*)(void))dlsym(g_gcm_lib, "EVP_aes_256_gcm");
    g_EVP_EncryptInit_ex = (int (*)(void *, const void *, void *, const unsigned char *, const unsigned char *))dlsym(g_gcm_lib, "EVP_EncryptInit_ex");
    g_EVP_EncryptUpdate = (int (*)(void *, unsigned char *, int *, const unsigned char *, int))dlsym(g_gcm_lib, "EVP_EncryptUpdate");
    g_EVP_EncryptFinal_ex = (int (*)(void *, unsigned char *, int *))dlsym(g_gcm_lib, "EVP_EncryptFinal_ex");
    g_EVP_DecryptInit_ex = (int (*)(void *, const void *, void *, const unsigned char *, const unsigned char *))dlsym(g_gcm_lib, "EVP_DecryptInit_ex");
    g_EVP_DecryptUpdate = (int (*)(void *, unsigned char *, int *, const unsigned char *, int))dlsym(g_gcm_lib, "EVP_DecryptUpdate");
    g_EVP_DecryptFinal_ex = (int (*)(void *, unsigned char *, int *))dlsym(g_gcm_lib, "EVP_DecryptFinal_ex");
    g_EVP_CIPHER_CTX_ctrl = (int (*)(void *, int, int, void *))dlsym(g_gcm_lib, "EVP_CIPHER_CTX_ctrl");
    if (g_EVP_CIPHER_CTX_new == NULL || g_EVP_CIPHER_CTX_free == NULL || g_EVP_aes_256_gcm == NULL
        || g_EVP_EncryptInit_ex == NULL || g_EVP_EncryptUpdate == NULL || g_EVP_EncryptFinal_ex == NULL
        || g_EVP_DecryptInit_ex == NULL || g_EVP_DecryptUpdate == NULL || g_EVP_DecryptFinal_ex == NULL
        || g_EVP_CIPHER_CTX_ctrl == NULL) {
        g_gcm_lib = (void *)-1;
        return 0;
    }
    return 1;
}

/* 32-byte key from SHA-256(key) hex (same derivation as the Windows path). */
static void gcm_key_bytes(const aegis_str *key, unsigned char out[32]) {
    aegis_str *kh = aegis_sha256_hex(key);
    const char *khd = str_bytes(kh);
    for (int i = 0; i < 32; i++) {
        unsigned int b = 0;
        sscanf(khd + i * 2, "%2x", &b);
        out[i] = (unsigned char)b;
    }
}

static void gcm_hex(const unsigned char *p, size_t n, char *out, size_t *pos) {
    for (size_t i = 0; i < n; i++) *pos += (size_t)sprintf(out + *pos, "%02x", p[i]);
}
#endif

/* AES-GCM (Windows BCrypt) */
aegis_str *aegis_aes_gcm_encrypt(const aegis_str *key, const aegis_str *plaintext) {
    const char *ptd = str_bytes(plaintext);
    size_t ptlen = plaintext ? (size_t)plaintext->len : 0;
#ifdef _WIN32
    /* derive 32-byte key from SHA-256(key) */
    aegis_str *kh = aegis_sha256_hex(key);
    const char *khd = str_bytes(kh);
    unsigned char keybytes[32];
    for (int i = 0; i < 32; i++) { unsigned int b; sscanf(khd + i*2, "%2x", &b); keybytes[i] = (unsigned char)b; }
    unsigned char nonce[12];
    BCryptGenRandom(NULL, nonce, 12, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    BCRYPT_ALG_HANDLE hAlg = NULL;
    BCryptOpenAlgorithmProvider(&hAlg, BCRYPT_AES_ALGORITHM, NULL, 0);
    BCryptSetProperty(hAlg, BCRYPT_CHAINING_MODE, (PUCHAR)BCRYPT_CHAIN_MODE_GCM, sizeof(BCRYPT_CHAIN_MODE_GCM), 0);
    BCRYPT_KEY_HANDLE hKey = NULL;
    BCryptGenerateSymmetricKey(hAlg, &hKey, NULL, 0, keybytes, 32, 0);
    unsigned char *ct = (unsigned char *)malloc(ptlen ? ptlen : 1);
    unsigned char tag[16];
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO info;
    BCRYPT_INIT_AUTH_MODE_INFO(info);
    info.pbNonce = nonce;
    info.cbNonce = 12;
    info.pbTag = tag;
    info.cbTag = 16;
    ULONG outlen = 0;
    BCryptEncrypt(hKey, (PUCHAR)ptd, (ULONG)ptlen, &info, NULL, 0, ct, (ULONG)ptlen, &outlen, 0);
    BCryptDestroyKey(hKey);
    BCryptCloseAlgorithmProvider(hAlg, 0);
    /* hex encode nonce + ct + tag */
    size_t total = 12 + ptlen + 16;
    char *out = (char *)malloc(total*2 + 1);
    size_t pos = 0;
    for (size_t i = 0; i < 12; i++) pos += sprintf(out + pos, "%02x", nonce[i]);
    for (size_t i = 0; i < ptlen; i++) pos += sprintf(out + pos, "%02x", ct[i]);
    for (size_t i = 0; i < 16; i++) pos += sprintf(out + pos, "%02x", tag[i]);
    out[pos] = '\0';
    free(ct);
    aegis_str *res = aegis_str_from_bytes(out, pos);
    free(out);
    return res;
#else
    if (!gcm_ready()) return NULL;
    unsigned char keybytes[32];
    gcm_key_bytes(key, keybytes);
    unsigned char nonce[12];
    int64_t r1 = aegis_secure_rand();
    int64_t r2 = aegis_secure_rand();
    memcpy(nonce, &r1, 8);
    memcpy(nonce + 8, &r2, 4);
    unsigned char *ct = (unsigned char *)malloc(ptlen ? ptlen : 1);
    unsigned char tag[16];
    void *ctx = g_EVP_CIPHER_CTX_new();
    if (ctx == NULL) { free(ct); return NULL; }
    int outl = 0, tmpl = 0;
    g_EVP_EncryptInit_ex(ctx, g_EVP_aes_256_gcm(), NULL, NULL, NULL);
    g_EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_SET_IVLEN, 12, NULL);
    g_EVP_EncryptInit_ex(ctx, NULL, NULL, keybytes, nonce);
    if (ptlen > 0) g_EVP_EncryptUpdate(ctx, ct, &outl, (const unsigned char *)ptd, (int)ptlen);
    g_EVP_EncryptFinal_ex(ctx, ct + outl, &tmpl);
    g_EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_GET_TAG, 16, tag);
    g_EVP_CIPHER_CTX_free(ctx);
    size_t total = 12 + ptlen + 16;
    char *out = (char *)malloc(total * 2 + 1);
    size_t pos = 0;
    gcm_hex(nonce, 12, out, &pos);
    gcm_hex(ct, ptlen, out, &pos);
    gcm_hex(tag, 16, out, &pos);
    out[pos] = '\0';
    free(ct);
    aegis_str *res = aegis_str_from_bytes(out, pos);
    free(out);
    return res;
#endif
}

aegis_str *aegis_aes_gcm_decrypt(const aegis_str *key, const aegis_str *hexcipher) {
#ifdef _WIN32
    const char *hd = str_bytes(hexcipher);
    size_t hexlen = hexcipher ? (size_t)hexcipher->len : 0;
    aegis_str *kh = aegis_sha256_hex(key);
    const char *khd = str_bytes(kh);
    unsigned char keybytes[32];
    for (int i = 0; i < 32; i++) { unsigned int b; sscanf(khd + i*2, "%2x", &b); keybytes[i] = (unsigned char)b; }
    if (hexlen < (12+16)*2) return NULL;
    size_t ptlen = (hexlen/2) - 12 - 16;
    unsigned char nonce[12], tag[16];
    unsigned char *ct = (unsigned char *)malloc(ptlen ? ptlen : 1);
    for (size_t i = 0; i < 12; i++) { unsigned int b; sscanf(hd + i*2, "%2x", &b); nonce[i] = (unsigned char)b; }
    for (size_t i = 0; i < ptlen; i++) { unsigned int b; sscanf(hd + (12+i)*2, "%2x", &b); ct[i] = (unsigned char)b; }
    for (size_t i = 0; i < 16; i++) { unsigned int b; sscanf(hd + (12+ptlen+i)*2, "%2x", &b); tag[i] = (unsigned char)b; }
    BCRYPT_ALG_HANDLE hAlg = NULL;
    BCryptOpenAlgorithmProvider(&hAlg, BCRYPT_AES_ALGORITHM, NULL, 0);
    BCryptSetProperty(hAlg, BCRYPT_CHAINING_MODE, (PUCHAR)BCRYPT_CHAIN_MODE_GCM, sizeof(BCRYPT_CHAIN_MODE_GCM), 0);
    BCRYPT_KEY_HANDLE hKey = NULL;
    BCryptGenerateSymmetricKey(hAlg, &hKey, NULL, 0, keybytes, 32, 0);
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO info;
    BCRYPT_INIT_AUTH_MODE_INFO(info);
    info.pbNonce = nonce; info.cbNonce = 12;
    info.pbTag = tag; info.cbTag = 16;
    unsigned char *pt = (unsigned char *)malloc(ptlen + 1);
    ULONG outlen = 0;
    NTSTATUS st = BCryptDecrypt(hKey, ct, (ULONG)ptlen, &info, NULL, 0, pt, (ULONG)ptlen, &outlen, 0);
    BCryptDestroyKey(hKey);
    BCryptCloseAlgorithmProvider(hAlg, 0);
    free(ct);
    if (st != 0) { free(pt); return NULL; }
    aegis_str *res = aegis_str_from_bytes((const char *)pt, ptlen);
    free(pt);
    return res;
#else
    if (!gcm_ready()) return NULL;
    const char *hd = str_bytes(hexcipher);
    size_t hexlen = hexcipher ? (size_t)hexcipher->len : 0;
    if (hexlen < (12 + 16) * 2 || hexlen % 2 != 0) return NULL;
    unsigned char keybytes[32];
    gcm_key_bytes(key, keybytes);
    size_t ptlen = (hexlen / 2) - 12 - 16;
    unsigned char nonce[12], tag[16];
    unsigned char *ct = (unsigned char *)malloc(ptlen ? ptlen : 1);
    for (size_t i = 0; i < 12; i++) { unsigned int b; sscanf(hd + i*2, "%2x", &b); nonce[i] = (unsigned char)b; }
    for (size_t i = 0; i < ptlen; i++) { unsigned int b; sscanf(hd + (12+i)*2, "%2x", &b); ct[i] = (unsigned char)b; }
    for (size_t i = 0; i < 16; i++) { unsigned int b; sscanf(hd + (12+ptlen+i)*2, "%2x", &b); tag[i] = (unsigned char)b; }
    unsigned char *pt = (unsigned char *)malloc(ptlen + 1);
    void *ctx = g_EVP_CIPHER_CTX_new();
    if (ctx == NULL) { free(ct); free(pt); return NULL; }
    int outl = 0, tmpl = 0;
    g_EVP_DecryptInit_ex(ctx, g_EVP_aes_256_gcm(), NULL, NULL, NULL);
    g_EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_SET_IVLEN, 12, NULL);
    g_EVP_DecryptInit_ex(ctx, NULL, NULL, keybytes, nonce);
    if (ptlen > 0) g_EVP_DecryptUpdate(ctx, pt, &outl, ct, (int)ptlen);
    g_EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_SET_TAG, 16, tag);
    int okv = g_EVP_DecryptFinal_ex(ctx, pt + outl, &tmpl);
    g_EVP_CIPHER_CTX_free(ctx);
    free(ct);
    if (okv <= 0) { free(pt); return NULL; }
    aegis_str *res = aegis_str_from_bytes((const char *)pt, ptlen);
    free(pt);
    return res;
#endif
}

/* Simple backtracking regex matcher. Returns 1 on full match. */
/* ------------------------------------------------------------------ */
/* Regex engine. The pattern compiles to a tiny AST (node pool) and a  */
/* backtracking matcher runs it with capture slots and a step budget,  */
/* so pathological patterns fail closed instead of hanging.           */
/* Byte-oriented: classes and escapes are ASCII, `.` is one byte.      */
/* ------------------------------------------------------------------ */

#define RX_MAX_GROUPS 10
#define RX_MAX_NODES 1024
#define RX_STEP_BUDGET 1000000L

typedef enum {
    RX_CHAR,
    RX_ANY,
    RX_CLASS,
    RX_START,
    RX_END,
    RX_GROUP,
    RX_SEQ,
    RX_ALT,
    RX_REPEAT,
} rx_kind;

typedef struct rx_node rx_node;
struct rx_node {
    rx_kind kind;
    unsigned char ch;
    unsigned char cls[32];
    int group;
    int greedy;
    int min;
    int max;
    rx_node *a;
    rx_node *b;
};

typedef struct {
    rx_node nodes[RX_MAX_NODES];
    int n;
    int ngroups;
    int bad;
} rx_prog;

typedef struct {
    const char *text;
    long len;
    int ngroups;
    long gs[RX_MAX_GROUPS];
    long ge[RX_MAX_GROUPS];
    long steps;
} rx_ctx;

static rx_node *rx_new(rx_prog *pr, rx_kind k) {
    if (pr->n >= RX_MAX_NODES) {
        pr->bad = 1;
        return &pr->nodes[0];
    }
    rx_node *node = &pr->nodes[pr->n++];
    memset(node, 0, sizeof(*node));
    node->kind = k;
    return node;
}

static void rx_class_set(unsigned char cls[32], int c) {
    cls[c >> 3] = (unsigned char)(cls[c >> 3] | (1u << (c & 7)));
}

static int rx_class_has(const unsigned char cls[32], int c) {
    return (cls[c >> 3] >> (c & 7)) & 1;
}

/* Fill a class bitmap for \d \w \s and their negations; 0 = not a class. */
static int rx_escape_class(int e, unsigned char cls[32]) {
    int lower = (e == 'd' || e == 'w' || e == 's');
    int upper = (e == 'D' || e == 'W' || e == 'S');
    if (!lower && !upper) return 0;
    int base = lower ? e : (e - 'A' + 'a');
    memset(cls, 0, 32);
    if (base == 'd') {
        for (int c = '0'; c <= '9'; c++) rx_class_set(cls, c);
    } else if (base == 'w') {
        for (int c = '0'; c <= '9'; c++) rx_class_set(cls, c);
        for (int c = 'a'; c <= 'z'; c++) rx_class_set(cls, c);
        for (int c = 'A'; c <= 'Z'; c++) rx_class_set(cls, c);
        rx_class_set(cls, '_');
    } else {
        rx_class_set(cls, ' ');
        rx_class_set(cls, '\t');
        rx_class_set(cls, '\n');
        rx_class_set(cls, '\r');
    }
    if (upper) {
        for (int i = 0; i < 32; i++) cls[i] = (unsigned char)~cls[i];
    }
    return 1;
}

static int rx_escape_char(int e) {
    switch (e) {
        case 'n': return '\n';
        case 't': return '\t';
        case 'r': return '\r';
        case '0': return '\0';
        default: return e;
    }
}

static rx_node *rx_parse_alt(rx_prog *pr, const char **pp);

static rx_node *rx_parse_class(rx_prog *pr, const char **pp) {
    const char *p = *pp + 1;
    int neg = 0;
    if (*p == '^') {
        neg = 1;
        p++;
    }
    rx_node *n = rx_new(pr, RX_CLASS);
    int first = 1;
    while (*p && (first || *p != ']')) {
        first = 0;
        int lo;
        if (*p == '\\' && p[1]) {
            unsigned char tmp[32];
            if (rx_escape_class((unsigned char)p[1], tmp)) {
                for (int i = 0; i < 32; i++) n->cls[i] = (unsigned char)(n->cls[i] | tmp[i]);
                p += 2;
                continue;
            }
            lo = rx_escape_char((unsigned char)p[1]);
            p += 2;
        } else {
            lo = (unsigned char)*p++;
        }
        if (*p == '-' && p[1] && p[1] != ']') {
            p++;
            int hi;
            if (*p == '\\' && p[1]) {
                hi = rx_escape_char((unsigned char)p[1]);
                p += 2;
            } else {
                hi = (unsigned char)*p++;
            }
            if (hi < lo) {
                int t = lo;
                lo = hi;
                hi = t;
            }
            for (int c = lo; c <= hi; c++) rx_class_set(n->cls, c);
        } else {
            rx_class_set(n->cls, lo);
        }
    }
    if (*p == ']') p++;
    else pr->bad = 1;
    if (neg) {
        for (int i = 0; i < 32; i++) n->cls[i] = (unsigned char)~n->cls[i];
    }
    *pp = p;
    return n;
}

static rx_node *rx_parse_atom(rx_prog *pr, const char **pp) {
    const char *p = *pp;
    rx_node *n;
    switch (*p) {
        case '(': {
            p++;
            int cap = 1;
            if (p[0] == '?' && p[1] == ':') {
                cap = 0;
                p += 2;
            }
            int g = 0;
            if (cap) {
                g = pr->ngroups++;
                if (g >= RX_MAX_GROUPS) {
                    pr->bad = 1;
                    g = 0;
                }
            }
            rx_node *inner = rx_parse_alt(pr, &p);
            if (*p == ')') p++;
            else pr->bad = 1;
            n = rx_new(pr, RX_GROUP);
            n->group = g;
            n->a = inner;
            break;
        }
        case '[':
            n = rx_parse_class(pr, &p);
            break;
        case '.':
            p++;
            n = rx_new(pr, RX_ANY);
            break;
        case '^':
            p++;
            n = rx_new(pr, RX_START);
            break;
        case '$':
            p++;
            n = rx_new(pr, RX_END);
            break;
        case '\\': {
            if (!p[1]) {
                pr->bad = 1;
                p++;
                n = rx_new(pr, RX_CHAR);
                break;
            }
            unsigned char tmp[32];
            if (rx_escape_class((unsigned char)p[1], tmp)) {
                n = rx_new(pr, RX_CLASS);
                memcpy(n->cls, tmp, 32);
            } else {
                n = rx_new(pr, RX_CHAR);
                n->ch = (unsigned char)rx_escape_char((unsigned char)p[1]);
            }
            p += 2;
            break;
        }
        default:
            n = rx_new(pr, RX_CHAR);
            n->ch = (unsigned char)*p++;
            break;
    }
    *pp = p;
    return n;
}

static rx_node *rx_parse_concat(rx_prog *pr, const char **pp) {
    rx_node *head = NULL;
    rx_node *last = NULL;
    while (**pp && **pp != ')' && **pp != '|') {
        rx_node *atom = rx_parse_atom(pr, pp);
        int min = -1;
        int max = -1;
        if (**pp == '*') {
            min = 0;
            max = -1;
            (*pp)++;
        } else if (**pp == '+') {
            min = 1;
            max = -1;
            (*pp)++;
        } else if (**pp == '?') {
            min = 0;
            max = 1;
            (*pp)++;
        } else if (**pp == '{') {
            const char *q = *pp + 1;
            int lo = 0, hi = -1, any = 0, comma = 0;
            while (*q >= '0' && *q <= '9') {
                lo = lo * 10 + (*q - '0');
                q++;
                any = 1;
            }
            if (any && *q == ',') {
                comma = 1;
                q++;
                hi = 0;
                int hany = 0;
                while (*q >= '0' && *q <= '9') {
                    hi = hi * 10 + (*q - '0');
                    q++;
                    hany = 1;
                }
                if (!hany) hi = -1;
            } else if (any) {
                hi = lo;
            }
            if (any && *q == '}') {
                min = lo;
                max = comma ? hi : lo;
                *pp = q + 1;
            }
        }
        if (min >= 0) {
            rx_node *rep = rx_new(pr, RX_REPEAT);
            rep->min = min;
            rep->max = max;
            rep->greedy = 1;
            if (**pp == '?') {
                rep->greedy = 0;
                (*pp)++;
            }
            rep->a = atom;
            atom = rep;
        }
        rx_node *cell = rx_new(pr, RX_SEQ);
        cell->a = atom;
        if (last) last->b = cell;
        else head = cell;
        last = cell;
    }
    return head;
}

static rx_node *rx_parse_alt(rx_prog *pr, const char **pp) {
    rx_node *left = rx_parse_concat(pr, pp);
    while (**pp == '|') {
        (*pp)++;
        rx_node *right = rx_parse_concat(pr, pp);
        rx_node *alt = rx_new(pr, RX_ALT);
        alt->a = left;
        alt->b = right;
        left = alt;
    }
    return left;
}

static void rx_save(const rx_ctx *c, long *gs, long *ge) {
    memcpy(gs, c->gs, sizeof(c->gs));
    memcpy(ge, c->ge, sizeof(c->ge));
}

static void rx_restore(rx_ctx *c, const long *gs, const long *ge) {
    memcpy(c->gs, gs, sizeof(c->gs));
    memcpy(c->ge, ge, sizeof(c->ge));
}

static long rx_run(rx_node *n, long pos, rx_ctx *c);
static long rx_match_from(rx_node *seq, long pos, rx_ctx *c);

/* Try one more iteration before (greedy) or after (lazy) the rest of the
   sequence, backtracking across the repeat boundary. */
static long rx_repeat_then(rx_node *rep, rx_node *rest, long pos, int count, rx_ctx *c) {
    int can_more = (rep->max < 0 || count < rep->max);
    long gs[RX_MAX_GROUPS], ge[RX_MAX_GROUPS];
    if (rep->greedy) {
        if (can_more) {
            rx_save(c, gs, ge);
            long p = rx_run(rep->a, pos, c);
            if (p > pos) {
                long r = rx_repeat_then(rep, rest, p, count + 1, c);
                if (r >= 0) return r;
            }
            rx_restore(c, gs, ge);
        }
        if (count >= rep->min) return rx_match_from(rest, pos, c);
        return -1;
    }
    if (count >= rep->min) {
        long r = rx_match_from(rest, pos, c);
        if (r >= 0) return r;
    }
    if (can_more) {
        rx_save(c, gs, ge);
        long p = rx_run(rep->a, pos, c);
        if (p > pos) return rx_repeat_then(rep, rest, p, count + 1, c);
        rx_restore(c, gs, ge);
    }
    return -1;
}

static long rx_match_from(rx_node *seq, long pos, rx_ctx *c) {
    if (!seq) return pos;
    // The top of a pattern (or a group body) may be a single node, not a cell.
    if (seq->kind != RX_SEQ) return rx_run(seq, pos, c);
    rx_node *atom = seq->a;
    if (atom->kind == RX_REPEAT) return rx_repeat_then(atom, seq->b, pos, 0, c);
    long p = rx_run(atom, pos, c);
    if (p < 0) return -1;
    return rx_match_from(seq->b, p, c);
}

static long rx_run(rx_node *n, long pos, rx_ctx *c) {
    if (!n) return pos;
    if (++c->steps > RX_STEP_BUDGET) return -1;
    switch (n->kind) {
        case RX_CHAR:
            return (pos < c->len && (unsigned char)c->text[pos] == n->ch) ? pos + 1 : -1;
        case RX_ANY:
            return pos < c->len ? pos + 1 : -1;
        case RX_CLASS:
            return (pos < c->len && rx_class_has(n->cls, (unsigned char)c->text[pos]))
                ? pos + 1
                : -1;
        case RX_START:
            return pos == 0 ? pos : -1;
        case RX_END:
            return pos == c->len ? pos : -1;
        case RX_SEQ:
            return rx_match_from(n, pos, c);
        case RX_GROUP: {
            long old_s = c->gs[n->group], old_e = c->ge[n->group];
            if (n->group > 0) c->gs[n->group] = pos;
            long p = rx_run(n->a, pos, c);
            if (p < 0) {
                c->gs[n->group] = old_s;
                c->ge[n->group] = old_e;
                return -1;
            }
            if (n->group > 0) c->ge[n->group] = p;
            return p;
        }
        case RX_ALT: {
            long gs[RX_MAX_GROUPS], ge[RX_MAX_GROUPS];
            rx_save(c, gs, ge);
            long p = rx_run(n->a, pos, c);
            if (p >= 0) return p;
            rx_restore(c, gs, ge);
            return rx_run(n->b, pos, c);
        }
        case RX_REPEAT:
            return rx_repeat_then(n, NULL, pos, 0, c);
    }
    return -1;
}

/* Last successful find, read back by the group accessors (scalar-only FFI:
   the Aegis wrapper slices the text itself). */
static _Thread_local int rx_hit = 0;
static _Thread_local int rx_hit_ngroups = 0;
static _Thread_local long rx_hit_gs[RX_MAX_GROUPS];
static _Thread_local long rx_hit_ge[RX_MAX_GROUPS];

/* Leftmost match at or after `start`: byte offset or -1. Pattern is
   NUL-terminated (recompiled per call); the text is matched by length.
   Captures are read back with the group accessors. */
static int64_t rx_find(const char *pattern, const char *text, long text_len, int64_t start) {
    rx_hit = 0;
    if (!pattern || !text) return -1;
    if (start < 0) start = 0;
    rx_prog pr;
    memset(&pr, 0, sizeof(pr));
    pr.ngroups = 1;
    const char *p = pattern;
    rx_node *root = rx_parse_alt(&pr, &p);
    if (*p != '\0') pr.bad = 1;
    if (pr.bad) return -1;
    rx_ctx c;
    memset(&c, 0, sizeof(c));
    c.text = text;
    c.len = text_len;
    c.ngroups = pr.ngroups;
    for (long pos = (long)start; pos <= c.len; pos++) {
        for (int g = 0; g < RX_MAX_GROUPS; g++) {
            c.gs[g] = -1;
            c.ge[g] = -1;
        }
        c.steps = 0;
        long end = rx_match_from(root, pos, &c);
        if (end >= 0) {
            c.gs[0] = pos;
            c.ge[0] = end;
            rx_hit = 1;
            rx_hit_ngroups = pr.ngroups;
            memcpy(rx_hit_gs, c.gs, sizeof(rx_hit_gs));
            memcpy(rx_hit_ge, c.ge, sizeof(rx_hit_ge));
            return pos;
        }
        if (c.steps > RX_STEP_BUDGET) return -1;
    }
    return -1;
}

/* Public entry for stdlib externs: Str parameters arrive as char*. */
int64_t aegis_regex_find(const char *pattern, const char *text, int64_t start) {
    if (!text) return -1;
    return rx_find(pattern, text, (long)strlen(text), start);
}

int64_t aegis_regex_group_count(void) {
    return rx_hit ? rx_hit_ngroups : 0;
}

int64_t aegis_regex_group_start(int64_t i) {
    return (rx_hit && i >= 0 && i < rx_hit_ngroups) ? rx_hit_gs[i] : -1;
}

int64_t aegis_regex_group_end(int64_t i) {
    return (rx_hit && i >= 0 && i < rx_hit_ngroups) ? rx_hit_ge[i] : -1;
}

/* Builtin `regex_match(pattern, text)`: receives aegis_str values and
   matches the text by length, so interior text views need no snapshot.
   The pattern parser walks to NUL, so the pattern goes through
   aegis_str_data (which snapshots an interior view). */
int64_t aegis_regex_match(const aegis_str *pattern, const aegis_str *text) {
    if (!pattern || !text) return 0;
    return rx_find(aegis_str_data(pattern), str_bytes(text), (long)text->len, 0) >= 0 ? 1 : 0;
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

int64_t aegis_hash_str(const aegis_str *s) {
    uint64_t h = aegis_str_hash2(s == NULL ? &g_aegis_str_empty : (aegis_str *)s);
    return (int64_t)(h & 0x7fffffffffffffffULL);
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
/*   kind 3 = String (`a` = aegis_str*, `b` = length)                  */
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
    int64_t key_kind; /* slot kinds of keys/values (0 = unknown) */
    int64_t val_kind;
} aegis_map;

static uint64_t map_hash(const aegis_map_key *k) {
    uint64_t h = 1469598103934665603ULL;
    if (k->kind == 3) {
        /* String keys hash through the cached aegis_str hash (same
           fnv1a_bytes family and seed as before, so values are
           unchanged; literals cache lazily into their writable
           global). */
        return aegis_str_hash2((aegis_str *)k->a);
    }
    h ^= (uint64_t)k->kind;
    h *= 1099511628211ULL;
    h ^= (uint64_t)k->a ^ ((uint64_t)k->b << 32);
    h *= 1099511628211ULL;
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
        return aegis_str_eq_content((const aegis_str *)x->a,
                                    (const aegis_str *)y->a);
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
        fault_report("oom", "map grow failed");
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
int64_t *aegis_map_alloc_typed(int64_t n, int64_t key_kind, int64_t val_kind) {
    if (n < 0) {
        char detail[64];
        snprintf(detail, sizeof(detail), "negative map capacity %lld", (long long)n);
        fault_report("invalid_handle", detail);
        abort();
    }
    aegis_map *m = (aegis_map *)malloc(sizeof(aegis_map));
    if (m == NULL) {
        fault_report("oom", "map alloc failed");
        abort();
    }
    m->len = 0;
    m->cap = 0;
    m->keys = NULL;
    m->vals = NULL;
    m->used = NULL;
    m->rc = 1;
    m->key_kind = key_kind;
    m->val_kind = val_kind;
    if (n > 0)
        map_grow(m, (size_t)n);
    return (int64_t *)m;
}

int64_t *aegis_map_alloc(int64_t n) {
    return aegis_map_alloc_typed(n, AEGIS_SLOT_NONE, AEGIS_SLOT_NONE);
}

void aegis_map_set_kind(int64_t *m, int64_t key_kind, int64_t val_kind) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL) return;
    map->key_kind = key_kind;
    map->val_kind = val_kind;
}

void aegis_map_retain(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL)
        return;
#ifdef _WIN32
    InterlockedIncrement64((LONGLONG *)&map->rc);
#else
    __atomic_add_fetch(&map->rc, 1, __ATOMIC_SEQ_CST);
#endif
}

void aegis_map_release(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL)
        return;
    int64_t rc;
#ifdef _WIN32
    rc = InterlockedDecrement64((LONGLONG *)&map->rc);
#else
    rc = __atomic_sub_fetch(&map->rc, 1, __ATOMIC_SEQ_CST);
#endif
    if (rc == 0) {
        map->rc = -1;
        for (size_t i = 0; i < map->cap; i++) {
            if (map->used[i]) slot_release(map->val_kind, map->vals[i]);
        }
        free(map->keys);
        free(map->vals);
        free(map->used);
        free(map);
    } else if (rc < 0) {
        fprintf(stderr, "AEGIS: map double-release detected\n");
    }
}

static int64_t *map_find_slot(aegis_map *m, const aegis_map_key *k) {
    if (m == NULL || m->cap == 0)
        return NULL;
    size_t start = (size_t)(map_hash(k) & (uint64_t)(m->cap - 1));
    size_t idx = start;
    do {
        if (!m->used[idx])
            return NULL; /* empty slot -> key absent */
        if (map_keys_eq(&m->keys[idx], k))
            return &m->vals[idx];
        idx = (idx + 1) & (m->cap - 1);
    } while (idx != start);
    return NULL; /* table full */
}

int64_t aegis_map_set(int64_t *m, int64_t kind, int64_t a, int64_t b, int64_t v) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL) {
        fault_report("null_handle", "map is null in set");
        abort();
    }
    aegis_map_key k = { kind, a, b };
    int64_t *slot = map_find_slot(map, &k);
    if (slot != NULL) {
        slot_release(map->val_kind, *slot);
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
        fault_report("null_handle", "map is null in get");
        abort();
    }
    aegis_map_key k = { kind, a, b };
    int64_t *slot = map_find_slot(map, &k);
    if (slot == NULL) {
        char detail[128];
        snprintf(detail, sizeof(detail), "map key missing (kind %lld)", (long long)kind);
        fault_report("missing_key", detail);
        abort();
    }
    return *slot;
}

/* Non-aborting lookup: writes the value and returns 1 when present. */
int64_t aegis_map_try_get(int64_t *m, int64_t kind, int64_t a, int64_t b, int64_t *out) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL || out == NULL)
        return 0;
    aegis_map_key k = { kind, a, b };
    int64_t *slot = map_find_slot(map, &k);
    if (slot == NULL)
        return 0;
    *out = *slot;
    return 1;
}

int64_t aegis_map_len(int64_t *m) {
    aegis_map *map = (aegis_map *)m;
    return map == NULL ? 0 : (int64_t)map->len;
}

int64_t aegis_map_remove(int64_t *m, int64_t kind, int64_t a, int64_t b) {
    aegis_map *map = (aegis_map *)m;
    if (map == NULL) {
        fault_report("null_handle", "map is null in remove");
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
            slot_release(map->val_kind, map->vals[i]);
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
    int64_t kind = m == NULL ? AEGIS_SLOT_NONE : m->key_kind;
    int64_t *out = aegis_list_alloc_typed(m == NULL ? 0 : (int64_t)m->len, kind);
    if (m == NULL) return out;
    int64_t j = 0;
    for (size_t i = 0; i < m->cap; i++) {
        if (!m->used[i]) continue;
        int64_t slot = (m->keys[i].kind == 3)
            ? (int64_t)(intptr_t)m->keys[i].a
            : m->keys[i].a;
        slot_retain(kind, slot);
        aegis_list_set(out, j++, slot);
    }
    return out;
}

int64_t *aegis_map_values(int64_t *mp) {
    aegis_map *m = (aegis_map *)mp;
    int64_t kind = m == NULL ? AEGIS_SLOT_NONE : m->val_kind;
    int64_t *out = aegis_list_alloc_typed(m == NULL ? 0 : (int64_t)m->len, kind);
    if (m == NULL) return out;
    int64_t j = 0;
    for (size_t i = 0; i < m->cap; i++) {
        if (!m->used[i]) continue;
        slot_retain(kind, m->vals[i]);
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
    if (list == NULL) return aegis_list_alloc(0);
    int64_t n = aegis_list_len(list);
    if (start < 0) start = 0;
    if (end > n) end = n;
    if (end < start) end = start;
    int64_t count = end - start;
    int64_t *out = aegis_list_alloc_typed(count, ((aegis_list *)list)->elem_kind);
    for (int64_t i = 0; i < count; i++) {
        int64_t v = aegis_list_get(list, start + i);
        slot_retain(((aegis_list *)list)->elem_kind, v);
        aegis_list_set(out, i, v);
    }
    return out;
}

/* R-5.3 promotion: deep-copy containers out of the active region into the
   global heap. The copy runs with the arena suspended, so every allocation
   below lands outside it. Element kinds drive the copy, matching the slot
   encoding release already uses. */
int64_t *aegis_list_promote(int64_t *list);
int64_t *aegis_map_promote(int64_t *map);

static int64_t region_slot_copy(int64_t kind, int64_t v) {
    if (v == 0) return 0;
    switch (kind) {
    case AEGIS_SLOT_STR:
        return (int64_t)aegis_str_promote((aegis_str *)(intptr_t)v);
    case AEGIS_SLOT_LIST:
        return (int64_t)aegis_list_promote((int64_t *)(intptr_t)v);
    case AEGIS_SLOT_MAP:
        return (int64_t)aegis_map_promote((int64_t *)(intptr_t)v);
    case AEGIS_SLOT_ENV:
        /* Closures cannot be created inside a region, so the env is global:
           the copy shares it and takes its own reference. */
        aegis_env_retain((int64_t *)(intptr_t)v);
        return v;
    case AEGIS_SLOT_BOX: {
        /* Clone the box through its generated copy glue. Non-box pointers
           are borrowed stack values (same rule as box_retain/release). */
        aegis_box_hdr *h = (aegis_box_hdr *)(intptr_t)v - 1;
        if (h->magic != AEGIS_BOX_MAGIC) return v;
        if (h->copy == NULL) {
            fault_report("contract", "region promotion of a box without copy glue");
            abort();
        }
        void *nb = aegis_box_alloc(h->size, h->drop, h->copy);
        memcpy(nb, (void *)(intptr_t)v, (size_t)h->size);
        h->copy(nb);
        return (int64_t)nb;
    }
    default:
        return v; /* scalar */
    }
}

int64_t *aegis_list_promote(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL) return NULL;
    void *prev = aegis_region_suspend();
    int64_t *out = aegis_list_alloc_typed((int64_t)l->len, l->elem_kind);
    aegis_list *o = (aegis_list *)out;
    for (size_t i = 0; i < l->len; i++) {
        o->data[i] = region_slot_copy(l->elem_kind, l->data[i]);
    }
    aegis_region_resume(prev);
    return out;
}

int64_t *aegis_map_promote(int64_t *mp) {
    aegis_map *m = (aegis_map *)mp;
    if (m == NULL) return NULL;
    void *prev = aegis_region_suspend();
    int64_t *out = aegis_map_alloc_typed((int64_t)m->len, m->key_kind, m->val_kind);
    for (size_t i = 0; i < m->cap; i++) {
        if (!m->used[i]) continue;
        aegis_map_key k = m->keys[i];
        if (k.kind == AEGIS_SLOT_STR && k.a != 0) {
            k.a = (int64_t)aegis_str_promote((aegis_str *)(intptr_t)k.a);
        }
        int64_t v = region_slot_copy(m->val_kind, m->vals[i]);
        aegis_map_set(out, k.kind, k.a, k.b, v);
    }
    aegis_region_resume(prev);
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

static _Thread_local aegis_event event_current;
/* Actor whose handler is executing on this thread, -1 outside dispatch.
   Hot-swap rejects swapping the actor currently running (reentrancy). */
static _Thread_local int64_t g_running_actor = -1;
static _Atomic int64_t g_event_popped = 0;

/* MT2: thread-safe event queue guard. */
#ifdef _WIN32
static SRWLOCK g_event_lock = SRWLOCK_INIT;
#else
#include <pthread.h>
static pthread_mutex_t g_event_lock = PTHREAD_MUTEX_INITIALIZER;
#endif

static void event_lock(void) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_event_lock);
#else
    pthread_mutex_lock(&g_event_lock);
#endif
}

static void event_unlock(void) {
#ifdef _WIN32
    ReleaseSRWLockExclusive(&g_event_lock);
#else
    pthread_mutex_unlock(&g_event_lock);
#endif
}

static int64_t g_thread_count = 1;

/* ------------------------------------------------------------------ */
/* MT3: worker thread pool with per-actor affinity                    */
/* ------------------------------------------------------------------ */

typedef struct {
    aegis_event *q;
    size_t cap;
    size_t head;
    size_t len;
#ifdef _WIN32
    CRITICAL_SECTION lock;
    CONDITION_VARIABLE cv;
#else
    pthread_mutex_t lock;
    pthread_cond_t cv;
#endif
} aegis_wq;

static aegis_wq *g_workers = NULL;
static int g_nworkers = 0;
static volatile int g_workers_running = 0;
static _Atomic int64_t g_inflight = 0;

/* handler registry: event id -> shim function pointer */
typedef void (*aegis_event_handler_fn)(void);
static aegis_event_handler_fn *g_handlers = NULL;
static size_t g_handlers_cap = 0;

void aegis_event_register(int64_t id, void *fn) {
    if (id < 0) return;
    size_t need = (size_t)id + 1;
    if (need > g_handlers_cap) {
        size_t ncap = g_handlers_cap ? g_handlers_cap * 2 : 64;
        while (ncap < need) ncap *= 2;
        aegis_event_handler_fn *grown = (aegis_event_handler_fn *)realloc(g_handlers, ncap * sizeof(aegis_event_handler_fn));
        if (!grown) return;
        memset(grown + g_handlers_cap, 0, (ncap - g_handlers_cap) * sizeof(aegis_event_handler_fn));
        g_handlers = grown;
        g_handlers_cap = ncap;
    }
    g_handlers[id] = (aegis_event_handler_fn)fn;
}

static void wq_lock(aegis_wq *Q) {
#ifdef _WIN32
    EnterCriticalSection(&Q->lock);
#else
    pthread_mutex_lock(&Q->lock);
#endif
}
static void wq_unlock(aegis_wq *Q) {
#ifdef _WIN32
    LeaveCriticalSection(&Q->lock);
#else
    pthread_mutex_unlock(&Q->lock);
#endif
}

/* Workers block on the queue's condition instead of spinning. */
static void wq_wait(aegis_wq *Q) {
#ifdef _WIN32
    SleepConditionVariableCS(&Q->cv, &Q->lock, INFINITE);
#else
    pthread_cond_wait(&Q->cv, &Q->lock);
#endif
}

static void wq_signal(aegis_wq *Q) {
#ifdef _WIN32
    WakeConditionVariable(&Q->cv);
#else
    pthread_cond_signal(&Q->cv);
#endif
}

static void wq_broadcast(aegis_wq *Q) {
#ifdef _WIN32
    WakeAllConditionVariable(&Q->cv);
#else
    pthread_cond_broadcast(&Q->cv);
#endif
}

static void ensure_workers(int n) {
    if (n < 1) n = 1;
    if (g_workers && g_nworkers == n) return;
    if (g_workers) {
        for (int i = 0; i < g_nworkers; i++) {
#ifdef _WIN32
            DeleteCriticalSection(&g_workers[i].lock);
#else
            pthread_mutex_destroy(&g_workers[i].lock);
            pthread_cond_destroy(&g_workers[i].cv);
#endif
            free(g_workers[i].q);
        }
        free(g_workers);
        g_workers = NULL;
        g_nworkers = 0;
    }
    g_workers = (aegis_wq *)calloc((size_t)n, sizeof(aegis_wq));
    if (!g_workers) { fault_report("oom", "worker pool alloc failed"); abort(); }
    for (int i = 0; i < n; i++) {
#ifdef _WIN32
        InitializeCriticalSection(&g_workers[i].lock);
        InitializeConditionVariable(&g_workers[i].cv);
#else
        pthread_mutex_init(&g_workers[i].lock, NULL);
        pthread_cond_init(&g_workers[i].cv, NULL);
#endif
        g_workers[i].q = NULL;
        g_workers[i].cap = 0;
        g_workers[i].head = 0;
        g_workers[i].len = 0;
    }
    g_nworkers = n;
}

int64_t aegis_threads_init(int64_t n) {
    if (n < 1) n = 1;
    g_thread_count = n;
    ensure_workers((int)n);
    return 0;
}

int64_t aegis_threads_count(void) {
    return g_thread_count;
}

/* Defined with the actor table below; reads the affinity under its lock. */
static int actor_worker_for(int64_t target);

static int worker_for_target(int64_t target) {
    if (g_nworkers <= 0) ensure_workers(1);
    int w = actor_worker_for(target);
    return w >= 0 ? w % g_nworkers : 0;
}

/* enqueue into the chosen worker's queue */
static void wq_enqueue(int w, aegis_event ev) {
    if (g_nworkers <= 0) ensure_workers(1);
    if (w < 0 || w >= g_nworkers) w = 0;
    aegis_wq *Q = &g_workers[w];
    wq_lock(Q);
    if (Q->len == Q->cap) {
        size_t ncap = Q->cap ? Q->cap * 2 : 16;
        aegis_event *grown = (aegis_event *)malloc(ncap * sizeof(aegis_event));
        if (!grown) { fault_report("oom", "worker queue alloc failed"); abort(); }
        for (size_t i = 0; i < Q->len; i++) grown[i] = Q->q[(Q->head + i) % Q->cap];
        free(Q->q);
        Q->q = grown;
        Q->cap = ncap;
        Q->head = 0;
    }
    Q->q[(Q->head + Q->len) % Q->cap] = ev;
    Q->len++;
    wq_signal(Q);
    wq_unlock(Q);
}

/* Replace aegis_event_enqueue to route by target. We keep the old signature. */
/* (defined later; forward decl) */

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

static void timer_swap(size_t a, size_t b) {
    aegis_timer t = timer_queue[a];
    timer_queue[a] = timer_queue[b];
    timer_queue[b] = t;
}

static void timer_sift_up(size_t i) {
    while (i > 0) {
        size_t parent = (i - 1) / 2;
        if (timer_queue[parent].fire_time_ms <= timer_queue[i].fire_time_ms) break;
        timer_swap(parent, i);
        i = parent;
    }
}

static void timer_sift_down(size_t i) {
    for (;;) {
        size_t left = i * 2 + 1;
        size_t right = left + 1;
        size_t best = i;
        if (left < timer_len && timer_queue[left].fire_time_ms < timer_queue[best].fire_time_ms) best = left;
        if (right < timer_len && timer_queue[right].fire_time_ms < timer_queue[best].fire_time_ms) best = right;
        if (best == i) break;
        timer_swap(i, best);
        i = best;
    }
}

/* Append one timer to the min-heap (call under event_lock). */
static void timer_push(aegis_timer t) {
    if (timer_len == timer_cap) {
        size_t ncap = timer_cap ? timer_cap * 2 : 16;
        aegis_timer *grown = (aegis_timer *)malloc(ncap * sizeof(aegis_timer));
        if (grown == NULL) {
            fault_report("oom", "timer queue alloc failed");
            abort();
        }
        for (size_t i = 0; i < timer_len; i++) {
            grown[i] = timer_queue[i];
        }
        free(timer_queue);
        timer_queue = grown;
        timer_cap = ncap;
    }
    timer_queue[timer_len] = t;
    timer_sift_up(timer_len);
    timer_len++;
}

/* Pop the earliest timer (call under event_lock when non-empty). */
static aegis_timer timer_pop(void) {
    aegis_timer top = timer_queue[0];
    timer_len--;
    if (timer_len > 0) {
        timer_queue[0] = timer_queue[timer_len];
        timer_sift_down(0);
    }
    return top;
}

/* Move ready timers to the event queue. */
static void aegis_timer_check(void) {
    event_lock();
    int64_t now = aegis_time_ms();
    while (timer_len > 0 && timer_queue[0].fire_time_ms <= now) {
        aegis_timer ready = timer_pop();
        aegis_event_enqueue(ready.event.id, ready.event.target, ready.event.n,
                           ready.event.args[0], ready.event.args[1],
                           ready.event.args[2], ready.event.args[3],
                           ready.event.args[4], ready.event.args[5],
                           ready.event.args[6], ready.event.args[7]);
    }
    event_unlock();
}

/* Milliseconds until the next timer, capped at `cap`. */
static int64_t aegis_next_wait_ms(int64_t cap) {
    event_lock();
    int64_t wait = cap;
    if (timer_len > 0) {
        int64_t d = timer_queue[0].fire_time_ms - aegis_time_ms();
        if (d < 0) d = 0;
        if (d < wait) wait = d;
    }
    event_unlock();
    return wait;
}

void aegis_event_enqueue(int64_t id, int64_t target, int64_t n, int64_t a0, int64_t a1, int64_t a2, int64_t a3,
                         int64_t a4, int64_t a5, int64_t a6, int64_t a7) {
    if (n < 0 || n > AEGIS_EVENT_MAX_ARGS) {
        char detail[96];
        snprintf(detail, sizeof(detail), "event payload out of range: %lld (max %d)", (long long)n,
                 AEGIS_EVENT_MAX_ARGS);
        fault_report("event_payload", detail);
        abort();
    }
    if (g_nworkers <= 0) ensure_workers(1);
    aegis_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.id = id;
    ev.target = target;
    ev.n = n;
    ev.args[0] = a0; ev.args[1] = a1; ev.args[2] = a2; ev.args[3] = a3;
    ev.args[4] = a4; ev.args[5] = a5; ev.args[6] = a6; ev.args[7] = a7;
    wq_enqueue(worker_for_target(target), ev);
}

/* L5: Enqueue an event with a delay in milliseconds */
void aegis_event_enqueue_delayed(int64_t id, int64_t target, int64_t n, int64_t a0, int64_t a1, int64_t a2, int64_t a3,
                                  int64_t a4, int64_t a5, int64_t a6, int64_t a7, int64_t delay_ms) {
    if (n < 0 || n > AEGIS_EVENT_MAX_ARGS) {
        char detail[96];
        snprintf(detail, sizeof(detail), "event payload out of range: %lld (max %d)", (long long)n,
                 AEGIS_EVENT_MAX_ARGS);
        fault_report("event_payload", detail);
        abort();
    }
    if (delay_ms < 0) {
        char detail[64];
        snprintf(detail, sizeof(detail), "event delay out of range: %lld (must be >= 0)", (long long)delay_ms);
        fault_report("event_payload", detail);
        abort();
    }
    
    event_lock();
    aegis_timer t;
    memset(&t, 0, sizeof(t));
    t.event.id = id;
    t.event.target = target;
    t.event.n = n;
    t.event.args[0] = a0;
    t.event.args[1] = a1;
    t.event.args[2] = a2;
    t.event.args[3] = a3;
    t.event.args[4] = a4;
    t.event.args[5] = a5;
    t.event.args[6] = a6;
    t.event.args[7] = a7;
    t.fire_time_ms = aegis_time_ms() + delay_ms;
    timer_push(t);
    event_unlock();
}

/* Pop the front event into the current-event slot; 1 when one was popped. */
int32_t aegis_event_shift(void) {
    if (g_nworkers <= 0) ensure_workers(1);
    aegis_timer_check();
    aegis_wq *Q = &g_workers[0];
    wq_lock(Q);
    if (Q->len == 0) {
        wq_unlock(Q);
        return 0;
    }
    event_current = Q->q[Q->head];
    Q->head = (Q->head + 1) % Q->cap;
    Q->len--;
    wq_unlock(Q);
    g_event_popped++;
    return 1;
}

/* L5: Check if there are pending timers */
int64_t aegis_timer_count(void) {
    event_lock();
    int64_t r = (int64_t)timer_len;
    event_unlock();
    return r;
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
        char detail[64];
        snprintf(detail, sizeof(detail), "event arg out of range: %lld", (long long)i);
        fault_report("event_payload", detail);
        abort();
    }
    return event_current.args[i];
}

/* L5b: actor handle the current event is addressed to, -1 for plain emits. */
int64_t aegis_event_target(void) {
    return event_current.target;
}

/* ------------------------------------------------------------------ */
/* MT8: generic thread spawn for Aegis closures                        */
/* ------------------------------------------------------------------ */

typedef struct { void (*fn)(void *); void *env; } aegis_thread_spawn_arg;

#ifdef _WIN32
static DWORD WINAPI aegis_thread_spawn_entry(LPVOID p) {
#else
static void *aegis_thread_spawn_entry(void *p) {
#endif
    aegis_thread_spawn_arg *a = (aegis_thread_spawn_arg *)p;
    if (a && a->fn) {
        a->fn(a->env);
    }
    if (a && a->env != NULL) {
        aegis_env_release((int64_t *)a->env);
    }
    free(a);
#ifdef _WIN32
    return 0;
#else
    return NULL;
#endif
}

int64_t aegis_thread_spawn(void *fn, void *env) {
    if (env != NULL) {
        aegis_env_retain((int64_t *)env);
    }
    aegis_thread_spawn_arg *a = (aegis_thread_spawn_arg *)malloc(sizeof(*a));
    if (!a) {
        if (env != NULL) aegis_env_release((int64_t *)env);
        return -1;
    }
    a->fn = (void (*)(void *))fn;
    a->env = env;
#ifdef _WIN32
    HANDLE h = CreateThread(NULL, 0, aegis_thread_spawn_entry, a, 0, NULL);
    if (!h) {
        if (env != NULL) aegis_env_release((int64_t *)env);
        free(a);
        return -1;
    }
    CloseHandle(h);
#else
    pthread_t t;
    if (pthread_create(&t, NULL, aegis_thread_spawn_entry, a) != 0) {
        if (env != NULL) aegis_env_release((int64_t *)env);
        free(a);
        return -1;
    }
    pthread_detach(t);
#endif
    return 0;
}

/* ------------------------------------------------------------------ */
/* Actor instances (L5b)                                               */
/*                                                                     */
/* `spawn Name { ... }` copies the built struct into a private heap    */
/* instance owned by the runtime; the returned handle is its table     */
/* index. Message handlers fetch it back with aegis_actor_instance.    */
/* ------------------------------------------------------------------ */

typedef struct {
    void *instance;
    int64_t version;
    int worker;
    void *module;
} aegis_actor_slot;

static aegis_actor_slot *actor_table = NULL;
static int *actor_worker = NULL;
static size_t actor_cap = 0;
static int64_t actor_count = 0;
#ifdef _WIN32
static SRWLOCK actor_table_lock = SRWLOCK_INIT;
#else
static pthread_mutex_t actor_table_lock = PTHREAD_MUTEX_INITIALIZER;
#endif

static void actor_lock(void) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&actor_table_lock);
#else
    pthread_mutex_lock(&actor_table_lock);
#endif
}

static void actor_unlock(void) {
#ifdef _WIN32
    ReleaseSRWLockExclusive(&actor_table_lock);
#else
    pthread_mutex_unlock(&actor_table_lock);
#endif
}

static int actor_worker_for(int64_t target) {
    actor_lock();
    int w = (target >= 0 && target < actor_count) ? actor_worker[target] : -1;
    actor_unlock();
    return w;
}

/* Returns the handle (table index) of a fresh actor instance. The
   runtime takes an owned heap copy so the source frame can unwind. */
int64_t aegis_actor_spawn(void *instance, int64_t size) {
    if (instance == NULL || size <= 0) {
        char detail[96];
        snprintf(detail, sizeof(detail), "actor spawn invalid: instance=%p size=%lld", instance, (long long)size);
        fault_report("actor", detail);
        abort();
    }
    actor_lock();
    if ((size_t)actor_count == actor_cap) {
        size_t ncap = actor_cap ? actor_cap * 2 : 64;
        aegis_actor_slot *grown = (aegis_actor_slot *)realloc(actor_table, ncap * sizeof(*grown));
        int *grownw = (int *)realloc(actor_worker, ncap * sizeof(*grownw));
        if (grown == NULL || grownw == NULL) {
            actor_unlock();
            fault_report("oom", "actor table grow failed");
            abort();
        }
        actor_table = grown;
        actor_worker = grownw;
        actor_cap = ncap;
    }
    void *copy = malloc((size_t)size);
    if (copy == NULL) {
        char detail[64];
        snprintf(detail, sizeof(detail), "actor alloc failed: %lld bytes", (long long)size);
        fault_report("oom", detail);
        abort();
    }
    memcpy(copy, instance, (size_t)size);
    actor_table[actor_count].instance = copy;
    actor_table[actor_count].version = 0;
    actor_table[actor_count].module = NULL;
    actor_worker[actor_count] = (g_nworkers > 0) ? (int)(actor_count % g_nworkers) : 0;
    int64_t id = actor_count++;
    actor_unlock();
    return id;
}

void *aegis_actor_instance(int64_t id) {
    actor_lock();
    if (id < 0 || id >= actor_count) {
        actor_unlock();
        char detail[64];
        snprintf(detail, sizeof(detail), "actor handle out of range: %lld", (long long)id);
        fault_report("actor", detail);
        abort();
    }
    void *instance = actor_table[id].instance;
    actor_unlock();
    return instance;
}

int64_t aegis_event_count(void) {
    if (g_nworkers <= 0) ensure_workers(1);
    size_t total = 0;
    for (int i = 0; i < g_nworkers; i++) {
        wq_lock(&g_workers[i]);
        total += g_workers[i].len;
        wq_unlock(&g_workers[i]);
    }
    return (int64_t)total;
}

/* Total events popped since the last reset: how many the loop dispatched. */
int64_t aegis_event_popped(void) {
    return g_event_popped;
}

void aegis_event_reset(void) {
    if (g_nworkers <= 0) ensure_workers(1);
    for (int i = 0; i < g_nworkers; i++) {
        wq_lock(&g_workers[i]);
        g_workers[i].head = 0;
        g_workers[i].len = 0;
        wq_unlock(&g_workers[i]);
    }
    g_event_popped = 0;
    memset(&event_current, 0, sizeof(event_current));
}

/* MT3: worker thread entry */
#ifdef _WIN32
static DWORD WINAPI aegis_worker_main(LPVOID arg) {
#else
static void *aegis_worker_main(void *arg) {
#endif
    int wid = (int)(intptr_t)arg;
    if (wid < 0 || wid >= g_nworkers) wid = 0;
    while (g_workers_running) {
        aegis_wq *Q = &g_workers[wid];
        wq_lock(Q);
        while (Q->len == 0 && g_workers_running) {
            wq_wait(Q);
        }
        if (!g_workers_running) { wq_unlock(Q); break; }
        if (Q->len == 0) { wq_unlock(Q); continue; }
        event_current = Q->q[Q->head];
        Q->head = (Q->head + 1) % Q->cap;
        Q->len--;
        wq_unlock(Q);
        g_event_popped++;
        aegis_event_handler_fn h = NULL;
        if (event_current.id >= 0 && (size_t)event_current.id < g_handlers_cap) h = g_handlers[event_current.id];
        g_inflight++;
        if (h) {
            g_running_actor = event_current.target;
            h();
            g_running_actor = -1;
        }
        g_inflight--;
    }
#ifdef _WIN32
    return 0;
#else
    return NULL;
#endif
}

/* ------------------------------------------------------------------ */
/* Async I/O reactor (AIO)                                             */
/* ------------------------------------------------------------------ */

typedef struct aegis_sock aegis_sock;

/* accessors defined after aegis_sock is fully declared */
long long aegis_sock_fd_of(void *k);
int aegis_sock_is_tls(void *k);
static int tls_session_pending(aegis_sock *k);

#define AIO_MASK_READ  1
#define AIO_MASK_WRITE 2
#define AIO_MASK_ERR   4

typedef struct {
    void *sock;
    int mask;
    void (*fn)(void *);
    void *env;
    int active;
} aegis_io_watch_entry;

static aegis_io_watch_entry *io_watches = NULL;
static size_t io_watch_count = 0;
static size_t io_watch_cap = 0;

#ifdef _WIN32
static SRWLOCK io_watch_lock = SRWLOCK_INIT;
#else
static pthread_mutex_t io_watch_lock = PTHREAD_MUTEX_INITIALIZER;
#endif
static void io_watch_compact(void);
static void io_watch_lock_acquire(void) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&io_watch_lock);
#else
    pthread_mutex_lock(&io_watch_lock);
#endif
}
static void io_watch_lock_release(void) {
#ifdef _WIN32
    ReleaseSRWLockExclusive(&io_watch_lock);
#else
    pthread_mutex_unlock(&io_watch_lock);
#endif
}

int64_t aegis_io_watch_count(void) {
    io_watch_lock_acquire();
    size_t n = 0;
    for (size_t i = 0; i < io_watch_count; i++) if (io_watches[i].active) n++;
    io_watch_lock_release();
    return (int64_t)n;
}

int64_t aegis_io_watch(void *sock, int64_t events, void *fn, void *env) {
    if (sock == NULL) return -1;
    io_watch_lock_acquire();
    /* update existing entry */
    for (size_t i = 0; i < io_watch_count; i++) {
        if (io_watches[i].sock == sock && io_watches[i].active) {
            void *oldenv = io_watches[i].env;
            io_watches[i].mask = (int)events;
            io_watches[i].fn = (void (*)(void *))fn;
            io_watches[i].env = env;
            if (env != NULL) {
                /* retain new env */
            }
            io_watch_lock_release();
            if (oldenv != NULL && oldenv != env) {
                aegis_env_release((int64_t *)oldenv);
            }
            if (env != NULL) aegis_env_retain((int64_t *)env);
            /* note: retain counted once on watch; release on unwatch */
            return 0;
        }
    }
    /* grow */
    if (io_watch_count == io_watch_cap) {
        size_t ncap = io_watch_cap ? io_watch_cap * 2 : 16;
        aegis_io_watch_entry *grown = (aegis_io_watch_entry *)realloc(io_watches, ncap * sizeof(*grown));
        if (!grown) { io_watch_lock_release(); return -1; }
        io_watches = grown;
        io_watch_cap = ncap;
    }
    io_watches[io_watch_count].sock = sock;
    io_watches[io_watch_count].mask = (int)events;
    io_watches[io_watch_count].fn = (void (*)(void *))fn;
    io_watches[io_watch_count].env = env;
    io_watches[io_watch_count].active = 1;
    io_watch_count++;
    io_watch_lock_release();
    if (env != NULL) aegis_env_retain((int64_t *)env);
    return 0;
}

int64_t aegis_io_unwatch(void *sock) {
    if (sock == NULL) return -1;
    io_watch_lock_acquire();
    for (size_t i = 0; i < io_watch_count; i++) {
        if (io_watches[i].sock == sock && io_watches[i].active) {
            void *env = io_watches[i].env;
            io_watches[i].active = 0;
            io_watches[i].sock = NULL;
            io_watches[i].env = NULL;
            io_watches[i].fn = NULL;
            size_t active = 0;
            for (size_t j = 0; j < io_watch_count; j++) if (io_watches[j].active) active++;
            if (io_watch_count > 64 && active * 2 < io_watch_count) io_watch_compact();
            io_watch_lock_release();
            if (env != NULL) aegis_env_release((int64_t *)env);
            return 0;
        }
    }
    io_watch_lock_release();
    return 0;
}

/* Compact inactive entries (call under lock). */
static void io_watch_compact(void) {
    size_t w = 0;
    for (size_t i = 0; i < io_watch_count; i++) {
        if (io_watches[i].active) {
            if (w != i) io_watches[w] = io_watches[i];
            w++;
        }
    }
    io_watch_count = w;
}

void aegis_io_reactor_step(int timeout_ms) {
    /* snapshot active watches */
    io_watch_lock_acquire();
    size_t n = 0;
    for (size_t i = 0; i < io_watch_count; i++) if (io_watches[i].active) n++;
    /* build arrays */
    /* use heap buffers */
    aegis_io_watch_entry *snap = NULL;
    struct pollfd *pfds = NULL;
    if (n > 0) {
        snap = (aegis_io_watch_entry *)malloc(n * sizeof(*snap));
        pfds = (struct pollfd *)malloc(n * sizeof(*pfds));
        size_t idx = 0;
        for (size_t i = 0; i < io_watch_count; i++) {
            if (!io_watches[i].active) continue;
            snap[idx] = io_watches[i];
            void *k = snap[idx].sock;
            pfds[idx].fd = 0;
            pfds[idx].events = 0;
            pfds[idx].revents = 0;
            if (k != NULL) {
                pfds[idx].fd = (int)aegis_sock_fd_of(k);
            }
            if (snap[idx].mask & AIO_MASK_READ) {
#ifdef _WIN32
                pfds[idx].events |= POLLIN;
#else
                pfds[idx].events |= POLLIN;
#endif
            }
            if (snap[idx].mask & AIO_MASK_WRITE) pfds[idx].events |= POLLOUT;
            idx++;
        }
    }
    io_watch_lock_release();

    if (n == 0) {
        /* nothing to watch; sleep */
#ifdef _WIN32
        Sleep(timeout_ms < 0 ? 10 : (timeout_ms > 0 ? (DWORD)timeout_ms : 10));
#else
        usleep((timeout_ms < 0 ? 10 : (timeout_ms > 0 ? timeout_ms : 10)) * 1000);
#endif
        if (snap) free(snap);
        if (pfds) free(pfds);
        return;
    }

    /* poll */
    int have_pending = 0;
    for (size_t i = 0; i < n; i++) {
        if (snap[i].sock != NULL && tls_session_pending((aegis_sock *)snap[i].sock)) {
            have_pending = 1;
        }
    }
#ifdef _WIN32
    int rc = WSAPoll(pfds, (ULONG)n, have_pending ? 0 : (timeout_ms < 0 ? -1 : (int)timeout_ms));
#else
    int rc = poll(pfds, (nfds_t)n, have_pending ? 0 : (timeout_ms < 0 ? -1 : (int)timeout_ms));
#endif
    (void)rc;
    if (have_pending) {
        for (size_t i = 0; i < n; i++) {
            if (snap[i].sock != NULL && tls_session_pending((aegis_sock *)snap[i].sock)) {
                pfds[i].revents |= POLLIN;
            }
        }
    }

    /* invoke ready callbacks */
    int any_ran = 0;
    for (size_t i = 0; i < n; i++) {
        int ready = 0;
        if (pfds[i].revents & POLLIN) ready |= AIO_MASK_READ;
        if (pfds[i].revents & POLLOUT) ready |= AIO_MASK_WRITE;
        if (pfds[i].revents & (POLLERR | POLLHUP | POLLNVAL)) ready |= AIO_MASK_ERR;
        /* TLS pending read */
        /* tls pending check omitted in v1; poll handles TLS via aegis_tcp_poll path */
        if (ready == 0) continue;
        /* check still active */
        io_watch_lock_acquire();
        int still = 0;
        for (size_t j = 0; j < io_watch_count; j++) {
            if (io_watches[j].sock == snap[i].sock && io_watches[j].active) { still = 1; break; }
        }
        io_watch_lock_release();
        if (!still) continue;
        if (snap[i].fn) {
            g_inflight++;
            snap[i].fn(snap[i].env);
            g_inflight--;
            any_ran = 1;
        }
    }

    free(snap);
    free(pfds);

    if (any_ran) {
        /* tiny yield to avoid tight loop */
#ifdef _WIN32
        Sleep(1);
#else
        usleep(1000);
#endif
    }
}

void aegis_event_loop(void) {
    if (g_nworkers <= 0) ensure_workers((int)g_thread_count);
    if (g_nworkers <= 1) {
        g_workers_running = 1;
        /* single-threaded inline loop */
        while (1) {
            aegis_timer_check();
            aegis_wq *Q = &g_workers[0];
            wq_lock(Q);
            if (Q->len == 0) {
                wq_unlock(Q);
                if (aegis_io_watch_count() > 0) {
                    aegis_io_reactor_step(50);
                    continue;
                }
                if (aegis_timer_count() == 0 && g_inflight == 0 && aegis_io_watch_count() == 0) break;
                aegis_sleep_ms(aegis_next_wait_ms(10));
                continue;
            }
            event_current = Q->q[Q->head];
            Q->head = (Q->head + 1) % Q->cap;
            Q->len--;
            wq_unlock(Q);
            g_event_popped++;
            aegis_event_handler_fn h = NULL;
            if (event_current.id >= 0 && (size_t)event_current.id < g_handlers_cap) h = g_handlers[event_current.id];
            if (h) {
                g_running_actor = event_current.target;
                h();
                g_running_actor = -1;
            }
        }
        g_workers_running = 0;
        return;
    }

    /* multi-threaded */
    g_workers_running = 1;
#ifdef _WIN32
    HANDLE threads[64];
    int nspawn = g_nworkers < 64 ? g_nworkers : 64;
    for (int i = 1; i < nspawn; i++) {
        threads[i] = CreateThread(NULL, 0, aegis_worker_main, (LPVOID)(intptr_t)i, 0, NULL);
    }
    /* worker 0 runs in this thread? We'll run it inline via a separate loop? Instead spawn all and main handles timers. */
#else
    pthread_t threads[64];
    int nspawn = g_nworkers < 64 ? g_nworkers : 64;
    for (int i = 1; i < nspawn; i++) {
        pthread_create(&threads[i], NULL, aegis_worker_main, (void *)(intptr_t)i);
    }
#endif
    /* worker 0 also needs to process; run its loop in a spawned thread too */
#ifdef _WIN32
    threads[0] = CreateThread(NULL, 0, aegis_worker_main, (LPVOID)(intptr_t)0, 0, NULL);
#else
    pthread_create(&threads[0], NULL, aegis_worker_main, (void *)(intptr_t)0);
#endif

    /* main thread: timer checks + wait for completion */
    while (1) {
        aegis_timer_check();
        int busy = g_inflight;
        size_t queued = 0;
        for (int i = 0; i < g_nworkers; i++) {
            wq_lock(&g_workers[i]);
            queued += g_workers[i].len;
            wq_unlock(&g_workers[i]);
        }
        int64_t timers = aegis_timer_count();
        int64_t watches = aegis_io_watch_count();
        if (busy == 0 && queued == 0 && timers == 0 && watches == 0) {
            /* grace period */
#ifdef _WIN32
            Sleep(20);
#else
            usleep(20000);
#endif
            aegis_timer_check();
            queued = 0;
            for (int i = 0; i < g_nworkers; i++) {
                wq_lock(&g_workers[i]);
                queued += g_workers[i].len;
                wq_unlock(&g_workers[i]);
            }
            if (g_inflight == 0 && queued == 0 && aegis_timer_count() == 0 && aegis_io_watch_count() == 0) break;
        }
        if (watches > 0) {
            aegis_io_reactor_step(50);
        } else {
#ifdef _WIN32
            Sleep(10);
#else
            usleep(10000);
#endif
        }
    }

    g_workers_running = 0;
    for (int i = 0; i < g_nworkers; i++) {
        wq_lock(&g_workers[i]);
        wq_broadcast(&g_workers[i]);
        wq_unlock(&g_workers[i]);
    }
    /* wake workers */
    for (int i = 0; i < nspawn; i++) {
#ifdef _WIN32
        if (threads[i]) { WaitForSingleObject(threads[i], INFINITE); CloseHandle(threads[i]); }
#else
        pthread_join(threads[i], NULL);
#endif
    }
}

/* ------------------------------------------------------------------ */
/* IO builtins (L1): print family, str() conversions, concat, args    */
/* ------------------------------------------------------------------ */

static int argc_cached = 0;
static aegis_str **argv_str_cached = NULL;

/* Called by the generated `main` shim so argc()/arg(i) see the real
   command line. Args are wrapped once here; arg(i) is then O(1). */
void aegis_set_args(int argc, char **argv) {
    argc_cached = argc;
    if (argv_str_cached != NULL) free(argv_str_cached);
    argv_str_cached = (aegis_str **)calloc((size_t)argc + 1, sizeof(aegis_str *));
    if (argv_str_cached == NULL) { argc_cached = 0; return; }
    for (int i = 0; i < argc; i++) {
        argv_str_cached[i] = aegis_str_from_cstr2(argv[i]);
    }
}

int64_t aegis_argc(void) {
    return (int64_t)argc_cached;
}

/* argv[i]; the empty string when out of range (never NULL). */
const aegis_str *aegis_arg(int64_t i) {
    if (argv_str_cached == NULL || i < 0 || i >= (int64_t)argc_cached) {
        return &g_aegis_str_empty;
    }
    return argv_str_cached[i];
}

void aegis_print_int(int64_t v, int64_t nl) {
    printf("%lld", (long long)v);
    if (nl) {
        fputc('\n', stdout);
    }
}

void aegis_print_bool(int64_t v, int64_t nl) {
    fputs(v ? "true" : "false", stdout);
    if (nl) {
        fputc('\n', stdout);
    }
}

void aegis_print_float(double v, int64_t nl) {
    printf("%g", v);
    if (nl) {
        fputc('\n', stdout);
    }
}

void aegis_print_str(const aegis_str *s, int64_t nl) {
    /* fwrite over the known length: view-safe (no NUL walk) and prints
       embedded NUL bytes, matching the length-based search semantics. */
    const char *d = str_bytes(s);
    size_t n = s ? (size_t)s->len : 0;
    if (n > 0) fwrite(d, 1, n, stdout);
    if (nl) {
        fputc('\n', stdout);
    }
}

/* str(x) conversions: fresh aegis_str copies. */
aegis_str *aegis_str_of_int(int64_t v) {
    char buf[24];
    snprintf(buf, sizeof(buf), "%lld", (long long)v);
    return aegis_str_from_bytes(buf, strlen(buf));
}

aegis_str *aegis_str_of_bool(int64_t v) {
    const char *s = v ? "true" : "false";
    return aegis_str_from_bytes(s, strlen(s));
}

aegis_str *aegis_str_of_float(double v) {
    char buf[40];
    snprintf(buf, sizeof(buf), "%g", v);
    return aegis_str_from_bytes(buf, strlen(buf));
}

/* String concatenation: one fresh aegis_str; Aegis strings are immutable
   so no aliasing bookkeeping is required. */
aegis_str *aegis_str_cat(const aegis_str *a, const aegis_str *b) {
    const char *ad = (a && a->data) ? a->data : "";
    const char *bd = (b && b->data) ? b->data : "";
    size_t la = a ? (size_t)a->len : 0;
    size_t lb = b ? (size_t)b->len : 0;
    if (la == 0 && lb == 0) return &g_aegis_str_empty;
    if (la > SIZE_MAX - lb - 1) {
        fprintf(stderr, "AEGIS: str_cat size overflow\n");
        return NULL;
    }
    aegis_str *out = aegis_str_alloc(la + lb);
    if (out == NULL) return NULL;
    if (la) memcpy(out->data, ad, la);
    if (lb) memcpy(out->data + la, bd, lb);
    out->data[la + lb] = '\0';
    return out;
}

/* I4 boundary marshaling, inbound: every `-> Str` extern result and every
   out-Str slot readback is copied out of the C string (NULL -> ""). C can
   hand back a transient buffer (sqlite3_column_text is only valid until the
   next call on the statement), so the snapshot becomes a durable Aegis Str. */
aegis_str *aegis_str_from_cstr(const char *c) {
    return aegis_str_from_cstr2(c);
}

/* I4: Aegis-visible snapshot of a Str. The automatic outbound conversion
   at extern boundaries uses aegis_str_data instead (zero-copy; strings are
   never freed so the buffer outlives any C call). */
aegis_str *aegis_str_cstr(const aegis_str *s) {
    if (s == NULL) return &g_aegis_str_empty;
    return aegis_str_from_bytes(s->data, s->len);
}

/* L6 format-spec helpers. `prec >= 0` -> "%.*f", `prec < 0` -> "%g". */
aegis_str *aegis_str_fmt_float(double v, int64_t prec) {
    char buf[64];
    if (prec < 0) {
        snprintf(buf, sizeof(buf), "%g", v);
    } else {
        snprintf(buf, sizeof(buf), "%.*f", (int)prec, v);
    }
    return aegis_str_from_bytes(buf, strlen(buf));
}

/* Pad `sd`/`len` to `width` characters: fill char, align 0=left 1=right
   2=center. Returns a fresh aegis_str (never a shorter string). */
static aegis_str *str_pad_bytes(const char *sd, size_t len, int64_t width,
                                int64_t fill, int64_t align) {
    if ((int64_t)len >= width || width < 0) {
        return aegis_str_from_bytes(sd, len);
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
    aegis_str *out = aegis_str_alloc((size_t)width);
    if (out == NULL) {
        return NULL;
    }
    char *p = out->data;
    memset(p, (int)(char)fill, left);
    p += left;
    memcpy(p, sd, len);
    p += len;
    memset(p, (int)(char)fill, right);
    out->data[(size_t)width] = '\0';
    return out;
}

aegis_str *aegis_str_pad(const aegis_str *s, int64_t width, int64_t fill,
                         int64_t align) {
    return str_pad_bytes(str_bytes(s), s ? (size_t)s->len : 0, width,
                         fill, align);
}

/* Pad an Int to `width` with `fill`/`align` (the interp `d`/`g` path). */
aegis_str *aegis_str_fmt_int(int64_t v, int64_t width, int64_t fill, int64_t align) {
    char buf[32];
    snprintf(buf, sizeof(buf), "%lld", (long long)v);
    return str_pad_bytes(buf, strlen(buf), width, fill, align);
}

/* char at index i as a 1-char string (interned, no allocation); empty
   string out of range. */
aegis_str *aegis_str_char(const aegis_str *s, int64_t i) {
    if (s == NULL || s->data == NULL || i < 0 || (uint64_t)i >= s->len) {
        return &g_aegis_str_empty;
    }
    return byte_str((unsigned char)s->data[i]);
}

/* Byte value at index i (0..255), or -1 if out of range / NULL. No allocation. */
int64_t aegis_str_byte_at(const aegis_str *s, int64_t i) {
    if (s == NULL || s->data == NULL || i < 0) return -1;
    if ((uint64_t)i >= s->len) return -1;
    return (unsigned char)s->data[i];
}

/* L3: ASCII-only case mapping; fresh copy, other bytes pass through. */
static aegis_str *str_case_dup(const aegis_str *s, int upper) {
    size_t n = s ? (size_t)s->len : 0;
    const char *sd = str_bytes(s);
    if (n == 0) return &g_aegis_str_empty;
    aegis_str *out = aegis_str_alloc(n);
    if (out == NULL) {
        return NULL;
    }
    for (size_t i = 0; i < n; i++) {
        char c = sd[i];
        if (upper) {
            out->data[i] = (c >= 'a' && c <= 'z') ? (char)(c - 'a' + 'A') : c;
        } else {
            out->data[i] = (c >= 'A' && c <= 'Z') ? (char)(c - 'A' + 'a') : c;
        }
    }
    out->data[n] = '\0';
    return out;
}

aegis_str *aegis_str_to_upper(const aegis_str *s) {
    return str_case_dup(s, 1);
}

aegis_str *aegis_str_to_lower(const aegis_str *s) {
    return str_case_dup(s, 0);
}

static char *str_copy_n(const char *start, size_t n);

/* Repeat s n times; empty string when n <= 0 or s is empty. */
aegis_str *aegis_str_repeat(const aegis_str *s, int64_t n) {
    size_t sl = s ? (size_t)s->len : 0;
    if (n <= 0 || sl == 0) {
        return &g_aegis_str_empty;
    }
    const char *sd = str_bytes(s);
    if ((size_t)n > (SIZE_MAX - sizeof(aegis_str) - 1) / sl) {
        fprintf(stderr, "AEGIS: str_repeat size overflow\n");
        return NULL;
    }
    aegis_str *out = aegis_str_alloc(sl * (size_t)n);
    if (out == NULL) {
        return NULL;
    }
    for (int64_t i = 0; i < n; i++) {
        memcpy(out->data + (size_t)i * sl, sd, sl);
    }
    out->data[sl * (size_t)n] = '\0';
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

/* M1: numeric math builtins â€” libm wrappers (inexpressible in Aegis). */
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
int64_t aegis_str_to_float(const aegis_str *s, double *out) {
    if (!s) return 0;
    const char *p = aegis_str_data(s);
    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r') p++;
    if (*p == '\0') return 0; /* empty */
    errno = 0;
    char *end = NULL;
    double v = strtod(p, &end);
    if (end == p) return 0;              /* no conversion */
    if (errno == ERANGE) return 0;       /* overflow/underflow */
    if (!(v == v)) return 0;             /* NaN */
    if (!isfinite(v)) return 0;          /* +/-Inf */
    while (*end == ' ' || *end == '\t' || *end == '\n' || *end == '\r') end++;
    if (*end != '\0') return 0;          /* trailing junk */
    *out = v;
    return 1;
}

/* String.to_int parser. Full-consumption integer parse (optional leading
 * sign, then digits only). Returns 1 on success (int written to *out) and
 * 0 on failure. Rejects empty input, non-digit characters, and overflow. */
int64_t aegis_str_to_int(const aegis_str *s, int64_t *out) {
    if (!s || !out) return 0;
    /* Bounds-based full-consumption parse: works on views without a
       termination snapshot, and treats an embedded NUL as trailing junk. */
    const char *p = str_bytes(s);
    const char *end = p + (size_t)s->len;
    while (p < end && (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r')) p++;
    if (p == end) return 0;
    int neg = 0;
    if (*p == '+' || *p == '-') { neg = (*p == '-'); p++; }
    if (p == end || *p < '0' || *p > '9') return 0;
    uint64_t v = 0;
    while (p < end && *p >= '0' && *p <= '9') {
        uint64_t d = (uint64_t)(*p - '0');
        if (v > (UINT64_MAX - d) / 10) return 0;
        v = v * 10 + d;
        p++;
    }
    while (p < end && (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r')) p++;
    if (p != end) return 0;
    /* overflow check for signed range */
    if (!neg && v > ((1ULL << 63) - 1)) return 0;
    if (neg && v > (1ULL << 63)) return 0;
    *out = neg ? (int64_t)(0 - v) : (int64_t)v;
    return 1;
}

/* ------------------------------------------------------------------ */
/* M3 file IO + stdin. Strings are malloc'd C strings like the rest of */
/* the runtime; each helper reports success/failure via its return.    */
/* ------------------------------------------------------------------ */

int64_t aegis_file_exists(const aegis_str *path) {
    if (!path) return 0;
    FILE *f = fopen(aegis_str_data(path), "rb");
    if (!f) return 0;
    fclose(f);
    return 1;
}

/* Reads the whole file into a fresh string; 1 on success (written to *out),
 * 0 when the file cannot be opened or read. */
int64_t aegis_file_read(const aegis_str *path, aegis_str **out) {
    if (!path || !out) return 0;
    FILE *f = fopen(aegis_str_data(path), "rb");
    if (!f) return 0;
    size_t cap = 4096;
    size_t len = 0;
    char *buf = (char *)malloc(cap);
    if (!buf) { fclose(f); return 0; }
    size_t n;
    while ((n = fread(buf + len, 1, cap - len, f)) > 0) {
        len += n;
        if (len == cap) {
            if (cap > (size_t)1 << 30) { free(buf); fclose(f); return 0; }
            cap *= 2;
            char *nb = (char *)realloc(buf, cap);
            if (!nb) { free(buf); fclose(f); return 0; }
            buf = nb;
        }
    }
    if (ferror(f)) { free(buf); fclose(f); return 0; }
    fclose(f);
    *out = aegis_str_from_bytes(buf, len);
    free(buf);
    return 1;
}

/* Writes the whole string; returns the byte count, or -1 on failure. */
int64_t aegis_file_write(const aegis_str *path, const aegis_str *data) {
    if (!path || !data) return -1;
    FILE *f = fopen(aegis_str_data(path), "wb");
    if (!f) return -1;
    size_t n = (size_t)data->len;
    size_t w = fwrite(str_bytes(data), 1, n, f);
    fclose(f);
    if (w != n) return -1;
    return (int64_t)w;
}

/* ------------------------------------------------------------------ */
/* W6.2: buffered file handles. The handle is a FILE* as an i64 (the   */
/* same convention as StrBuf's handle); reads and writes are length-  */
/* aware and binary-safe. 0 is the invalid/closed handle.             */
/* ------------------------------------------------------------------ */

static _Thread_local char g_file_error[256];

static void file_set_error(const char *what) {
    int e = errno;
    snprintf(g_file_error, sizeof(g_file_error), "%s: %s", what,
             e ? strerror(e) : "unknown error");
}

static FILE *file_of(int64_t h) {
    return (FILE *)(intptr_t)h;
}

/* Open path: 0=read, 1=write (create/truncate), 2=append, 3=read+write.
   Returns the handle, or 0 on failure (see aegis_file_error). */
int64_t aegis_file_open(const char *path, int64_t mode) {
    if (path == NULL) return 0;
    const char *m = "rb";
    if (mode == 1) m = "wb";
    else if (mode == 2) m = "ab";
    else if (mode == 3) m = "r+b";
    FILE *f = fopen(path, m);
    if (f == NULL) {
        file_set_error(path);
        return 0;
    }
    setvbuf(f, NULL, _IOFBF, 65536);
    return (int64_t)(intptr_t)f;
}

/* Up to max bytes as a fresh string; empty at EOF or on error (check
   aegis_file_eof / aegis_file_error to tell them apart). */
aegis_str *aegis_file_read_chunk(int64_t h, int64_t max) {
    FILE *f = file_of(h);
    if (f == NULL || max <= 0) return &g_aegis_str_empty;
    char *buf = (char *)malloc((size_t)max);
    if (buf == NULL) return &g_aegis_str_empty;
    size_t n = fread(buf, 1, (size_t)max, f);
    if (n == 0) {
        free(buf);
        if (ferror(f)) file_set_error("read");
        return &g_aegis_str_empty;
    }
    aegis_str *s = aegis_str_from_bytes(buf, n);
    free(buf);
    return s;
}

/* One line without its newline (\r\n stripped); empty at EOF or on error. */
aegis_str *aegis_file_read_line(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return &g_aegis_str_empty;
    size_t cap = 128, len = 0;
    char *buf = (char *)malloc(cap);
    if (buf == NULL) return &g_aegis_str_empty;
    int c = EOF;
    while ((c = fgetc(f)) != EOF && c != '\n') {
        if (len + 1 >= cap) {
            cap *= 2;
            char *nb = (char *)realloc(buf, cap);
            if (nb == NULL) {
                free(buf);
                return &g_aegis_str_empty;
            }
            buf = nb;
        }
        buf[len++] = (char)c;
    }
    if (c == EOF && len == 0) {
        free(buf);
        if (ferror(f)) file_set_error("read");
        return &g_aegis_str_empty;
    }
    if (len > 0 && buf[len - 1] == '\r') len--;
    aegis_str *s = aegis_str_from_bytes(buf, len);
    free(buf);
    return s;
}

/* Write len bytes of data; returns len, or -1 on failure. */
int64_t aegis_file_write_handle(int64_t h, const char *data, int64_t len) {
    FILE *f = file_of(h);
    if (f == NULL || len < 0 || data == NULL) return -1;
    size_t w = fwrite(data, 1, (size_t)len, f);
    if (w != (size_t)len) {
        file_set_error("write");
        return -1;
    }
    return (int64_t)w;
}

int64_t aegis_file_flush(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
    if (fflush(f) != 0) {
        file_set_error("flush");
        return -1;
    }
    return 0;
}

/* Flush and push to the OS (fsync/_commit) - the durability step before a
   rename in an atomic update. */
int64_t aegis_file_sync(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
    if (fflush(f) != 0) {
        file_set_error("flush");
        return -1;
    }
#ifdef _WIN32
    if (_commit(_fileno(f)) != 0) {
        file_set_error("sync");
        return -1;
    }
#else
    if (fsync(fileno(f)) != 0) {
        file_set_error("sync");
        return -1;
    }
#endif
    return 0;
}

int64_t aegis_file_seek(int64_t h, int64_t off) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
    if (fseek(f, (long)off, SEEK_SET) != 0) return -1;
    return (int64_t)ftell(f);
}

int64_t aegis_file_tell(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
    return (int64_t)ftell(f);
}

int64_t aegis_file_eof(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return 1;
    return feof(f) ? 1 : 0;
}

int64_t aegis_file_close_handle(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
    if (fclose(f) != 0) {
        file_set_error("close");
        return -1;
    }
    return 0;
}

const char *aegis_file_error(void) {
    return g_file_error[0] ? g_file_error : "";
}

/* Sync one path to disk by opening, fsyncing and closing it (used by the
   atomic-write sequence). 0 on success, -1 on failure. */
int64_t aegis_os_sync_file(const char *path) {
    if (path == NULL) return -1;
    // Read/write: FlushFileBuffers/_commit needs a writable handle.
    FILE *f = fopen(path, "r+b");
    if (f == NULL) return -1;
    int rc = 0;
#ifdef _WIN32
    if (_commit(_fileno(f)) != 0) rc = -1;
#else
    if (fsync(fileno(f)) != 0) rc = -1;
#endif
    fclose(f);
    return rc;
}

/* ------------------------------------------------------------------ */
/* W6.3: advisory file locks on a handle. mode: 0 shared, 1 exclusive,*/
/* 2 try-shared, 3 try-exclusive. 0 acquired, 1 would block, -1 error.*/
/* POSIX locks are advisory; Windows locks are mandatory on the range.*/
/* ------------------------------------------------------------------ */
int64_t aegis_file_lock(int64_t h, int64_t mode) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
#ifdef _WIN32
    HANDLE os_h = (HANDLE)_get_osfhandle(_fileno(f));
    if (os_h == INVALID_HANDLE_VALUE) return -1;
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    DWORD flags = 0;
    if (mode >= 2) flags |= LOCKFILE_FAIL_IMMEDIATELY;
    if (mode == 1 || mode == 3) flags |= LOCKFILE_EXCLUSIVE_LOCK;
    if (LockFileEx(os_h, flags, 0, MAXDWORD, MAXDWORD, &ov)) return 0;
    return (mode >= 2) ? 1 : -1;
#else
    int op = (mode == 1 || mode == 3) ? LOCK_EX : LOCK_SH;
    if (mode >= 2) op |= LOCK_NB;
    if (flock(fileno(f), op) == 0) return 0;
    if (errno == EWOULDBLOCK || errno == EAGAIN) return 1;
    file_set_error("lock");
    return -1;
#endif
}

int64_t aegis_file_unlock(int64_t h) {
    FILE *f = file_of(h);
    if (f == NULL) return -1;
#ifdef _WIN32
    HANDLE os_h = (HANDLE)_get_osfhandle(_fileno(f));
    if (os_h == INVALID_HANDLE_VALUE) return -1;
    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    if (UnlockFileEx(os_h, 0, MAXDWORD, MAXDWORD, &ov)) return 0;
    return -1;
#else
    if (flock(fileno(f), LOCK_UN) == 0) return 0;
    file_set_error("unlock");
    return -1;
#endif
}

/* ------------------------------------------------------------------ */
/* W6.3: filesystem watching. Poll-based: the OS queues changes and   */
/* aegis_watch_poll drains one batch with a timeout. Non-recursive    */
/* (one directory). Windows coalesces notifications more than Linux,  */
/* so the event kinds are coarse by design.                            */
/* ------------------------------------------------------------------ */

#define WATCH_MAX_EVENTS 64

typedef struct aegis_watch {
#ifdef _WIN32
    HANDLE dir;
    HANDLE evt;
    OVERLAPPED ov;
    DWORD buf[2048];
    int pending;
#else
    int fd;
    int wd;
#endif
    char *dirpath;
    int64_t count;
    aegis_str *paths[WATCH_MAX_EVENTS];
    int64_t kinds[WATCH_MAX_EVENTS];
} aegis_watch;

static _Thread_local aegis_watch *g_watch_current = NULL;

static aegis_watch *watch_of(int64_t h) {
    return (aegis_watch *)(intptr_t)h;
}

#ifdef _WIN32
/* Queue the next change notification. The OS only buffers changes while a
   read is pending, so this runs at open and again after every poll. */
static int watch_issue(aegis_watch *w) {
    if (w->pending) return 1;
    ResetEvent(w->evt);
    DWORD filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_CREATION;
    if (!ReadDirectoryChangesW(
            w->dir, w->buf, (DWORD)sizeof(w->buf), FALSE, filter, NULL, &w->ov, NULL)) {
        return 0;
    }
    w->pending = 1;
    return 1;
}
#endif

static void watch_queue(aegis_watch *w, const char *path, int64_t kind) {
    if (w->count >= WATCH_MAX_EVENTS) return;
    w->paths[w->count] = aegis_str_from_cstr2(path);
    w->kinds[w->count] = kind;
    w->count++;
}

/* Open a watcher on directory `path`; 0 on failure. */
int64_t aegis_watch_open(const char *path) {
    if (path == NULL) return 0;
    aegis_watch *w = (aegis_watch *)calloc(1, sizeof(*w));
    if (w == NULL) return 0;
#ifdef _WIN32
    w->dir = CreateFileA(
        path,
        FILE_LIST_DIRECTORY,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
        NULL
    );
    if (w->dir == INVALID_HANDLE_VALUE) {
        free(w);
        return 0;
    }
    w->evt = CreateEventA(NULL, TRUE, FALSE, NULL);
    if (w->evt == NULL) {
        CloseHandle(w->dir);
        free(w);
        return 0;
    }
    memset(&w->ov, 0, sizeof(w->ov));
    w->ov.hEvent = w->evt;
    if (!watch_issue(w)) {
        CloseHandle(w->evt);
        CloseHandle(w->dir);
        free(w);
        return 0;
    }
#else
    w->fd = inotify_init1(IN_NONBLOCK);
    if (w->fd < 0) {
        free(w);
        return 0;
    }
    w->wd = inotify_add_watch(
        w->fd,
        path,
        IN_CREATE | IN_MODIFY | IN_DELETE | IN_MOVED_FROM | IN_MOVED_TO
            | IN_ATTRIB | IN_CLOSE_WRITE
    );
    if (w->wd < 0) {
        close(w->fd);
        free(w);
        return 0;
    }
#endif
    w->dirpath = str_copy_n(path, strlen(path));
    return (int64_t)(intptr_t)w;
}

/* Wait up to timeout_ms for changes; returns the number of events now
   readable through aegis_watch_path/aegis_watch_kind (indices 0..n-1). */
int64_t aegis_watch_poll(int64_t h, int64_t timeout_ms) {
    aegis_watch *w = watch_of(h);
    if (w == NULL) return 0;
    g_watch_current = w;
    w->count = 0;
    int timeout = timeout_ms < 0 ? -1 : (int)timeout_ms;
#ifdef _WIN32
    if (!watch_issue(w)) return 0;
    DWORD wait = WaitForSingleObject(w->evt, timeout < 0 ? INFINITE : (DWORD)timeout);
    if (wait != WAIT_OBJECT_0) return 0;
    DWORD got = 0;
    if (!GetOverlappedResult(w->dir, &w->ov, &got, FALSE)) {
        w->pending = 0;
        return 0;
    }
    w->pending = 0;
    DWORD off = 0;
    while (off < got) {
        FILE_NOTIFY_INFORMATION *info =
            (FILE_NOTIFY_INFORMATION *)(void *)((char *)w->buf + off);
        int wlen = (int)(info->FileNameLength / sizeof(WCHAR));
        if (wlen > 500) wlen = 500;
        WCHAR wname[512];
        memcpy(wname, info->FileName, (size_t)wlen * sizeof(WCHAR));
        wname[wlen] = 0;
        char name[2048];
        int mb = WideCharToMultiByte(CP_UTF8, 0, wname, -1, name, (int)sizeof(name) - 1, NULL, NULL);
        if (mb < 0) mb = 0;
        name[mb] = 0;
        for (int i = 0; i < mb; i++) {
            if (name[i] == '\\') name[i] = '/';
        }
        char full[4096];
        snprintf(full, sizeof(full), "%s/%s", w->dirpath, name);
        int64_t kind = 4;
        if (info->Action == FILE_ACTION_ADDED) kind = 0;
        else if (info->Action == FILE_ACTION_MODIFIED) kind = 1;
        else if (info->Action == FILE_ACTION_REMOVED) kind = 2;
        else if (info->Action == FILE_ACTION_RENAMED_OLD_NAME
                 || info->Action == FILE_ACTION_RENAMED_NEW_NAME) kind = 3;
        watch_queue(w, full, kind);
        if (info->NextEntryOffset == 0) break;
        off += info->NextEntryOffset;
    }
#else
    struct pollfd pfd;
    pfd.fd = w->fd;
    pfd.events = POLLIN;
    pfd.revents = 0;
    int pr = poll(&pfd, 1, timeout);
    if (pr <= 0) return 0;
    char buf[8192];
    ssize_t got;
    while ((got = read(w->fd, buf, sizeof(buf))) > 0) {
        ssize_t off = 0;
        while (off < got) {
            struct inotify_event *ev = (struct inotify_event *)(void *)(buf + off);
            int64_t kind = 4;
            if (ev->mask & IN_CREATE) kind = 0;
            else if (ev->mask & IN_DELETE) kind = 2;
            else if (ev->mask & (IN_MOVED_FROM | IN_MOVED_TO)) kind = 3;
            else if (ev->mask & (IN_MODIFY | IN_CLOSE_WRITE | IN_ATTRIB)) kind = 1;
            if (ev->len > 0) {
                char full[4096];
                snprintf(full, sizeof(full), "%s/%s", w->dirpath, ev->name);
                watch_queue(w, full, kind);
            }
            off += (ssize_t)(sizeof(struct inotify_event) + ev->len);
        }
    }
#endif
    return w->count;
}

/* Path of the i-th event of the last poll. */
const char *aegis_watch_path(int64_t i) {
    if (g_watch_current == NULL || i < 0 || i >= g_watch_current->count) return "";
    return str_bytes(g_watch_current->paths[i]);
}

/* Coarse kind of the i-th event: create/modify/delete/rename/other. */
const char *aegis_watch_kind(int64_t i) {
    if (g_watch_current == NULL || i < 0 || i >= g_watch_current->count) return "other";
    switch (g_watch_current->kinds[i]) {
        case 0: return "create";
        case 1: return "modify";
        case 2: return "delete";
        case 3: return "rename";
        default: return "other";
    }
}

int64_t aegis_watch_close(int64_t h) {
    aegis_watch *w = watch_of(h);
    if (w == NULL) return -1;
    if (g_watch_current == w) g_watch_current = NULL;
#ifdef _WIN32
    if (w->pending) {
        CancelIo(w->dir);
        WaitForSingleObject(w->evt, 1000);
    }
    CloseHandle(w->evt);
    CloseHandle(w->dir);
#else
    inotify_rm_watch(w->fd, w->wd);
    close(w->fd);
#endif
    free(w->dirpath);
    free(w);
    return 0;
}



/* Reads one line from stdin (newline stripped). Returns 1 when a line was
 * read (written to *out), 0 at EOF before any character. */
int64_t aegis_read_line(aegis_str **out) {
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
            if (cap > (size_t)1 << 30) { free(buf); return 0; }
            cap *= 2;
            char *nb = (char *)realloc(buf, cap);
            if (!nb) { free(buf); return 0; }
            buf = nb;
        }
        buf[len++] = (char)c;
    }
    if (!any && c == EOF) { free(buf); return 0; }
    *out = aegis_str_from_bytes(buf, len);
    free(buf);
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

static _Thread_local uint64_t aegis_rand_state = 0x9E3779B97F4A7C15ULL;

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
    uint64_t span = (uint64_t)hi - (uint64_t)lo;
    return (int64_t)((uint64_t)lo + (aegis_rand_next() % span));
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
    if (n > 0 && start != NULL) memcpy(out, start, n);
    out[n] = '\0';
    return out;
}

/* ------------------------------------------------------------------ */
/* Mutable byte buffer (StrBuf backing). A handle is a pointer to an  */
/* aegis_buf struct; 0 (NULL) denotes an empty/uninitialised buffer.  */
/* ------------------------------------------------------------------ */
typedef struct {
    size_t len;
    size_t cap;
    char *data;
} aegis_buf;

int64_t aegis_buf_new(void) {
    aegis_buf *b = (aegis_buf *)malloc(sizeof(aegis_buf));
    if (b == NULL) return 0;
    b->len = 0;
    b->cap = 0;
    b->data = NULL;
    return (int64_t)(intptr_t)b;
}

static aegis_buf *buf_of(int64_t h) {
    return (aegis_buf *)(intptr_t)h;
}

int64_t aegis_buf_reserve(int64_t h, int64_t n) {
    aegis_buf *b = buf_of(h);
    if (b == NULL) return -1;
    if (n <= 0) return 0;
    if ((size_t)n <= b->cap) return 0;
    size_t cap = b->cap ? b->cap : 16;
    while (cap < (size_t)n) {
        if (cap > SIZE_MAX / 2) { cap = (size_t)n; break; }
        cap *= 2;
    }
    char *nd = (char *)realloc(b->data, cap);
    if (nd == NULL) return -1;
    if (cap > b->cap) memset(nd + b->cap, 0, cap - b->cap);
    b->data = nd;
    b->cap = cap;
    return 0;
}

void aegis_buf_free(int64_t h) {
    aegis_buf *b = buf_of(h);
    if (b == NULL) return;
    free(b->data);
    free(b);
}

void aegis_buf_append_char(int64_t h, const char *c) {
    aegis_buf *b = buf_of(h);
    if (b == NULL) return;
    if (b->len + 2 > b->cap) {
        if (aegis_buf_reserve(h, (int64_t)(b->len + 16)) != 0) {
            fault_report("oom", "buffer append failed");
            abort();
        }
    }
    char ch = (c != NULL && c[0] != '\0') ? c[0] : '\0';
    b->data[b->len++] = ch;
    b->data[b->len] = '\0';
}

void aegis_buf_append_byte(int64_t h, int64_t byte) {
    aegis_buf *b = buf_of(h);
    if (b == NULL) return;
    if (b->len + 2 > b->cap) {
        if (aegis_buf_reserve(h, (int64_t)(b->len + 16)) != 0) {
            fault_report("oom", "buffer append failed");
            abort();
        }
    }
    b->data[b->len++] = (char)byte;
    b->data[b->len] = '\0';
}

void aegis_buf_append_str(int64_t h, const char *s) {
    aegis_buf *b = buf_of(h);
    if (b == NULL || s == NULL) return;
    size_t sl = strlen(s);
    if (sl == 0) return;
    if (b->len + sl + 1 > b->cap) {
        if (aegis_buf_reserve(h, (int64_t)(b->len + sl + 1)) != 0) {
            fault_report("oom", "buffer append failed");
            abort();
        }
    }
    memcpy(b->data + b->len, s, sl);
    b->len += sl;
    b->data[b->len] = '\0';
}

void aegis_buf_append_int(int64_t h, int64_t v) {
    char tmp[24];
    snprintf(tmp, sizeof(tmp), "%lld", (long long)v);
    aegis_buf_append_str(h, tmp);
}

void aegis_buf_append_float(int64_t h, double v) {
    char tmp[64];
    snprintf(tmp, sizeof(tmp), "%g", v);
    aegis_buf_append_str(h, tmp);
}

int64_t aegis_buf_len(int64_t h) {
    aegis_buf *b = buf_of(h);
    if (b == NULL) return 0;
    return (int64_t)b->len;
}

void aegis_buf_clear(int64_t h) {
    aegis_buf *b = buf_of(h);
    if (b == NULL) return;
    b->len = 0;
    if (b->data != NULL) b->data[0] = '\0';
}

char *aegis_buf_to_str(int64_t h) {
    aegis_buf *b = buf_of(h);
    if (b == NULL || b->data == NULL || b->len == 0) {
        return str_copy_n("", 0);
    }
    return str_copy_n(b->data, b->len);
}

/* Binary-safe variant: the buffer may hold NUL bytes, so build an
   aegis_str by length instead of letting the C boundary stop at a NUL. */
aegis_str *aegis_buf_to_aegis_str(int64_t h) {
    aegis_buf *b = buf_of(h);
    if (b == NULL || b->data == NULL || b->len == 0) {
        return aegis_str_from_bytes("", 0);
    }
    return aegis_str_from_bytes(b->data, b->len);
}

int64_t aegis_buf_write_file(int64_t h, const char *path) {
    aegis_buf *b = buf_of(h);
    if (b == NULL || path == NULL) return -1;
    FILE *f = fopen(path, "wb");
    if (f == NULL) return -1;
    if (b->data != NULL && b->len > 0) {
        if (fwrite(b->data, 1, b->len, f) != b->len) { fclose(f); return -1; }
    }
    if (fflush(f) != 0) { fclose(f); return -1; }
    if (fclose(f) != 0) return -1;
    return 0;
}

/* ------------------------------------------------------------------ */
/* GUI canvas: an RGBA pixel buffer behind an opaque handle. A handle */
/* is a pointer to an aegis_canvas; 0 means invalid. Not thread-safe. */
/* Colors are 0xRRGGBBAA.                                             */
/* ------------------------------------------------------------------ */
typedef struct {
    int32_t w;
    int32_t h;
    uint8_t *px;
    /* clip rect (x0,y0,x1,y1) and a small save stack for nested clips */
    int32_t clip[4];
    int32_t clip_stack[8][4];
    int32_t clip_depth;
} aegis_canvas;

static aegis_canvas *canvas_of(int64_t h) {
    return (aegis_canvas *)(intptr_t)h;
}

static void canvas_clip_full(aegis_canvas *c) {
    c->clip[0] = 0;
    c->clip[1] = 0;
    c->clip[2] = c->w;
    c->clip[3] = c->h;
}

int64_t aegis_canvas_new(int64_t w, int64_t h) {
    if (w <= 0 || h <= 0 || w > 16384 || h > 16384) return 0;
    aegis_canvas *c = (aegis_canvas *)malloc(sizeof(aegis_canvas));
    if (c == NULL) return 0;
    c->w = (int32_t)w;
    c->h = (int32_t)h;
    c->px = (uint8_t *)calloc((size_t)(w * h * 4), 1);
    if (c->px == NULL) {
        free(c);
        return 0;
    }
    c->clip_depth = 0;
    canvas_clip_full(c);
    return (int64_t)(intptr_t)c;
}

void aegis_canvas_free(int64_t h) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL) return;
    free(c->px);
    free(c);
}

int64_t aegis_canvas_w(int64_t h) {
    aegis_canvas *c = canvas_of(h);
    return c == NULL ? 0 : c->w;
}

int64_t aegis_canvas_h(int64_t h) {
    aegis_canvas *c = canvas_of(h);
    return c == NULL ? 0 : c->h;
}

void aegis_canvas_set_pixel(int64_t h, int64_t x, int64_t y, int64_t color) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL || x < c->clip[0] || y < c->clip[1] || x >= c->clip[2] || y >= c->clip[3]) return;
    uint8_t *p = c->px + ((size_t)y * (size_t)c->w + (size_t)x) * 4;
    p[0] = (uint8_t)((color >> 24) & 0xFF);
    p[1] = (uint8_t)((color >> 16) & 0xFF);
    p[2] = (uint8_t)((color >> 8) & 0xFF);
    p[3] = (uint8_t)(color & 0xFF);
}

int64_t aegis_canvas_get_pixel(int64_t h, int64_t x, int64_t y) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL || x < 0 || y < 0 || x >= c->w || y >= c->h) return 0;
    uint8_t *p = c->px + ((size_t)y * (size_t)c->w + (size_t)x) * 4;
    return ((int64_t)p[0] << 24) | ((int64_t)p[1] << 16) | ((int64_t)p[2] << 8) | p[3];
}

void aegis_canvas_fill_rect(int64_t h, int64_t x, int64_t y, int64_t w, int64_t hh, int64_t color) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL || w <= 0 || hh <= 0) return;
    int64_t x0 = x < c->clip[0] ? c->clip[0] : x;
    int64_t y0 = y < c->clip[1] ? c->clip[1] : y;
    int64_t x1 = x + w;
    int64_t y1 = y + hh;
    if (x1 > c->clip[2]) x1 = c->clip[2];
    if (y1 > c->clip[3]) y1 = c->clip[3];
    uint8_t r = (uint8_t)((color >> 24) & 0xFF);
    uint8_t g = (uint8_t)((color >> 16) & 0xFF);
    uint8_t b = (uint8_t)((color >> 8) & 0xFF);
    uint8_t a = (uint8_t)(color & 0xFF);
    for (int64_t yy = y0; yy < y1; yy++) {
        uint8_t *row = c->px + ((size_t)yy * (size_t)c->w) * 4;
        for (int64_t xx = x0; xx < x1; xx++) {
            uint8_t *p = row + (size_t)xx * 4;
            p[0] = r;
            p[1] = g;
            p[2] = b;
            p[3] = a;
        }
    }
}

/* Push an intersection clip; pop restores the previous one. The stack is
   small and fixed (8 deep) - nesting deeper than that is ignored. */
void aegis_canvas_clip_push(int64_t h, int64_t x, int64_t y, int64_t w, int64_t hh) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL || c->clip_depth >= 8) return;
    memcpy(c->clip_stack[c->clip_depth], c->clip, sizeof(c->clip));
    c->clip_depth++;
    int64_t x0 = x < c->clip[0] ? c->clip[0] : x;
    int64_t y0 = y < c->clip[1] ? c->clip[1] : y;
    int64_t x1 = x + w;
    int64_t y1 = y + hh;
    if (x1 > c->clip[2]) x1 = c->clip[2];
    if (y1 > c->clip[3]) y1 = c->clip[3];
    if (x1 < x0) x1 = x0;
    if (y1 < y0) y1 = y0;
    c->clip[0] = (int32_t)x0;
    c->clip[1] = (int32_t)y0;
    c->clip[2] = (int32_t)x1;
    c->clip[3] = (int32_t)y1;
}

void aegis_canvas_clip_pop(int64_t h) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL || c->clip_depth <= 0) return;
    c->clip_depth--;
    memcpy(c->clip, c->clip_stack[c->clip_depth], sizeof(c->clip));
}

void aegis_canvas_line(int64_t h, int64_t x0, int64_t y0, int64_t x1, int64_t y1, int64_t color) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL) return;
    int64_t dx = x1 > x0 ? x1 - x0 : x0 - x1;
    int64_t dy = y1 > y0 ? y1 - y0 : y0 - y1;
    int64_t sx = x0 < x1 ? 1 : -1;
    int64_t sy = y0 < y1 ? 1 : -1;
    int64_t err = dx - dy;
    for (;;) {
        aegis_canvas_set_pixel(h, x0, y0, color);
        if (x0 == x1 && y0 == y1) break;
        int64_t e2 = 2 * err;
        if (e2 > -dy) { err -= dy; x0 += sx; }
        if (e2 < dx) { err += dx; y0 += sy; }
    }
}

int64_t aegis_canvas_hash(int64_t h) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL) return 0;
    uint64_t hash = 1469598103934665603ULL;
    size_t n = (size_t)c->w * (size_t)c->h * 4;
    for (size_t i = 0; i < n; i++) {
        hash ^= c->px[i];
        hash *= 1099511628211ULL;
    }
    return (int64_t)hash;
}

aegis_str *aegis_canvas_bytes(int64_t h) {
    aegis_canvas *c = canvas_of(h);
    if (c == NULL) return aegis_str_from_bytes("", 0);
    return aegis_str_from_bytes((const char *)c->px, (int64_t)((size_t)c->w * (size_t)c->h * 4));
}

/* ------------------------------------------------------------------ */
/* GUI window backend. The Aegis side is gui_window.aegis and is the */
/* same on every platform; this is the platform layer (Win32 today,  */
/* X11/Cocoa later implementing the same externs). Single window,     */
/* main thread only. Event kinds: 0 none, 1 quit, 2 click, 3 move,   */
/* 4 key, 5 text, 6 scroll (wheel delta in ev_delta, positive = up).  */
/* ------------------------------------------------------------------ */
#ifdef _WIN32
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")

typedef struct {
    HWND hwnd;
    int width;
    int height;
    int ev_kind;
    int ev_x;
    int ev_y;
    int ev_delta;
    char ev_key[32];
    char ev_text[32];
} aegis_gui_window;

static aegis_gui_window *g_gui_win = NULL;

static LRESULT CALLBACK aegis_gui_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    aegis_gui_window *w = g_gui_win;
    switch (msg) {
        case WM_CLOSE:
            if (w != NULL) w->ev_kind = 1;
            return 0;
        case WM_DESTROY:
            PostQuitMessage(0);
            return 0;
        case WM_MOUSEMOVE:
            if (w != NULL && w->ev_kind == 0) {
                w->ev_kind = 3;
                w->ev_x = (int)(int16_t)LOWORD(lp);
                w->ev_y = (int)(int16_t)HIWORD(lp);
            }
            return 0;
        case WM_LBUTTONDOWN:
            if (w != NULL) {
                w->ev_kind = 2;
                w->ev_x = (int)(int16_t)LOWORD(lp);
                w->ev_y = (int)(int16_t)HIWORD(lp);
            }
            return 0;
        case WM_CHAR:
            if (w != NULL) {
                if (wp == 32) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "space");
                } else if (wp >= 32 && wp < 127) {
                    w->ev_kind = 5;
                    w->ev_text[0] = (char)wp;
                    w->ev_text[1] = '\0';
                } else if (wp == 13) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "enter");
                } else if (wp == 9) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "tab");
                } else if (wp == 8) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "backspace");
                }
            }
            return 0;
        case WM_MOUSEWHEEL:
            if (w != NULL) {
                POINT pt;
                pt.x = (LONG)(int16_t)LOWORD(lp);
                pt.y = (LONG)(int16_t)HIWORD(lp);
                ScreenToClient(hwnd, &pt);
                w->ev_kind = 6;
                w->ev_delta = (int)((int16_t)HIWORD(wp)) / 120;
                if (w->ev_delta == 0) w->ev_delta = ((int16_t)HIWORD(wp)) > 0 ? 1 : -1;
                w->ev_x = (int)pt.x;
                w->ev_y = (int)pt.y;
            }
            return 0;
        case WM_KEYDOWN:
            if (w != NULL) {
                if (wp == VK_ESCAPE) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "escape");
                } else if (wp == VK_LEFT) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "left");
                } else if (wp == VK_RIGHT) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "right");
                } else if (wp == VK_UP) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "up");
                } else if (wp == VK_DOWN) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "down");
                } else if (wp == VK_HOME) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "home");
                } else if (wp == VK_END) {
                    w->ev_kind = 4;
                    snprintf(w->ev_key, sizeof(w->ev_key), "end");
                }
            }
            return 0;
        case WM_PAINT: {
            PAINTSTRUCT ps;
            BeginPaint(hwnd, &ps);
            EndPaint(hwnd, &ps);
            return 0;
        }
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

int64_t aegis_gui_open(const char *title, int64_t cw, int64_t ch) {
    if (g_gui_win != NULL) return (int64_t)(intptr_t)g_gui_win;
    if (cw <= 0 || ch <= 0 || cw > 8192 || ch > 8192) return 0;
    aegis_gui_window *w = (aegis_gui_window *)calloc(1, sizeof(aegis_gui_window));
    if (w == NULL) return 0;
    HINSTANCE inst = GetModuleHandleW(NULL);
    WNDCLASSW wc;
    memset(&wc, 0, sizeof wc);
    wc.lpfnWndProc = aegis_gui_wndproc;
    wc.hInstance = inst;
    wc.hCursor = LoadCursorW(NULL, (LPCWSTR)IDC_ARROW);
    wc.lpszClassName = L"AegisGuiWindow";
    RegisterClassW(&wc);
    RECT rc;
    rc.left = 0;
    rc.top = 0;
    rc.right = (LONG)cw;
    rc.bottom = (LONG)ch;
    AdjustWindowRect(&rc, WS_OVERLAPPEDWINDOW, FALSE);
    WCHAR wtitle[256];
    MultiByteToWideChar(CP_UTF8, 0, title != NULL ? title : "Aegis", -1, wtitle, 256);
    HWND hwnd = CreateWindowExW(0, L"AegisGuiWindow", wtitle, WS_OVERLAPPEDWINDOW,
                               CW_USEDEFAULT, CW_USEDEFAULT, rc.right - rc.left, rc.bottom - rc.top,
                               NULL, NULL, inst, NULL);
    if (hwnd == NULL) {
        free(w);
        return 0;
    }
    w->hwnd = hwnd;
    w->width = (int)cw;
    w->height = (int)ch;
    g_gui_win = w;
    ShowWindow(hwnd, SW_SHOW);
    UpdateWindow(hwnd);
    return (int64_t)(intptr_t)w;
}

void aegis_gui_close(int64_t h) {
    aegis_gui_window *w = (aegis_gui_window *)(intptr_t)h;
    if (w == NULL) return;
    if (g_gui_win == w) g_gui_win = NULL;
    if (w->hwnd != NULL) DestroyWindow(w->hwnd);
    free(w);
}

int64_t aegis_gui_present(int64_t h, int64_t canvas_h) {
    aegis_gui_window *w = (aegis_gui_window *)(intptr_t)h;
    aegis_canvas *c = canvas_of(canvas_h);
    if (w == NULL || c == NULL || w->hwnd == NULL) return 0;
    HDC dc = GetDC(w->hwnd);
    if (dc == NULL) return 0;
    /* GDI wants BGRA in memory; the canvas is RGBA. */
    size_t n = (size_t)c->w * (size_t)c->h;
    uint8_t *tmp = (uint8_t *)malloc(n * 4);
    if (tmp == NULL) {
        ReleaseDC(w->hwnd, dc);
        return 0;
    }
    for (size_t i = 0; i < n; i++) {
        tmp[i * 4 + 0] = c->px[i * 4 + 2];
        tmp[i * 4 + 1] = c->px[i * 4 + 1];
        tmp[i * 4 + 2] = c->px[i * 4 + 0];
        tmp[i * 4 + 3] = c->px[i * 4 + 3];
    }
    BITMAPINFO bi;
    memset(&bi, 0, sizeof bi);
    bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth = c->w;
    bi.bmiHeader.biHeight = -c->h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    StretchDIBits(dc, 0, 0, c->w, c->h, 0, 0, c->w, c->h, tmp, &bi, DIB_RGB_COLORS, SRCCOPY);
    ReleaseDC(w->hwnd, dc);
    free(tmp);
    return 1;
}

int64_t aegis_gui_poll(int64_t h, int64_t timeout_ms) {
    aegis_gui_window *w = (aegis_gui_window *)(intptr_t)h;
    if (w == NULL) return 0;
    MSG msg;
    while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) {
        if (msg.message == WM_QUIT) {
            w->ev_kind = 1;
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    if (w->ev_kind != 0) {
        int k = w->ev_kind;
        w->ev_kind = 0;
        return k;
    }
    if (timeout_ms > 0) Sleep((DWORD)(timeout_ms > 100 ? 100 : timeout_ms));
    return 0;
}

int64_t aegis_gui_event_x(void) { return g_gui_win != NULL ? g_gui_win->ev_x : 0; }
int64_t aegis_gui_event_y(void) { return g_gui_win != NULL ? g_gui_win->ev_y : 0; }
int64_t aegis_gui_event_delta(void) { return g_gui_win != NULL ? g_gui_win->ev_delta : 0; }
const char *aegis_gui_event_key(void) { return g_gui_win != NULL ? g_gui_win->ev_key : ""; }
const char *aegis_gui_event_text(void) { return g_gui_win != NULL ? g_gui_win->ev_text : ""; }

#else /* POSIX: X11 backend through dlopen; headless no-op without a display */

/* Minimal Xlib surface - no X headers needed, and libX11 is optional. */
typedef struct _XDisplay Display;
typedef unsigned long XWindow;
typedef unsigned long XDrawable;
typedef unsigned long XAtom;
typedef struct _XGC *GC;
typedef struct _XImage XImage;
typedef struct {
    void *visual;
    unsigned long visualid;
    int screen;
    int depth;
    int c_class;
    unsigned long red_mask;
    unsigned long green_mask;
    unsigned long blue_mask;
    int colormap_size;
    int bits_per_rgb;
} XVisualInfo;
typedef union {
    int type;
    long pad[24];
} XEvent;

/* XButtonEvent prefix, enough to read x/y/button from a ButtonPress. */
typedef struct {
    int type;
    unsigned long serial;
    int send_event;
    Display *display;
    XWindow window;
    XWindow root;
    XWindow subwindow;
    unsigned long time;
    int x;
    int y;
    int x_root;
    int y_root;
    unsigned int state;
    unsigned int button;
    int same_screen;
} XButtonEvent;

static void *g_x11 = NULL;
static Display *(*x_open_display)(const char *);
static int (*x_default_screen)(Display *);
static XWindow (*x_root_window)(Display *, int);
static XWindow (*x_create_simple_window)(Display *, XWindow, int, int, unsigned, unsigned, unsigned, unsigned long, unsigned long);
static int (*x_store_name)(Display *, XWindow, const char *);
static int (*x_select_input)(Display *, XWindow, long);
static int (*x_map_window)(Display *, XWindow);
static int (*x_flush)(Display *);
static int (*x_sync)(Display *, int);
static GC (*x_create_gc)(Display *, XDrawable, unsigned long, void *);
static XImage *(*x_create_image)(Display *, void *, unsigned, int, int, char *, unsigned, unsigned, int, int);
static int (*x_put_image)(Display *, XDrawable, GC, XImage *, int, int, int, int, unsigned, unsigned);
static int (*x_destroy_image)(XImage *);
static int (*x_query_pointer)(Display *, XWindow, XWindow *, XWindow *, int *, int *, int *, int *, unsigned *);
static int (*x_pending)(Display *);
static int (*x_next_event)(Display *, XEvent *);
static int (*x_match_visual_info)(Display *, int, int, int, XVisualInfo *);
static int (*x_destroy_window)(Display *, XWindow);
static int (*x_close_display)(Display *);
static XAtom (*x_intern_atom)(Display *, const char *, int);
static int (*x_set_wm_protocols)(Display *, XWindow, XAtom *, int);
static int (*x_lookup_string)(XEvent *, char *, int, unsigned long *, void *);

static int x11_ready(void) {
    if (g_x11 == (void *)-1) return 0;
    if (g_x11 != NULL) return 1;
    g_x11 = dlopen("libX11.so.6", RTLD_NOW | RTLD_LOCAL);
    if (g_x11 == NULL) g_x11 = dlopen("libX11.so", RTLD_NOW | RTLD_LOCAL);
    if (g_x11 == NULL) {
        g_x11 = (void *)-1;
        return 0;
    }
    *(void **)(&x_open_display) = dlsym(g_x11, "XOpenDisplay");
    *(void **)(&x_default_screen) = dlsym(g_x11, "XDefaultScreen");
    *(void **)(&x_root_window) = dlsym(g_x11, "XRootWindow");
    *(void **)(&x_create_simple_window) = dlsym(g_x11, "XCreateSimpleWindow");
    *(void **)(&x_store_name) = dlsym(g_x11, "XStoreName");
    *(void **)(&x_select_input) = dlsym(g_x11, "XSelectInput");
    *(void **)(&x_map_window) = dlsym(g_x11, "XMapWindow");
    *(void **)(&x_flush) = dlsym(g_x11, "XFlush");
    *(void **)(&x_sync) = dlsym(g_x11, "XSync");
    *(void **)(&x_create_gc) = dlsym(g_x11, "XCreateGC");
    *(void **)(&x_create_image) = dlsym(g_x11, "XCreateImage");
    *(void **)(&x_put_image) = dlsym(g_x11, "XPutImage");
    *(void **)(&x_destroy_image) = dlsym(g_x11, "XDestroyImage");
    *(void **)(&x_query_pointer) = dlsym(g_x11, "XQueryPointer");
    *(void **)(&x_pending) = dlsym(g_x11, "XPending");
    *(void **)(&x_next_event) = dlsym(g_x11, "XNextEvent");
    *(void **)(&x_match_visual_info) = dlsym(g_x11, "XMatchVisualInfo");
    *(void **)(&x_destroy_window) = dlsym(g_x11, "XDestroyWindow");
    *(void **)(&x_close_display) = dlsym(g_x11, "XCloseDisplay");
    *(void **)(&x_intern_atom) = dlsym(g_x11, "XInternAtom");
    *(void **)(&x_set_wm_protocols) = dlsym(g_x11, "XSetWMProtocols");
    *(void **)(&x_lookup_string) = dlsym(g_x11, "XLookupString");
    if (x_open_display == NULL || x_default_screen == NULL || x_create_simple_window == NULL
        || x_map_window == NULL || x_flush == NULL || x_create_gc == NULL
        || x_create_image == NULL || x_put_image == NULL || x_destroy_image == NULL
        || x_query_pointer == NULL || x_pending == NULL || x_next_event == NULL
        || x_match_visual_info == NULL || x_destroy_window == NULL
        || x_close_display == NULL) {
        g_x11 = (void *)-1;
        return 0;
    }
    return 1;
}

typedef struct {
    Display *dpy;
    XWindow win;
    GC gc;
    void *visual;
    int depth;
    int width;
    int height;
    int ev_kind;
    int ev_x;
    int ev_y;
    int ev_delta;
    char ev_key[32];
    char ev_text[32];
    int prev_button1;
    int last_x;
    int last_y;
} aegis_gui_window;

static aegis_gui_window *g_gui_win = NULL;

int64_t aegis_gui_open(const char *title, int64_t cw, int64_t ch) {
    if (g_gui_win != NULL) return (int64_t)(intptr_t)g_gui_win;
    if (cw <= 0 || ch <= 0 || cw > 8192 || ch > 8192) return 0;
    if (!x11_ready()) return 0;
    Display *dpy = x_open_display(NULL);
    if (dpy == NULL) return 0; /* no DISPLAY: headless */
    int scr = x_default_screen(dpy);
    XVisualInfo vi;
    memset(&vi, 0, sizeof vi);
    /* TrueColor class is 4; 24-bit is the common depth. */
    if (!x_match_visual_info(dpy, scr, 24, 4, &vi) && !x_match_visual_info(dpy, scr, 32, 4, &vi)) {
        x_close_display(dpy);
        return 0;
    }
    XWindow root = x_root_window(dpy, scr);
    XWindow win = x_create_simple_window(dpy, root, 0, 0, (unsigned)cw, (unsigned)ch, 1, 0, 0x00202020);
    if (win == 0) {
        x_close_display(dpy);
        return 0;
    }
    aegis_gui_window *w = (aegis_gui_window *)calloc(1, sizeof(aegis_gui_window));
    if (w == NULL) {
        x_destroy_window(dpy, win);
        x_close_display(dpy);
        return 0;
    }
    w->dpy = dpy;
    w->win = win;
    w->visual = vi.visual;
    w->depth = vi.depth;
    w->width = (int)cw;
    w->height = (int)ch;
    w->gc = x_create_gc(dpy, win, 0, NULL);
    x_store_name(dpy, win, title != NULL ? title : "Aegis");
    /* Exposure | KeyPress | StructureNotify */
    x_select_input(dpy, win, (1L << 15) | 1L | (1L << 17) | (1L << 2));
    if (x_intern_atom != NULL && x_set_wm_protocols != NULL) {
        XAtom del = x_intern_atom(dpy, "WM_DELETE_WINDOW", 0);
        x_set_wm_protocols(dpy, win, &del, 1);
    }
    x_map_window(dpy, win);
    x_flush(dpy);
    g_gui_win = w;
    return (int64_t)(intptr_t)w;
}

void aegis_gui_close(int64_t h) {
    aegis_gui_window *w = (aegis_gui_window *)(intptr_t)h;
    if (w == NULL) return;
    if (g_gui_win == w) g_gui_win = NULL;
    if (w->dpy != NULL && w->win != 0) x_destroy_window(w->dpy, w->win);
    if (w->dpy != NULL) x_close_display(w->dpy);
    free(w);
}

int64_t aegis_gui_present(int64_t h, int64_t canvas_h) {
    aegis_gui_window *w = (aegis_gui_window *)(intptr_t)h;
    aegis_canvas *c = canvas_of(canvas_h);
    if (w == NULL || w->dpy == NULL || c == NULL) return 0;
    size_t n = (size_t)c->w * (size_t)c->h;
    char *data = (char *)malloc(n * 4);
    if (data == NULL) return 0;
    /* X11 32bpp truecolor is BGRX in memory; the canvas is RGBA. */
    for (size_t i = 0; i < n; i++) {
        data[i * 4 + 0] = (char)c->px[i * 4 + 2];
        data[i * 4 + 1] = (char)c->px[i * 4 + 1];
        data[i * 4 + 2] = (char)c->px[i * 4 + 0];
        data[i * 4 + 3] = 0;
    }
    XImage *img = x_create_image(w->dpy, w->visual, (unsigned)w->depth, 2, 0, data,
                                 (unsigned)c->w, (unsigned)c->h, 32, 0);
    if (img == NULL) {
        free(data);
        return 0;
    }
    x_put_image(w->dpy, w->win, w->gc, img, 0, 0, 0, 0, (unsigned)c->w, (unsigned)c->h);
    x_destroy_image(img); /* frees `data` too */
    x_flush(w->dpy);
    return 1;
}

int64_t aegis_gui_poll(int64_t h, int64_t timeout_ms) {
    aegis_gui_window *w = (aegis_gui_window *)(intptr_t)h;
    if (w == NULL || w->dpy == NULL) return 0;
    while (x_pending(w->dpy) > 0) {
        XEvent ev;
        memset(&ev, 0, sizeof ev);
        x_next_event(w->dpy, &ev);
        int type = ev.type;
        if (type == 33) { /* ClientMessage: WM_DELETE_WINDOW */
            w->ev_kind = 1;
        } else if (type == 17) { /* DestroyNotify */
            w->ev_kind = 1;
        } else if (type == 4) { /* ButtonPress: the wheel is buttons 4/5 */
            XButtonEvent *be = (XButtonEvent *)&ev;
            if (be->button == 4 || be->button == 5) {
                w->ev_kind = 6;
                w->ev_delta = be->button == 4 ? 1 : -1;
                w->ev_x = be->x;
                w->ev_y = be->y;
            }
        } else if (type == 2) { /* KeyPress */
            char text[32];
            memset(text, 0, sizeof text);
            unsigned long ks = 0;
            int n = x_lookup_string(&ev, text, (int)sizeof text - 1, &ks, NULL);
            if (ks == 0xFF08) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "backspace");
            } else if (ks == 0xFF0D) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "enter");
            } else if (ks == 0xFF09) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "tab");
            } else if (ks == 0xFF1B) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "escape");
            } else if (ks == 0x20) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "space");
            } else if (ks == 0xFF51) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "left");
            } else if (ks == 0xFF52) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "up");
            } else if (ks == 0xFF53) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "right");
            } else if (ks == 0xFF54) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "down");
            } else if (ks == 0xFF50) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "home");
            } else if (ks == 0xFF57) {
                w->ev_kind = 4;
                snprintf(w->ev_key, sizeof w->ev_key, "end");
            } else if (n > 0) {
                w->ev_kind = 5;
                memcpy(w->ev_text, text, (size_t)n);
                w->ev_text[n] = '\0';
            }
        }
        if (w->ev_kind != 0) break;
    }
    if (w->ev_kind == 0) {
        XWindow root_ret = 0;
        XWindow child_ret = 0;
        int rx = 0;
        int ry = 0;
        int wx = 0;
        int wy = 0;
        unsigned mask = 0;
        if (x_query_pointer(w->dpy, w->win, &root_ret, &child_ret, &rx, &ry, &wx, &wy, &mask)) {
            w->ev_x = wx;
            w->ev_y = wy;
            int b1 = ((int)mask & 0x100) != 0 ? 1 : 0;
            if (b1 == 1 && w->prev_button1 == 0) {
                w->ev_kind = 2;
            } else if (wx != w->last_x || wy != w->last_y) {
                w->ev_kind = 3;
            }
            w->prev_button1 = b1;
            w->last_x = wx;
            w->last_y = wy;
        }
    }
    if (w->ev_kind != 0) {
        int k = w->ev_kind;
        w->ev_kind = 0;
        return k;
    }
    if (timeout_ms > 0) {
        usleep((useconds_t)((timeout_ms > 100 ? 100 : timeout_ms) * 1000));
    }
    return 0;
}

int64_t aegis_gui_event_x(void) { return g_gui_win != NULL ? g_gui_win->ev_x : 0; }
int64_t aegis_gui_event_y(void) { return g_gui_win != NULL ? g_gui_win->ev_y : 0; }
int64_t aegis_gui_event_delta(void) { return g_gui_win != NULL ? g_gui_win->ev_delta : 0; }
const char *aegis_gui_event_key(void) { return g_gui_win != NULL ? g_gui_win->ev_key : ""; }
const char *aegis_gui_event_text(void) { return g_gui_win != NULL ? g_gui_win->ev_text : ""; }
#endif


static int str_is_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r';
}

/* Length-based substring search (S6.1): scans exactly hlen bytes, so it is
   correct on interior views and on strings with embedded NULs. Returns the
   offset of the first occurrence, or (size_t)-1. */
static size_t str_memmem_off(const char *hay, size_t hlen, const char *needle,
                             size_t nlen) {
    if (nlen == 0) return 0;
    if (nlen > hlen) return (size_t)-1;
    for (size_t i = 0; i + nlen <= hlen; i++) {
        if (hay[i] == needle[0] && memcmp(hay + i, needle, nlen) == 0) {
            return i;
        }
    }
    return (size_t)-1;
}

/* Returns the byte offset of the first occurrence of `sub` in `s`, or -1. */
int64_t aegis_str_index_of(const aegis_str *s, const aegis_str *sub) {
    const char *sd = str_bytes(s);
    const char *subd = str_bytes(sub);
    size_t slen = s ? (size_t)s->len : 0;
    size_t sublen = sub ? (size_t)sub->len : 0;
    if (sublen == 0) return 0;
    size_t off = str_memmem_off(sd, slen, subd, sublen);
    return (off == (size_t)-1) ? -1 : (int64_t)off;
}

/* Half-open substring [start, end), clamped to the string bounds. Returns a
   zero-copy view; the full range returns the receiver itself. */
aegis_str *aegis_str_substring(const aegis_str *s, int64_t start, int64_t end) {
    const char *sd = str_bytes(s);
    size_t n = s ? (size_t)s->len : 0;
    if (start < 0) start = 0;
    if (end < start) end = start;
    if (start > (int64_t)n) start = (int64_t)n;
    if (end > (int64_t)n) end = (int64_t)n;
    size_t len = (size_t)(end - start);
    if (len == 0) return &g_aegis_str_empty;
    if (start == 0 && len == n) return (aegis_str *)s;
    return str_view(sd + start, len);
}

/* Replace every non-overlapping occurrence of `from` with `to`. */
aegis_str *aegis_str_replace(const aegis_str *s, const aegis_str *from,
                             const aegis_str *to) {
    const char *sd = str_bytes(s);
    const char *fd = str_bytes(from);
    const char *td = str_bytes(to);
    size_t sl = s ? (size_t)s->len : 0;
    size_t fl = from ? (size_t)from->len : 0;
    if (fl == 0) {
        return aegis_str_from_bytes(sd, sl);
    }
    size_t tl = to ? (size_t)to->len : 0;
    if (tl > 0 && sl > (SIZE_MAX - 1) / (tl + 1)) {
        fprintf(stderr, "AEGIS: str_replace size overflow\n");
        return NULL;
    }
    size_t cap = sl + sl * tl + 1;
    char *out = (char *)malloc(cap);
    if (out == NULL) { fault_report("oom", "str replace alloc failed"); abort(); }
    size_t oi = 0;
    size_t pos = 0;
    for (;;) {
        size_t off = str_memmem_off(sd + pos, sl - pos, fd, fl);
        if (off == (size_t)-1) break;
        size_t found = pos + off;
        size_t seg = found - pos;
        if (oi + seg + tl + 1 > cap) {
            cap = cap * 2 + tl + 1;
            char *nb = (char *)realloc(out, cap);
            if (nb == NULL) { fault_report("oom", "str replace grow failed"); abort(); }
            out = nb;
        }
        memcpy(out + oi, sd + pos, seg);
        oi += seg;
        memcpy(out + oi, td, tl);
        oi += tl;
        pos = found + fl;
    }
    size_t tail = sl - pos;
    if (oi + tail + 1 > cap) {
        cap = oi + tail + 1;
        char *nb = (char *)realloc(out, cap);
        if (nb == NULL) { fault_report("oom", "str replace tail grow failed"); abort(); }
        out = nb;
    }
    memcpy(out + oi, sd + pos, tail);
    oi += tail;
    out[oi] = '\0';
    aegis_str *res = aegis_str_from_bytes(out, oi);
    free(out);
    return res;
}

/* Trim of leading/trailing ASCII whitespace; empty string if all space.
   Returns a zero-copy view (the receiver itself when nothing is trimmed). */
aegis_str *aegis_str_trim(const aegis_str *s) {
    const char *start = str_bytes(s);
    size_t n = s ? (size_t)s->len : 0;
    const char *end = start + n;
    while (start < end && str_is_space(*start)) {
        start++;
    }
    while (end > start && str_is_space(end[-1])) {
        end--;
    }
    size_t len = (size_t)(end - start);
    if (len == 0) return &g_aegis_str_empty;
    if (len == n) return (aegis_str *)s;
    return str_view(start, len);
}

/* Split on a non-empty literal delim into a List[String]. Pieces are
   zero-copy views over the source (or the shared empty string). */
int64_t *aegis_str_split(const aegis_str *s, const aegis_str *delim) {
    int64_t *out = aegis_list_alloc_typed(0, AEGIS_SLOT_STR);
    const char *sd = str_bytes(s);
    const char *dd = str_bytes(delim);
    size_t sl = s ? (size_t)s->len : 0;
    size_t dl = delim ? (size_t)delim->len : 0;
    if (dl == 0) {
        aegis_list_append(out, (int64_t)aegis_str_from_bytes(sd, sl));
        return out;
    }
    size_t pos = 0;
    for (;;) {
        size_t off = str_memmem_off(sd + pos, sl - pos, dd, dl);
        if (off == (size_t)-1) break;
        aegis_list_append(out, (int64_t)str_view(sd + pos, off));
        pos += off + dl;
    }
    aegis_list_append(out, (int64_t)str_view(sd + pos, sl - pos));
    return out;
}

/* Lists the entry names of a directory (unsorted, `.`/`..` omitted) into a
 * fresh List[String] of heap strings, or NULL when the directory cannot be
 * opened. Names are the leaf components, not full paths. */
int64_t *aegis_list_dir(const aegis_str *path) {
    if (path == NULL) {
        return NULL;
    }
    const char *pd = aegis_str_data(path);
#ifdef _WIN32
    size_t plen = (size_t)path->len;
    char *pat = (char *)malloc(plen + 3);
    if (pat == NULL) {
        return NULL;
    }
    memcpy(pat, pd, plen);
    if (plen > 0 && (pd[plen - 1] == '\\' || pd[plen - 1] == '/')) {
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
        aegis_list_append(out, (int64_t)aegis_str_from_bytes(fd.cFileName, strlen(fd.cFileName)));
    } while (FindNextFileA(h, &fd));
    FindClose(h);
    return out;
#else
    DIR *d = opendir(pd);
    if (d == NULL) {
        return NULL;
    }
    int64_t *out = aegis_list_alloc(0);
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) {
            continue;
        }
        aegis_list_append(out, (int64_t)aegis_str_from_bytes(ent->d_name, strlen(ent->d_name)));
    }
    closedir(d);
    return out;
#endif
}

/* String-join over a List[String]: elements are aegis_str* slots. */
aegis_str *aegis_list_join(int64_t *list, const aegis_str *sep) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL) {
        return &g_aegis_str_empty;
    }
    list_resync(l);
    size_t n = l->len;
    size_t selen = sep ? (size_t)sep->len : 0;
    const char *sed = str_bytes(sep);
    size_t total = 0;
    for (size_t i = 0; i < n; i++) {
        const aegis_str *e = (const aegis_str *)l->data[i];
        size_t le = e ? (size_t)e->len : 0;
        if (le > SIZE_MAX - total - 1) {
            fprintf(stderr, "AEGIS: list_join size overflow\n");
            return NULL;
        }
        total += le;
    }
    if (n > 1 && selen > 0) {
        size_t seps = n - 1;
        if (seps > (SIZE_MAX - total) / selen) {
            fprintf(stderr, "AEGIS: list_join size overflow\n");
            return NULL;
        }
        total += selen * seps;
    }
    aegis_str *out = aegis_str_alloc(total);
    if (out == NULL) {
        return NULL;
    }
    char *w = out->data;
    for (size_t i = 0; i < n; i++) {
        const aegis_str *e = (const aegis_str *)l->data[i];
        size_t le = e ? (size_t)e->len : 0;
        if (le > 0) {
            memcpy(w, e->data, le);
            w += le;
        }
        if (i + 1 < n && selen > 0) {
            memcpy(w, sed, selen);
            w += selen;
        }
    }
    out->data[total] = '\0';
    return out;
}

/* Build a string from a list of char codes (each slot is one code point).
   O(n) in the number of characters. */
aegis_str *aegis_str_from_chars(int64_t *list) {
    aegis_list *l = (aegis_list *)list;
    if (l == NULL) {
        return &g_aegis_str_empty;
    }
    list_resync(l);
    size_t n = l->len;
    aegis_str *out = aegis_str_alloc(n);
    if (out == NULL) {
        fault_report("oom", "str from chars alloc failed");
        abort();
    }
    for (size_t i = 0; i < n; i++) {
        int64_t c = l->data[i];
        out->data[i] = (char)c;
    }
    out->data[n] = '\0';
    return out;
}

/* ------------------------------------------------------------------ */
/* S7: UTF-8 aware string helpers.                                     */
/*                                                                     */
/* Byte semantics of length/s[i] are unchanged; these five APIs operate */
/* on code points. Invalid UTF-8 bytes pass through as single units     */
/* (lenient). Case mapping is Unicode *simple* case mapping from the    */
/* generated tables - no contextual/full foldings (final sigma,         */
/* i-dotted forms, SS ligatures).                                       */
/* ------------------------------------------------------------------ */
#include "unicode_case.inc"

/* Decode one UTF-8 sequence at p (p < end). Returns bytes consumed
   (1..4); stores the code point in *cp. Invalid bytes (stray
   continuation, truncated/overlong/surrogate/out-of-range sequences)
   decode as themselves: 1 byte, cp = the byte value. */
static size_t utf8_decode(const char *p, const char *end, uint32_t *cp) {
    unsigned char b = (unsigned char)p[0];
    if (b < 0x80) { *cp = b; return 1; }
    size_t need;
    uint32_t v;
    if ((b & 0xE0) == 0xC0) { need = 2; v = b & 0x1Fu; }
    else if ((b & 0xF0) == 0xE0) { need = 3; v = b & 0x0Fu; }
    else if ((b & 0xF8) == 0xF0) { need = 4; v = b & 0x07u; }
    else { *cp = b; return 1; }
    if (p + need > end) { *cp = b; return 1; }
    for (size_t i = 1; i < need; i++) {
        unsigned char c = (unsigned char)p[i];
        if ((c & 0xC0) != 0x80) { *cp = b; return 1; }
        v = (v << 6) | (c & 0x3Fu);
    }
    if (v > 0x10FFFFu || (v >= 0xD800u && v <= 0xDFFFu)) { *cp = b; return 1; }
    if (need == 2 && v < 0x80u) { *cp = b; return 1; }
    if (need == 3 && v < 0x800u) { *cp = b; return 1; }
    if (need == 4 && v < 0x10000u) { *cp = b; return 1; }
    *cp = v;
    return need;
}

/* Encode a code point (<= 0x10FFFF) as UTF-8; returns bytes written. */
static size_t utf8_encode(uint32_t cp, char *out) {
    if (cp < 0x80u) {
        out[0] = (char)cp;
        return 1;
    }
    if (cp < 0x800u) {
        out[0] = (char)(0xC0u | (cp >> 6));
        out[1] = (char)(0x80u | (cp & 0x3Fu));
        return 2;
    }
    if (cp < 0x10000u) {
        out[0] = (char)(0xE0u | (cp >> 12));
        out[1] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
        out[2] = (char)(0x80u | (cp & 0x3Fu));
        return 3;
    }
    out[0] = (char)(0xF0u | (cp >> 18));
    out[1] = (char)(0x80u | ((cp >> 12) & 0x3Fu));
    out[2] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
    out[3] = (char)(0x80u | (cp & 0x3Fu));
    return 4;
}

/* Binary search over a generated delta table; identity when absent. */
static uint32_t case_map(const aegis_case_range *tbl, size_t n, uint32_t cp) {
    size_t lo = 0, hi = n;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (cp < tbl[mid].lo) hi = mid;
        else if (cp > tbl[mid].hi) lo = mid + 1;
        else return (uint32_t)((int64_t)cp + tbl[mid].delta);
    }
    return cp;
}

/* Number of code points (lenient: each invalid byte counts as one). */
int64_t aegis_str_char_count(const aegis_str *s) {
    if (s == NULL) return 0;
    const char *p = str_bytes(s);
    const char *end = p + (size_t)s->len;
    int64_t n = 0;
    while (p < end) {
        /* S9: an ASCII run is one code point per byte. */
        if (((unsigned char)*p & 0x80) == 0) {
            size_t run = ascii_prefix_len(p, (size_t)(end - p));
            n += (int64_t)run;
            p += run;
            continue;
        }
        uint32_t cp;
        p += utf8_decode(p, end, &cp);
        n++;
    }
    return n;
}

/* The i-th code point as a zero-copy view; empty string out of range. */
aegis_str *aegis_str_char_at(const aegis_str *s, int64_t i) {
    if (s == NULL || i < 0) return &g_aegis_str_empty;
    const char *p = str_bytes(s);
    const char *end = p + (size_t)s->len;
    int64_t idx = 0;
    while (p < end) {
        uint32_t cp;
        size_t u = utf8_decode(p, end, &cp);
        if (idx == i) return str_view(p, u);
        p += u;
        idx++;
    }
    return &g_aegis_str_empty;
}

/* Byte offset of the first occurrence of ch's first code point, matched
   at code-point boundaries (so continuation bytes inside other characters
   never match). -1 when absent; -1 for an empty ch. */
int64_t aegis_str_byte_index_of_char(const aegis_str *s, const aegis_str *ch) {
    if (s == NULL || ch == NULL || ch->len == 0) return -1;
    const char *cd = str_bytes(ch);
    uint32_t target;
    utf8_decode(cd, cd + (size_t)ch->len, &target);
    const char *base = str_bytes(s);
    const char *p = base;
    const char *end = p + (size_t)s->len;
    while (p < end) {
        uint32_t cp;
        size_t u = utf8_decode(p, end, &cp);
        if (cp == target) return (int64_t)(p - base);
        p += u;
    }
    return -1;
}

/* Simple case mapping over code points; invalid bytes pass through. */
static aegis_str *str_case_utf8(const aegis_str *s, int upper) {
    size_t n = s ? (size_t)s->len : 0;
    if (n == 0) return &g_aegis_str_empty;
    /* S9: an all-ASCII string maps byte for byte (length is preserved), so
       write straight into the result instead of a scratch buffer + copy. */
    const char *src = str_bytes(s);
    if (ascii_prefix_len(src, n) == n) {
        /* Nothing to map: return the receiver (immutable, like a no-op
           trim/substring). */
        if (!ascii_needs_case(src, n, upper)) return (aegis_str *)s;
        aegis_str *res = aegis_str_alloc(n);
        if (res == NULL) return NULL;
        ascii_copy_case(src, res->data, n, upper);
        return res;
    }
    const aegis_case_range *tbl;
    size_t tn;
    if (upper) {
        tbl = aegis_case_upper;
        tn = sizeof(aegis_case_upper) / sizeof(aegis_case_upper[0]);
    } else {
        tbl = aegis_case_lower;
        tn = sizeof(aegis_case_lower) / sizeof(aegis_case_lower[0]);
    }
    size_t cap = n + 16;
    char *buf = (char *)malloc(cap);
    if (buf == NULL) return NULL;
    size_t oi = 0;
    const char *p = str_bytes(s);
    const char *end = p + n;
    while (p < end) {
        unsigned char ob = (unsigned char)p[0];
        /* S9: map a whole ASCII run at once. */
        if (ob < 0x80) {
            size_t run = ascii_prefix_len(p, (size_t)(end - p));
            if (oi + run + 1 > cap) {
                cap = (oi + run + 1) * 2;
                char *nb = (char *)realloc(buf, cap);
                if (nb == NULL) { free(buf); return NULL; }
                buf = nb;
            }
            ascii_copy_case(p, buf + oi, run, upper);
            oi += run;
            p += run;
            continue;
        }
        uint32_t cp;
        size_t u = utf8_decode(p, end, &cp);
        if (u == 1 && ob >= 0x80) {
            /* invalid byte: pass the raw byte through unchanged - never
               case-mapped, never re-encoded as a code point */
            if (oi + 2 > cap) {
                cap = cap * 2;
                char *nb = (char *)realloc(buf, cap);
                if (nb == NULL) { free(buf); return NULL; }
                buf = nb;
            }
            buf[oi++] = (char)ob;
            p += 1;
            continue;
        }
        cp = case_map(tbl, tn, cp);
        char tmp[4];
        size_t enc = utf8_encode(cp, tmp);
        if (oi + enc + 1 > cap) {
            cap = (cap + enc) * 2;
            char *nb = (char *)realloc(buf, cap);
            if (nb == NULL) { free(buf); return NULL; }
            buf = nb;
        }
        memcpy(buf + oi, tmp, enc);
        oi += enc;
        p += u;
    }
    buf[oi] = '\0';
    aegis_str *res = aegis_str_from_bytes(buf, oi);
    free(buf);
    return res;
}

aegis_str *aegis_str_to_lower_utf8(const aegis_str *s) {
    return str_case_utf8(s, 0);
}

aegis_str *aegis_str_to_upper_utf8(const aegis_str *s) {
    return str_case_utf8(s, 1);
}
/* ------------------------------------------------------------------ */
/* CSPRNG: secure random integer (64-bit).                            */
/* ------------------------------------------------------------------ */
int64_t aegis_secure_rand(void) {
#ifdef _WIN32
    unsigned int hi = 0, lo = 0;
    if (rand_s(&hi) != 0 || rand_s(&lo) != 0) {
        unsigned char buf[8];
        if (BCryptGenRandom(NULL, buf, sizeof(buf), BCRYPT_USE_SYSTEM_PREFERRED_RNG) != 0) {
            fault_report("ffi", "secure random failed");
            abort();
        }
        int64_t v = 0;
        for (int i = 0; i < 8; i++) v = (v << 8) | buf[i];
        return v;
    }
    return ((int64_t)hi << 32) | (int64_t)lo;
#else
    unsigned char buf[8];
    ssize_t gr = getrandom(buf, sizeof(buf), 0);
    if (gr != (ssize_t)sizeof(buf)) {
        /* fallback: /dev/urandom */
        FILE *f = fopen("/dev/urandom", "rb");
        if (f) {
            size_t rd = fread(buf, 1, sizeof(buf), f);
            fclose(f);
            if (rd != sizeof(buf)) {
                fault_report("ffi", "secure random failed");
                abort();
            }
        } else {
            fprintf(stderr, "AEGIS: secure_rand failed\n");
            abort();
        }
    }
    int64_t v = 0;
    for (int i = 0; i < 8; i++) v = (v << 8) | buf[i];
    return v;
#endif
}

/* ------------------------------------------------------------------ */
/* M5 networking (TCP) - minimal cross-platform backend transport.    */
/* Blocking only: the HTTP server accepts, reads and answers one       */
/* connection at a time. Handles are heap structs so SOCKET vs fd      */
/* never leaks into the ABI.                                            */
/* ------------------------------------------------------------------ */

typedef struct aegis_sock aegis_sock;
static void aegis_tls_dispose(aegis_sock *k);

#ifdef _WIN32
typedef struct aegis_sock {
    SOCKET s;
    char *buf;
    size_t cap;
    int is_listener;
    int is_udp;
    void *tls;
    void *tls_ctx;
    int owns_tls_ctx;
    int ws_client; /* 1 when this conn is a WS client (outgoing frames must be masked) */
    char *unix_path; /* filesystem node owned by a Unix-socket listener (POSIX) */
} aegis_sock;


static int g_wsa_init = 0;

static int aegis_tcp_ensure_wsa(void) {
    if (g_wsa_init) return 0;
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) return -1;
    g_wsa_init = 1;
    return 0;
}

/* forward declaration; defined in the async I/O reactor section */
int64_t aegis_io_unwatch(void *sock);
int64_t aegis_io_watch_count(void);
void aegis_io_reactor_step(int timeout_ms);

static void aegis_sock_close(aegis_sock *k) {
    if (k == NULL) return;
    aegis_io_unwatch((void *)k);
    aegis_tls_dispose(k);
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
#include <fcntl.h>

typedef struct aegis_sock {
    int fd;
    char *buf;
    size_t cap;
    int is_listener;
    int is_udp;
    void *tls;
    void *tls_ctx;
    int owns_tls_ctx;
    int ws_client; /* 1 when this conn is a WS client (outgoing frames must be masked) */
    char *unix_path; /* filesystem node owned by a Unix-socket listener (POSIX) */
} aegis_sock;

static void aegis_sock_close(aegis_sock *k) {
    if (k == NULL) return;
    aegis_io_unwatch((void *)k);
    aegis_tls_dispose(k);
    if (k->fd >= 0) close(k->fd);
    if (k->unix_path) {
        unlink(k->unix_path);
        free(k->unix_path);
    }
    free(k->buf);
    free(k);
}

#endif

/* helper used by async reactor */
long long aegis_sock_fd_of(void *p) {
    aegis_sock *k = (aegis_sock *)p;
    if (k == NULL) return -1;
#ifdef _WIN32
    return (long long)k->s;
#else
    return (long long)k->fd;
#endif
}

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

/* Synchronous DNS resolution: returns a heap-allocated string with the first
 * resolved address (IPv4 preferred), or NULL on failure. */
char *aegis_dns_resolve(const char *host) {
    if (host == NULL || host[0] == '\0') return NULL;
    struct in_addr a4;
    if (inet_pton(AF_INET, host, &a4) == 1) return str_copy_n(host, strlen(host));
    struct in6_addr a6;
    if (inet_pton(AF_INET6, host, &a6) == 1) return str_copy_n(host, strlen(host));
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, NULL, &hints, &res) != 0 || res == NULL) return NULL;
    char buf[128];
    void *ptr = NULL;
    int fam = res->ai_family;
    if (fam == AF_INET) ptr = &((struct sockaddr_in *)res->ai_addr)->sin_addr;
    else if (fam == AF_INET6) ptr = &((struct sockaddr_in6 *)res->ai_addr)->sin6_addr;
    if (ptr == NULL || inet_ntop(fam, ptr, buf, sizeof(buf)) == NULL) { freeaddrinfo(res); return NULL; }
    freeaddrinfo(res);
    return str_copy_n(buf, strlen(buf));
}

/* Resolve host/port to a sockaddr_storage. Supports IPv4 and IPv6. family is
 * AF_INET, AF_INET6, or AF_UNSPEC (try both). Numeric addresses are tried
 * first (no resolver round trip), then DNS via getaddrinfo. */
static int aegis_addr_resolve(const char *host, int64_t port, int family, struct sockaddr_storage *out, socklen_t *outlen) {
    memset(out, 0, sizeof(*out));
    if (host == NULL || host[0] == '\0') {
        if (family == AF_INET6) {
            struct sockaddr_in6 *a6 = (struct sockaddr_in6 *)out;
            a6->sin6_family = AF_INET6;
            a6->sin6_port = htons((unsigned short)port);
            a6->sin6_addr = in6addr_any;
            *outlen = (socklen_t)sizeof(*a6);
        } else {
            struct sockaddr_in *a4 = (struct sockaddr_in *)out;
            a4->sin_family = AF_INET;
            a4->sin_port = htons((unsigned short)port);
            a4->sin_addr.s_addr = htonl(INADDR_ANY);
            *outlen = (socklen_t)sizeof(*a4);
        }
        return 0;
    }
    struct in_addr a4;
    if (inet_pton(AF_INET, host, &a4) == 1) {
        struct sockaddr_in *s = (struct sockaddr_in *)out;
        s->sin_family = AF_INET;
        s->sin_port = htons((unsigned short)port);
        s->sin_addr = a4;
        *outlen = (socklen_t)sizeof(*s);
        return 0;
    }
    struct in6_addr a6;
    if (inet_pton(AF_INET6, host, &a6) == 1) {
        struct sockaddr_in6 *s = (struct sockaddr_in6 *)out;
        s->sin6_family = AF_INET6;
        s->sin6_port = htons((unsigned short)port);
        s->sin6_addr = a6;
        *outlen = (socklen_t)sizeof(*s);
        return 0;
    }
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = family;
    hints.ai_socktype = SOCK_STREAM;
    char portbuf[16];
    snprintf(portbuf, sizeof(portbuf), "%d", (int)port);
    if (getaddrinfo(host, portbuf, &hints, &res) != 0 || res == NULL) return -1;
    if (res->ai_addrlen > (int)sizeof(*out)) { freeaddrinfo(res); return -1; }
    memcpy(out, res->ai_addr, res->ai_addrlen);
    *outlen = (socklen_t)res->ai_addrlen;
    freeaddrinfo(res);
    return 0;
}

/* ------------------------------------------------------------------ */
/* TLS / HTTPS (Phase F).                                              */
/*                                                                     */
/* A TLS connection is still an aegis_sock: recv/send/close/poll route */
/* through the session, so every helper that speaks over a             */
/* Handle[TcpConn] (http.aegis included) works unchanged.              */
/*                                                                     */
/*   Windows: SChannel (secur32) + Crypt32. Server credentials come    */
/*            from a PKCS#12 bundle (.pfx/.p12) carrying cert + key.   */
/*   POSIX:   OpenSSL 1.1/3.x, resolved with dlopen on first use, so a */
/*            plain-TCP program never gains a link-time libssl edge.   */
/* ------------------------------------------------------------------ */

_Thread_local static char g_tls_err[256];

static void tls_set_error(const char *msg) {
    snprintf(g_tls_err, sizeof(g_tls_err), "%s", msg == NULL ? "" : msg);
}

static void tls_set_error_code(const char *msg, unsigned long code) {
    if (code == 0) {
        tls_set_error(msg);
    } else {
        snprintf(g_tls_err, sizeof(g_tls_err), "%s (0x%08lx)", msg, code);
    }
}

/* Windows only: PEM/PKCS#12 bundles are read whole. */
#ifdef _WIN32
static unsigned char *tls_read_file(const char *path, size_t *out_len) {
    if (path == NULL || path[0] == '\0') {
        tls_set_error("tls: no certificate path");
        return NULL;
    }
    FILE *f = fopen(path, "rb");
    if (f == NULL) {
        snprintf(g_tls_err, sizeof(g_tls_err), "tls: cannot open %s", path);
        return NULL;
    }
    if (fseek(f, 0, SEEK_END) != 0) {
        fclose(f);
        tls_set_error("tls: cannot seek certificate file");
        return NULL;
    }
    long n = ftell(f);
    if (n <= 0) {
        fclose(f);
        tls_set_error("tls: certificate file is empty");
        return NULL;
    }
    rewind(f);
    unsigned char *buf = (unsigned char *)malloc((size_t)n);
    if (buf == NULL) {
        fclose(f);
        tls_set_error("tls: out of memory");
        return NULL;
    }
    if (fread(buf, 1, (size_t)n, f) != (size_t)n) {
        free(buf);
        fclose(f);
        tls_set_error("tls: cannot read certificate file");
        return NULL;
    }
    fclose(f);
    *out_len = (size_t)n;
    return buf;
}
#endif

#ifdef _WIN32
#define SECURITY_WIN32
#include <security.h>
#include <schannel.h>
#include <wincrypt.h>

typedef struct {
    CredHandle cred;
    int have_cred;
    HCERTSTORE store;
    PCCERT_CONTEXT cert;
} aegis_tls_ctx;

typedef struct {
    CtxtHandle ctx;
    int have_ctx;
    SecPkgContext_StreamSizes sizes;
    unsigned char *in;
    size_t in_len;
    size_t in_cap;
    unsigned char *plain;
    size_t plain_len;
    size_t plain_pos;
    unsigned char *wbuf;
    size_t wcap;
    char version[24];
} aegis_tls_conn;

static void tls_ctx_release(void *opaque) {
    aegis_tls_ctx *c = (aegis_tls_ctx *)opaque;
    if (c == NULL) return;
    if (c->have_cred) FreeCredentialsHandle(&c->cred);
    if (c->cert != NULL) CertFreeCertificateContext(c->cert);
    if (c->store != NULL) CertCloseStore(c->store, 0);
    free(c);
}

/* A CA file may hold a chain: import every PEM CERTIFICATE block. */
static HCERTSTORE tls_win_load_roots(const char *path) {
    size_t len = 0;
    char *raw = (char *)tls_read_file(path, &len);
    if (raw == NULL) return NULL;
    HCERTSTORE store = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    if (store == NULL) {
        free(raw);
        tls_set_error_code("tls: cannot create certificate store", GetLastError());
        return NULL;
    }
    int added = 0;
    const char *p = raw;
    const char *end_all = raw + len;
    static const char *begin_tag = "-----BEGIN CERTIFICATE-----";
    static const char *end_tag = "-----END CERTIFICATE-----";
    while (p < end_all) {
        const char *b = strstr(p, begin_tag);
        if (b == NULL) break;
        const char *e = strstr(b, end_tag);
        if (e == NULL) break;
        e += strlen(end_tag);
        DWORD der_len = 0;
        if (CryptStringToBinaryA(b, (DWORD)(e - b), CRYPT_STRING_BASE64HEADER, NULL, &der_len, NULL, NULL) && der_len > 0) {
            BYTE *der = (BYTE *)malloc(der_len);
            if (der != NULL &&
                CryptStringToBinaryA(b, (DWORD)(e - b), CRYPT_STRING_BASE64HEADER, der, &der_len, NULL, NULL)) {
                PCCERT_CONTEXT cert = CertCreateCertificateContext(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, der, der_len);
                if (cert != NULL) {
                    CertAddCertificateContextToStore(store, cert, CERT_STORE_ADD_ALWAYS, NULL);
                    CertFreeCertificateContext(cert);
                    added++;
                }
            }
            free(der);
        }
        p = e;
    }
    free(raw);
    if (added == 0) {
        CertCloseStore(store, 0);
        tls_set_error("tls: no certificates in CA file");
        return NULL;
    }
    return store;
}

static aegis_tls_ctx *tls_ctx_new_client(const char *ca_path, int insecure) {
    aegis_tls_ctx *c = (aegis_tls_ctx *)calloc(1, sizeof(aegis_tls_ctx));
    if (c == NULL) {
        tls_set_error("tls: out of memory");
        return NULL;
    }
    SCHANNEL_CRED sc;
    memset(&sc, 0, sizeof(sc));
    sc.dwVersion = SCHANNEL_CRED_VERSION;
    sc.dwFlags = SCH_USE_STRONG_CRYPTO;
    sc.grbitEnabledProtocols = SP_PROT_TLS1_2_CLIENT;
    TimeStamp expiry;
    SECURITY_STATUS ss = AcquireCredentialsHandleA(NULL, (SEC_CHAR *)UNISP_NAME_A, SECPKG_CRED_OUTBOUND,
                                                  NULL, &sc, NULL, NULL, &c->cred, &expiry);
    if (ss != SEC_E_OK) {
        tls_set_error_code("tls: AcquireCredentialsHandle failed", (unsigned long)ss);
        free(c);
        return NULL;
    }
    c->have_cred = 1;
    if (!insecure && ca_path != NULL && ca_path[0] != '\0') {
        c->store = tls_win_load_roots(ca_path);
        if (c->store == NULL) {
            tls_ctx_release(c);
            return NULL;
        }
    }
    return c;
}

static aegis_tls_ctx *tls_ctx_new_server(const char *cert_path, const char *key_path) {
    (void)key_path;
    size_t len = 0;
    unsigned char *raw = tls_read_file(cert_path, &len);
    if (raw == NULL) return NULL;
    CRYPT_DATA_BLOB blob;
    blob.cbData = (DWORD)len;
    blob.pbData = raw;
    /* PKCS12_NO_PERSIST_KEY yields an ephemeral key that SChannel refuses
     * (SEC_E_NO_CREDENTIALS), so the bundle is imported into the user's key
     * store. Repeated imports of the same bundle reuse that key. */
    HCERTSTORE store = PFXImportCertStore(&blob, L"", PKCS12_ALWAYS_CNG_KSP);
    if (store == NULL) store = PFXImportCertStore(&blob, NULL, PKCS12_ALWAYS_CNG_KSP);
    if (store == NULL) store = PFXImportCertStore(&blob, L"", 0);
    free(raw);
    if (store == NULL) {
        tls_set_error("tls: cannot import PKCS#12 bundle (on Windows cert_path must be a .pfx)");
        return NULL;
    }
    PCCERT_CONTEXT cert = NULL;
    PCCERT_CONTEXT it = NULL;
    while ((it = CertEnumCertificatesInStore(store, it)) != NULL) {
        DWORD need = 0;
        if (CertGetCertificateContextProperty(it, CERT_KEY_PROV_INFO_PROP_ID, NULL, &need) ||
            CertGetCertificateContextProperty(it, CERT_KEY_CONTEXT_PROP_ID, NULL, &need)) {
            cert = CertDuplicateCertificateContext(it);
            break;
        }
    }
    if (cert == NULL) {
        cert = CertFindCertificateInStore(store, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                                          0, CERT_FIND_ANY, NULL, NULL);
    }
    if (cert == NULL) {
        CertCloseStore(store, 0);
        tls_set_error("tls: no certificate in PKCS#12 bundle");
        return NULL;
    }
    aegis_tls_ctx *c = (aegis_tls_ctx *)calloc(1, sizeof(aegis_tls_ctx));
    if (c == NULL) {
        CertFreeCertificateContext(cert);
        CertCloseStore(store, 0);
        tls_set_error("tls: out of memory");
        return NULL;
    }
    c->store = store;
    c->cert = cert;
    SCHANNEL_CRED sc;
    memset(&sc, 0, sizeof(sc));
    sc.dwVersion = SCHANNEL_CRED_VERSION;
    sc.dwFlags = SCH_USE_STRONG_CRYPTO;
    sc.grbitEnabledProtocols = SP_PROT_TLS1_2_SERVER;
    sc.paCred = &c->cert;
    sc.cCreds = 1;
    TimeStamp expiry;
    SECURITY_STATUS ss = AcquireCredentialsHandleA(NULL, (SEC_CHAR *)UNISP_NAME_A, SECPKG_CRED_INBOUND,
                                                  NULL, &sc, NULL, NULL, &c->cred, &expiry);
    if (ss != SEC_E_OK) {
        tls_set_error_code("tls: AcquireCredentialsHandle failed", (unsigned long)ss);
        tls_ctx_release(c);
        return NULL;
    }
    c->have_cred = 1;
    return c;
}

/* Raw transport I/O: never recurses through aegis_tcp_send/recv. */
static int tls_sock_write(aegis_sock *k, const void *buf, size_t len) {
    const char *p = (const char *)buf;
    size_t sent = 0;
    while (sent < len) {
        int n = send(k->s, p + sent, (int)(len - sent), 0);
        if (n == SOCKET_ERROR || n == 0) return -1;
        sent += (size_t)n;
    }
    return 0;
}

static int tls_sock_read(aegis_sock *k, void *buf, size_t len) {
    return recv(k->s, (char *)buf, (int)len, 0);
}

static int tls_buf_reserve(aegis_tls_conn *t, size_t need) {
    if (t->in_cap >= need) return 0;
    size_t cap = t->in_cap == 0 ? 4096 : t->in_cap;
    while (cap < need) cap *= 2;
    unsigned char *nb = (unsigned char *)realloc(t->in, cap);
    if (nb == NULL) {
        tls_set_error("tls: out of memory");
        return -1;
    }
    t->in = nb;
    t->in_cap = cap;
    return 0;
}

/* Append more encrypted bytes. 0 on success, -1 on EOF/error. */
static int tls_win_fill(aegis_sock *k, aegis_tls_conn *t) {
    if (tls_buf_reserve(t, t->in_len + 4096) != 0) return -1;
    int n = tls_sock_read(k, t->in + t->in_len, t->in_cap - t->in_len);
    if (n <= 0) return -1;
    t->in_len += (size_t)n;
    return 0;
}

static void tls_win_version(aegis_tls_conn *t) {
    SecPkgContext_ConnectionInfo ci;
    memset(&ci, 0, sizeof(ci));
    t->version[0] = '\0';
    if (QueryContextAttributesA(&t->ctx, SECPKG_ATTR_CONNECTION_INFO, &ci) != SEC_E_OK) return;
    if (ci.dwProtocol == SP_PROT_TLS1_2) {
        snprintf(t->version, sizeof(t->version), "TLSv1.2");
    } else if (ci.dwProtocol == SP_PROT_TLS1_1) {
        snprintf(t->version, sizeof(t->version), "TLSv1.1");
    } else if (ci.dwProtocol == SP_PROT_TLS1_0) {
        snprintf(t->version, sizeof(t->version), "TLSv1.0");
    } else {
        snprintf(t->version, sizeof(t->version), "TLS");
    }
}

/* Manual chain + hostname validation against the configured roots. */
static int tls_win_verify(CtxtHandle *ctx, const char *name, HCERTSTORE extra) {
    PCCERT_CONTEXT remote = NULL;
    if (QueryContextAttributesA(ctx, SECPKG_ATTR_REMOTE_CERT_CONTEXT, &remote) != SEC_E_OK || remote == NULL) {
        tls_set_error("tls: no peer certificate");
        return -1;
    }
    CERT_CHAIN_PARA cp;
    memset(&cp, 0, sizeof(cp));
    cp.cbSize = sizeof(cp);
    /* A caller-supplied CA bundle becomes the exclusive root store: without
     * this the chain engine still demands the root be in the machine store
     * and reports CERT_E_UNTRUSTEDROOT. */
    CERT_CHAIN_ENGINE_CONFIG cfg;
    memset(&cfg, 0, sizeof(cfg));
    cfg.cbSize = sizeof(cfg);
    HCERTCHAINENGINE engine = NULL;
    if (extra != NULL) {
        cfg.hExclusiveRoot = extra;
        cfg.dwFlags = CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE;
        if (!CertCreateCertificateChainEngine(&cfg, &engine)) {
            tls_set_error_code("tls: cannot create chain engine", GetLastError());
            CertFreeCertificateContext(remote);
            return -1;
        }
    }
    PCCERT_CHAIN_CONTEXT chain = NULL;
    if (!CertGetCertificateChain(engine, remote, NULL, extra, &cp, 0, NULL, &chain)) {
        tls_set_error_code("tls: certificate chain build failed", GetLastError());
        if (engine != NULL) CertFreeCertificateChainEngine(engine);
        CertFreeCertificateContext(remote);
        return -1;
    }
    SSL_EXTRA_CERT_CHAIN_POLICY_PARA ssl;
    memset(&ssl, 0, sizeof(ssl));
    ssl.cbSize = sizeof(ssl);
    ssl.dwAuthType = AUTHTYPE_SERVER;
    WCHAR wname[256];
    wname[0] = L'\0';
    if (name != NULL && name[0] != '\0') {
        if (strlen(name) > 255) return -1;
        MultiByteToWideChar(CP_UTF8, 0, name, -1, wname, (int)(sizeof(wname) / sizeof(wname[0])));
    }
    ssl.pwszServerName = wname;
    CERT_CHAIN_POLICY_PARA p;
    memset(&p, 0, sizeof(p));
    p.cbSize = sizeof(p);
    p.pvExtraPolicyPara = &ssl;
    CERT_CHAIN_POLICY_STATUS st;
    memset(&st, 0, sizeof(st));
    st.cbSize = sizeof(st);
    BOOL ok = CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL, chain, &p, &st);
    int rc = 0;
    if (!ok || st.dwError != 0) {
        tls_set_error_code("tls: certificate verification failed", ok ? (unsigned long)st.dwError : GetLastError());
        rc = -1;
    }
    CertFreeCertificateChain(chain);
    if (engine != NULL) CertFreeCertificateChainEngine(engine);
    CertFreeCertificateContext(remote);
    return rc;
}

static int tls_client_open(aegis_sock *k, const char *server_name, const char *ca_path, int insecure) {
    aegis_tls_ctx *c = tls_ctx_new_client(ca_path, insecure);
    if (c == NULL) return -1;
    aegis_tls_conn *t = (aegis_tls_conn *)calloc(1, sizeof(aegis_tls_conn));
    if (t == NULL) {
        tls_ctx_release(c);
        tls_set_error("tls: out of memory");
        return -1;
    }
    DWORD flags = ISC_REQ_SEQUENCE_DETECT | ISC_REQ_REPLAY_DETECT | ISC_REQ_CONFIDENTIALITY |
                  ISC_REQ_EXTENDED_ERROR | ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM |
                  ISC_REQ_MANUAL_CRED_VALIDATION;
    DWORD attrs = 0;
    TimeStamp expiry;
    SecBuffer out;
    SecBufferDesc outd;
    out.BufferType = SECBUFFER_TOKEN;
    out.cbBuffer = 0;
    out.pvBuffer = NULL;
    outd.ulVersion = SECBUFFER_VERSION;
    outd.cBuffers = 1;
    outd.pBuffers = &out;

    SECURITY_STATUS ss = InitializeSecurityContextA(&c->cred, NULL, (SEC_CHAR *)server_name, flags, 0,
                                                    SECURITY_NATIVE_DREP, NULL, 0, &t->ctx, &outd,
                                                    &attrs, &expiry);
    if (ss != SEC_I_CONTINUE_NEEDED && ss != SEC_E_OK) {
        tls_set_error_code("tls: handshake start failed", (unsigned long)ss);
        free(t);
        tls_ctx_release(c);
        return -1;
    }
    t->have_ctx = 1;
    if (out.cbBuffer != 0 && out.pvBuffer != NULL) {
        int rc = tls_sock_write(k, out.pvBuffer, out.cbBuffer);
        FreeContextBuffer(out.pvBuffer);
        out.pvBuffer = NULL;
        if (rc != 0) {
            tls_set_error("tls: handshake send failed");
            aegis_tls_dispose(k);
            return -1;
        }
    }

    while (ss != SEC_E_OK) {
        while (t->in_len == 0) {
            if (tls_win_fill(k, t) != 0) {
                tls_set_error("tls: connection closed during handshake");
                goto fail;
            }
        }
        SecBuffer inb[2];
        inb[0].BufferType = SECBUFFER_TOKEN;
        inb[0].cbBuffer = (unsigned long)t->in_len;
        inb[0].pvBuffer = t->in;
        inb[1].BufferType = SECBUFFER_EMPTY;
        inb[1].cbBuffer = 0;
        inb[1].pvBuffer = NULL;
        SecBufferDesc ind;
        ind.ulVersion = SECBUFFER_VERSION;
        ind.cBuffers = 2;
        ind.pBuffers = inb;
        out.BufferType = SECBUFFER_TOKEN;
        out.cbBuffer = 0;
        out.pvBuffer = NULL;
        ss = InitializeSecurityContextA(&c->cred, &t->ctx, (SEC_CHAR *)server_name, flags, 0,
                                        SECURITY_NATIVE_DREP, &ind, 0, NULL, &outd, &attrs, &expiry);
        if (out.cbBuffer != 0 && out.pvBuffer != NULL) {
            int rc = tls_sock_write(k, out.pvBuffer, out.cbBuffer);
            FreeContextBuffer(out.pvBuffer);
            out.pvBuffer = NULL;
            if (rc != 0) {
                tls_set_error("tls: handshake send failed");
                goto fail;
            }
        }
        size_t extra = inb[1].BufferType == SECBUFFER_EXTRA ? (size_t)inb[1].cbBuffer : 0;
        if (extra > 0 && extra <= t->in_len) {
            memmove(t->in, t->in + (t->in_len - extra), extra);
            t->in_len = extra;
        } else {
            t->in_len = 0;
        }
        if (ss == SEC_E_INCOMPLETE_MESSAGE) {
            if (tls_win_fill(k, t) != 0) {
                tls_set_error("tls: connection closed during handshake");
                goto fail;
            }
            continue;
        }
        if (ss != SEC_E_OK && ss != SEC_I_CONTINUE_NEEDED) {
            tls_set_error_code("tls: handshake failed", (unsigned long)ss);
            goto fail;
        }
    }

    if (QueryContextAttributesA(&t->ctx, SECPKG_ATTR_STREAM_SIZES, &t->sizes) != SEC_E_OK) {
        tls_set_error("tls: cannot query stream sizes");
        goto fail;
    }
    if (!insecure && tls_win_verify(&t->ctx, server_name, c->store) != 0) goto fail;
    tls_win_version(t);
    k->tls_ctx = c;
    k->owns_tls_ctx = 1;
    k->tls = t;
    return 0;

fail:
    k->tls = t;
    aegis_tls_dispose(k);
    return -1;
}

static int tls_server_open(aegis_sock *k) {
    aegis_tls_ctx *c = (aegis_tls_ctx *)k->tls_ctx;
    if (c == NULL) return -1;
    aegis_tls_conn *t = (aegis_tls_conn *)calloc(1, sizeof(aegis_tls_conn));
    if (t == NULL) {
        tls_set_error("tls: out of memory");
        return -1;
    }
    k->tls = t;
    DWORD flags = ASC_REQ_SEQUENCE_DETECT | ASC_REQ_REPLAY_DETECT | ASC_REQ_CONFIDENTIALITY |
                  ASC_REQ_EXTENDED_ERROR | ASC_REQ_ALLOCATE_MEMORY | ASC_REQ_STREAM;
    DWORD attrs = 0;
    TimeStamp expiry;
    SECURITY_STATUS ss = SEC_E_INCOMPLETE_MESSAGE;
    SecBuffer out;
    SecBufferDesc outd;
    while (ss != SEC_E_OK) {
        while (t->in_len == 0) {
            if (tls_win_fill(k, t) != 0) {
                tls_set_error("tls: connection closed during handshake");
                goto fail;
            }
        }
        SecBuffer inb[2];
        inb[0].BufferType = SECBUFFER_TOKEN;
        inb[0].cbBuffer = (unsigned long)t->in_len;
        inb[0].pvBuffer = t->in;
        inb[1].BufferType = SECBUFFER_EMPTY;
        inb[1].cbBuffer = 0;
        inb[1].pvBuffer = NULL;
        SecBufferDesc ind;
        ind.ulVersion = SECBUFFER_VERSION;
        ind.cBuffers = 2;
        ind.pBuffers = inb;
        out.BufferType = SECBUFFER_TOKEN;
        out.cbBuffer = 0;
        out.pvBuffer = NULL;
        outd.ulVersion = SECBUFFER_VERSION;
        outd.cBuffers = 1;
        outd.pBuffers = &out;
        ss = AcceptSecurityContext(&c->cred, t->have_ctx ? &t->ctx : NULL, &ind, flags, SECURITY_NATIVE_DREP,
                                   t->have_ctx ? NULL : &t->ctx, &outd, &attrs, &expiry);
        t->have_ctx = 1;
        if (out.cbBuffer != 0 && out.pvBuffer != NULL) {
            int rc = tls_sock_write(k, out.pvBuffer, out.cbBuffer);
            FreeContextBuffer(out.pvBuffer);
            out.pvBuffer = NULL;
            if (rc != 0) {
                tls_set_error("tls: handshake send failed");
                goto fail;
            }
        }
        size_t extra = inb[1].BufferType == SECBUFFER_EXTRA ? (size_t)inb[1].cbBuffer : 0;
        if (extra > 0 && extra <= t->in_len) {
            memmove(t->in, t->in + (t->in_len - extra), extra);
            t->in_len = extra;
        } else {
            t->in_len = 0;
        }
        if (ss == SEC_E_INCOMPLETE_MESSAGE) {
            if (tls_win_fill(k, t) != 0) {
                tls_set_error("tls: connection closed during handshake");
                goto fail;
            }
            continue;
        }
        if (ss != SEC_E_OK && ss != SEC_I_CONTINUE_NEEDED) {
            tls_set_error_code("tls: handshake failed", (unsigned long)ss);
            goto fail;
        }
    }
    if (QueryContextAttributesA(&t->ctx, SECPKG_ATTR_STREAM_SIZES, &t->sizes) != SEC_E_OK) {
        tls_set_error("tls: cannot query stream sizes");
        goto fail;
    }
    tls_win_version(t);
    return 0;

fail:
    aegis_tls_dispose(k);
    return -1;
}

static int tls_win_renegotiate(aegis_sock *k, aegis_tls_conn *t);

static int tls_session_read(aegis_sock *k, char *buf, size_t len) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL || len == 0) return -1;
    if (t->plain_pos < t->plain_len) {
        size_t n = t->plain_len - t->plain_pos;
        if (n > len) n = len;
        memcpy(buf, t->plain + t->plain_pos, n);
        t->plain_pos += n;
        return (int)n;
    }
    for (;;) {
        if (t->in_len < 5) {
            if (tls_win_fill(k, t) != 0) return -1;
            continue;
        }
        SecBuffer bufs[4];
        bufs[0].BufferType = SECBUFFER_DATA;
        bufs[0].cbBuffer = (unsigned long)t->in_len;
        bufs[0].pvBuffer = t->in;
        for (int i = 1; i < 4; i++) {
            bufs[i].BufferType = SECBUFFER_EMPTY;
            bufs[i].cbBuffer = 0;
            bufs[i].pvBuffer = NULL;
        }
        SecBufferDesc d;
        d.ulVersion = SECBUFFER_VERSION;
        d.cBuffers = 4;
        d.pBuffers = bufs;
        SECURITY_STATUS ss = DecryptMessage(&t->ctx, &d, 0, NULL);
        if (ss == SEC_E_INCOMPLETE_MESSAGE) {
            if (tls_win_fill(k, t) != 0) return -1;
            continue;
        }
        if (ss == SEC_I_CONTEXT_EXPIRED) return 0;
        if (ss == SEC_I_RENEGOTIATE) {
            size_t extra = 0;
            for (int i = 0; i < 4; i++) {
                if (bufs[i].BufferType == SECBUFFER_EXTRA) extra = (size_t)bufs[i].cbBuffer;
            }
            /* Save extra input. */
            unsigned char *extra_buf = NULL;
            size_t extra_len = extra;
            if (extra > 0 && extra <= t->in_len) {
                extra_buf = (unsigned char *)malloc(extra);
                if (extra_buf != NULL) memcpy(extra_buf, t->in + (t->in_len - extra), extra);
                t->in_len -= extra;
            } else {
                extra_len = 0;
            }
            int rc = tls_win_renegotiate(k, t);
            /* Restore extra input. */
            if (extra_buf != NULL && extra_len > 0) {
                if (t->in_len + extra_len > t->in_cap) {
                    if (tls_buf_reserve(t, t->in_len + extra_len) != 0) {
                        free(extra_buf);
                        return -1;
                    }
                }
                memmove(t->in + extra_len, t->in, t->in_len);
                memcpy(t->in, extra_buf, extra_len);
                t->in_len += extra_len;
                free(extra_buf);
            }
            if (rc != 0) return -1;
            continue;
        }
        if (ss != SEC_E_OK) {
            tls_set_error_code("tls: decrypt failed", (unsigned long)ss);
            return -1;
        }
        unsigned char *data = NULL;
        size_t dlen = 0;
        size_t extra = 0;
        for (int i = 0; i < 4; i++) {
            if (bufs[i].BufferType == SECBUFFER_DATA && data == NULL) {
                data = (unsigned char *)bufs[i].pvBuffer;
                dlen = (size_t)bufs[i].cbBuffer;
            } else if (bufs[i].BufferType == SECBUFFER_EXTRA) {
                extra = (size_t)bufs[i].cbBuffer;
            }
        }
        if (extra > 0 && extra <= t->in_len) {
            memmove(t->in, t->in + (t->in_len - extra), extra);
            t->in_len = extra;
        } else {
            t->in_len = 0;
        }
        if (dlen == 0) continue;
        size_t n = dlen < len ? dlen : len;
        memcpy(buf, data, n);
        if (dlen > n) {
            size_t rem = dlen - n;
            if (t->plain == NULL) {
                t->plain = (unsigned char *)malloc(t->sizes.cbMaximumMessage);
                if (t->plain == NULL) {
                    tls_set_error("tls: out of memory");
                    return -1;
                }
            }
            memcpy(t->plain, data + n, rem);
            t->plain_pos = 0;
            t->plain_len = rem;
        }
        return (int)n;
    }
}

static int tls_session_write(aegis_sock *k, const char *data, size_t len) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL) return -1;
    size_t total = 0;
    size_t max = (size_t)t->sizes.cbMaximumMessage;
    if (max == 0) max = 16 * 1024;
    while (total < len) {
        size_t chunk = len - total;
        if (chunk > max) chunk = max;
        size_t need = (size_t)t->sizes.cbHeader + chunk + (size_t)t->sizes.cbTrailer;
        if (t->wcap < need) {
            unsigned char *nb = (unsigned char *)realloc(t->wbuf, need);
            if (nb == NULL) {
                tls_set_error("tls: out of memory");
                return total > 0 ? (int)total : -1;
            }
            t->wbuf = nb;
            t->wcap = need;
        }
        memcpy(t->wbuf + t->sizes.cbHeader, data + total, chunk);
        SecBuffer bufs[4];
        bufs[0].BufferType = SECBUFFER_STREAM_HEADER;
        bufs[0].cbBuffer = t->sizes.cbHeader;
        bufs[0].pvBuffer = t->wbuf;
        bufs[1].BufferType = SECBUFFER_DATA;
        bufs[1].cbBuffer = (unsigned long)chunk;
        bufs[1].pvBuffer = t->wbuf + t->sizes.cbHeader;
        bufs[2].BufferType = SECBUFFER_STREAM_TRAILER;
        bufs[2].cbBuffer = t->sizes.cbTrailer;
        bufs[2].pvBuffer = t->wbuf + t->sizes.cbHeader + chunk;
        bufs[3].BufferType = SECBUFFER_EMPTY;
        bufs[3].cbBuffer = 0;
        bufs[3].pvBuffer = NULL;
        SecBufferDesc d;
        d.ulVersion = SECBUFFER_VERSION;
        d.cBuffers = 4;
        d.pBuffers = bufs;
        SECURITY_STATUS ss = EncryptMessage(&t->ctx, 0, &d, 0);
        if (ss != SEC_E_OK) {
            tls_set_error_code("tls: encrypt failed", (unsigned long)ss);
            return total > 0 ? (int)total : -1;
        }
        size_t frame = (size_t)bufs[0].cbBuffer + (size_t)bufs[1].cbBuffer + (size_t)bufs[2].cbBuffer;
        if (tls_sock_write(k, t->wbuf, frame) != 0) {
            tls_set_error("tls: send failed");
            return total > 0 ? (int)total : -1;
        }
        total += chunk;
    }
    return (int)total;
}

/* Attempt a client-side renegotiation handshake. Returns 0 on success. */
static int tls_win_renegotiate(aegis_sock *k, aegis_tls_conn *t) {
    aegis_tls_ctx *c = (aegis_tls_ctx *)k->tls_ctx;
    if (c == NULL) return -1;
    DWORD flags = ISC_REQ_SEQUENCE_DETECT | ISC_REQ_REPLAY_DETECT | ISC_REQ_CONFIDENTIALITY |
                  ISC_REQ_EXTENDED_ERROR | ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM;
    /* Save any pending extra input. */
    size_t saved_len = t->in_len;
    unsigned char *saved = NULL;
    if (saved_len > 0) {
        saved = (unsigned char *)malloc(saved_len);
        if (saved != NULL) memcpy(saved, t->in, saved_len);
    }
    t->in_len = 0;

    /* Apply the renegotiate control token. */
    SecBuffer ctrl;
    SecBufferDesc ctrld;
    ctrl.BufferType = SECBUFFER_TOKEN;
    ctrl.cbBuffer = sizeof(DWORD);
    DWORD reneg = SCHANNEL_RENEGOTIATE;
    ctrl.pvBuffer = &reneg;
    ctrld.ulVersion = SECBUFFER_VERSION;
    ctrld.cBuffers = 1;
    ctrld.pBuffers = &ctrl;
    ApplyControlToken(&t->ctx, &ctrld);

    SECURITY_STATUS ss = SEC_I_CONTINUE_NEEDED;
    int rounds = 0;
    while (ss == SEC_I_CONTINUE_NEEDED || ss == SEC_E_INCOMPLETE_MESSAGE) {
        if (rounds++ > 16) { free(saved); tls_set_error("tls: renegotiation too many rounds"); return -1; }
        SecBuffer out;
        SecBufferDesc outd;
        out.BufferType = SECBUFFER_TOKEN;
        out.cbBuffer = 0;
        out.pvBuffer = NULL;
        outd.ulVersion = SECBUFFER_VERSION;
        outd.cBuffers = 1;
        outd.pBuffers = &out;

        SecBuffer inb[1];
        inb[0].BufferType = (t->in_len > 0) ? SECBUFFER_TOKEN : SECBUFFER_EMPTY;
        inb[0].cbBuffer = (unsigned long)t->in_len;
        inb[0].pvBuffer = (t->in_len > 0) ? t->in : NULL;
        SecBufferDesc ind;
        ind.ulVersion = SECBUFFER_VERSION;
        ind.cBuffers = 1;
        ind.pBuffers = inb;

        TimeStamp expiry;
        DWORD attrs = 0;
        ss = InitializeSecurityContextA(&c->cred, &t->ctx, NULL, flags, 0,
                                        SECURITY_NATIVE_DREP, &ind, 0, NULL, &outd, &attrs, &expiry);
        if (out.cbBuffer != 0 && out.pvBuffer != NULL) {
            int rc = tls_sock_write(k, out.pvBuffer, out.cbBuffer);
            FreeContextBuffer(out.pvBuffer);
            if (rc != 0) {
                tls_set_error("tls: renegotiation send failed");
                free(saved);
                return -1;
            }
        }
        if (ss == SEC_E_INCOMPLETE_MESSAGE) {
            if (tls_win_fill(k, t) != 0) {
                tls_set_error("tls: connection closed during renegotiation");
                free(saved);
                return -1;
            }
            continue;
        }
        /* Consume consumed input. */
        if (t->in_len > 0 && inb[0].cbBuffer < (unsigned long)t->in_len) {
            size_t consumed = t->in_len - (size_t)inb[0].cbBuffer;
            if (consumed <= t->in_len) {
                memmove(t->in, t->in + consumed, t->in_len - consumed);
                t->in_len -= consumed;
            }
        } else if (t->in_len > 0 && inb[0].cbBuffer == 0) {
            t->in_len = 0;
        }
        if (ss != SEC_E_OK && ss != SEC_I_CONTINUE_NEEDED && ss != SEC_E_INCOMPLETE_MESSAGE) {
            tls_set_error_code("tls: renegotiation failed", (unsigned long)ss);
            free(saved);
            return -1;
        }
    }

    /* Restore saved extra data. */
    if (saved != NULL && saved_len > 0) {
        if (t->in_len + saved_len > t->in_cap) {
            if (tls_buf_reserve(t, t->in_len + saved_len) != 0) {
                free(saved);
                return -1;
            }
        }
        memmove(t->in + saved_len, t->in, t->in_len);
        memcpy(t->in, saved, saved_len);
        t->in_len += saved_len;
        free(saved);
    } else {
        free(saved);
    }

    if (QueryContextAttributesA(&t->ctx, SECPKG_ATTR_STREAM_SIZES, &t->sizes) != SEC_E_OK) {
        tls_set_error("tls: cannot query stream sizes after renegotiation");
        return -1;
    }
    return 0;
}

static int tls_session_pending(aegis_sock *k) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    return t != NULL && t->plain_pos < t->plain_len;
}

static const char *tls_session_version(aegis_sock *k) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    return t == NULL ? "" : t->version;
}

static void tls_session_close(aegis_sock *k) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL) return;
    if (t->have_ctx) DeleteSecurityContext(&t->ctx);
    free(t->in);
    free(t->plain);
    free(t->wbuf);
    free(t);
}

static int tls_backend_ready(void) {
    return 1;
}

#else
#include <dlfcn.h>

typedef struct {
    const void *(*TLS_client_method)(void);
    const void *(*TLS_server_method)(void);
    void *(*SSL_CTX_new)(const void *);
    void (*SSL_CTX_free)(void *);
    int (*SSL_CTX_ctrl)(void *, int, long, void *);
    void (*SSL_CTX_set_verify)(void *, int, void *);
    int (*SSL_CTX_load_verify_locations)(void *, const char *, const char *);
    int (*SSL_CTX_set_default_verify_paths)(void *);
    int (*SSL_CTX_use_certificate_chain_file)(void *, const char *);
    int (*SSL_CTX_use_PrivateKey_file)(void *, const char *, int);
    int (*SSL_CTX_check_private_key)(const void *);
    void *(*SSL_new)(void *);
    void (*SSL_free)(void *);
    int (*SSL_set_fd)(void *, int);
    int (*SSL_ctrl)(void *, int, long, void *);
    int (*SSL_set1_host)(void *, const char *);
    int (*SSL_connect)(void *);
    int (*SSL_accept)(void *);
    int (*SSL_read)(void *, void *, int);
    int (*SSL_write)(void *, const void *, int);
    int (*SSL_shutdown)(void *);
    int (*SSL_get_error)(const void *, int);
    int (*SSL_pending)(const void *);
    long (*SSL_get_verify_result)(const void *);
    const char *(*SSL_get_version)(const void *);
    unsigned long (*ERR_get_error)(void);
    void (*ERR_error_string_n)(unsigned long, char *, size_t);
} aegis_ssl_api;

typedef struct {
    void *ssl;
} aegis_tls_conn;

static aegis_ssl_api g_ssl;
static int g_ssl_state = 0;

static void tls_ssl_error(const char *what) {
    unsigned long e = g_ssl.ERR_get_error();
    if (e != 0) {
        char buf[256];
        g_ssl.ERR_error_string_n(e, buf, sizeof(buf));
        snprintf(g_tls_err, sizeof(g_tls_err), "%s: %s", what, buf);
        while (g_ssl.ERR_get_error() != 0) { }
    } else {
        tls_set_error(what);
    }
}

static int tls_backend_ready(void) {
    if (g_ssl_state > 0) return 1;
    if (g_ssl_state < 0) return 0;
    void *ssl = dlopen("libssl.so.3", RTLD_NOW | RTLD_LOCAL);
    if (ssl == NULL) ssl = dlopen("libssl.so.1.1", RTLD_NOW | RTLD_LOCAL);
    if (ssl == NULL) ssl = dlopen("libssl.so", RTLD_NOW | RTLD_LOCAL);
    void *crypto = dlopen("libcrypto.so.3", RTLD_NOW | RTLD_LOCAL);
    if (crypto == NULL) crypto = dlopen("libcrypto.so.1.1", RTLD_NOW | RTLD_LOCAL);
    if (crypto == NULL) crypto = dlopen("libcrypto.so", RTLD_NOW | RTLD_LOCAL);
    if (ssl == NULL || crypto == NULL) {
        tls_set_error("tls: OpenSSL is not installed (libssl/libcrypto missing)");
        g_ssl_state = -1;
        return 0;
    }
    int ok = 1;
#define TLS_SYM(field, name) do { *(void **)(&g_ssl.field) = dlsym(ssl, name); if (g_ssl.field == NULL) ok = 0; } while (0)
    TLS_SYM(TLS_client_method, "TLS_client_method");
    TLS_SYM(TLS_server_method, "TLS_server_method");
    TLS_SYM(SSL_CTX_new, "SSL_CTX_new");
    TLS_SYM(SSL_CTX_free, "SSL_CTX_free");
    TLS_SYM(SSL_CTX_ctrl, "SSL_CTX_ctrl");
    TLS_SYM(SSL_CTX_set_verify, "SSL_CTX_set_verify");
    TLS_SYM(SSL_CTX_load_verify_locations, "SSL_CTX_load_verify_locations");
    TLS_SYM(SSL_CTX_set_default_verify_paths, "SSL_CTX_set_default_verify_paths");
    TLS_SYM(SSL_CTX_use_certificate_chain_file, "SSL_CTX_use_certificate_chain_file");
    TLS_SYM(SSL_CTX_use_PrivateKey_file, "SSL_CTX_use_PrivateKey_file");
    TLS_SYM(SSL_CTX_check_private_key, "SSL_CTX_check_private_key");
    TLS_SYM(SSL_new, "SSL_new");
    TLS_SYM(SSL_free, "SSL_free");
    TLS_SYM(SSL_set_fd, "SSL_set_fd");
    TLS_SYM(SSL_ctrl, "SSL_ctrl");
    TLS_SYM(SSL_set1_host, "SSL_set1_host");
    TLS_SYM(SSL_connect, "SSL_connect");
    TLS_SYM(SSL_accept, "SSL_accept");
    TLS_SYM(SSL_read, "SSL_read");
    TLS_SYM(SSL_write, "SSL_write");
    TLS_SYM(SSL_shutdown, "SSL_shutdown");
    TLS_SYM(SSL_get_error, "SSL_get_error");
    TLS_SYM(SSL_pending, "SSL_pending");
    TLS_SYM(SSL_get_verify_result, "SSL_get_verify_result");
    TLS_SYM(SSL_get_version, "SSL_get_version");
#undef TLS_SYM
#define TLS_CSYM(field, name) do { *(void **)(&g_ssl.field) = dlsym(crypto, name); if (g_ssl.field == NULL) ok = 0; } while (0)
    TLS_CSYM(ERR_get_error, "ERR_get_error");
    TLS_CSYM(ERR_error_string_n, "ERR_error_string_n");
#undef TLS_CSYM
    if (!ok) {
        tls_set_error("tls: OpenSSL is too old (need 1.1 or newer)");
        g_ssl_state = -1;
        return 0;
    }
    g_ssl_state = 1;
    return 1;
}

static void tls_ctx_release(void *opaque) {
    if (opaque != NULL) g_ssl.SSL_CTX_free(opaque);
}

static void *tls_ctx_new_client(const char *ca_path, int insecure) {
    void *ctx = g_ssl.SSL_CTX_new(g_ssl.TLS_client_method());
    if (ctx == NULL) {
        tls_ssl_error("tls: SSL_CTX_new failed");
        return NULL;
    }
    /* SSL_CTRL_SET_MIN_PROTO_VERSION, TLS1_2_VERSION */
    g_ssl.SSL_CTX_ctrl(ctx, 123, 0x0303, NULL);
    if (insecure) {
        g_ssl.SSL_CTX_set_verify(ctx, 0, NULL);
    } else {
        g_ssl.SSL_CTX_set_verify(ctx, 1, NULL);
        if (ca_path != NULL && ca_path[0] != '\0') {
            if (g_ssl.SSL_CTX_load_verify_locations(ctx, ca_path, NULL) != 1) {
                tls_ssl_error("tls: cannot load CA file");
                g_ssl.SSL_CTX_free(ctx);
                return NULL;
            }
        } else {
            g_ssl.SSL_CTX_set_default_verify_paths(ctx);
        }
    }
    return ctx;
}

static void *tls_ctx_new_server(const char *cert_path, const char *key_path) {
    void *ctx = g_ssl.SSL_CTX_new(g_ssl.TLS_server_method());
    if (ctx == NULL) {
        tls_ssl_error("tls: SSL_CTX_new failed");
        return NULL;
    }
    g_ssl.SSL_CTX_ctrl(ctx, 123, 0x0303, NULL);
    if (g_ssl.SSL_CTX_use_certificate_chain_file(ctx, cert_path) != 1) {
        tls_ssl_error("tls: cannot load certificate");
        g_ssl.SSL_CTX_free(ctx);
        return NULL;
    }
    if (key_path == NULL || key_path[0] == '\0') {
        tls_set_error("tls: no private key path");
        g_ssl.SSL_CTX_free(ctx);
        return NULL;
    }
    if (g_ssl.SSL_CTX_use_PrivateKey_file(ctx, key_path, 1) != 1) {
        tls_ssl_error("tls: cannot load private key");
        g_ssl.SSL_CTX_free(ctx);
        return NULL;
    }
    if (g_ssl.SSL_CTX_check_private_key(ctx) != 1) {
        tls_ssl_error("tls: private key does not match the certificate");
        g_ssl.SSL_CTX_free(ctx);
        return NULL;
    }
    return ctx;
}

static int tls_client_open(aegis_sock *k, const char *server_name, const char *ca_path, int insecure) {
    if (!tls_backend_ready()) return -1;
    void *ctx = tls_ctx_new_client(ca_path, insecure);
    if (ctx == NULL) return -1;
    void *ssl = g_ssl.SSL_new(ctx);
    if (ssl == NULL) {
        tls_ssl_error("tls: SSL_new failed");
        tls_ctx_release(ctx);
        return -1;
    }
    g_ssl.SSL_set_fd(ssl, k->fd);
    if (server_name != NULL && server_name[0] != '\0') {
        /* SSL_CTRL_SET_TLSEXT_HOSTNAME, TLSEXT_NAMETYPE_host_name */
        g_ssl.SSL_ctrl(ssl, 55, 0, (void *)server_name);
        if (!insecure) g_ssl.SSL_set1_host(ssl, server_name);
    }
    if (g_ssl.SSL_connect(ssl) != 1) {
        long vr = g_ssl.SSL_get_verify_result(ssl);
        if (vr != 0) {
            tls_set_error_code("tls: certificate verification failed", (unsigned long)vr);
        } else {
            tls_ssl_error("tls: handshake failed");
        }
        g_ssl.SSL_free(ssl);
        tls_ctx_release(ctx);
        return -1;
    }
    aegis_tls_conn *t = (aegis_tls_conn *)calloc(1, sizeof(aegis_tls_conn));
    if (t == NULL) {
        g_ssl.SSL_free(ssl);
        tls_ctx_release(ctx);
        tls_set_error("tls: out of memory");
        return -1;
    }
    t->ssl = ssl;
    k->tls_ctx = ctx;
    k->owns_tls_ctx = 1;
    k->tls = t;
    return 0;
}

static int tls_server_open(aegis_sock *k) {
    if (!tls_backend_ready() || k->tls_ctx == NULL) return -1;
    void *ssl = g_ssl.SSL_new(k->tls_ctx);
    if (ssl == NULL) {
        tls_ssl_error("tls: SSL_new failed");
        return -1;
    }
    g_ssl.SSL_set_fd(ssl, k->fd);
    if (g_ssl.SSL_accept(ssl) != 1) {
        tls_ssl_error("tls: handshake failed");
        g_ssl.SSL_free(ssl);
        return -1;
    }
    aegis_tls_conn *t = (aegis_tls_conn *)calloc(1, sizeof(aegis_tls_conn));
    if (t == NULL) {
        g_ssl.SSL_free(ssl);
        tls_set_error("tls: out of memory");
        return -1;
    }
    t->ssl = ssl;
    k->tls = t;
    return 0;
}

static int tls_session_read(aegis_sock *k, char *buf, size_t len) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL || t->ssl == NULL || len == 0) return -1;
    int want = len > 0x7fffffffU ? 0x7fffffff : (int)len;
    int n = g_ssl.SSL_read(t->ssl, buf, want);
    if (n > 0) return n;
    int err = g_ssl.SSL_get_error(t->ssl, n);
    if (err == 6) return 0;          /* SSL_ERROR_ZERO_RETURN */
    if (err == 2 || err == 3) return 0; /* WANT_READ / WANT_WRITE (timeout) */
    tls_ssl_error("tls: read failed");
    return -1;
}

static int tls_session_write(aegis_sock *k, const char *data, size_t len) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL || t->ssl == NULL) return -1;
    size_t sent = 0;
    while (sent < len) {
        size_t rest = len - sent;
        int want = rest > 0x7fffffffU ? 0x7fffffff : (int)rest;
        int n = g_ssl.SSL_write(t->ssl, data + sent, want);
        if (n <= 0) {
            tls_ssl_error("tls: write failed");
            return sent > 0 ? (int)sent : -1;
        }
        sent += (size_t)n;
    }
    return (int)sent;
}

static int tls_session_pending(aegis_sock *k) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    return t != NULL && t->ssl != NULL && g_ssl.SSL_pending(t->ssl) > 0;
}

static const char *tls_session_version(aegis_sock *k) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL || t->ssl == NULL) return "";
    const char *v = g_ssl.SSL_get_version(t->ssl);
    return v == NULL ? "" : v;
}

static void tls_session_close(aegis_sock *k) {
    aegis_tls_conn *t = (aegis_tls_conn *)k->tls;
    if (t == NULL) return;
    if (t->ssl != NULL) {
        g_ssl.SSL_shutdown(t->ssl);
        g_ssl.SSL_free(t->ssl);
    }
    free(t);
}
#endif

static void aegis_tls_dispose(aegis_sock *k) {
    if (k == NULL) return;
    if (k->tls != NULL) {
        tls_session_close(k);
        k->tls = NULL;
    }
    if (k->owns_tls_ctx && k->tls_ctx != NULL) {
        tls_ctx_release(k->tls_ctx);
        k->tls_ctx = NULL;
        k->owns_tls_ctx = 0;
    }
}

int64_t aegis_tls_available(void) {
    return tls_backend_ready() ? 1 : 0;
}

char *aegis_tls_last_error(void) {
    return str_copy_n(g_tls_err, strlen(g_tls_err));
}

char *aegis_tls_version(void *conn) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || k->tls == NULL) return str_copy_n("", 0);
    const char *v = tls_session_version(k);
    return str_copy_n(v, strlen(v));
}

/* port 0 asks the OS for an ephemeral port; read it back with aegis_tcp_port. */
static aegis_sock *aegis_tcp_listen_impl(const char *host, int64_t port) {
    struct sockaddr_storage addr;
    socklen_t addrlen = 0;
    if (aegis_addr_resolve(host, port, AF_UNSPEC, &addr, &addrlen) != 0) return NULL;
    int family = addr.ss_family;
#ifdef _WIN32
    if (aegis_tcp_ensure_wsa() != 0) return NULL;
#endif
    aegis_sock *k = aegis_sock_new(1);
    if (k == NULL) return NULL;
#ifdef _WIN32
    SOCKET s = socket(family, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
#else
    int fd = socket(family, SOCK_STREAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
#endif
#ifdef _WIN32
    if (bind(k->s, (struct sockaddr *)&addr, addrlen) != 0) { aegis_sock_close(k); return NULL; }
    if (listen(k->s, SOMAXCONN) != 0) { aegis_sock_close(k); return NULL; }
#else
    if (bind(k->fd, (struct sockaddr *)&addr, addrlen) != 0) { aegis_sock_close(k); return NULL; }
    if (listen(k->fd, SOMAXCONN) != 0) { aegis_sock_close(k); return NULL; }
#endif
    return k;
}

void *aegis_tcp_listen(const char *host, int64_t port) {
    return aegis_tcp_listen_impl(host, port);
}

/* TLS listener: accepted connections are handshaken before accept returns. */
void *aegis_tcp_listen_tls(const char *host, int64_t port, const char *cert_path, const char *key_path) {
    if (!tls_backend_ready()) return NULL;
    aegis_sock *k = aegis_tcp_listen_impl(host, port);
    if (k == NULL) return NULL;
    k->tls_ctx = tls_ctx_new_server(cert_path, key_path);
    if (k->tls_ctx == NULL) {
        aegis_sock_close(k);
        return NULL;
    }
    k->owns_tls_ctx = 1;
    return k;
}

/* The bound port (useful after listening on port 0); -1 on failure. */
int64_t aegis_tcp_port(void *listener) {
    aegis_sock *k = (aegis_sock *)listener;
    if (k == NULL || !k->is_listener) return -1;
    struct sockaddr_storage addr;
    memset(&addr, 0, sizeof(addr));
#ifdef _WIN32
    int alen = (int)sizeof(addr);
    if (getsockname(k->s, (struct sockaddr *)&addr, &alen) != 0) return -1;
#else
    socklen_t alen = (socklen_t)sizeof(addr);
    if (getsockname(k->fd, (struct sockaddr *)&addr, &alen) != 0) return -1;
#endif
    if (addr.ss_family == AF_INET6) {
        return (int64_t)ntohs(((struct sockaddr_in6 *)&addr)->sin6_port);
    }
    return (int64_t)ntohs(((struct sockaddr_in *)&addr)->sin_port);
}

/* Client side: connect to a listener. Same blocking model as accept. */
static aegis_sock *aegis_tcp_connect_impl(const char *host, int64_t port) {
    if (host == NULL || host[0] == '\0') return NULL;
    struct sockaddr_storage addr;
    socklen_t addrlen = 0;
    if (aegis_addr_resolve(host, port, AF_UNSPEC, &addr, &addrlen) != 0) return NULL;
    int family = addr.ss_family;
#ifdef _WIN32
    if (aegis_tcp_ensure_wsa() != 0) return NULL;
#endif
    aegis_sock *k = aegis_sock_new(0);
    if (k == NULL) return NULL;
#ifdef _WIN32
    SOCKET s = socket(family, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
    if (connect(k->s, (struct sockaddr *)&addr, addrlen) != 0) { aegis_sock_close(k); return NULL; }
#else
    int fd = socket(family, SOCK_STREAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
    if (connect(k->fd, (struct sockaddr *)&addr, addrlen) != 0) { aegis_sock_close(k); return NULL; }
#endif
    return k;
}

void *aegis_tcp_connect(const char *host, int64_t port) {
    return aegis_tcp_connect_impl(host, port);
}

/* W6.3b: Unix domain sockets. Only the address family differs, so the
   existing recv/send/poll/accept/close plumbing applies unchanged. A POSIX
   listener owns its filesystem node and unlinks it on close. */
#ifdef _WIN32
#include <afunix.h>
#else
#include <sys/un.h>
#endif

static void *aegis_unix_sock(const char *path, int64_t listen_mode) {
    if (path == NULL || path[0] == '\0') return NULL;
    if (aegis_tcp_init() != 0) return NULL;
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    if (strlen(path) >= sizeof(addr.sun_path)) return NULL;
    strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);
    aegis_sock *k = aegis_sock_new(listen_mode ? 1 : 0);
    if (k == NULL) return NULL;
#ifdef _WIN32
    SOCKET s = socket(AF_UNIX, SOCK_STREAM, 0);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
    if (listen_mode) {
        if (bind(s, (struct sockaddr *)&addr, (int)sizeof(addr)) != 0
            || listen(s, 64) != 0) {
            aegis_sock_close(k);
            return NULL;
        }
    } else if (connect(s, (struct sockaddr *)&addr, (int)sizeof(addr)) != 0) {
        aegis_sock_close(k);
        return NULL;
    }
#else
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
    if (listen_mode) {
        unlink(path);
        if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0
            || listen(fd, 64) != 0) {
            aegis_sock_close(k);
            return NULL;
        }
        k->unix_path = str_copy_n(path, strlen(path));
    } else if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        aegis_sock_close(k);
        return NULL;
    }
#endif
    return k;
}

/* Listen on a Unix domain socket path; NULL on failure. */
void *aegis_unix_listen(const char *path) {
    return aegis_unix_sock(path, 1);
}

/* Connect to a Unix domain socket path; NULL on failure. */
void *aegis_unix_connect(const char *path) {
    return aegis_unix_sock(path, 0);
}

void *aegis_tcp_connect_timeout(const char *host, int64_t port, int64_t timeout_ms) {
    if (host == NULL || host[0] == '\0') return NULL;
    struct sockaddr_storage addr;
    socklen_t addrlen = 0;
    if (aegis_addr_resolve(host, port, AF_UNSPEC, &addr, &addrlen) != 0) return NULL;
    int family = addr.ss_family;
#ifdef _WIN32
    if (aegis_tcp_ensure_wsa() != 0) return NULL;
#endif
    aegis_sock *k = aegis_sock_new(0);
    if (k == NULL) return NULL;
#ifdef _WIN32
    SOCKET s = socket(family, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) { aegis_sock_close(k); return NULL; }
    k->s = s;
    u_long mode = 1;
    ioctlsocket(s, FIONBIO, &mode);
    int rc = connect(s, (struct sockaddr *)&addr, addrlen);
    if (rc != 0 && WSAGetLastError() != WSAEWOULDBLOCK) { aegis_sock_close(k); return NULL; }
    if (rc != 0) {
        WSAPOLLFD pfd; pfd.fd = s; pfd.events = POLLOUT; pfd.revents = 0;
        int pr = WSAPoll(&pfd, 1, (int)(timeout_ms < 0 ? -1 : timeout_ms));
        if (pr <= 0) { aegis_sock_close(k); return NULL; }
        int soerr = 0; int slen = sizeof(soerr);
        if (getsockopt(s, SOL_SOCKET, SO_ERROR, (char *)&soerr, &slen) != 0 || soerr != 0) {
            aegis_sock_close(k); return NULL;
        }
    }
    mode = 0;
    ioctlsocket(s, FIONBIO, &mode);
#else
    int fd = socket(family, SOCK_STREAM, 0);
    if (fd < 0) { aegis_sock_close(k); return NULL; }
    k->fd = fd;
    int flags = fcntl(fd, F_GETFL, 0);
    fcntl(fd, F_SETFL, flags | O_NONBLOCK);
    int rc = connect(fd, (struct sockaddr *)&addr, addrlen);
    if (rc != 0 && errno != EINPROGRESS) { aegis_sock_close(k); return NULL; }
    if (rc != 0) {
        struct pollfd pfd; pfd.fd = fd; pfd.events = POLLOUT; pfd.revents = 0;
        int pr = poll(&pfd, 1, (int)(timeout_ms < 0 ? -1 : timeout_ms));
        if (pr <= 0) { aegis_sock_close(k); return NULL; }
        int soerr = 0; socklen_t slen = sizeof(soerr);
        getsockopt(fd, SOL_SOCKET, SO_ERROR, &soerr, &slen);
        if (soerr != 0) { aegis_sock_close(k); return NULL; }
    }
    fcntl(fd, F_SETFL, flags);
#endif
    return k;
}

/* TLS client: TCP connect then handshake. `server_name` drives SNI and
 * hostname verification, so it may differ from the dial address. An empty
 * `ca_path` uses the system trust store; `insecure` skips verification. */
void *aegis_tcp_connect_tls(const char *host, int64_t port, const char *server_name, const char *ca_path, int64_t insecure) {
    if (!tls_backend_ready()) return NULL;
    aegis_sock *k = aegis_tcp_connect_impl(host, port);
    if (k == NULL) {
        tls_set_error("tls: connect failed");
        return NULL;
    }
    const char *name = (server_name != NULL && server_name[0] != '\0') ? server_name : host;
    if (tls_client_open(k, name, ca_path, (int)insecure) != 0) {
        aegis_sock_close(k);
        return NULL;
    }
    return k;
}

/* Blocks until a peer arrives; NULL when the listener is dead. */
void *aegis_tcp_accept(void *listener) {
    aegis_sock *k = (aegis_sock *)listener;
    if (k == NULL || !k->is_listener) return NULL;
    aegis_sock *c = NULL;
#ifdef _WIN32
    SOCKET cs = accept(k->s, NULL, NULL);
    if (cs == INVALID_SOCKET) return NULL;
    c = aegis_sock_new(0);
    if (c == NULL) { closesocket(cs); return NULL; }
    c->s = cs;
#else
    int fd = accept(k->fd, NULL, NULL);
    if (fd < 0) return NULL;
    c = aegis_sock_new(0);
    if (c == NULL) { close(fd); return NULL; }
    c->fd = fd;
#endif
    if (k->tls_ctx != NULL) {
        c->tls_ctx = k->tls_ctx;
        c->owns_tls_ctx = 0;
        if (tls_server_open(c) != 0) {
            aegis_sock_close(c);
            return NULL;
        }
    }
    return c;
}

/* Reads up to `max` bytes. Returns a fresh runtime string ("" on EOF or
 * error) so the I4 `-> Str` snapshot copies it and the scratch buffer stays
 * owned by the connection - no per-read leak in the accept loop. */
char *aegis_tcp_recv(void *conn, int64_t max) {
    aegis_sock *k = (aegis_sock *)conn;
    if (max > (1 << 30)) max = (1 << 30);
    if (k == NULL || k->is_listener || max <= 0) return str_copy_n("", 0);
    if (k->cap < (size_t)max + 1) {
        char *nb = (char *)realloc(k->buf, (size_t)max + 1);
        if (nb == NULL) return str_copy_n("", 0);
        k->buf = nb;
        k->cap = (size_t)max + 1;
    }
    int n;
    if (k->tls != NULL) {
        n = tls_session_read(k, k->buf, (size_t)max);
    } else {
#ifdef _WIN32
        n = recv(k->s, k->buf, (int)max, 0);
#else
        n = (int)recv(k->fd, k->buf, (size_t)max, 0);
#endif
    }
    if (n <= 0) return str_copy_n("", 0);
    return str_copy_n(k->buf, (size_t)n);
}

/* Sends a NUL-terminated buffer; returns bytes written, -1 on error. */
int64_t aegis_tcp_send(void *conn, const char *data) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || k->is_listener || data == NULL) return -1;
    int64_t len = (int64_t)strlen(data);
    if (len == 0) return 0;
    if (k->tls != NULL) return (int64_t)tls_session_write(k, data, (size_t)len);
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
    if (k->tls != NULL && (events & 1) && tls_session_pending(k)) return 1;
#ifdef _WIN32
    WSAPOLLFD pfd;
    pfd.fd = k->s;
    pfd.events = 0;
    if (events & 1) pfd.events |= POLLIN;
    if (events & 2) pfd.events |= POLLOUT;
    pfd.revents = 0;
    int n = WSAPoll(&pfd, 1, (int)(timeout_ms < 0 ? -1 : timeout_ms));
    if (n < 0) return -1;
    int64_t ready = 0;
    if (pfd.revents & POLLIN) ready |= 1;
    if (pfd.revents & POLLOUT) ready |= 2;
    if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) ready |= 4;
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
    struct sockaddr_storage addr;
    memset(&addr, 0, sizeof(addr));
#ifdef _WIN32
    int alen = (int)sizeof(addr);
    if (getpeername(k->s, (struct sockaddr *)&addr, &alen) != 0) return -1;
#else
    socklen_t alen = (socklen_t)sizeof(addr);
    if (getpeername(k->fd, (struct sockaddr *)&addr, &alen) != 0) return -1;
#endif
    char buf[128];
    if (addr.ss_family == AF_INET6) {
        if (inet_ntop(AF_INET6, &((struct sockaddr_in6 *)&addr)->sin6_addr, buf, sizeof(buf)) == NULL) return -1;
        if (out_port) *out_port = (int64_t)ntohs(((struct sockaddr_in6 *)&addr)->sin6_port);
    } else {
        if (inet_ntop(AF_INET, &((struct sockaddr_in *)&addr)->sin_addr, buf, sizeof(buf)) == NULL) return -1;
        if (out_port) *out_port = (int64_t)ntohs(((struct sockaddr_in *)&addr)->sin_port);
    }
    if (out_host) *out_host = str_copy_n(buf, strlen(buf));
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
    struct sockaddr_storage addr;
    socklen_t addrlen = 0;
    if (aegis_addr_resolve(host, port, AF_UNSPEC, &addr, &addrlen) != 0) return -1;
    if (addr.ss_family != AF_INET) return -1; /* UDP IPv6 not yet supported */
#ifdef _WIN32
    if (bind(k->s, (struct sockaddr *)&addr, addrlen) != 0) return -1;
#else
    if (bind(k->fd, (struct sockaddr *)&addr, addrlen) != 0) return -1;
#endif
    return 0;
}

int64_t aegis_udp_sendto(void *sock, const char *data, const char *host, int64_t port) {
    aegis_sock *k = (aegis_sock *)sock;
    if (k == NULL || !k->is_udp || data == NULL) return -1;
    struct sockaddr_storage addr;
    socklen_t addrlen = 0;
    if (aegis_addr_resolve(host, port, AF_UNSPEC, &addr, &addrlen) != 0) return -1;
    if (addr.ss_family != AF_INET) return -1;
    int64_t len = (int64_t)strlen(data);
    if (len == 0) return 0;
#ifdef _WIN32
    int n = sendto(k->s, data, (int)len, 0, (struct sockaddr *)&addr, addrlen);
    return n == SOCKET_ERROR ? -1 : (int64_t)n;
#else
    ssize_t n = sendto(k->fd, data, (size_t)len, 0, (struct sockaddr *)&addr, addrlen);
    return n < 0 ? -1 : (int64_t)n;
#endif
}

int64_t aegis_udp_set_nonblocking(void *sock, int64_t mode) { return aegis_tcp_set_nonblocking(sock, mode); }
int64_t aegis_udp_set_timeout(void *sock, int64_t recv_ms, int64_t send_ms) { return aegis_tcp_set_timeout(sock, recv_ms, send_ms); }
int64_t aegis_udp_poll(void *sock, int64_t events, int64_t timeout_ms) { return aegis_tcp_poll(sock, events, timeout_ms); }
void aegis_udp_close(void *sock) { aegis_sock *k = (aegis_sock *)sock; if (k == NULL || !k->is_udp) return; aegis_sock_close(k); }

char *aegis_udp_recvfrom(void *sock, int64_t max, char **out_host, int64_t *out_port) {
    aegis_sock *k = (aegis_sock *)sock;
    if (max > (1 << 30)) max = (1 << 30);
    if (k == NULL || !k->is_udp || max <= 0) return str_copy_n("", 0);
    if (k->cap < (size_t)max + 1) {
        char *nb = (char *)realloc(k->buf, (size_t)max + 1);
        if (nb == NULL) return str_copy_n("", 0);
        k->buf = nb; k->cap = (size_t)max + 1;
    }
    struct sockaddr_storage addr;
    memset(&addr, 0, sizeof(addr));
    socklen_t alen = sizeof(addr);
#ifdef _WIN32
    int n = recvfrom(k->s, k->buf, (int)max, 0, (struct sockaddr *)&addr, (int *)&alen);
#else
    ssize_t n = recvfrom(k->fd, k->buf, (size_t)max, 0, (struct sockaddr *)&addr, &alen);
#endif
    if (n <= 0) return str_copy_n("", 0);
    char buf[64];
    if (addr.ss_family == AF_INET6) {
        if (inet_ntop(AF_INET6, &((struct sockaddr_in6 *)&addr)->sin6_addr, buf, sizeof(buf)) == NULL) buf[0] = '\0';
        if (out_port) *out_port = (int64_t)ntohs(((struct sockaddr_in6 *)&addr)->sin6_port);
    } else {
        if (inet_ntop(AF_INET, &((struct sockaddr_in *)&addr)->sin_addr, buf, sizeof(buf)) == NULL) buf[0] = '\0';
        if (out_port) *out_port = (int64_t)ntohs(((struct sockaddr_in *)&addr)->sin_port);
    }
    if (out_host) *out_host = str_copy_n(buf, strlen(buf));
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

/* Public hex digests. Length-based, so binary data is fine; the Aegis side
   passes the byte length explicitly. */

/* Legacy SHA-1 (interop only - not collision resistant). */
aegis_str *aegis_sha1_hex(const char *data, int64_t len) {
    aegis_sha1_ctx c;
    aegis_sha1_init(&c);
    aegis_sha1_update(&c, (const unsigned char *)(data ? data : ""), (size_t)len);
    unsigned char digest[20];
    aegis_sha1_final(&c, digest);
    char out[41];
    for (int i = 0; i < 20; i++) snprintf(out + i * 2, 3, "%02x", digest[i]);
    out[40] = '\0';
    return aegis_str_from_bytes(out, 40);
}

/* BLAKE2b (RFC 7693), 32-byte digest, unkeyed. */
typedef struct {
    uint64_t h[8];
    uint64_t t[2];
    unsigned char buf[128];
    size_t buflen;
    size_t outlen;
} aegis_blake2b_ctx;

static const uint64_t aegis_blake2b_iv[8] = {
    0x6a09e667f3bcc908ULL, 0xbb67ae8584caa73bULL, 0x3c6ef372fe94f82bULL, 0xa54ff53a5f1d36f1ULL,
    0x510e527fade682d1ULL, 0x9b05688c2b3e6c1fULL, 0x1f83d9abfb41bd6bULL, 0x5be0cd19137e2179ULL,
};

static const unsigned char aegis_blake2b_sigma[12][16] = {
    {  0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14, 15 },
    { 14, 10,  4,  8,  9, 15, 13,  6,  1, 12,  0,  2, 11,  7,  5,  3 },
    { 11,  8, 12,  0,  5,  2, 15, 13, 10, 14,  3,  6,  7,  1,  9,  4 },
    {  7,  9,  3,  1, 13, 12, 11, 14,  2,  6,  5, 10,  4,  0, 15,  8 },
    {  9,  0,  5,  7,  2,  4, 10, 15, 14,  1, 11, 12,  6,  8,  3, 13 },
    {  2, 12,  6, 10,  0, 11,  8,  3,  4, 13,  7,  5, 15, 14,  1,  9 },
    { 12,  5,  1, 15, 14, 13,  4, 10,  0,  7,  6,  3,  9,  2,  8, 11 },
    { 13, 11,  7, 14, 12,  1,  3,  9,  5,  0, 15,  4,  8,  6,  2, 10 },
    {  6, 15, 14,  9, 11,  3,  0,  8, 12,  2, 13,  7,  1,  4, 10,  5 },
    { 10,  2,  8,  4,  7,  6,  1,  5, 15, 11,  9, 14,  3, 12, 13,  0 },
    {  0,  1,  2,  3,  4,  5,  6,  7,  8,  9, 10, 11, 12, 13, 14, 15 },
    { 14, 10,  4,  8,  9, 15, 13,  6,  1, 12,  0,  2, 11,  7,  5,  3 },
};

static uint64_t aegis_rotr64(uint64_t x, int n) {
    return (x >> n) | (x << (64 - n));
}

static void aegis_blake2b_compress(aegis_blake2b_ctx *c, const unsigned char *block, int last) {
    uint64_t m[16];
    uint64_t v[16];
    for (int i = 0; i < 16; i++) {
        m[i] = 0;
        for (int j = 0; j < 8; j++) m[i] |= (uint64_t)block[i * 8 + j] << (8 * j);
    }
    for (int i = 0; i < 8; i++) {
        v[i] = c->h[i];
        v[i + 8] = aegis_blake2b_iv[i];
    }
    v[12] ^= c->t[0];
    v[13] ^= c->t[1];
    if (last) v[14] = ~v[14];
    for (int r = 0; r < 12; r++) {
        const unsigned char *s = aegis_blake2b_sigma[r];
#define B2B_G(a, b, cc, d, x, y) \
        v[a] = v[a] + v[b] + x; v[d] = aegis_rotr64(v[d] ^ v[a], 32); \
        v[cc] = v[cc] + v[d]; v[b] = aegis_rotr64(v[b] ^ v[cc], 24); \
        v[a] = v[a] + v[b] + y; v[d] = aegis_rotr64(v[d] ^ v[a], 16); \
        v[cc] = v[cc] + v[d]; v[b] = aegis_rotr64(v[b] ^ v[cc], 63);
        B2B_G(0, 4, 8, 12, m[s[0]], m[s[1]]);
        B2B_G(1, 5, 9, 13, m[s[2]], m[s[3]]);
        B2B_G(2, 6, 10, 14, m[s[4]], m[s[5]]);
        B2B_G(3, 7, 11, 15, m[s[6]], m[s[7]]);
        B2B_G(0, 5, 10, 15, m[s[8]], m[s[9]]);
        B2B_G(1, 6, 11, 12, m[s[10]], m[s[11]]);
        B2B_G(2, 7, 8, 13, m[s[12]], m[s[13]]);
        B2B_G(3, 4, 9, 14, m[s[14]], m[s[15]]);
#undef B2B_G
    }
    for (int i = 0; i < 8; i++) c->h[i] ^= v[i] ^ v[i + 8];
}

static void aegis_blake2b_init(aegis_blake2b_ctx *c, size_t outlen) {
    memset(c, 0, sizeof(*c));
    c->outlen = outlen;
    for (int i = 0; i < 8; i++) c->h[i] = aegis_blake2b_iv[i];
    /* parameter block: digest length, key length 0, fanout 1, depth 1 */
    c->h[0] ^= 0x01010000ULL ^ (uint64_t)outlen;
}

static void aegis_blake2b_update(aegis_blake2b_ctx *c, const unsigned char *in, size_t len) {
    while (len > 0) {
        if (c->buflen == 128) {
            c->t[0] += 128;
            if (c->t[0] < 128) c->t[1]++;
            aegis_blake2b_compress(c, c->buf, 0);
            c->buflen = 0;
        }
        size_t take = 128 - c->buflen;
        if (take > len) take = len;
        memcpy(c->buf + c->buflen, in, take);
        c->buflen += take;
        in += take;
        len -= take;
    }
}

static void aegis_blake2b_final(aegis_blake2b_ctx *c, unsigned char *out) {
    c->t[0] += c->buflen;
    if (c->t[0] < c->buflen) c->t[1]++;
    memset(c->buf + c->buflen, 0, 128 - c->buflen);
    aegis_blake2b_compress(c, c->buf, 1);
    unsigned char full[64];
    for (int i = 0; i < 8; i++) {
        for (int j = 0; j < 8; j++) {
            full[i * 8 + j] = (unsigned char)(c->h[i] >> (8 * j));
        }
    }
    memcpy(out, full, c->outlen);
}

aegis_str *aegis_blake2b_hex(const char *data, int64_t len) {
    aegis_blake2b_ctx c;
    aegis_blake2b_init(&c, 32);
    aegis_blake2b_update(&c, (const unsigned char *)(data ? data : ""), (size_t)len);
    unsigned char digest[32];
    aegis_blake2b_final(&c, digest);
    char out[65];
    for (int i = 0; i < 32; i++) snprintf(out + i * 2, 3, "%02x", digest[i]);
    out[64] = '\0';
    return aegis_str_from_bytes(out, 64);
}

/* RSA PKCS#1 v1.5 SHA-256 verification. The DER public key is parsed
   portably (PKCS#1 or SubjectPublicKeyInfo); the modular exponentiation
   uses BCrypt on Windows and BN_mod_exp (dlopen'd OpenSSL) elsewhere.
   Returns 1 valid, 0 invalid, -1 unavailable/error. */

static int der_next(const unsigned char **p, const unsigned char *end, int *tag,
                    const unsigned char **val, size_t *len) {
    if (*p + 2 > end) return -1;
    int t = **p;
    (*p)++;
    size_t l = **p;
    (*p)++;
    if (l & 0x80) {
        int nb = (int)(l & 0x7f);
        if (nb <= 0 || nb > 4 || *p + nb > end) return -1;
        l = 0;
        for (int i = 0; i < nb; i++) {
            l = (l << 8) | **p;
            (*p)++;
        }
    }
    if (*p + l > end) return -1;
    *tag = t;
    *val = *p;
    *len = l;
    *p += l;
    return 0;
}

/* RSAPublicKey ::= SEQUENCE { modulus INTEGER, exponent INTEGER } */
static int rsa_parse_pkcs1(const unsigned char *der, size_t len,
                          const unsigned char **mod, size_t *modlen,
                          const unsigned char **exp, size_t *explen) {
    const unsigned char *p = der, *end = der + len;
    int tag;
    const unsigned char *val;
    size_t vlen;
    if (der_next(&p, end, &tag, &val, &vlen) != 0 || tag != 0x30) return -1;
    const unsigned char *q = val, *qend = val + vlen;
    const unsigned char *nv, *ev;
    size_t nl, el;
    if (der_next(&q, qend, &tag, &nv, &nl) != 0 || tag != 0x02) return -1;
    if (der_next(&q, qend, &tag, &ev, &el) != 0 || tag != 0x02) return -1;
    while (nl > 0 && *nv == 0) { nv++; nl--; }
    while (el > 0 && *ev == 0) { ev++; el--; }
    if (nl == 0 || el == 0 || nl > 512 || el > 16) return -1;
    *mod = nv;
    *modlen = nl;
    *exp = ev;
    *explen = el;
    return 0;
}

/* Accept either a bare PKCS#1 RSAPublicKey or a SubjectPublicKeyInfo. */
static int rsa_parse_pubkey(const unsigned char *der, size_t len,
                           const unsigned char **mod, size_t *modlen,
                           const unsigned char **exp, size_t *explen) {
    const unsigned char *p = der, *end = der + len;
    int tag;
    const unsigned char *val;
    size_t vlen;
    if (der_next(&p, end, &tag, &val, &vlen) != 0 || tag != 0x30) return -1;
    const unsigned char *q = val, *qend = val + vlen;
    int tag2;
    const unsigned char *v2;
    size_t l2;
    if (der_next(&q, qend, &tag2, &v2, &l2) != 0) return -1;
    if (tag2 == 0x30) {
        int tag3;
        const unsigned char *v3;
        size_t l3;
        if (der_next(&q, qend, &tag3, &v3, &l3) != 0 || tag3 != 0x03 || l3 < 2) return -1;
        return rsa_parse_pkcs1(v3 + 1, l3 - 1, mod, modlen, exp, explen);
    }
    return rsa_parse_pkcs1(der, len, mod, modlen, exp, explen);
}

/* EM = 00 01 FF..FF 00 || DigestInfo(SHA-256) || hash */
static int rsa_pkcs1_sha256_check(const unsigned char *em, size_t modlen,
                                 const unsigned char hash[32]) {
    static const unsigned char di[19] = {
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01,
        0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20
    };
    if (modlen < 11 + 51) return 0;
    if (em[0] != 0x00 || em[1] != 0x01) return 0;
    size_t sep = modlen - 51 - 1;
    for (size_t i = 2; i < sep; i++) {
        if (em[i] != 0xFF) return 0;
    }
    if (em[sep] != 0x00) return 0;
    if (memcmp(em + sep + 1, di, 19) != 0) return 0;
    return memcmp(em + sep + 20, hash, 32) == 0;
}

#ifndef _WIN32
/* Minimal OpenSSL BIGNUM shim for RSA verification (libcrypto dlopen'd). */
typedef struct bignum_st BIGNUM;
typedef struct bignum_ctx BN_CTX;
static void *g_bn_lib = NULL;
static BIGNUM *(*g_BN_new)(void) = NULL;
static BIGNUM *(*g_BN_bin2bn)(const unsigned char *, int, BIGNUM *) = NULL;
static void (*g_BN_free)(BIGNUM *) = NULL;
static int (*g_BN_num_bits)(const BIGNUM *) = NULL;
static int (*g_BN_bn2bin)(const BIGNUM *, unsigned char *) = NULL;
static BN_CTX *(*g_BN_CTX_new)(void) = NULL;
static void (*g_BN_CTX_free)(BN_CTX *) = NULL;
static int (*g_BN_mod_exp)(BIGNUM *, const BIGNUM *, const BIGNUM *, const BIGNUM *, BN_CTX *) = NULL;

static int bn_ready(void) {
    if (g_bn_lib == (void *)-1) return 0;
    if (g_bn_lib != NULL) return 1;
    g_bn_lib = dlopen("libcrypto.so.3", RTLD_NOW | RTLD_LOCAL);
    if (g_bn_lib == NULL) g_bn_lib = dlopen("libcrypto.so.1.1", RTLD_NOW | RTLD_LOCAL);
    if (g_bn_lib == NULL) g_bn_lib = dlopen("libcrypto.so", RTLD_NOW | RTLD_LOCAL);
    if (g_bn_lib == NULL) {
        g_bn_lib = (void *)-1;
        return 0;
    }
    g_BN_new = (BIGNUM *(*)(void))dlsym(g_bn_lib, "BN_new");
    g_BN_bin2bn = (BIGNUM *(*)(const unsigned char *, int, BIGNUM *))dlsym(g_bn_lib, "BN_bin2bn");
    g_BN_free = (void (*)(BIGNUM *))dlsym(g_bn_lib, "BN_free");
    g_BN_num_bits = (int (*)(const BIGNUM *))dlsym(g_bn_lib, "BN_num_bits");
    g_BN_bn2bin = (int (*)(const BIGNUM *, unsigned char *))dlsym(g_bn_lib, "BN_bn2bin");
    g_BN_CTX_new = (BN_CTX *(*)(void))dlsym(g_bn_lib, "BN_CTX_new");
    g_BN_CTX_free = (void (*)(BN_CTX *))dlsym(g_bn_lib, "BN_CTX_free");
    g_BN_mod_exp = (int (*)(BIGNUM *, const BIGNUM *, const BIGNUM *, const BIGNUM *, BN_CTX *))dlsym(g_bn_lib, "BN_mod_exp");
    if (g_BN_new == NULL || g_BN_bin2bn == NULL || g_BN_free == NULL || g_BN_num_bits == NULL
        || g_BN_bn2bin == NULL || g_BN_CTX_new == NULL || g_BN_CTX_free == NULL
        || g_BN_mod_exp == NULL) {
        g_bn_lib = (void *)-1;
        return 0;
    }
    return 1;
}
#endif

/* Verify a PKCS#1 v1.5 SHA-256 signature over msg with an RSA public key
   in DER form (PKCS#1 or SubjectPublicKeyInfo). */
int64_t aegis_rsa_verify(const char *pub_der, int64_t der_len, const char *msg, int64_t msg_len,
                        const char *sig, int64_t sig_len) {
    if (pub_der == NULL || msg == NULL || sig == NULL || der_len <= 0 || sig_len <= 0) return -1;
    const unsigned char *mod = NULL, *exp = NULL;
    size_t modlen = 0, explen = 0;
    if (rsa_parse_pubkey((const unsigned char *)pub_der, (size_t)der_len,
                         &mod, &modlen, &exp, &explen) != 0) {
        return -1;
    }
    unsigned char hash[32];
    if (aegis_sha256_bytes(msg, (size_t)msg_len, hash) != 0) return -1;
#ifdef _WIN32
    BCRYPT_ALG_HANDLE hAlg = NULL;
    BCRYPT_KEY_HANDLE hKey = NULL;
    if (BCryptOpenAlgorithmProvider(&hAlg, BCRYPT_RSA_ALGORITHM, NULL, 0) != 0) return -1;
    size_t blob_len = sizeof(BCRYPT_RSAKEY_BLOB) + explen + modlen;
    unsigned char *blob = (unsigned char *)calloc(1, blob_len);
    if (blob == NULL) {
        BCryptCloseAlgorithmProvider(hAlg, 0);
        return -1;
    }
    BCRYPT_RSAKEY_BLOB *hdr = (BCRYPT_RSAKEY_BLOB *)(void *)blob;
    hdr->Magic = BCRYPT_RSAPUBLIC_MAGIC;
    hdr->BitLength = (ULONG)(modlen * 8);
    hdr->cbPublicExp = (ULONG)explen;
    hdr->cbModulus = (ULONG)modlen;
    memcpy(blob + sizeof(BCRYPT_RSAKEY_BLOB), exp, explen);
    memcpy(blob + sizeof(BCRYPT_RSAKEY_BLOB) + explen, mod, modlen);
    NTSTATUS st = BCryptImportKeyPair(hAlg, NULL, BCRYPT_RSAPUBLIC_BLOB, &hKey, blob, (ULONG)blob_len, 0);
    free(blob);
    if (st != 0) {
        BCryptCloseAlgorithmProvider(hAlg, 0);
        return -1;
    }
    BCRYPT_PKCS1_PADDING_INFO pad;
    pad.pszAlgId = BCRYPT_SHA256_ALGORITHM;
    NTSTATUS v = BCryptVerifySignature(hKey, &pad, hash, 32, (PUCHAR)sig, (ULONG)sig_len, BCRYPT_PAD_PKCS1);
    BCryptDestroyKey(hKey);
    BCryptCloseAlgorithmProvider(hAlg, 0);
    return v == 0 ? 1 : 0;
#else
    if (!bn_ready()) return -1;
    if ((size_t)sig_len > modlen) return 0;
    unsigned char *sigbuf = (unsigned char *)malloc(modlen);
    if (sigbuf == NULL) return -1;
    memset(sigbuf, 0, modlen);
    memcpy(sigbuf + (modlen - (size_t)sig_len), sig, (size_t)sig_len);
    BIGNUM *n = g_BN_bin2bn(mod, (int)modlen, NULL);
    BIGNUM *e = g_BN_bin2bn(exp, (int)explen, NULL);
    BIGNUM *sv = g_BN_bin2bn(sigbuf, (int)modlen, NULL);
    free(sigbuf);
    BIGNUM *m = g_BN_new();
    BN_CTX *ctx = g_BN_CTX_new();
    int64_t res = -1;
    if (n != NULL && e != NULL && sv != NULL && m != NULL && ctx != NULL
        && g_BN_mod_exp(m, sv, e, n, ctx) == 1) {
        int bytes = (g_BN_num_bits(m) + 7) / 8;
        if (bytes > 0 && (size_t)bytes <= modlen) {
            unsigned char *em = (unsigned char *)calloc(modlen, 1);
            if (em != NULL) {
                g_BN_bn2bin(m, em + (modlen - (size_t)bytes));
                res = rsa_pkcs1_sha256_check(em, modlen, hash) ? 1 : 0;
                free(em);
            }
        }
    }
    if (n != NULL) g_BN_free(n);
    if (e != NULL) g_BN_free(e);
    if (sv != NULL) g_BN_free(sv);
    if (m != NULL) g_BN_free(m);
    if (ctx != NULL) g_BN_CTX_free(ctx);
    return res;
#endif
}

/* X.509 certificate field extraction: a portable DER walk that pulls the
   subject/issuer common names and the validity window. Parsed fields live in
   thread-local slots read back by the accessors (same pattern as the regex
   captures). This only reads public data - no platform crypto is involved. */

#define X509_CN_MAX 256
#define X509_TIME_MAX 32

typedef struct {
    char subject_cn[X509_CN_MAX];
    char issuer_cn[X509_CN_MAX];
    char not_before[X509_TIME_MAX];
    char not_after[X509_TIME_MAX];
    int64_t not_before_unix;
    int64_t not_after_unix;
} x509_fields;

static _Thread_local x509_fields g_x509;

static void x509_copy(char *dst, size_t cap, const unsigned char *src, size_t len) {
    size_t n = len < cap - 1 ? len : cap - 1;
    if (n > 0) memcpy(dst, src, n);
    dst[n] = '\0';
}

/* CN is an AttributeTypeAndValue with OID 2.5.4.3 inside the Name sequence.
   `name`/`len` are the RDNSequence contents (the Name SEQUENCE payload).
   The first match wins; string types other than BMPString are copied as-is. */
static void x509_find_cn(const unsigned char *name, size_t len, char *out, size_t cap) {
    static const unsigned char cn_oid[] = {0x55, 0x04, 0x03};
    const unsigned char *p = name, *end = name + len;
    out[0] = '\0';
    while (p < end) {
        int t;
        const unsigned char *set;
        size_t sl;
        if (der_next(&p, end, &t, &set, &sl) != 0) return;
        if (t != 0x31) continue;
        const unsigned char *r = set, *rend = set + sl;
        while (r < rend) {
            int t2;
            const unsigned char *atv;
            size_t al;
            if (der_next(&r, rend, &t2, &atv, &al) != 0) return;
            if (t2 != 0x30) continue;
            const unsigned char *s = atv, *send = atv + al;
            int t3;
            const unsigned char *oid;
            size_t olen;
            if (der_next(&s, send, &t3, &oid, &olen) != 0 || t3 != 0x06) continue;
            if (olen != 3 || memcmp(oid, cn_oid, 3) != 0) continue;
            int t4;
            const unsigned char *v;
            size_t vl;
            if (der_next(&s, send, &t4, &v, &vl) != 0) continue;
            if (t4 == 0x1E) {
                /* BMPString: UCS-2 big-endian -> UTF-8 */
                size_t o = 0;
                for (size_t i = 0; i + 1 < vl && o + 3 < cap; i += 2) {
                    unsigned cp = ((unsigned)v[i] << 8) | v[i + 1];
                    if (cp < 0x80) {
                        out[o++] = (char)cp;
                    } else if (cp < 0x800) {
                        out[o++] = (char)(0xC0 | (cp >> 6));
                        out[o++] = (char)(0x80 | (cp & 0x3F));
                    } else {
                        out[o++] = (char)(0xE0 | (cp >> 12));
                        out[o++] = (char)(0x80 | ((cp >> 6) & 0x3F));
                        out[o++] = (char)(0x80 | (cp & 0x3F));
                    }
                }
                out[o] = '\0';
            } else {
                x509_copy(out, cap, v, vl);
            }
            return;
        }
    }
}

static int64_t x509_days_from_civil(int y, int m, int d) {
    y -= m <= 2;
    int era = (y >= 0 ? y : y - 399) / 400;
    unsigned yoe = (unsigned)(y - era * 400);
    unsigned doy = (unsigned)((153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1);
    unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    return (int64_t)era * 146097 + (int64_t)doe - 719468;
}

static int x509_two(const unsigned char *p) {
    if (p[0] < '0' || p[0] > '9' || p[1] < '0' || p[1] > '9') return -1;
    return (p[0] - '0') * 10 + (p[1] - '0');
}

/* UTCTime (tag 0x17) or GeneralizedTime (tag 0x18) -> unix seconds + ISO text.
   Seconds are optional; a trailing Z or +/-hhmm offset is honoured. */
static int x509_parse_time(const unsigned char *v, size_t len, int tag,
                           char *iso, size_t cap, int64_t *unix_out) {
    int y, mo, d, h, mi, s = 0;
    size_t i;
    if (tag == 0x17) {
        if (len < 11) return -1;
        int yy = x509_two(v);
        if (yy < 0) return -1;
        y = yy >= 50 ? 1900 + yy : 2000 + yy;
        i = 2;
    } else if (tag == 0x18) {
        if (len < 13) return -1;
        y = (v[0] - '0') * 1000 + (v[1] - '0') * 100 + (v[2] - '0') * 10 + (v[3] - '0');
        i = 4;
    } else {
        return -1;
    }
    if (i + 8 > len) return -1;
    mo = x509_two(v + i);
    d = x509_two(v + i + 2);
    h = x509_two(v + i + 4);
    mi = x509_two(v + i + 6);
    i += 8;
    if (i + 1 < len && v[i] >= '0' && v[i] <= '9' && v[i + 1] >= '0' && v[i + 1] <= '9') {
        s = x509_two(v + i);
        i += 2;
    }
    if (mo < 1 || mo > 12 || d < 1 || d > 31 || h < 0 || h > 23
        || mi < 0 || mi > 59 || s < 0 || s > 60) {
        return -1;
    }
    int off = 0;
    if (i < len && (v[i] == '+' || v[i] == '-') && i + 4 < len) {
        int oh = x509_two(v + i + 1);
        int om = x509_two(v + i + 3);
        if (oh >= 0 && om >= 0) off = (oh * 60 + om) * 60 * (v[i] == '-' ? -1 : 1);
    }
    *unix_out = x509_days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s - off;
    snprintf(iso, cap, "%04d-%02d-%02dT%02d:%02d:%02dZ", y, mo, d, h, mi, s);
    return 0;
}

/* Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signature }.
   Returns 1 when the certificate parsed; the fields are then read with the
   accessors below (all thread-local, reset by every parse). */
int64_t aegis_x509_parse(const char *der, int64_t len) {
    memset(&g_x509, 0, sizeof(g_x509));
    if (der == NULL || len <= 0) return 0;
    const unsigned char *p = (const unsigned char *)der, *end = p + len;
    int tag;
    const unsigned char *val;
    size_t vlen;
    if (der_next(&p, end, &tag, &val, &vlen) != 0 || tag != 0x30) return 0;
    const unsigned char *q = val, *qend = val + vlen;
    const unsigned char *tbs;
    size_t tbslen;
    if (der_next(&q, qend, &tag, &tbs, &tbslen) != 0 || tag != 0x30) return 0;
    const unsigned char *r = tbs, *rend = tbs + tbslen;
    if (der_next(&r, rend, &tag, &val, &vlen) != 0) return 0;
    if (tag == 0xA0 && der_next(&r, rend, &tag, &val, &vlen) != 0) return 0;
    if (tag != 0x02) return 0;
    if (der_next(&r, rend, &tag, &val, &vlen) != 0 || tag != 0x30) return 0;
    const unsigned char *issuer, *validity, *subject;
    size_t issuer_len, validity_len, subject_len;
    if (der_next(&r, rend, &tag, &issuer, &issuer_len) != 0 || tag != 0x30) return 0;
    if (der_next(&r, rend, &tag, &validity, &validity_len) != 0 || tag != 0x30) return 0;
    if (der_next(&r, rend, &tag, &subject, &subject_len) != 0 || tag != 0x30) return 0;
    const unsigned char *s = validity, *send = validity + validity_len;
    int t1, t2;
    const unsigned char *nb, *na;
    size_t nbl, nal;
    if (der_next(&s, send, &t1, &nb, &nbl) != 0) return 0;
    if (der_next(&s, send, &t2, &na, &nal) != 0) return 0;
    if (x509_parse_time(nb, nbl, t1, g_x509.not_before, sizeof(g_x509.not_before),
                        &g_x509.not_before_unix) != 0) return 0;
    if (x509_parse_time(na, nal, t2, g_x509.not_after, sizeof(g_x509.not_after),
                        &g_x509.not_after_unix) != 0) return 0;
    x509_find_cn(subject, subject_len, g_x509.subject_cn, sizeof(g_x509.subject_cn));
    x509_find_cn(issuer, issuer_len, g_x509.issuer_cn, sizeof(g_x509.issuer_cn));
    return 1;
}

const char *aegis_x509_subject_cn(void) { return g_x509.subject_cn; }
const char *aegis_x509_issuer_cn(void) { return g_x509.issuer_cn; }
const char *aegis_x509_not_before(void) { return g_x509.not_before; }
const char *aegis_x509_not_after(void) { return g_x509.not_after; }
int64_t aegis_x509_not_before_unix(void) { return g_x509.not_before_unix; }
int64_t aegis_x509_not_after_unix(void) { return g_x509.not_after_unix; }

static const char *aegis_b64enc(const unsigned char *in, size_t len) {
    static const char t[]="ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t outlen = ((len+2)/3)*4;
    char *out = (char *)malloc(outlen + 1);
    if (!out) {
        char *e = (char *)malloc(1);
        if (e) e[0] = '\0';
        return e;
    }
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

/* Helper: send `len` bytes of `buf` on `k`, routing through TLS when active. */
static int64_t ws_send_raw(aegis_sock *k, const unsigned char *buf, size_t len) {
    if (k == NULL) return -1;
    if (k->tls != NULL) {
        return (int64_t)tls_session_write(k, (const char *)buf, len);
    }
    int64_t sent = 0;
    while (sent < (int64_t)len) {
#ifdef _WIN32
        int n = send(k->s, (const char *)buf + sent, (int)(len - sent), 0);
        if (n == SOCKET_ERROR || n == 0) return sent > 0 ? sent : -1;
#else
#ifdef MSG_NOSIGNAL
        ssize_t n = send(k->fd, buf + sent, len - sent, MSG_NOSIGNAL);
#else
        ssize_t n = send(k->fd, buf + sent, len - sent, 0);
#endif
        if (n <= 0) return sent > 0 ? sent : -1;
#endif
        sent += n;
    }
    return sent;
}

/* Frame header for `len` payload bytes; returns its size. */
static size_t ws_header(unsigned char *out, unsigned char opcode, size_t len,
                        int masked, const unsigned char mask[4]) {
    size_t pos = 0;
    out[pos++] = (unsigned char)(0x80 | opcode);
    unsigned char mb = masked ? 0x80 : 0;
    if (len < 126) {
        out[pos++] = (unsigned char)(mb | len);
    } else if (len < 65536) {
        out[pos++] = (unsigned char)(mb | 126);
        out[pos++] = (unsigned char)((len >> 8) & 0xFF);
        out[pos++] = (unsigned char)(len & 0xFF);
    } else {
        out[pos++] = (unsigned char)(mb | 127);
        for (int i = 7; i >= 0; i--) out[pos++] = (unsigned char)((len >> (i * 8)) & 0xFF);
    }
    if (masked) {
        memcpy(out + pos, mask, 4);
        pos += 4;
    }
    return pos;
}

/* One complete frame: opcode, payload, FIN set, masked when this end is
   the WebSocket client. */
static int64_t ws_send_message(aegis_sock *k, unsigned char opcode,
                               const char *data, size_t len) {
    if (k == NULL) return -1;
    int masked = k->ws_client;
    unsigned char mask[4];
    if (masked) {
        uint64_t r = (uint64_t)aegis_secure_rand();
        for (int i = 0; i < 4; i++) mask[i] = (unsigned char)((r >> (i * 8)) & 0xFF);
    }
    unsigned char *buf = (unsigned char *)malloc(len + 32);
    if (!buf) return -1;
    size_t pos = ws_header(buf, opcode, len, masked, mask);
    for (size_t i = 0; i < len; i++) {
        buf[pos + i] = masked ? (unsigned char)(data[i] ^ mask[i % 4]) : (unsigned char)data[i];
    }
    pos += len;
    int64_t sent = ws_send_raw(k, buf, pos);
    free(buf);
    return sent;
}

int64_t aegis_ws_send_text(void *conn, const char *text) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || text == NULL) return -1;
    return ws_send_message(k, 0x01, text, strlen(text));
}

int64_t aegis_ws_send_binary(void *conn, const char *data, int64_t len) {
    aegis_sock *k = (aegis_sock *)conn;
    if (k == NULL || data == NULL || len < 0) return -1;
    return ws_send_message(k, 0x02, data, (size_t)len);
}

static int64_t ws_send_frame(void *conn, unsigned char opcode, const char *data, size_t len) {
    return ws_send_message((aegis_sock *)conn, opcode, data, len);
}

int64_t aegis_ws_send_ping(void *conn, const char *text) {
    return ws_send_frame(conn, 0x09, text ? text : "", text ? strlen(text) : 0);
}

int64_t aegis_ws_send_pong(void *conn, const char *text) {
    return ws_send_frame(conn, 0x0A, text ? text : "", text ? strlen(text) : 0);
}

int64_t aegis_ws_send_close(void *conn, int64_t code) {
    char buf[2];
    if (code <= 0) code = 1000;
    buf[0] = (char)((code >> 8) & 0xFF);
    buf[1] = (char)(code & 0xFF);
    return ws_send_frame(conn, 0x08, buf, 2);
}

/* Read one (possibly fragmented? no) text frame and return its payload. */
static int ws_recv_raw(aegis_sock *k, void *buf, int len) {
    if (k == NULL || len <= 0) return -1;
    if (k->tls != NULL) return tls_session_read(k, (char *)buf, (size_t)len);
#ifdef _WIN32
    return recv(k->s, (char *)buf, len, 0);
#else
    ssize_t n = recv(k->fd, buf, (size_t)len, 0);
    return (int)n;
#endif
}

/* Read exactly n bytes from the connection. */
static int ws_read_exact(aegis_sock *k, void *buf, size_t n) {
    unsigned char *p = (unsigned char *)buf;
    size_t got = 0;
    while (got < n) {
        size_t want = n - got;
        if (want > (size_t)INT_MAX) want = (size_t)INT_MAX;
        int r = ws_recv_raw(k, p + got, (int)want);
        if (r <= 0) return -1;
        got += (size_t)r;
    }
    return 0;
}

/* One frame header, including extended length and mask key. */
static int ws_read_header(aegis_sock *k, int *fin, int *opcode, int *masked,
                          uint64_t *plen, unsigned char mask[4]) {
    unsigned char hdr[2];
    if (ws_read_exact(k, hdr, 2) != 0) return -1;
    *fin = (hdr[0] & 0x80) != 0;
    *opcode = hdr[0] & 0x0F;
    *masked = (hdr[1] & 0x80) != 0;
    *plen = hdr[1] & 0x7F;
    if (*plen == 126) {
        unsigned char ext[2];
        if (ws_read_exact(k, ext, 2) != 0) return -1;
        *plen = ((uint64_t)ext[0] << 8) | ext[1];
    } else if (*plen == 127) {
        unsigned char ext[8];
        if (ws_read_exact(k, ext, 8) != 0) return -1;
        uint64_t v = 0;
        for (int i = 0; i < 8; i++) v = (v << 8) | ext[i];
        *plen = v;
    }
    if (*masked && ws_read_exact(k, mask, 4) != 0) return -1;
    return 0;
}

/* Read `plen` payload bytes, unmask, and append at most `store_cap` total
   bytes to *acc (the rest is consumed for framing but dropped). */
static int ws_append_payload(aegis_sock *k, uint64_t plen, int masked,
                             const unsigned char mask[4], char **acc,
                             size_t *acc_len, size_t *acc_cap, size_t store_cap) {
    unsigned char chunk[8192];
    uint64_t left = plen, off = 0;
    while (left > 0) {
        size_t want = left < sizeof(chunk) ? (size_t)left : sizeof(chunk);
        if (ws_read_exact(k, chunk, want) != 0) return -1;
        if (masked) {
            for (size_t i = 0; i < want; i++) chunk[i] ^= mask[(off + i) % 4];
        }
        size_t keep = 0;
        if (*acc_len < store_cap) {
            keep = want;
            if (*acc_len + keep > store_cap) keep = store_cap - *acc_len;
        }
        if (keep > 0) {
            if (*acc_len + keep + 1 > *acc_cap) {
                size_t ncap = *acc_cap ? *acc_cap : 256;
                while (ncap < *acc_len + keep + 1) ncap *= 2;
                char *grown = (char *)realloc(*acc, ncap);
                if (grown == NULL) return -1;
                *acc = grown;
                *acc_cap = ncap;
            }
            memcpy(*acc + *acc_len, chunk, keep);
            *acc_len += keep;
            (*acc)[*acc_len] = '\0';
        }
        off += want;
        left -= want;
    }
    return 0;
}

/* One complete message, reassembling continuation frames and answering
   interleaved pings. Returns up to `max` payload bytes; the opcode is
   mapped 0 text, 1 binary, 2 close, 3 ping, 4 pong, 5 other. */
static char *ws_recv_message(aegis_sock *k, int64_t max, int64_t *out_opcode,
                             int64_t *out_close_code) {
    if (out_opcode) *out_opcode = 0;
    if (out_close_code) *out_close_code = -1;
    if (k == NULL || max <= 0) return str_copy_n("", 0);
    size_t store_cap = (size_t)max;
    char *acc = NULL;
    size_t acc_len = 0, acc_cap = 0;
    int msg_opcode = -1;
    for (;;) {
        int fin = 0, opcode = 0, masked = 0;
        unsigned char mask[4] = {0, 0, 0, 0};
        uint64_t plen = 0;
        if (ws_read_header(k, &fin, &opcode, &masked, &plen, mask) != 0) goto fail;
        /* RFC 6455: clients mask, servers do not. */
        if (masked != (k->ws_client ? 0 : 1)) goto fail;
        if (opcode >= 8) {
            char *ctrl = NULL;
            size_t ctrl_len = 0, ctrl_cap = 0;
            if (!fin || plen > 125) goto fail;
            if (ws_append_payload(k, plen, masked, mask, &ctrl, &ctrl_len, &ctrl_cap, 125) != 0) {
                free(ctrl);
                goto fail;
            }
            if (ctrl == NULL) {
                ctrl = (char *)malloc(1);
                if (ctrl == NULL) goto fail;
                ctrl[0] = '\0';
            }
            if (opcode == 9) {
                ws_send_message(k, 0x0A, ctrl, ctrl_len);
                if (out_opcode) *out_opcode = 3;
                free(acc);
                return ctrl;
            }
            if (opcode == 10) {
                if (out_opcode) *out_opcode = 4;
                free(acc);
                return ctrl;
            }
            if (opcode == 8) {
                int64_t code = -1;
                if (ctrl_len >= 2) code = ((unsigned char)ctrl[0] << 8) | (unsigned char)ctrl[1];
                if (code >= 0) ws_last_close_code = (int)code;
                if (out_close_code) *out_close_code = code;
                if (out_opcode) *out_opcode = 2;
                free(ctrl);
                free(acc);
                return str_copy_n("", 0);
            }
            free(ctrl);
            continue;
        }
        if (opcode == 0) {
            if (msg_opcode < 0) goto fail;
        } else if (opcode == 1 || opcode == 2) {
            if (msg_opcode >= 0) goto fail;
            msg_opcode = opcode;
        } else {
            goto fail;
        }
        if (ws_append_payload(k, plen, masked, mask, &acc, &acc_len, &acc_cap, store_cap) != 0) goto fail;
        if (fin) break;
    }
    if (out_opcode) *out_opcode = (msg_opcode == 2) ? 1 : 0;
    if (acc == NULL) return str_copy_n("", 0);
    return acc;

fail:
    free(acc);
    return str_copy_n("", 0);
}

char *aegis_ws_recv_text(void *conn, int64_t max) {
    return ws_recv_message((aegis_sock *)conn, max, NULL, NULL);
}

#include <ctype.h>

static char *ws_strcasestr(const char *hay, const char *needle) {
    if (!hay || !needle) return NULL;
    size_t nlen = strlen(needle);
    if (nlen == 0) return (char *)hay;
    for (const char *p = hay; *p; p++) {
        size_t i = 0;
        while (i < nlen && p[i] && tolower((unsigned char)p[i]) == tolower((unsigned char)needle[i])) i++;
        if (i == nlen) return (char *)p;
    }
    return NULL;
}

/* ------------------------------------------------------------------ */
/* WebSocket client handshake + rich receive (W4.4)                    */
/* ------------------------------------------------------------------ */

static char *ws_base64_encode(const unsigned char *in, size_t n) {
    static const char T[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    size_t outlen = ((n + 2) / 3) * 4;
    char *out = (char *)malloc(outlen + 1);
    if (!out) return NULL;
    size_t i = 0, j = 0;
    while (i + 2 < n) {
        uint32_t v = (in[i] << 16) | (in[i+1] << 8) | in[i+2];
        out[j++] = T[(v >> 18) & 63];
        out[j++] = T[(v >> 12) & 63];
        out[j++] = T[(v >> 6) & 63];
        out[j++] = T[v & 63];
        i += 3;
    }
    if (i < n) {
        uint32_t v = in[i] << 16;
        if (i + 1 < n) v |= in[i+1] << 8;
        out[j++] = T[(v >> 18) & 63];
        out[j++] = T[(v >> 12) & 63];
        if (i + 1 < n) out[j++] = T[(v >> 6) & 63]; else out[j++] = '=';
        out[j++] = '=';
    }
    out[j] = '\0';
    return out;
}

void *aegis_ws_connect(const char *host, int64_t port, const char *path) {
    if (host == NULL || host[0] == '\0') host = "127.0.0.1";
    if (path == NULL || path[0] == '\0') path = "/";
    void *conn = aegis_tcp_connect(host, port);
    if (conn == NULL) return NULL;
    aegis_sock *k = (aegis_sock *)conn;

    unsigned char rbytes[16];
    for (int i = 0; i < 2; i++) {
        int64_t rv = aegis_secure_rand();
        for (int b = 0; b < 8; b++) rbytes[i*8 + b] = (unsigned char)((rv >> (b*8)) & 0xFF);
    }
    char *key = ws_base64_encode(rbytes, 16);
    if (key == NULL) { aegis_tcp_close_conn(conn); return NULL; }

    char req[1024];
    snprintf(req, sizeof(req),
        "GET %s HTTP/1.1\r\n"
        "Host: %s:%lld\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        "Sec-WebSocket-Key: %s\r\n"
        "Sec-WebSocket-Version: 13\r\n"
        "\r\n",
        path, host, (long long)port, key);

    int64_t sent = aegis_tcp_send(conn, req);
    if (sent <= 0) { free(key); aegis_tcp_close_conn(conn); return NULL; }

    char buf[4096];
    size_t total = 0;
    int found = 0;
    while (total < sizeof(buf) - 1) {
        int n = ws_recv_raw(k, buf + total, (int)(sizeof(buf) - 1 - total));
        if (n <= 0) break;
        total += (size_t)n;
        buf[total] = '\0';
        if (strstr(buf, "\r\n\r\n") != NULL) { found = 1; break; }
    }
    if (!found) { free(key); aegis_tcp_close_conn(conn); return NULL; }

    if (strstr(buf, "101") == NULL) { free(key); aegis_tcp_close_conn(conn); return NULL; }

    char *acc = NULL;
    char *p = ws_strcasestr(buf, "Sec-WebSocket-Accept:");
    if (p) {
        p += strlen("Sec-WebSocket-Accept:");
        while (*p == ' ') p++;
        char *end = strstr(p, "\r\n");
        if (end) {
            size_t alen = (size_t)(end - p);
            acc = (char *)malloc(alen + 1);
            memcpy(acc, p, alen);
            acc[alen] = '\0';
        }
    }
    char *expected = aegis_ws_accept_key(key);
    free(key);
    if (acc == NULL || expected == NULL || strcmp(acc, expected) != 0) {
        free(acc); free(expected); aegis_tcp_close_conn(conn); return NULL;
    }
    free(acc); free(expected);

    k->ws_client = 1;
    return conn;
}

void *aegis_ws_connect_tls(const char *host, int64_t port, const char *path,
                           const char *server_name, const char *ca_path) {
    if (host == NULL || host[0] == '\0') host = "127.0.0.1";
    if (path == NULL || path[0] == '\0') path = "/";
    if (server_name == NULL || server_name[0] == '\0') server_name = host;
    void *conn = aegis_tcp_connect_tls(host, port, server_name, ca_path ? ca_path : "", 0);
    if (conn == NULL) return NULL;
    aegis_sock *k = (aegis_sock *)conn;

    unsigned char rbytes[16];
    for (int i = 0; i < 2; i++) {
        int64_t rv = aegis_secure_rand();
        for (int b = 0; b < 8; b++) rbytes[i*8 + b] = (unsigned char)((rv >> (b*8)) & 0xFF);
    }
    char *key = ws_base64_encode(rbytes, 16);
    if (key == NULL) { aegis_tcp_close_conn(conn); return NULL; }

    char req[1024];
    snprintf(req, sizeof(req),
        "GET %s HTTP/1.1\r\n"
        "Host: %s:%lld\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        "Sec-WebSocket-Key: %s\r\n"
        "Sec-WebSocket-Version: 13\r\n"
        "\r\n",
        path, host, (long long)port, key);

    int64_t sent = aegis_tcp_send(conn, req);
    if (sent <= 0) { free(key); aegis_tcp_close_conn(conn); return NULL; }

    char buf[4096];
    size_t total = 0;
    int found = 0;
    while (total < sizeof(buf) - 1) {
        int n = ws_recv_raw(k, buf + total, (int)(sizeof(buf) - 1 - total));
        if (n <= 0) break;
        total += (size_t)n;
        buf[total] = '\0';
        if (strstr(buf, "\r\n\r\n") != NULL) { found = 1; break; }
    }
    if (!found) { free(key); aegis_tcp_close_conn(conn); return NULL; }
    if (strstr(buf, "101") == NULL) { free(key); aegis_tcp_close_conn(conn); return NULL; }

    char *acc = NULL;
    char *p = ws_strcasestr(buf, "Sec-WebSocket-Accept:");
    if (p) {
        p += strlen("Sec-WebSocket-Accept:");
        while (*p == ' ') p++;
        char *end = strstr(p, "\r\n");
        if (end) {
            size_t alen = (size_t)(end - p);
            acc = (char *)malloc(alen + 1);
            memcpy(acc, p, alen);
            acc[alen] = '\0';
        }
    }
    char *expected = aegis_ws_accept_key(key);
    free(key);
    if (acc == NULL || expected == NULL || strcmp(acc, expected) != 0) {
        free(acc); free(expected); aegis_tcp_close_conn(conn); return NULL;
    }
    free(acc); free(expected);

    k->ws_client = 1;
    return conn;
}

char *aegis_ws_recv_frame(void *conn, int64_t max, int64_t *out_opcode, int64_t *out_close_code) {
    return ws_recv_message((aegis_sock *)conn, max, out_opcode, out_close_code);
}

char *aegis_ws_recv_binary(void *conn, int64_t max) {
    int64_t opcode = 0, cc = -1;
    while (1) {
        char *p = aegis_ws_recv_frame(conn, max, &opcode, &cc);
        if (opcode == 1) return p;
        free(p);
        if (opcode == 2) return str_copy_n("", 0);
    }
}

int64_t aegis_ws_close_code(void *conn) {
    (void)conn;
    return ws_last_close_code;
}


/* ------------------------------------------------------------------ */
/* Connection pool (W4.3)                                             */
/* ------------------------------------------------------------------ */

typedef struct { void *conn; char *host; int64_t port; int64_t idle_since; } aegis_pool_entry;

typedef struct {
    aegis_pool_entry *entries;
    size_t count;
    size_t cap;
    int max_idle;
    int64_t idle_timeout_ms;
#ifdef _WIN32
    SRWLOCK lock;
#else
    pthread_mutex_t lock;
#endif
} aegis_pool;

#ifdef _WIN32
static void pool_lock(aegis_pool *p) { AcquireSRWLockExclusive(&p->lock); }
static void pool_unlock(aegis_pool *p) { ReleaseSRWLockExclusive(&p->lock); }
#else
static void pool_lock(aegis_pool *p) { pthread_mutex_lock(&p->lock); }
static void pool_unlock(aegis_pool *p) { pthread_mutex_unlock(&p->lock); }
#endif

void *aegis_pool_new(int64_t max_idle, int64_t idle_timeout_ms) {
    if (max_idle < 1) max_idle = 1;
    if (idle_timeout_ms < 0) idle_timeout_ms = 0;
    aegis_pool *p = (aegis_pool *)calloc(1, sizeof(*p));
    if (!p) return NULL;
    p->max_idle = (int)max_idle;
    p->idle_timeout_ms = idle_timeout_ms;
#ifdef _WIN32
    /* calloc zero-initializes to SRWLOCK_INIT */
#else
    pthread_mutex_init(&p->lock, NULL);
#endif
    return p;
}

void *aegis_pool_acquire(void *pool, const char *host, int64_t port) {
    aegis_pool *p = (aegis_pool *)pool;
    if (!p || !host) return aegis_tcp_connect(host, port);
    pool_lock(p);
    int64_t now = aegis_time_ms();
    for (size_t i = 0; i < p->count; i++) {
        aegis_pool_entry *e = &p->entries[i];
        if (e->conn && e->host && strcmp(e->host, host) == 0 && e->port == port) {
            if (p->idle_timeout_ms > 0 && (now - e->idle_since) > p->idle_timeout_ms) {
                aegis_sock_close((aegis_sock *)e->conn);
                free(e->host);
                p->entries[i] = p->entries[p->count - 1];
                p->count--;
                i--;
                continue;
            }
            aegis_sock *c = (aegis_sock *)e->conn;
            free(e->host);
            p->entries[i] = p->entries[p->count - 1];
            p->count--;
            pool_unlock(p);
            return c;
        }
    }
    pool_unlock(p);
    return aegis_tcp_connect(host, port);
}

int64_t aegis_pool_release(void *pool, void *conn) {
    aegis_pool *p = (aegis_pool *)pool;
    aegis_sock *k = (aegis_sock *)conn;
    if (!p || !k) { if (k) aegis_sock_close(k); return -1; }
    pool_lock(p);
    if ((int)p->count >= p->max_idle) {
        pool_unlock(p);
        aegis_sock_close(k);
        return 0;
    }
    if (p->count == p->cap) {
        size_t ncap = p->cap ? p->cap * 2 : 8;
        aegis_pool_entry *grown = (aegis_pool_entry *)realloc(p->entries, ncap * sizeof(*grown));
        if (!grown) { pool_unlock(p); aegis_sock_close(k); return -1; }
        p->entries = grown;
        p->cap = ncap;
    }
    p->entries[p->count].conn = k;
    p->entries[p->count].host = NULL;
    p->entries[p->count].port = 0;
    p->entries[p->count].idle_since = aegis_time_ms();
    p->count++;
    pool_unlock(p);
    return 0;
}

int64_t aegis_pool_release_host(void *pool, void *conn, const char *host, int64_t port) {
    aegis_pool *p = (aegis_pool *)pool;
    aegis_sock *k = (aegis_sock *)conn;
    if (!p || !k || !host) { if (k) aegis_sock_close(k); return -1; }
    pool_lock(p);
    if ((int)p->count >= p->max_idle) {
        pool_unlock(p);
        aegis_sock_close(k);
        return 0;
    }
    if (p->count == p->cap) {
        size_t ncap = p->cap ? p->cap * 2 : 8;
        aegis_pool_entry *grown = (aegis_pool_entry *)realloc(p->entries, ncap * sizeof(*grown));
        if (!grown) { pool_unlock(p); aegis_sock_close(k); return -1; }
        p->entries = grown;
        p->cap = ncap;
    }
    p->entries[p->count].conn = k;
    p->entries[p->count].host = (char *)malloc(strlen(host) + 1);
    if (p->entries[p->count].host) strcpy(p->entries[p->count].host, host);
    p->entries[p->count].port = port;
    p->entries[p->count].idle_since = aegis_time_ms();
    p->count++;
    pool_unlock(p);
    return 0;
}

int64_t aegis_pool_close(void *pool) {
    aegis_pool *p = (aegis_pool *)pool;
    if (!p) return -1;
    pool_lock(p);
    for (size_t i = 0; i < p->count; i++) {
        if (p->entries[i].conn) aegis_sock_close((aegis_sock *)p->entries[i].conn);
        free(p->entries[i].host);
    }
    free(p->entries);
    p->entries = NULL;
    p->count = 0;
    p->cap = 0;
    pool_unlock(p);
#ifndef _WIN32
    pthread_mutex_destroy(&p->lock);
#endif
    free(p);
    return 0;
}

int64_t aegis_pool_size(void *pool) {
    aegis_pool *p = (aegis_pool *)pool;
    if (!p) return 0;
    pool_lock(p);
    size_t n = p->count;
    pool_unlock(p);
    return (int64_t)n;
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
    return SetEnvironmentVariableA(name, NULL) ? 0 : -1;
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
#ifdef _WIN32
    /* C rename fails when the destination exists on Windows; atomic updates
       rename over the target. */
    if (MoveFileExA(oldp, newp, MOVEFILE_REPLACE_EXISTING) != 0) return 0;
    return -1;
#else
    if (rename(oldp, newp) == 0) return 0;
    return -1;
#endif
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
    if (fflush(out) != 0) ok = 0;
    if (fclose(out) != 0) ok = 0;
    out = NULL;
    fclose(in);
    if (!ok) {
#ifdef _WIN32
        _unlink(dst);
#else
        unlink(dst);
#endif
    }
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

/* Whether stdout is an interactive terminal (for colored output). */
int64_t aegis_os_is_tty(void) {
#ifdef _WIN32
    DWORD mode = 0;
    return GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mode) ? 1 : 0;
#else
    return isatty(1) ? 1 : 0;
#endif
}

/* Full path of the running executable ("" when unknown). */
const char *aegis_os_exe_path(void) {
    static _Thread_local char buf[4096];
#ifdef _WIN32
    DWORD n = GetModuleFileNameA(NULL, buf, (DWORD)sizeof(buf));
    if (n == 0 || n >= (DWORD)sizeof(buf)) return "";
    buf[n] = '\0';
    for (DWORD i = 0; i < n; i++) if (buf[i] == '\\') buf[i] = '/';
#else
    ssize_t n = readlink("/proc/self/exe", buf, sizeof(buf) - 1);
    if (n <= 0) return "";
    buf[n] = '\0';
#endif
    return buf;
}

/* CPU architecture name of the build target. */
const char *aegis_os_arch(void) {
#if defined(__x86_64__) || defined(_M_X64)
    return "x86_64";
#elif defined(__aarch64__) || defined(_M_ARM64)
    return "aarch64";
#elif defined(__i386__) || defined(_M_IX86)
    return "x86";
#elif defined(__arm__) || defined(_M_ARM)
    return "arm";
#else
    return "unknown";
#endif
}

/* Write a string to stderr (diagnostics that must not pollute stdout). */
void aegis_eprint(const char *s) {
    if (s != NULL) fputs(s, stderr);
    fflush(stderr);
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

_Thread_local static char *g_exec_stdout = NULL;
_Thread_local static char *g_exec_stderr = NULL;
_Thread_local static char *g_exec_error = NULL;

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
    size_t plen = strlen(program);
    if (plen > 4090) return NULL;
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
        /* read ends must not be inherited by the child */
        SetHandleInformation(rOut, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(rErr, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(rOut, HANDLE_FLAG_INHERIT, 0);
        SetHandleInformation(rErr, HANDLE_FLAG_INHERIT, 0);
    }

    STARTUPINFOA si;
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));

    /* W1.2: bInheritHandles=TRUE would leak every inheritable handle in
       this process into the child. A HANDLE_LIST attribute restricts
       inheritance to exactly the capture pipe write ends and stdin. */
    STARTUPINFOEXA siex;
    memset(&siex, 0, sizeof(siex));
    PPROC_THREAD_ATTRIBUTE_LIST attr_list = NULL;
    HANDLE inherit[3];
    DWORD inherit_n = 0;

    if (capture) {
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdOutput = wOut;
        si.hStdError = wErr;
        si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
        inherit[inherit_n++] = wOut;
        inherit[inherit_n++] = wErr;
        if (si.hStdInput != NULL && si.hStdInput != INVALID_HANDLE_VALUE) {
            inherit[inherit_n++] = si.hStdInput;
        }
        SIZE_T attr_size = 0;
        InitializeProcThreadAttributeList(NULL, 1, 0, &attr_size);
        attr_list = (PPROC_THREAD_ATTRIBUTE_LIST)malloc(attr_size);
        if (attr_list == NULL
            || !InitializeProcThreadAttributeList(attr_list, 1, 0, &attr_size)
            || !UpdateProcThreadAttribute(attr_list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                          inherit, inherit_n * sizeof(HANDLE), NULL, NULL)) {
            if (attr_list != NULL) {
                DeleteProcThreadAttributeList(attr_list);
                free(attr_list);
            }
            CloseHandle(rOut); CloseHandle(wOut);
            CloseHandle(rErr); CloseHandle(wErr);
            free(cmdline);
            os_exec_set_error("could not restrict handle inheritance for the child process");
            return -1;
        }
        siex.StartupInfo = si;
        siex.lpAttributeList = attr_list;
    }

    char *resolved = os_win_find_program(argv[0]);
    DWORD flags = capture ? (CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT) : CREATE_NO_WINDOW;
    BOOL ok = CreateProcessA(resolved, cmdline, NULL, NULL, capture ? TRUE : FALSE,
                             flags, NULL, NULL,
                             capture ? &siex.StartupInfo : &si, &pi);
    free(cmdline);
    if (resolved != NULL) free(resolved);
    if (attr_list != NULL) {
        DeleteProcThreadAttributeList(attr_list);
        free(attr_list);
    }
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
    // end disappear atomically on a successful exec. W1.2: the pipe exists in
    // both capture and non-capture mode so spawn errors are reported uniformly.
    int errpipe[2] = {-1, -1};
    if (capture) {
        if (pipe(outp) != 0 || pipe(errp) != 0) {
            os_exec_set_error("could not create a pipe for the child process");
            if (outp[0] >= 0) { close(outp[0]); close(outp[1]); }
            if (errp[0] >= 0) { close(errp[0]); close(errp[1]); }
            return -1;
        }
        /* close-on-exec so the pipes do not leak to the spawned program */
        fcntl(outp[0], F_SETFD, FD_CLOEXEC);
        fcntl(outp[1], F_SETFD, FD_CLOEXEC);
        fcntl(errp[0], F_SETFD, FD_CLOEXEC);
        fcntl(errp[1], F_SETFD, FD_CLOEXEC);
    }
    if (pipe(errpipe) != 0) {
        os_exec_set_error("could not create a pipe for the child process");
        if (capture) {
            close(outp[0]); close(outp[1]);
            close(errp[0]); close(errp[1]);
        }
        return -1;
    }
    fcntl(errpipe[0], F_SETFD, FD_CLOEXEC);
    fcntl(errpipe[1], F_SETFD, FD_CLOEXEC);

    pid_t pid = fork();
    if (pid < 0) {
        os_exec_set_error("could not fork a child process");
        if (capture) {
            close(outp[0]); close(outp[1]); close(errp[0]); close(errp[1]);
        }
        close(errpipe[0]); close(errpipe[1]);
        return -1;
    }
    if (pid == 0) {
        close(errpipe[0]);
        if (capture) {
            dup2(outp[1], 1);
            dup2(errp[1], 2);
            close(outp[0]); close(outp[1]);
            close(errp[0]); close(errp[1]);
        }
        execvp(argv[0], argv);
        int e = errno;
        (void)!write(errpipe[1], &e, sizeof(e));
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
        /* non-capture: still harvest an exec-failure report (W1.2) */
        for (;;) {
            int e = 0;
            ssize_t got = read(errpipe[0], &e, sizeof(e));
            if (got == (ssize_t)sizeof(e)) { spawn_errno = e; break; }
            if (got < 0 && errno == EINTR) continue;
            break;
        }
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

/* ------------------------------------------------------------------ */
/* Streaming child processes (Process API).                            */
/* ------------------------------------------------------------------ */

typedef struct {
    int64_t pid;
#ifdef _WIN32
    HANDLE proc;
    HANDLE out_r;
    HANDLE err_r;
    HANDLE in_w;
#else
    int out_fd;
    int err_fd;
    int in_fd;
#endif
    int64_t status;
    int reaped;
    int in_closed;
    char *out_text;
    char *err_text;
} aegis_proc;

static aegis_proc *as_proc(void *h) { return (aegis_proc *)h; }

const char *aegis_proc_error(void) {
    return g_exec_error != NULL ? g_exec_error : "";
}

/* Spawn a child with piped stdout/stderr (and stdin when want_stdin).
 * Returns an opaque process handle, or NULL with aegis_proc_error() set.
 * `args_blob` is the newline-separated argument convention of Os.exec. */
void *aegis_proc_spawn(const char *program, const char *args_blob, const char *cwd, int64_t want_stdin) {
    os_exec_reset();
    char **argv = os_split_args(program, args_blob, NULL);
    if (argv == NULL) { os_exec_set_error("out of memory"); return NULL; }
    aegis_proc *p = (aegis_proc *)calloc(1, sizeof(aegis_proc));
    if (p == NULL) { os_free_argv(argv); os_exec_set_error("out of memory"); return NULL; }
    p->status = -1;
    const char *dir = (cwd != NULL && cwd[0] != '\0') ? cwd : NULL;

#ifdef _WIN32
    char *cmdline = os_win_build_cmdline(argv);
    if (cmdline == NULL) {
        free(p); os_free_argv(argv); os_exec_set_error("out of memory"); return NULL;
    }
    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;
    HANDLE rOut = NULL, wOut = NULL, rErr = NULL, wErr = NULL, rIn = NULL, wIn = NULL;
    if (!CreatePipe(&rOut, &wOut, &sa, 0) || !CreatePipe(&rErr, &wErr, &sa, 0)
        || (want_stdin && !CreatePipe(&rIn, &wIn, &sa, 0))) {
        if (rOut) CloseHandle(rOut);
        if (wOut) CloseHandle(wOut);
        if (rErr) CloseHandle(rErr);
        if (wErr) CloseHandle(wErr);
        free(cmdline); free(p); os_free_argv(argv);
        os_exec_set_error("could not create a pipe for the child process");
        return NULL;
    }
    SetHandleInformation(rOut, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(rErr, HANDLE_FLAG_INHERIT, 0);
    if (wIn) SetHandleInformation(wIn, HANDLE_FLAG_INHERIT, 0);

    STARTUPINFOEXA siex;
    memset(&siex, 0, sizeof(siex));
    siex.StartupInfo.cb = sizeof(siex);
    siex.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    siex.StartupInfo.hStdOutput = wOut;
    siex.StartupInfo.hStdError = wErr;
    siex.StartupInfo.hStdInput = want_stdin ? rIn : GetStdHandle(STD_INPUT_HANDLE);

    HANDLE inherit[3];
    DWORD inherit_n = 0;
    inherit[inherit_n++] = wOut;
    inherit[inherit_n++] = wErr;
    if (want_stdin) {
        inherit[inherit_n++] = rIn;
    } else if (siex.StartupInfo.hStdInput != NULL
               && siex.StartupInfo.hStdInput != INVALID_HANDLE_VALUE) {
        inherit[inherit_n++] = siex.StartupInfo.hStdInput;
    }
    SIZE_T attr_size = 0;
    InitializeProcThreadAttributeList(NULL, 1, 0, &attr_size);
    PPROC_THREAD_ATTRIBUTE_LIST attrs = (PPROC_THREAD_ATTRIBUTE_LIST)malloc(attr_size);
    if (attrs == NULL
        || !InitializeProcThreadAttributeList(attrs, 1, 0, &attr_size)
        || !UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                      inherit, inherit_n * sizeof(HANDLE), NULL, NULL)) {
        if (attrs != NULL) { DeleteProcThreadAttributeList(attrs); free(attrs); }
        CloseHandle(rOut); CloseHandle(wOut);
        CloseHandle(rErr); CloseHandle(wErr);
        if (rIn) CloseHandle(rIn);
        if (wIn) CloseHandle(wIn);
        free(cmdline); free(p); os_free_argv(argv);
        os_exec_set_error("could not restrict handle inheritance for the child process");
        return NULL;
    }
    siex.lpAttributeList = attrs;
    char *resolved = os_win_find_program(argv[0]);
    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));
    BOOL ok = CreateProcessA(resolved, cmdline, NULL, NULL, TRUE,
                             CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                             NULL, dir, &siex.StartupInfo, &pi);
    free(cmdline);
    if (resolved != NULL) free(resolved);
    DeleteProcThreadAttributeList(attrs);
    free(attrs);
    CloseHandle(wOut);
    CloseHandle(wErr);
    if (rIn) CloseHandle(rIn);
    if (!ok) {
        CloseHandle(rOut);
        CloseHandle(rErr);
        if (wIn) CloseHandle(wIn);
        free(p); os_free_argv(argv);
        os_exec_set_error("could not start the program");
        return NULL;
    }
    CloseHandle(pi.hThread);
    p->proc = pi.hProcess;
    p->pid = (int64_t)pi.dwProcessId;
    p->out_r = rOut;
    p->err_r = rErr;
    p->in_w = wIn;
#else
    int outp[2] = {-1, -1}, errp[2] = {-1, -1}, inp[2] = {-1, -1}, errpipe[2] = {-1, -1};
    if (pipe(outp) != 0 || pipe(errp) != 0 || (want_stdin && pipe(inp) != 0) || pipe(errpipe) != 0) {
        if (outp[0] >= 0) { close(outp[0]); close(outp[1]); }
        if (errp[0] >= 0) { close(errp[0]); close(errp[1]); }
        if (inp[0] >= 0) { close(inp[0]); close(inp[1]); }
        free(p); os_free_argv(argv);
        os_exec_set_error("could not create a pipe for the child process");
        return NULL;
    }
    fcntl(outp[0], F_SETFD, FD_CLOEXEC);
    fcntl(errp[0], F_SETFD, FD_CLOEXEC);
    if (want_stdin) fcntl(inp[1], F_SETFD, FD_CLOEXEC);
    fcntl(errpipe[0], F_SETFD, FD_CLOEXEC);
    fcntl(errpipe[1], F_SETFD, FD_CLOEXEC);
    pid_t pid = fork();
    if (pid < 0) {
        close(outp[0]); close(outp[1]);
        close(errp[0]); close(errp[1]);
        if (want_stdin) { close(inp[0]); close(inp[1]); }
        close(errpipe[0]); close(errpipe[1]);
        free(p); os_free_argv(argv);
        os_exec_set_error("could not fork a child process");
        return NULL;
    }
    if (pid == 0) {
        close(errpipe[0]);
        dup2(outp[1], 1);
        dup2(errp[1], 2);
        if (want_stdin) dup2(inp[0], 0);
        close(outp[0]); close(outp[1]);
        close(errp[0]); close(errp[1]);
        if (want_stdin) { close(inp[0]); close(inp[1]); }
        if (dir != NULL && chdir(dir) != 0) {
            int e = errno;
            (void)!write(errpipe[1], &e, sizeof(e));
            _exit(127);
        }
        execvp(argv[0], argv);
        int e = errno;
        (void)!write(errpipe[1], &e, sizeof(e));
        _exit(127);
    }
    close(outp[1]);
    close(errp[1]);
    if (want_stdin) close(inp[0]);
    close(errpipe[1]);
    int spawn_errno = 0;
    {
        int e = 0;
        ssize_t got = read(errpipe[0], &e, sizeof(e));
        if (got == (ssize_t)sizeof(e)) spawn_errno = e;
    }
    close(errpipe[0]);
    if (spawn_errno != 0) {
        close(outp[0]); close(errp[0]);
        if (want_stdin) close(inp[1]);
        free(p); os_free_argv(argv);
        os_exec_set_error(strerror(spawn_errno));
        return NULL;
    }
    p->pid = (int64_t)pid;
    p->out_fd = outp[0];
    p->err_fd = errp[0];
    p->in_fd = want_stdin ? inp[1] : -1;
#endif
    os_free_argv(argv);
    return p;
}

int64_t aegis_proc_pid(void *h) {
    aegis_proc *p = as_proc(h);
    return p != NULL ? p->pid : -1;
}

static aegis_str *proc_read_str(void *h, int64_t max, int which) {
    aegis_proc *p = as_proc(h);
    if (p == NULL) return aegis_str_from_bytes("", 0);
    if (max <= 0) max = 4096;
    if (max > 65536) max = 65536;
    char *buf = (char *)malloc((size_t)max);
    if (buf == NULL) return aegis_str_from_bytes("", 0);
    int64_t got = 0;
#ifdef _WIN32
    HANDLE src = which == 0 ? p->out_r : p->err_r;
    if (src != NULL) {
        DWORD n = 0;
        if (ReadFile(src, buf, (DWORD)max, &n, NULL)) got = (int64_t)n;
    }
#else
    int fd = which == 0 ? p->out_fd : p->err_fd;
    if (fd >= 0) {
        ssize_t n;
        do { n = read(fd, buf, (size_t)max); } while (n < 0 && errno == EINTR);
        if (n > 0) got = (int64_t)n;
    }
#endif
    aegis_str *s = aegis_str_from_bytes(buf, (size_t)got);
    free(buf);
    return s;
}

aegis_str *aegis_proc_read_out(void *h, int64_t max) { return proc_read_str(h, max, 0); }
aegis_str *aegis_proc_read_err(void *h, int64_t max) { return proc_read_str(h, max, 1); }

int64_t aegis_proc_write_in(void *h, const char *s) {
    aegis_proc *p = as_proc(h);
    if (p == NULL || p->in_closed || s == NULL) return -1;
    size_t n = strlen(s);
#ifdef _WIN32
    if (p->in_w == NULL) return -1;
    DWORD wrote = 0;
    if (!WriteFile(p->in_w, s, (DWORD)n, &wrote, NULL)) return -1;
    return (int64_t)wrote;
#else
    if (p->in_fd < 0) return -1;
    ssize_t w;
    do { w = write(p->in_fd, s, n); } while (w < 0 && errno == EINTR);
    return w < 0 ? -1 : (int64_t)w;
#endif
}

int64_t aegis_proc_close_in(void *h) {
    aegis_proc *p = as_proc(h);
    if (p == NULL || p->in_closed) return 0;
#ifdef _WIN32
    if (p->in_w != NULL) { CloseHandle(p->in_w); p->in_w = NULL; }
#else
    if (p->in_fd >= 0) { close(p->in_fd); p->in_fd = -1; }
#endif
    p->in_closed = 1;
    return 0;
}

int64_t aegis_proc_try_wait(void *h) {
    aegis_proc *p = as_proc(h);
    if (p == NULL) return -1;
    if (p->reaped) return p->status;
#ifdef _WIN32
    if (p->proc == NULL) return -1;
    if (WaitForSingleObject(p->proc, 0) != WAIT_OBJECT_0) return -1;
    DWORD code = 0;
    GetExitCodeProcess(p->proc, &code);
    p->status = (int64_t)code;
#else
    int st = 0;
    pid_t r = waitpid((pid_t)p->pid, &st, WNOHANG);
    if (r <= 0) return -1;
    if (WIFEXITED(st)) p->status = (int64_t)WEXITSTATUS(st);
    else if (WIFSIGNALED(st)) p->status = 128 + (int64_t)WTERMSIG(st);
    else p->status = -1;
#endif
    p->reaped = 1;
    return p->status;
}

int64_t aegis_proc_wait(void *h) {
    aegis_proc *p = as_proc(h);
    if (p == NULL) return -1;
    if (p->reaped) return p->status;
#ifdef _WIN32
    if (p->proc == NULL) return -1;
    WaitForSingleObject(p->proc, INFINITE);
    DWORD code = 0;
    GetExitCodeProcess(p->proc, &code);
    p->status = (int64_t)code;
#else
    int st = 0;
    while (waitpid((pid_t)p->pid, &st, 0) < 0) {
        if (errno != EINTR) return -1;
    }
    if (WIFEXITED(st)) p->status = (int64_t)WEXITSTATUS(st);
    else if (WIFSIGNALED(st)) p->status = 128 + (int64_t)WTERMSIG(st);
    else p->status = -1;
#endif
    p->reaped = 1;
    return p->status;
}

/* Drain stdout+stderr to EOF (the safe way to avoid a full-pipe deadlock),
 * keep the text on the handle, then wait. */
int64_t aegis_proc_wait_output(void *h) {
    aegis_proc *p = as_proc(h);
    if (p == NULL) return -1;
    os_buf out_b, err_b;
    memset(&out_b, 0, sizeof(out_b));
    memset(&err_b, 0, sizeof(err_b));
#ifdef _WIN32
    HANDLE handles[2];
    os_buf *bufs[2];
    handles[0] = p->out_r; handles[1] = p->err_r;
    bufs[0] = &out_b; bufs[1] = &err_b;
    int open_count = (handles[0] != NULL ? 1 : 0) + (handles[1] != NULL ? 1 : 0);
    while (open_count > 0) {
        int progressed = 0;
        for (int i = 0; i < 2; i++) {
            if (handles[i] == NULL) continue;
            DWORD avail = 0;
            if (!PeekNamedPipe(handles[i], NULL, 0, NULL, &avail, NULL)) {
                CloseHandle(handles[i]); handles[i] = NULL; open_count--; continue;
            }
            if (avail > 0) {
                char tmp[4096];
                DWORD to_read = avail < sizeof(tmp) ? avail : (DWORD)sizeof(tmp);
                DWORD got = 0;
                if (ReadFile(handles[i], tmp, to_read, &got, NULL) && got > 0) {
                    os_buf_append(bufs[i], tmp, (size_t)got);
                    progressed = 1;
                }
            }
        }
        if (WaitForSingleObject(p->proc, 0) == WAIT_OBJECT_0 && !progressed) {
            for (int i = 0; i < 2; i++) {
                if (handles[i] == NULL) continue;
                for (;;) {
                    DWORD avail = 0;
                    if (!PeekNamedPipe(handles[i], NULL, 0, NULL, &avail, NULL) || avail == 0) break;
                    char tmp[4096];
                    DWORD to_read = avail < sizeof(tmp) ? avail : (DWORD)sizeof(tmp);
                    DWORD got = 0;
                    if (!ReadFile(handles[i], tmp, to_read, &got, NULL) || got == 0) break;
                    os_buf_append(bufs[i], tmp, (size_t)got);
                }
                CloseHandle(handles[i]); handles[i] = NULL; open_count--;
            }
        }
    }
    p->out_r = NULL;
    p->err_r = NULL;
#else
    int fds[2];
    os_buf *bufs[2];
    fds[0] = p->out_fd; fds[1] = p->err_fd;
    bufs[0] = &out_b; bufs[1] = &err_b;
    int open_count = (fds[0] >= 0 ? 1 : 0) + (fds[1] >= 0 ? 1 : 0);
    while (open_count > 0) {
        struct pollfd pfds[2];
        for (int i = 0; i < 2; i++) {
            pfds[i].fd = fds[i];
            pfds[i].events = POLLIN;
            pfds[i].revents = 0;
        }
        int rc = poll(pfds, 2, 100);
        if (rc < 0) { if (errno == EINTR) continue; break; }
        for (int i = 0; i < 2; i++) {
            if (fds[i] < 0 || pfds[i].revents == 0) continue;
            char tmp[4096];
            ssize_t got = read(fds[i], tmp, sizeof(tmp));
            if (got > 0) {
                os_buf_append(bufs[i], tmp, (size_t)got);
            } else if (got == 0 || (errno != EINTR && errno != EAGAIN)) {
                close(fds[i]); fds[i] = -1; open_count--;
            }
        }
    }
    p->out_fd = -1;
    p->err_fd = -1;
#endif
    if (p->out_text != NULL) free(p->out_text);
    if (p->err_text != NULL) free(p->err_text);
    p->out_text = out_b.data;
    p->err_text = err_b.data;
    return aegis_proc_wait(h);
}

const char *aegis_proc_stdout(void *h) {
    aegis_proc *p = as_proc(h);
    return (p != NULL && p->out_text != NULL) ? p->out_text : "";
}

const char *aegis_proc_stderr(void *h) {
    aegis_proc *p = as_proc(h);
    return (p != NULL && p->err_text != NULL) ? p->err_text : "";
}

int64_t aegis_proc_kill(void *h) {
    aegis_proc *p = as_proc(h);
    if (p == NULL || p->reaped) return 0;
#ifdef _WIN32
    if (p->proc != NULL) TerminateProcess(p->proc, 1);
#else
    if (p->pid > 0) kill((pid_t)p->pid, SIGKILL);
#endif
    return 0;
}

int64_t aegis_proc_free(void *h) {
    aegis_proc *p = as_proc(h);
    if (p == NULL) return 0;
#ifdef _WIN32
    if (p->out_r != NULL) CloseHandle(p->out_r);
    if (p->err_r != NULL) CloseHandle(p->err_r);
    if (p->in_w != NULL) CloseHandle(p->in_w);
    if (p->proc != NULL) CloseHandle(p->proc);
#else
    if (p->out_fd >= 0) close(p->out_fd);
    if (p->err_fd >= 0) close(p->err_fd);
    if (p->in_fd >= 0) close(p->in_fd);
#endif
    if (p->out_text != NULL) free(p->out_text);
    if (p->err_text != NULL) free(p->err_text);
    free(p);
    return 0;
}

/* ------------------------------------------------------------------ */
/* Hot-swap module loading (H1).                                       */
/* ------------------------------------------------------------------ */

#ifdef _WIN32
#include <windows.h>
void *aegis_module_load(const char *path) {
    if (path == NULL || path[0] == '\0') return NULL;
    return (void *)LoadLibraryA(path);
}
int64_t aegis_module_unload(void *handle) {
    if (handle == NULL) return -1;
    if (FreeLibrary((HMODULE)handle)) return 0;
    return -1;
}
void *aegis_module_symbol(void *handle, const char *name) {
    if (handle == NULL || name == NULL || name[0] == '\0') return NULL;
    return (void *)GetProcAddress((HMODULE)handle, name);
}
int64_t aegis_module_call_init(void *handle, int64_t ctx) {
    if (handle == NULL) return -1;
    typedef int64_t (*init_fn)(int64_t);
    init_fn f = (init_fn)aegis_module_symbol(handle, "aegis_swap_init");
    if (f == NULL) return -1;
    return f(ctx);
}
int64_t aegis_module_call_migrate(void *handle, int64_t old_state) {
    if (handle == NULL) return old_state;
    typedef int64_t (*mig_fn)(int64_t);
    mig_fn f = (mig_fn)aegis_module_symbol(handle, "aegis_swap_migrate");
    if (f == NULL) return old_state;
    return f(old_state);
}
#else
void *aegis_module_load(const char *path) {
    if (path == NULL || path[0] == '\0') return NULL;
    return dlopen(path, RTLD_NOW | RTLD_LOCAL);
}
int64_t aegis_module_unload(void *handle) {
    if (handle == NULL) return -1;
    if (dlclose(handle) == 0) return 0;
    return -1;
}
void *aegis_module_symbol(void *handle, const char *name) {
    if (handle == NULL || name == NULL || name[0] == '\0') return NULL;
    return dlsym(handle, name);
}
int64_t aegis_module_call_init(void *handle, int64_t ctx) {
    if (handle == NULL) return -1;
    typedef int64_t (*init_fn)(int64_t);
    init_fn f = (init_fn)aegis_module_symbol(handle, "aegis_swap_init");
    if (f == NULL) return -1;
    return f(ctx);
}
int64_t aegis_module_call_migrate(void *handle, int64_t old_state) {
    if (handle == NULL) return old_state;
    typedef int64_t (*mig_fn)(int64_t);
    mig_fn f = (mig_fn)aegis_module_symbol(handle, "aegis_swap_migrate");
    if (f == NULL) return old_state;
    return f(old_state);
}
#endif

/* Hot-swap H1+H2 appended. */
#ifdef _WIN32
#include <windows.h>
#endif

/* Hot-swap H2: actor state get/set and module-driven migration. */
int64_t aegis_actor_get_state(int64_t id) {
    actor_lock();
    if (id < 0 || id >= actor_count) { actor_unlock(); return 0; }
    int64_t state = (int64_t)(intptr_t)actor_table[id].instance;
    actor_unlock();
    return state;
}

int64_t aegis_actor_set_state(int64_t id, int64_t state) {
    actor_lock();
    if (id < 0 || id >= actor_count) { actor_unlock(); return -1; }
    actor_table[id].instance = (void *)(intptr_t)state;
    actor_unlock();
    return 0;
}

int64_t aegis_module_version(void *handle) {
    if (handle == NULL) return 0;
    typedef int64_t (*ver_fn)(void);
    ver_fn f = (ver_fn)aegis_module_symbol(handle, "aegis_swap_version");
    if (f == NULL) return 0;
    return f();
}

/* Verification + audit live in the H5 section below; hot swap needs them. */
#define AEGIS_MAX_TRUSTED_KEYS 16
#define AEGIS_KEYID_MAX 64

typedef struct {
    int status; /* 0 = verified signature, 1 = unsigned/legacy, -1 = invalid */
    int authenticated;
    char keyid[AEGIS_KEYID_MAX + 1];
    char digest[65];
} aegis_module_check;

static int module_check_ex(const char *path, aegis_module_check *out);
static int module_policy_ok(const aegis_module_check *c);
static void swap_audit_event(int64_t actor, const char *path, int64_t oldv, int64_t newv,
                             const char *digest, int64_t result, const char *reason);

int64_t aegis_actor_hot_swap(int64_t id, const char *module_path) {
    if (id < 0 || id >= actor_count) return -1;
    /* Hot-swap is single-threaded only (MT6 excluded); reject threaded swaps. */
    if (g_thread_count != 1) return -1;
    /* Swapping the actor whose handler is currently running is reentrant and
       unsupported: the running frame still mutates the old instance. */
    if (g_running_actor == id) {
        swap_audit_event(id, module_path, 0, 0, "", -1, "reentrant swap rejected");
        return -1;
    }
    aegis_module_check check;
    memset(&check, 0, sizeof(check));
    if (module_check_ex(module_path, &check) != 0 || module_policy_ok(&check) != 0) {
        swap_audit_event(id, module_path, 0, 0, check.digest, -2, "verification failed");
        return -2;
    }
    void *mod = aegis_module_load(module_path);
    if (mod == NULL) {
        swap_audit_event(id, module_path, 0, 0, check.digest, -3, "module load failed");
        return -3;
    }
    actor_lock();
    if (id < 0 || id >= actor_count) { actor_unlock(); aegis_module_unload(mod); return -1; }
    int64_t old_version = actor_table[id].version;
    int64_t old_state = (int64_t)(intptr_t)actor_table[id].instance;
    actor_unlock();
    int64_t new_version = aegis_module_version(mod);
    /* Authenticated modules may not claim version 0, and versions never go
       backwards (a downgrade could reintroduce a fixed migration bug). */
    if ((check.authenticated && new_version == 0) || (old_version > 0 && new_version < old_version)) {
        aegis_module_unload(mod);
        swap_audit_event(id, module_path, old_version, new_version, check.digest, -6, "version rejected");
        return -6;
    }
    if (aegis_module_symbol(mod, "aegis_swap_init") != NULL) {
        if (aegis_module_call_init(mod, old_state) != 0) {
            aegis_module_unload(mod);
            swap_audit_event(id, module_path, old_version, new_version, check.digest, -4, "init failed");
            return -4;
        }
    }
    int version_match = new_version != 0 && new_version == old_version;
    int64_t new_state = old_state;
    if (!version_match) {
        void *migex = aegis_module_symbol(mod, "aegis_swap_migrate_ex");
        void *mig = aegis_module_symbol(mod, "aegis_swap_migrate");
        if (migex != NULL) {
            int64_t (*fn)(int64_t) = (int64_t (*)(int64_t))migex;
            new_state = fn(old_state);
            /* INT64_MIN is not a valid instance pointer: the v2 failure tag. */
            if (new_state == INT64_MIN) {
                aegis_module_unload(mod);
                swap_audit_event(id, module_path, old_version, new_version, check.digest, -5, "migrate_ex failed");
                return -5;
            }
        } else if (mig != NULL) {
            new_state = aegis_module_call_migrate(mod, old_state);
            /* Legacy contract: 0 (NULL) is not a valid instance => failure. */
            if (new_state == 0) {
                aegis_module_unload(mod);
                swap_audit_event(id, module_path, old_version, new_version, check.digest, -5, "migrate failed");
                return -5;
            }
        } else {
            aegis_module_unload(mod);
            swap_audit_event(id, module_path, old_version, new_version, check.digest, -5, "no migrate entry point");
            return -5;
        }
    }
    actor_lock();
    if (id < 0 || id >= actor_count
        || actor_table[id].version != old_version
        || (int64_t)(intptr_t)actor_table[id].instance != old_state) {
        actor_unlock();
        aegis_module_unload(mod);
        swap_audit_event(id, module_path, old_version, new_version, check.digest, -6, "actor changed during swap");
        return -6;
    }
    actor_table[id].instance = (void *)(intptr_t)new_state;
    actor_table[id].version = new_version;
    void *prev = actor_table[id].module;
    actor_table[id].module = mod;
    actor_unlock();
    /* The old module is no longer executing (migration ran in `mod`), so it
       can be unloaded after the commit. The old instance is deliberately not
       freed: a reentrant or in-flight frame may still hold it. */
    if (prev != NULL && prev != mod) aegis_module_unload(prev);
    swap_audit_event(id, module_path, old_version, new_version, check.digest, 0, "ok");
    return 0;
}
/* H5: module verification (SHA-256) + swap audit log. */
/* ------------------------------------------------------------------ */
/* H5: module verification (SHA-256) + swap audit log.                  */
/* ------------------------------------------------------------------ */

#ifdef _WIN32
#include <wincrypt.h>
#include <fcntl.h>
#pragma comment(lib, "crypt32.lib")
#pragma comment(lib, "advapi32.lib")

static int sha256_file(const char *path, unsigned char *out) {
    if (path == NULL || out == NULL) return -1;
    FILE *f = fopen(path, "rb");
    if (f == NULL) return -1;
    unsigned char buf[8192];
    HCRYPTPROV prov = 0;
    HCRYPTHASH hash = 0;
    if (!CryptAcquireContextA(&prov, NULL, NULL, PROV_RSA_AES, CRYPT_VERIFYCONTEXT)) {
        fclose(f); return -1;
    }
    if (!CryptCreateHash(prov, CALG_SHA_256, 0, 0, &hash)) {
        CryptReleaseContext(prov, 0); fclose(f); return -1;
    }
    size_t n;
    int ok = 1;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        if (!CryptHashData(hash, buf, (DWORD)n, 0)) { ok = 0; break; }
    }
    if (ferror(f)) ok = 0;
    fclose(f);
    if (!ok) {
        CryptDestroyHash(hash); CryptReleaseContext(prov, 0); return -1;
    }
    DWORD len = 32;
    if (!CryptGetHashParam(hash, HP_HASHVAL, out, &len, 0)) {
        CryptDestroyHash(hash); CryptReleaseContext(prov, 0); return -1;
    }
    CryptDestroyHash(hash);
    CryptReleaseContext(prov, 0);
    return 0;
}
#else
#include <dlfcn.h>

static void *g_crypto = NULL;
static int (*g_SHA256_Init)(void *) = NULL;
static int (*g_SHA256_Update)(void *, const void *, size_t) = NULL;
static int (*g_SHA256_Final)(unsigned char *, void *) = NULL;

static int sha256_crypto_ready(void) {
    if (g_crypto != NULL) return g_crypto != (void *)-1;
    g_crypto = dlopen("libcrypto.so.3", RTLD_NOW | RTLD_LOCAL);
    if (g_crypto == NULL) g_crypto = dlopen("libcrypto.so.1.1", RTLD_NOW | RTLD_LOCAL);
    if (g_crypto == NULL) g_crypto = dlopen("libcrypto.so", RTLD_NOW | RTLD_LOCAL);
    if (g_crypto == NULL) { g_crypto = (void *)-1; return 0; }
    g_SHA256_Init = (int (*)(void *))dlsym(g_crypto, "SHA256_Init");
    g_SHA256_Update = (int (*)(void *, const void *, size_t))dlsym(g_crypto, "SHA256_Update");
    g_SHA256_Final = (int (*)(unsigned char *, void *))dlsym(g_crypto, "SHA256_Final");
    if (g_SHA256_Init == NULL || g_SHA256_Update == NULL || g_SHA256_Final == NULL) {
        g_crypto = (void *)-1; return 0;
    }
    return 1;
}

#define SHA256_CTX_SIZE 112

typedef struct ec_key_st EC_KEY;
typedef struct ec_group_st EC_GROUP;
typedef struct ec_point_st EC_POINT;

static EC_KEY *(*g_EC_KEY_new_by_curve_name)(int) = NULL;
static const EC_GROUP *(*g_EC_KEY_get0_group)(const EC_KEY *) = NULL;
static EC_POINT *(*g_EC_POINT_new)(const EC_GROUP *) = NULL;
static int (*g_EC_POINT_oct2point)(const EC_GROUP *, EC_POINT *, const unsigned char *, size_t, void *) = NULL;
static int (*g_EC_KEY_set_public_key)(EC_KEY *, const EC_POINT *) = NULL;
static int (*g_ECDSA_verify)(int, const unsigned char *, int, const unsigned char *, int, EC_KEY *) = NULL;
static void (*g_EC_KEY_free)(EC_KEY *) = NULL;
static void (*g_EC_POINT_free)(EC_POINT *) = NULL;

/* ECDSA P-256 symbols are optional: without them HMAC verification still
   works, and ECDSA-signed modules fail closed. */
static int ecdsa_crypto_ready(void) {
    if (!sha256_crypto_ready()) return 0;
    if (g_EC_KEY_new_by_curve_name == NULL) {
        g_EC_KEY_new_by_curve_name = (EC_KEY *(*)(int))dlsym(g_crypto, "EC_KEY_new_by_curve_name");
        g_EC_KEY_get0_group = (const EC_GROUP *(*)(const EC_KEY *))dlsym(g_crypto, "EC_KEY_get0_group");
        g_EC_POINT_new = (EC_POINT *(*)(const EC_GROUP *))dlsym(g_crypto, "EC_POINT_new");
        g_EC_POINT_oct2point = (int (*)(const EC_GROUP *, EC_POINT *, const unsigned char *, size_t, void *))dlsym(g_crypto, "EC_POINT_oct2point");
        g_EC_KEY_set_public_key = (int (*)(EC_KEY *, const EC_POINT *))dlsym(g_crypto, "EC_KEY_set_public_key");
        g_ECDSA_verify = (int (*)(int, const unsigned char *, int, const unsigned char *, int, EC_KEY *))dlsym(g_crypto, "ECDSA_verify");
        g_EC_KEY_free = (void (*)(EC_KEY *))dlsym(g_crypto, "EC_KEY_free");
        g_EC_POINT_free = (void (*)(EC_POINT *))dlsym(g_crypto, "EC_POINT_free");
    }
    return g_EC_KEY_new_by_curve_name != NULL && g_EC_KEY_get0_group != NULL
        && g_EC_POINT_new != NULL && g_EC_POINT_oct2point != NULL
        && g_EC_KEY_set_public_key != NULL && g_ECDSA_verify != NULL
        && g_EC_KEY_free != NULL && g_EC_POINT_free != NULL;
}

static int sha256_file(const char *path, unsigned char *out) {
    if (path == NULL || out == NULL) return -1;
    if (!sha256_crypto_ready()) return -1;
    FILE *f = fopen(path, "rb");
    if (f == NULL) return -1;
    unsigned char ctx[SHA256_CTX_SIZE];
    memset(ctx, 0, sizeof(ctx));
    g_SHA256_Init(ctx);
    unsigned char buf[8192];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        g_SHA256_Update(ctx, buf, n);
    }
    if (ferror(f)) { fclose(f); return -1; }
    fclose(f);
    g_SHA256_Final(out, ctx);
    return 0;
}
#endif

/* ------------------------------------------------------------------ */
/* H5: module verification + swap audit.                               */
/*                                                                    */
/* Trust model: the host owns a trusted-key ring (AEGIS_TRUSTED_KEYS  */
/* file); a module's .sig names the algorithm + key id, and the        */
/* signature is checked against the module bytes. A bare 64-hex .sig  */
/* is legacy integrity-only (never authenticity). Signed modules are  */
/* required once a key ring exists; AEGIS_ALLOW_UNSIGNED_MODULES is   */
/* the explicit opt-out. Signatures prove origin, not sandboxing: a   */
/* verified module is native code running in-process.                 */
/* ------------------------------------------------------------------ */

static int aegis_hex_digit(unsigned char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static int hex_decode(const char *hex, unsigned char *out, size_t max, size_t *outlen) {
    size_t n = strlen(hex);
    if (n % 2 != 0 || n / 2 > max) return -1;
    for (size_t i = 0; i < n / 2; i++) {
        int hi = aegis_hex_digit((unsigned char)hex[i*2]);
        int lo = aegis_hex_digit((unsigned char)hex[i*2+1]);
        if (hi < 0 || lo < 0) return -1;
        out[i] = (unsigned char)((hi << 4) | lo);
    }
    *outlen = n / 2;
    return 0;
}

static void hex_encode(const unsigned char *in, size_t n, char *out) {
    static const char h[] = "0123456789abcdef";
    for (size_t i = 0; i < n; i++) {
        out[i*2] = h[in[i] >> 4];
        out[i*2+1] = h[in[i] & 0x0f];
    }
    out[n*2] = '\0';
}

static int aegis_strcasecmp(const char *a, const char *b) {
    while (*a != '\0' && *b != '\0') {
        unsigned char ca = (unsigned char)*a, cb = (unsigned char)*b;
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb - 'A' + 'a');
        if (ca != cb) return ca < cb ? -1 : 1;
        a++; b++;
    }
    return (*a != '\0') - (*b != '\0');
}

static int aegis_sha256_bytes(const void *data, size_t len, unsigned char out[32]) {
    if (data == NULL && len != 0) return -1;
    const unsigned char *p = len ? (const unsigned char *)data : (const unsigned char *)"";
#ifdef _WIN32
    BCRYPT_ALG_HANDLE hAlg = NULL;
    if (BCryptOpenAlgorithmProvider(&hAlg, BCRYPT_SHA256_ALGORITHM, NULL, 0) != 0) return -1;
    NTSTATUS st = BCryptHash(hAlg, NULL, 0, (PUCHAR)p, (ULONG)len, out, 32);
    BCryptCloseAlgorithmProvider(hAlg, 0);
    return st == 0 ? 0 : -1;
#else
    if (!sha256_crypto_ready()) return -1;
    unsigned char ctx[SHA256_CTX_SIZE];
    memset(ctx, 0, sizeof(ctx));
    g_SHA256_Init(ctx);
    g_SHA256_Update(ctx, p, len);
    g_SHA256_Final(out, ctx);
    return 0;
#endif
}

/* Streaming HMAC-SHA256 so a module can be authenticated without loading
   the whole file into memory. */
typedef struct {
#ifdef _WIN32
    BCRYPT_ALG_HANDLE hAlg;
    BCRYPT_HASH_HANDLE hHash;
#else
    unsigned char ctx[SHA256_CTX_SIZE];
#endif
    unsigned char key[64];
} aegis_hmac_ctx;

static int hmac_init(aegis_hmac_ctx *c, const void *key, size_t klen) {
    memset(c, 0, sizeof(*c));
    const unsigned char *k = (const unsigned char *)key;
#ifdef _WIN32
    if (BCryptOpenAlgorithmProvider(&c->hAlg, BCRYPT_SHA256_ALGORITHM, NULL, BCRYPT_ALG_HANDLE_HMAC_FLAG) != 0) return -1;
    if (BCryptCreateHash(c->hAlg, &c->hHash, NULL, 0, (PUCHAR)k, (ULONG)klen, 0) != 0) {
        BCryptCloseAlgorithmProvider(c->hAlg, 0);
        return -1;
    }
    return 0;
#else
    if (!sha256_crypto_ready()) return -1;
    if (klen > 64) {
        if (aegis_sha256_bytes(k, klen, c->key) != 0) return -1;
    } else if (klen > 0) {
        memcpy(c->key, k, klen);
    }
    unsigned char ipad[64];
    for (int i = 0; i < 64; i++) ipad[i] = (unsigned char)(c->key[i] ^ 0x36);
    memset(c->ctx, 0, sizeof(c->ctx));
    g_SHA256_Init(c->ctx);
    g_SHA256_Update(c->ctx, ipad, 64);
    memset(ipad, 0, sizeof(ipad));
    return 0;
#endif
}

static int hmac_update(aegis_hmac_ctx *c, const void *data, size_t len) {
#ifdef _WIN32
    return BCryptHashData(c->hHash, (PUCHAR)data, (ULONG)len, 0) == 0 ? 0 : -1;
#else
    g_SHA256_Update(c->ctx, data, len);
    return 0;
#endif
}

static int hmac_final(aegis_hmac_ctx *c, unsigned char out[32]) {
#ifdef _WIN32
    NTSTATUS st = BCryptFinishHash(c->hHash, out, 32, 0);
    BCryptDestroyHash(c->hHash);
    BCryptCloseAlgorithmProvider(c->hAlg, 0);
    return st == 0 ? 0 : -1;
#else
    unsigned char inner[32];
    g_SHA256_Final(inner, c->ctx);
    unsigned char opad[64];
    for (int i = 0; i < 64; i++) opad[i] = (unsigned char)(c->key[i] ^ 0x5c);
    memset(c->ctx, 0, sizeof(c->ctx));
    g_SHA256_Init(c->ctx);
    g_SHA256_Update(c->ctx, opad, 64);
    g_SHA256_Update(c->ctx, inner, 32);
    g_SHA256_Final(out, c->ctx);
    memset(opad, 0, sizeof(opad));
    memset(c->key, 0, sizeof(c->key));
    return 0;
#endif
}

static int aegis_hmac_sha256_bytes(const void *key, size_t klen, const void *data, size_t dlen, unsigned char out[32]) {
    aegis_hmac_ctx c;
    if (hmac_init(&c, key, klen) != 0) return -1;
    if (hmac_update(&c, data, dlen) != 0) return -1;
    return hmac_final(&c, out);
}

static int hmac_file(const char *path, const void *key, size_t klen, unsigned char out[32]) {
    aegis_hmac_ctx c;
    if (hmac_init(&c, key, klen) != 0) return -1;
    FILE *f = fopen(path, "rb");
    if (f == NULL) return -1;
    unsigned char buf[8192];
    size_t n;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        if (hmac_update(&c, buf, n) != 0) { fclose(f); return -1; }
    }
    int err = ferror(f);
    fclose(f);
    if (err) return -1;
    return hmac_final(&c, out);
}

#define AEGIS_MAX_TRUSTED_KEYS 16
#define AEGIS_KEYID_MAX 64

typedef struct {
    int kind; /* 1 = hmac-sha256, 2 = ecdsa-p256-sha256 */
    char keyid[AEGIS_KEYID_MAX + 1];
    unsigned char key[65];
    size_t keylen;
} aegis_trusted_key;

static int load_trusted_keys(aegis_trusted_key *keys, int cap) {
    const char *path = getenv("AEGIS_TRUSTED_KEYS");
    if (path == NULL || path[0] == '\0') return 0;
    FILE *f = fopen(path, "rb");
    if (f == NULL) return -1;
    int n = 0;
    char line[512];
    while (fgets(line, sizeof(line), f) != NULL) {
        char *p = line;
        while (*p == ' ' || *p == '\t') p++;
        if (*p == '#' || *p == '\n' || *p == '\r' || *p == '\0') continue;
        char alg[32], keyid[AEGIS_KEYID_MAX + 1], hex[200];
        if (sscanf(p, "%31s %64s %199s", alg, keyid, hex) != 3) { fclose(f); return -1; }
        if (n >= cap) { fclose(f); return -1; }
        int kind = 0;
        if (aegis_strcasecmp(alg, "hmac-sha256") == 0) kind = 1;
        else if (aegis_strcasecmp(alg, "ecdsa-p256-sha256") == 0) kind = 2;
        if (kind == 0) { fclose(f); return -1; }
        for (int i = 0; i < n; i++) {
            if (strcmp(keys[i].keyid, keyid) == 0) { fclose(f); return -1; }
        }
        size_t kl = 0;
        if (hex_decode(hex, keys[n].key, kind == 2 ? 65 : 64, &kl) != 0) { fclose(f); return -1; }
        if (kind == 2 && kl != 65) { fclose(f); return -1; }
        keys[n].kind = kind;
        memcpy(keys[n].keyid, keyid, strlen(keyid) + 1);
        keys[n].keylen = kl;
        n++;
    }
    fclose(f);
    return n;
}

static int module_ext_ok(const char *path) {
    const char *dot = strrchr(path, '.');
    if (dot == NULL) return 0;
    return aegis_strcasecmp(dot, ".dll") == 0
        || aegis_strcasecmp(dot, ".so") == 0
        || aegis_strcasecmp(dot, ".dylib") == 0;
}

/* Reject non-regular files, directories, symlink/reparse escapes, and paths
   with `..`. The file must already exist (it is about to be dlopen'd). */
static int module_path_ok(const char *path) {
    if (path == NULL || path[0] == '\0') return -1;
    if (strlen(path) > 4000) return -1;
    if (strstr(path, "..") != NULL) return -1;
    if (!module_ext_ok(path)) return -1;
#ifdef _WIN32
    char full[4096];
    DWORD n = GetFullPathNameA(path, (DWORD)sizeof(full), full, NULL);
    if (n == 0 || n >= sizeof(full)) return -1;
    DWORD attrs = GetFileAttributesA(full);
    if (attrs == INVALID_FILE_ATTRIBUTES) return -1;
    if ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) return -1;
    if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) return -1;
    return 0;
#else
    struct stat lst;
    if (lstat(path, &lst) != 0 || S_ISLNK(lst.st_mode)) return -1;
    char resolved[PATH_MAX];
    if (realpath(path, resolved) == NULL) return -1;
    struct stat st;
    if (stat(resolved, &st) != 0) return -1;
    return S_ISREG(st.st_mode) ? 0 : -1;
#endif
}

static int read_sig_line(const char *path, char *out, size_t cap) {
    size_t plen = strlen(path);
    if (plen + 5 > 4096) return -1;
    char sigpath[4096];
    memcpy(sigpath, path, plen);
    memcpy(sigpath + plen, ".sig", 5);
    FILE *f = fopen(sigpath, "rb");
    if (f == NULL) return -1;
    size_t n = fread(out, 1, cap, f);
    int extra = fgetc(f) != EOF;
    int err = ferror(f);
    fclose(f);
    if (err || extra || n == 0 || n >= cap) return -1;
    out[n] = '\0';
    while (n > 0 && (out[n-1] == '\n' || out[n-1] == '\r' || out[n-1] == ' ' || out[n-1] == '\t')) {
        out[--n] = '\0';
    }
    if (strchr(out, '\n') != NULL || strchr(out, '\r') != NULL) return -1;
    return 0;
}

static int ecdsa_raw_to_der(const unsigned char sig[64], unsigned char der[72]) {
    const unsigned char *r = sig, *s = sig + 32;
    size_t rl = 32, sl = 32;
    while (rl > 1 && r[0] == 0) { r++; rl--; }
    while (sl > 1 && s[0] == 0) { s++; sl--; }
    int rpad = (r[0] & 0x80) ? 1 : 0;
    int spad = (s[0] & 0x80) ? 1 : 0;
    int rlen = (int)rl + rpad, slen = (int)sl + spad;
    int i = 0;
    der[i++] = 0x30;
    der[i++] = (unsigned char)(rlen + slen + 4);
    der[i++] = 0x02;
    der[i++] = (unsigned char)rlen;
    if (rpad) der[i++] = 0;
    memcpy(der + i, r, rl); i += (int)rl;
    der[i++] = 0x02;
    der[i++] = (unsigned char)slen;
    if (spad) der[i++] = 0;
    memcpy(der + i, s, sl); i += (int)sl;
    return i;
}

static int ecdsa_p256_verify(const unsigned char pub[65], const unsigned char sig[64], const unsigned char hash[32]) {
    if (pub[0] != 0x04) return -1;
#ifdef _WIN32
    BCRYPT_ALG_HANDLE hAlg = NULL;
    if (BCryptOpenAlgorithmProvider(&hAlg, BCRYPT_ECDSA_P256_ALGORITHM, NULL, 0) != 0) return -1;
    struct { BCRYPT_ECCKEY_BLOB h; unsigned char x[32]; unsigned char y[32]; } blob;
    blob.h.dwMagic = BCRYPT_ECDSA_PUBLIC_P256_MAGIC;
    blob.h.cbKey = 32;
    memcpy(blob.x, pub + 1, 32);
    memcpy(blob.y, pub + 33, 32);
    BCRYPT_KEY_HANDLE hKey = NULL;
    NTSTATUS st = BCryptImportKeyPair(hAlg, NULL, BCRYPT_ECCPUBLIC_BLOB, &hKey, (PUCHAR)&blob, sizeof(blob), 0);
    int rc = -1;
    if (st == 0) {
        st = BCryptVerifySignature(hKey, NULL, (PUCHAR)hash, 32, (PUCHAR)sig, 64, 0);
        if (st == 0) rc = 0;
        BCryptDestroyKey(hKey);
    }
    BCryptCloseAlgorithmProvider(hAlg, 0);
    return rc;
#else
    if (!ecdsa_crypto_ready()) return -1;
    unsigned char der[72];
    int derlen = ecdsa_raw_to_der(sig, der);
    if (derlen <= 0) return -1;
    EC_KEY *ec = g_EC_KEY_new_by_curve_name(415 /* NID_X9_62_prime256v1 */);
    if (ec == NULL) return -1;
    const EC_GROUP *grp = g_EC_KEY_get0_group(ec);
    EC_POINT *pt = g_EC_POINT_new(grp);
    int rc = -1;
    if (pt != NULL
        && g_EC_POINT_oct2point(grp, pt, pub, 65, NULL) == 1
        && g_EC_KEY_set_public_key(ec, pt) == 1
        && g_ECDSA_verify(0, hash, 32, der, derlen, ec) == 1) {
        rc = 0;
    }
    if (pt != NULL) g_EC_POINT_free(pt);
    g_EC_KEY_free(ec);
    return rc;
#endif
}

int64_t aegis_sha256_file(const char *path, char **out_hex) {
    if (path == NULL || out_hex == NULL) return -1;
    unsigned char hash[32];
    if (sha256_file(path, hash) != 0) return -1;
    static const char hex[] = "0123456789abcdef";
    char *buf = (char *)malloc(65);
    if (buf == NULL) return -1;
    for (int i = 0; i < 32; i++) {
        buf[i*2] = hex[hash[i] >> 4];
        buf[i*2+1] = hex[hash[i] & 0x0f];
    }
    buf[64] = '\0';
    *out_hex = buf;
    return 0;
}

static int env_flag(const char *name) {
    const char *v = getenv(name);
    if (v == NULL) return 0;
    return strcmp(v, "1") == 0 || aegis_strcasecmp(v, "true") == 0 || aegis_strcasecmp(v, "yes") == 0;
}

static int module_check_ex(const char *path, aegis_module_check *out) {
    memset(out, 0, sizeof(*out));
    out->status = -1;
    if (module_path_ok(path) != 0) return -1;
    unsigned char hash[32];
    if (sha256_file(path, hash) != 0) return -1;
    hex_encode(hash, 32, out->digest);
    char line[512];
    if (read_sig_line(path, line, sizeof(line)) != 0) {
        out->status = 1; /* no .sig: unsigned */
        return 0;
    }
    if (strlen(line) == 64) {
        unsigned char expected[32];
        size_t el = 0;
        if (hex_decode(line, expected, 32, &el) != 0 || el != 32) return -1;
        unsigned int diff = 0;
        for (int i = 0; i < 32; i++) diff |= (unsigned int)(expected[i] ^ hash[i]);
        if (diff != 0) return -1;
        out->status = 1; /* legacy integrity-only, never authenticity */
        return 0;
    }
    if (strncmp(line, "aegis-sig-v1 ", 13) != 0) return -1;
    char alg[32], keyid[AEGIS_KEYID_MAX + 1], sighex[200], extra;
    if (sscanf(line, "aegis-sig-v1 alg=%31s keyid=%64s sig=%199s %c", alg, keyid, sighex, &extra) != 3) {
        return -1;
    }
    for (const char *q = keyid; *q != '\0'; q++) {
        char ch = *q;
        if (!((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z')
            || (ch >= '0' && ch <= '9') || ch == '.' || ch == '_' || ch == '-')) return -1;
    }
    aegis_trusted_key keys[AEGIS_MAX_TRUSTED_KEYS];
    int nkeys = load_trusted_keys(keys, AEGIS_MAX_TRUSTED_KEYS);
    if (nkeys <= 0) return -1;
    int found = -1;
    for (int i = 0; i < nkeys; i++) {
        if (strcmp(keys[i].keyid, keyid) == 0) { found = i; break; }
    }
    if (found < 0) return -1;
    unsigned char sig[64];
    size_t sl = 0;
    if (aegis_strcasecmp(alg, "hmac-sha256") == 0) {
        if (keys[found].kind != 1) return -1;
        if (hex_decode(sighex, sig, sizeof(sig), &sl) != 0 || sl != 32) return -1;
        unsigned char mac[32];
        if (hmac_file(path, keys[found].key, keys[found].keylen, mac) != 0) return -1;
        unsigned int diff = 0;
        for (int i = 0; i < 32; i++) diff |= (unsigned int)(mac[i] ^ sig[i]);
        if (diff != 0) return -1;
    } else if (aegis_strcasecmp(alg, "ecdsa-p256-sha256") == 0) {
        if (keys[found].kind != 2) return -1;
        if (hex_decode(sighex, sig, sizeof(sig), &sl) != 0 || sl != 64) return -1;
        if (ecdsa_p256_verify(keys[found].key, sig, hash) != 0) return -1;
    } else {
        return -1;
    }
    out->status = 0;
    out->authenticated = 1;
    memcpy(out->keyid, keyid, strlen(keyid) + 1);
    return 0;
}

int64_t aegis_module_verify(const char *path) {
    aegis_module_check c;
    if (module_check_ex(path, &c) != 0) return -1;
    return c.status == 0 ? 0 : -1;
}

static int module_policy_ok(const aegis_module_check *c) {
    if (c->status == 0) return 0;
    if (c->status < 0) return -1;
    if (env_flag("AEGIS_ALLOW_UNSIGNED_MODULES")) return 0;
    const char *keys = getenv("AEGIS_TRUSTED_KEYS");
    if (keys != NULL && keys[0] != '\0') return -1;
    if (env_flag("AEGIS_REQUIRE_SIGNED_MODULES")) return -1;
    static int warned = 0;
    if (!warned) {
        fprintf(stderr, "AEGIS: hot-swap module is unsigned (legacy integrity only); set AEGIS_TRUSTED_KEYS to require signatures\n");
        warned = 1;
    }
    return 0;
}

static void audit_sanitize(const char *in, char *out, size_t cap) {
    size_t j = 0;
    if (in == NULL) in = "";
    for (size_t i = 0; in[i] != '\0' && j + 1 < cap; i++) {
        unsigned char c = (unsigned char)in[i];
        out[j++] = (c >= 0x20 && c < 0x7f) ? (char)c : '_';
    }
    out[j] = '\0';
}

static int audit_append_line(const char *workspace, const char *line) {
    if (workspace == NULL || line == NULL) return -1;
    if (strlen(workspace) > 3500) return -1;
    char dirpath[4096], filepath[4096];
    snprintf(dirpath, sizeof(dirpath), "%s/.aegis", workspace);
#ifdef _WIN32
    _mkdir(dirpath);
    snprintf(filepath, sizeof(filepath), "%s/swap_audit.log", dirpath);
    int fd = _open(filepath, _O_WRONLY | _O_CREAT | _O_APPEND | _O_BINARY, _S_IREAD | _S_IWRITE);
    if (fd < 0) return -1;
    int n = _write(fd, line, (unsigned int)strlen(line));
    _close(fd);
#else
    mkdir(dirpath, 0700);
    snprintf(filepath, sizeof(filepath), "%s/swap_audit.log", dirpath);
    int fd = open(filepath, O_WRONLY | O_CREAT | O_APPEND, 0600);
    if (fd < 0) return -1;
    ssize_t n = write(fd, line, strlen(line));
    close(fd);
#endif
    return n == (int)strlen(line) ? 0 : -1;
}

int64_t aegis_swap_audit(const char *workspace, const char *module_path, int64_t result) {
    if (workspace == NULL || module_path == NULL) return -1;
    char spath[512];
    audit_sanitize(module_path, spath, sizeof(spath));
    char line[1024];
    snprintf(line, sizeof(line), "%lld swap path=%s result=%lld\n",
             (long long)time(NULL), spath, (long long)result);
    return audit_append_line(workspace, line);
}

static void swap_audit_event(int64_t actor, const char *path, int64_t oldv, int64_t newv,
                             const char *digest, int64_t result, const char *reason) {
    const char *ws = getenv("AEGIS_WORKSPACE");
    if (ws == NULL || ws[0] == '\0') return;
    char spath[512], sdigest[65], sreason[128];
    audit_sanitize(path, spath, sizeof(spath));
    audit_sanitize(digest, sdigest, sizeof(sdigest));
    audit_sanitize(reason, sreason, sizeof(sreason));
    char line[1024];
    snprintf(line, sizeof(line),
             "%lld swap actor=%lld path=%s old=%lld new=%lld digest=%s result=%lld reason=%s\n",
             (long long)time(NULL), (long long)actor, spath,
             (long long)oldv, (long long)newv, sdigest, (long long)result, sreason);
    audit_append_line(ws, line);
}

/* ------------------------------------------------------------------ */
/* S2 supervisor: HTTP service workers with restart (runtime builtin) */
/*                                                                    */
/* Http.serve is supervised: the parent owns the listener, workers    */
/* accept and handle connections, and a crashed worker is reaped and  */
/* restarted with backoff. POSIX workers are forked (memory snapshot   */
/* at fork). Windows has no fork, so workers re-exec this executable   */
/* with an inherited listener handle; application init before serve   */
/* runs again in each child (documented, not shared state).           */
/* ------------------------------------------------------------------ */

#define AEGIS_SERVICE_MAX 64

static void *g_service_listener = NULL;
static int g_service_role = -1; /* -1 none, 0 supervisor, 1 worker, 2 inline */
static int g_service_port = 0;
static int g_service_workers = 1;
static volatile int g_service_stop = 0;

int64_t aegis_service_role(void) { return g_service_role; }
int64_t aegis_service_is_child(void) { return g_service_role == 1 ? 1 : 0; }
int64_t aegis_service_listener(void) { return (int64_t)(intptr_t)g_service_listener; }
int64_t aegis_service_port(void) { return g_service_port; }

/* Worker recycling: a supervised worker may retire after a number of
   requests (env AEGIS_WORKER_RECYCLE_REQUESTS) so a long-running service
   bounds its memory even while some allocation classes are never freed.
   The supervisor restarts the worker, exactly as after a fault. */
static int64_t g_service_served = 0;

void aegis_service_note_request(void) {
    g_service_served++;
}

int64_t aegis_service_should_recycle(void) {
    const char *v = getenv("AEGIS_WORKER_RECYCLE_REQUESTS");
    if (v == NULL || v[0] == '\0') return 0;
    int64_t n = atoll(v);
    if (n <= 0) return 0;
    return g_service_served >= n ? 1 : 0;
}

#ifdef _WIN32
static HANDLE g_service_procs[AEGIS_SERVICE_MAX];
static int g_service_nprocs = 0;

static int service_spawn_win(void) {
    char exe[4096];
    if (GetModuleFileNameA(NULL, exe, sizeof(exe)) == 0) return -1;
    char *cmdline = GetCommandLineA();
    SOCKET s = ((aegis_sock *)g_service_listener)->s;
    if (SetHandleInformation((HANDLE)s, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0) return -1;
    char hbuf[32], pbuf[32];
    snprintf(hbuf, sizeof(hbuf), "%llu", (unsigned long long)(uintptr_t)s);
    snprintf(pbuf, sizeof(pbuf), "%d", g_service_port);
    _putenv_s("AEGIS_SERVICE_CHILD", "1");
    _putenv_s("AEGIS_SERVICE_LISTENER", hbuf);
    _putenv_s("AEGIS_SERVICE_PORT", pbuf);

    HANDLE inherit[4];
    DWORD ninherit = 0;
    inherit[ninherit++] = (HANDLE)s;
    HANDLE std_handles[3] = {
        GetStdHandle(STD_INPUT_HANDLE),
        GetStdHandle(STD_OUTPUT_HANDLE),
        GetStdHandle(STD_ERROR_HANDLE),
    };
    for (int i = 0; i < 3; i++) {
        if (std_handles[i] != NULL && std_handles[i] != INVALID_HANDLE_VALUE) {
            inherit[ninherit++] = std_handles[i];
        }
    }
    STARTUPINFOEXA siex;
    memset(&siex, 0, sizeof(siex));
    siex.StartupInfo.cb = sizeof(siex);
    SIZE_T attr_size = 0;
    InitializeProcThreadAttributeList(NULL, 1, 0, &attr_size);
    PPROC_THREAD_ATTRIBUTE_LIST attrs = (PPROC_THREAD_ATTRIBUTE_LIST)malloc(attr_size);
    int ok_attrs = attrs != NULL
        && InitializeProcThreadAttributeList(attrs, 1, 0, &attr_size)
        && UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                                     inherit, ninherit * sizeof(HANDLE), NULL, NULL);
    if (!ok_attrs) {
        if (attrs != NULL) { DeleteProcThreadAttributeList(attrs); free(attrs); }
        return -1;
    }
    siex.lpAttributeList = attrs;
    PROCESS_INFORMATION pi;
    memset(&pi, 0, sizeof(pi));
    BOOL ok = CreateProcessA(exe, cmdline, NULL, NULL, TRUE,
                             EXTENDED_STARTUPINFO_PRESENT, NULL, NULL,
                             &siex.StartupInfo, &pi);
    DeleteProcThreadAttributeList(attrs);
    free(attrs);
    _putenv_s("AEGIS_SERVICE_CHILD", "");
    _putenv_s("AEGIS_SERVICE_LISTENER", "");
    _putenv_s("AEGIS_SERVICE_PORT", "");
    if (!ok) return -1;
    CloseHandle(pi.hThread);
    g_service_procs[g_service_nprocs++] = pi.hProcess;
    return 0;
}

static BOOL WINAPI service_ctrl_handler(DWORD type) {
    (void)type;
    g_service_stop = 1;
    return TRUE;
}
#else
static pid_t g_service_pids[AEGIS_SERVICE_MAX];
static int g_service_npids = 0;

static void service_signal_handler(int sig) {
    (void)sig;
    g_service_stop = 1;
}

/* Returns 1 in the forked worker (caller goes back to serving Aegis). */
static int service_fork_worker(void) {
    pid_t p = fork();
    if (p == 0) {
        g_service_role = 1;
        g_service_npids = 0;
        signal(SIGINT, SIG_DFL);
        signal(SIGTERM, SIG_DFL);
        return 1;
    }
    if (p < 0) return -1;
    if (g_service_npids < AEGIS_SERVICE_MAX) g_service_pids[g_service_npids++] = p;
    return 0;
}
#endif

int64_t aegis_service_start(int64_t port, int64_t workers) {
    if (g_service_role >= 0) return g_service_role;
    int n = (int)workers;
    if (n < 1) n = 1;
    if (n > AEGIS_SERVICE_MAX) n = AEGIS_SERVICE_MAX;
    g_service_workers = n;
#ifdef _WIN32
    const char *child = getenv("AEGIS_SERVICE_CHILD");
    if (child != NULL && child[0] == '1') {
        const char *hs = getenv("AEGIS_SERVICE_LISTENER");
        const char *ps = getenv("AEGIS_SERVICE_PORT");
        if (hs == NULL || ps == NULL) return -1;
        aegis_sock *k = aegis_sock_new(1);
        if (k == NULL) return -1;
        k->s = (SOCKET)(uintptr_t)_strtoi64(hs, NULL, 10);
        g_service_listener = k;
        g_service_port = atoi(ps);
        g_service_role = 1;
        return 1;
    }
#endif
    g_service_listener = aegis_tcp_listen("127.0.0.1", port);
    if (g_service_listener == NULL) return -2;
    g_service_port = (int)aegis_tcp_port(g_service_listener);
    if (g_thread_count != 1) {
        /* fork/CreateProcess supervision is unsafe alongside worker threads. */
        g_service_role = 2;
        return 2;
    }
#ifdef _WIN32
    g_service_role = 0;
    for (int i = 0; i < n; i++) {
        if (service_spawn_win() != 0) {
            fprintf(stderr, "AEGIS SUPERVISOR: failed to start worker\n");
        }
    }
    return 0;
#else
    for (int i = 0; i < n; i++) {
        if (service_fork_worker() == 1) return 1;
    }
    g_service_role = 0;
    return 0;
#endif
}

int64_t aegis_service_wait(void) {
    if (g_service_role != 0) return 0;
    int restarts = 0;
    time_t window = time(NULL);
#ifdef _WIN32
    SetConsoleCtrlHandler(service_ctrl_handler, TRUE);
    while (!g_service_stop && g_service_nprocs > 0) {
        DWORD r = WaitForMultipleObjects((DWORD)g_service_nprocs, g_service_procs, FALSE, 1000);
        if (r == WAIT_TIMEOUT) continue;
        DWORD idx = r - WAIT_OBJECT_0;
        if (r < WAIT_OBJECT_0 || idx >= (DWORD)g_service_nprocs) continue;
        DWORD code = 0;
        GetExitCodeProcess(g_service_procs[idx], &code);
        CloseHandle(g_service_procs[idx]);
        for (int i = (int)idx; i + 1 < g_service_nprocs; i++) g_service_procs[i] = g_service_procs[i + 1];
        g_service_nprocs--;
        if (g_service_stop) break;
        fprintf(stderr, "AEGIS SUPERVISOR: worker exited (%lu); restarting\n", (unsigned long)code);
        fflush(stderr);
        time_t now = time(NULL);
        if (now - window > 60) { window = now; restarts = 0; }
        if (++restarts > 10) {
            fprintf(stderr, "AEGIS SUPERVISOR: too many worker restarts; giving up\n");
            fflush(stderr);
            break;
        }
        Sleep(200);
        service_spawn_win();
    }
    for (int i = 0; i < g_service_nprocs; i++) {
        TerminateProcess(g_service_procs[i], 0);
        CloseHandle(g_service_procs[i]);
    }
    g_service_nprocs = 0;
    aegis_tcp_close_listener(g_service_listener);
    return 0;
#else
    signal(SIGINT, service_signal_handler);
    signal(SIGTERM, service_signal_handler);
    while (!g_service_stop) {
        int status = 0;
        pid_t p = waitpid(-1, &status, WNOHANG);
        if (p == 0) { usleep(100000); continue; }
        if (p < 0) { if (errno == EINTR) continue; break; }
        int slot = -1;
        for (int i = 0; i < g_service_npids; i++) {
            if (g_service_pids[i] == p) { slot = i; break; }
        }
        if (slot >= 0) {
            for (int i = slot; i + 1 < g_service_npids; i++) g_service_pids[i] = g_service_pids[i + 1];
            g_service_npids--;
        }
        if (g_service_stop) break;
        fprintf(stderr, "AEGIS SUPERVISOR: worker %ld exited (%d); restarting\n", (long)p, status);
        fflush(stderr);
        time_t now = time(NULL);
        if (now - window > 60) { window = now; restarts = 0; }
        if (++restarts > 10) {
            fprintf(stderr, "AEGIS SUPERVISOR: too many worker restarts; giving up\n");
            fflush(stderr);
            break;
        }
        usleep(200000);
        if (service_fork_worker() == 1) return 1;
    }
    for (int i = 0; i < g_service_npids; i++) kill(g_service_pids[i], SIGTERM);
    for (int i = 0; i < g_service_npids; i++) waitpid(g_service_pids[i], NULL, 0);
    g_service_npids = 0;
    aegis_tcp_close_listener(g_service_listener);
    return 0;
#endif
}

/* ------------------------------------------------------------------ */
/* MT7: mutex helpers for shared collections.                          */
/* ------------------------------------------------------------------ */

#ifdef _WIN32
#include <windows.h>
void *aegis_mutex_new(void) {
    CRITICAL_SECTION *cs = (CRITICAL_SECTION *)malloc(sizeof(CRITICAL_SECTION));
    if (cs == NULL) return NULL;
    InitializeCriticalSection(cs);
    return (void *)cs;
}

void aegis_mutex_lock(void *m) {
    if (m == NULL) return;
    EnterCriticalSection((CRITICAL_SECTION *)m);
}

void aegis_mutex_unlock(void *m) {
    if (m == NULL) return;
    LeaveCriticalSection((CRITICAL_SECTION *)m);
}

void aegis_mutex_free(void *m) {
    if (m == NULL) return;
    DeleteCriticalSection((CRITICAL_SECTION *)m);
    free(m);
}
#else
#include <pthread.h>
#include <stdlib.h>
void *aegis_mutex_new(void) {
    pthread_mutex_t *m = (pthread_mutex_t *)malloc(sizeof(pthread_mutex_t));
    if (m == NULL) return NULL;
    if (pthread_mutex_init(m, NULL) != 0) { free(m); return NULL; }
    return (void *)m;
}

void aegis_mutex_lock(void *m) {
    if (m == NULL) return;
    pthread_mutex_lock((pthread_mutex_t *)m);
}

void aegis_mutex_unlock(void *m) {
    if (m == NULL) return;
    pthread_mutex_unlock((pthread_mutex_t *)m);
}

void aegis_mutex_free(void *m) {
    if (m == NULL) return;
    pthread_mutex_destroy((pthread_mutex_t *)m);
    free(m);
}
#endif

/* ------------------------------------------------------------------ */
/* MT7: condition variable helpers for blocking channels.               */
/* ------------------------------------------------------------------ */

#ifdef _WIN32
void *aegis_cond_new(void) {
    CONDITION_VARIABLE *cv = (CONDITION_VARIABLE *)malloc(sizeof(CONDITION_VARIABLE));
    if (cv == NULL) return NULL;
    InitializeConditionVariable(cv);
    return (void *)cv;
}

void aegis_cond_wait(void *c, void *m) {
    if (c == NULL || m == NULL) return;
    SleepConditionVariableCS((CONDITION_VARIABLE *)c, (CRITICAL_SECTION *)m, INFINITE);
}

void aegis_cond_signal(void *c) {
    if (c == NULL) return;
    WakeConditionVariable((CONDITION_VARIABLE *)c);
}

void aegis_cond_broadcast(void *c) {
    if (c == NULL) return;
    WakeAllConditionVariable((CONDITION_VARIABLE *)c);
}

void aegis_cond_free(void *c) {
    if (c == NULL) return;
    free(c);
}
#else
#include <pthread.h>
#include <stdlib.h>
void *aegis_cond_new(void) {
    pthread_cond_t *cv = (pthread_cond_t *)malloc(sizeof(pthread_cond_t));
    if (cv == NULL) return NULL;
    if (pthread_cond_init(cv, NULL) != 0) { free(cv); return NULL; }
    return (void *)cv;
}

void aegis_cond_wait(void *c, void *m) {
    if (c == NULL || m == NULL) return;
    pthread_cond_wait((pthread_cond_t *)c, (pthread_mutex_t *)m);
}

void aegis_cond_signal(void *c) {
    if (c == NULL) return;
    pthread_cond_signal((pthread_cond_t *)c);
}

void aegis_cond_broadcast(void *c) {
    if (c == NULL) return;
    pthread_cond_broadcast((pthread_cond_t *)c);
}

void aegis_cond_free(void *c) {
    if (c == NULL) return;
    pthread_cond_destroy((pthread_cond_t *)c);
    free(c);
}
#endif

/* ------------------------------------------------------------------ */
/* Runtime ABI identity.                                               */
/* ------------------------------------------------------------------ */
#define AEGIS_RUNTIME_ABI_VERSION 3

int64_t aegis_runtime_abi_version(void) {
    return AEGIS_RUNTIME_ABI_VERSION;
}

const char *aegis_runtime_target(void) {
#ifdef _WIN32
    return "x86_64-pc-windows-msvc";
#else
    return "x86_64-unknown-linux-gnu";
#endif
}
