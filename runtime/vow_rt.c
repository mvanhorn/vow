/* Vow runtime. Prepended to every generated program.
 *
 * Memory model: heap objects (strings, lists, maps, closures, boxed enums)
 * carry a reference count. Values are copied by retaining; mutation goes
 * through vow_*_unique, which copies when the count is above one. There are
 * no user-visible references, so cycles cannot form.
 */
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <math.h>
#include <errno.h>
#include <time.h>
#include <unistd.h>
#include <sys/wait.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <dirent.h>

typedef uint8_t VowUnit;
#define VOW_IMMORTAL INT64_MIN

static const char *vow_caller = 0;
static const char *vow_test_name = 0;

__attribute__((noreturn, cold)) static void vow_panic_at(const char *msg, const char *loc) {
    fflush(stdout);
    fprintf(stderr, "panic: %s\n", msg);
    if (loc) fprintf(stderr, "  at %s\n", loc);
    exit(101);
}
__attribute__((noreturn, cold)) static void vow_panic_c(const char *msg) { vow_panic_at(msg, vow_caller); }

static void *vow_alloc(size_t n) {
    void *p = malloc(n ? n : 1);
    if (!p) vow_panic_c("out of memory");
    return p;
}
static void *vow_realloc(void *p, size_t n) {
    void *q = realloc(p, n ? n : 1);
    if (!q) vow_panic_c("out of memory");
    return q;
}

/* ------------------------------------------------------------------ strings */

typedef struct VowStr {
    int64_t rc;
    int64_t len;
    char data[];
} VowStr;

typedef struct VowTI VowTI;
struct VowTI {
    int64_t size;
    void (*retain)(void *);
    void (*release)(void *);
    bool (*eq)(const void *, const void *);
    int64_t (*cmp)(const void *, const void *);
    int64_t (*hash)(const void *);
    VowStr *(*show)(const void *);
    const char *name;
};

static inline void vow_str_retain(VowStr *s) {
    if (s->rc != VOW_IMMORTAL) s->rc++;
}
/* Short strings come from two size-class free lists (32 and 64 bytes),
 * which avoids most malloc/free traffic for keys, words and numbers. */
typedef struct VowFree { struct VowFree *next; } VowFree;
static VowFree *vow_str_pool[2];
static int vow_str_pool_n[2];
static inline int vow_str_class(int64_t len) {
    size_t total = sizeof(VowStr) + (size_t)len + 1;
    return total <= 32 ? 0 : total <= 64 ? 1 : -1;
}
static inline VowStr *vow_str_alloc(int64_t len) {
    int c = vow_str_class(len);
    if (c >= 0) {
        VowFree *f = vow_str_pool[c];
        if (f) {
            vow_str_pool[c] = f->next;
            vow_str_pool_n[c]--;
            return (VowStr *)f;
        }
        return vow_alloc(c == 0 ? 32 : 64);
    }
    return vow_alloc(sizeof(VowStr) + len + 1);
}
static inline void vow_str_free(VowStr *s) {
    int c = vow_str_class(s->len);
    if (c >= 0 && vow_str_pool_n[c] < 65536) {
        VowFree *f = (VowFree *)s;
        f->next = vow_str_pool[c];
        vow_str_pool[c] = f;
        vow_str_pool_n[c]++;
        return;
    }
    free(s);
}
static inline void vow_str_release(VowStr *s) {
    if (s->rc != VOW_IMMORTAL && --s->rc == 0) vow_str_free(s);
}
static VowStr *vow_str_new(const char *p, int64_t n) {
    VowStr *s = vow_str_alloc(n);
    s->rc = 1;
    s->len = n;
    if (n) memcpy(s->data, p, n);
    s->data[n] = 0;
    return s;
}
static VowStr *vow_str_cstr(const char *p) { return vow_str_new(p, (int64_t)strlen(p)); }
#define VOW_STR_LIT(name, lit) static struct { int64_t rc; int64_t len; char data[sizeof(lit)]; } name = {VOW_IMMORTAL, sizeof(lit) - 1, lit}

static bool vow_str_eq(VowStr *a, VowStr *b) { return a == b || (a->len == b->len && memcmp(a->data, b->data, a->len) == 0); }
static int64_t vow_str_cmp(VowStr *a, VowStr *b) {
    int64_t n = a->len < b->len ? a->len : b->len;
    int c = memcmp(a->data, b->data, n);
    if (c) return c < 0 ? -1 : 1;
    return a->len < b->len ? -1 : a->len > b->len ? 1 : 0;
}
static int64_t vow_hash_bytes(const char *p, int64_t n) {
    uint64_t h = 1469598103934665603ull;
    for (int64_t i = 0; i < n; i++) { h ^= (uint8_t)p[i]; h *= 1099511628211ull; }
    return (int64_t)(h & 0x7fffffffffffffffull);
}
static inline int64_t vow_hash_int(int64_t x) {
    uint64_t z = (uint64_t)x + 0x9e3779b97f4a7c15ull;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
    return (int64_t)((z ^ (z >> 31)) & 0x7fffffffffffffffull);
}

/* string builder */
typedef struct { char *p; int64_t len, cap; } VowSB;
static void vow_sb_reserve(VowSB *b, int64_t extra) {
    if (b->len + extra + 1 > b->cap) {
        int64_t nc = b->cap ? b->cap * 2 : 32;
        while (nc < b->len + extra + 1) nc *= 2;
        b->p = vow_realloc(b->p, nc);
        b->cap = nc;
    }
}
static void vow_sb_push(VowSB *b, const char *p, int64_t n) {
    vow_sb_reserve(b, n);
    memcpy(b->p + b->len, p, n);
    b->len += n;
}
static void vow_sb_push_str(VowSB *b, VowStr *s) { vow_sb_push(b, s->data, s->len); }
static void vow_sb_push_str_owned(VowSB *b, VowStr *s) { vow_sb_push(b, s->data, s->len); vow_str_release(s); }
static void vow_sb_push_int(VowSB *b, int64_t x) {
    char tmp[32];
    int n = snprintf(tmp, sizeof tmp, "%lld", (long long)x);
    vow_sb_push(b, tmp, n);
}
static void vow_fmt_float(char *tmp, size_t cap, double x) {
    if (isnan(x)) { snprintf(tmp, cap, "NaN"); return; }
    if (isinf(x)) { snprintf(tmp, cap, x > 0 ? "inf" : "-inf"); return; }
    if (x == floor(x) && fabs(x) < 1e16) { snprintf(tmp, cap, "%.1f", x); return; }
    for (int prec = 1; prec <= 17; prec++) {
        snprintf(tmp, cap, "%.*g", prec, x);
        if (strtod(tmp, 0) == x) return;
    }
}
static void vow_sb_push_float(VowSB *b, double x) {
    char tmp[64];
    vow_fmt_float(tmp, sizeof tmp, x);
    vow_sb_push(b, tmp, (int64_t)strlen(tmp));
}
static void vow_sb_push_quoted(VowSB *b, VowStr *s) {
    vow_sb_push(b, "\"", 1);
    for (int64_t i = 0; i < s->len; i++) {
        char c = s->data[i];
        switch (c) {
        case '"': vow_sb_push(b, "\\\"", 2); break;
        case '\\': vow_sb_push(b, "\\\\", 2); break;
        case '\n': vow_sb_push(b, "\\n", 2); break;
        case '\t': vow_sb_push(b, "\\t", 2); break;
        case '\r': vow_sb_push(b, "\\r", 2); break;
        default:
            if ((uint8_t)c < 0x20) {
                char t[8];
                snprintf(t, sizeof t, "\\u%04x", c);
                vow_sb_push(b, t, 6);
            } else vow_sb_push(b, &c, 1);
        }
    }
    vow_sb_push(b, "\"", 1);
}
static VowStr *vow_sb_finish(VowSB *b) {
    VowStr *s = vow_str_new(b->p ? b->p : "", b->len);
    free(b->p);
    return s;
}

/* ------------------------------------------------------------------ scalars */

static inline int64_t vow_add(int64_t a, int64_t b) {
    int64_t r;
    if (__builtin_add_overflow(a, b, &r)) vow_panic_c("integer overflow in `+`");
    return r;
}
static inline int64_t vow_sub(int64_t a, int64_t b) {
    int64_t r;
    if (__builtin_sub_overflow(a, b, &r)) vow_panic_c("integer overflow in `-`");
    return r;
}
static inline int64_t vow_mul(int64_t a, int64_t b) {
    int64_t r;
    if (__builtin_mul_overflow(a, b, &r)) vow_panic_c("integer overflow in `*`");
    return r;
}
static inline int64_t vow_div(int64_t a, int64_t b) {
    if (b == 0) vow_panic_c("division by zero");
    if (a == INT64_MIN && b == -1) vow_panic_c("integer overflow in `/`");
    return a / b;
}
static inline int64_t vow_rem(int64_t a, int64_t b) {
    if (b == 0) vow_panic_c("remainder by zero");
    if (b == -1) return 0;
    return a % b;
}
static inline int64_t vow_neg(int64_t a) {
    if (a == INT64_MIN) vow_panic_c("integer overflow in negation");
    return -a;
}
static inline int64_t vow_shl(int64_t a, int64_t b) {
    if (b < 0 || b > 63) vow_panic_c("shift amount out of range 0..63");
    return (int64_t)((uint64_t)a << b);
}
static inline int64_t vow_shr(int64_t a, int64_t b) {
    if (b < 0 || b > 63) vow_panic_c("shift amount out of range 0..63");
    return a >> b;
}
static inline int64_t vow_cmp_int(int64_t a, int64_t b) { return a < b ? -1 : a > b ? 1 : 0; }
static inline int64_t vow_cmp_float(double a, double b) { return a < b ? -1 : a > b ? 1 : 0; }

/* type infos for scalars and strings */
static bool ti_int_eq(const void *a, const void *b) { return *(const int64_t *)a == *(const int64_t *)b; }
static int64_t ti_int_cmp(const void *a, const void *b) { return vow_cmp_int(*(const int64_t *)a, *(const int64_t *)b); }
static int64_t ti_int_hash(const void *a) { return vow_hash_int(*(const int64_t *)a); }
static VowStr *ti_int_show(const void *a) {
    char t[24];
    int64_t x = *(const int64_t *)a;
    uint64_t u = x < 0 ? (uint64_t)0 - (uint64_t)x : (uint64_t)x;
    char *p = t + sizeof t;
    do { *--p = (char)('0' + u % 10); u /= 10; } while (u);
    if (x < 0) *--p = '-';
    return vow_str_new(p, (int64_t)(t + sizeof t - p));
}
static const VowTI vow_ti_Int = {8, 0, 0, ti_int_eq, ti_int_cmp, ti_int_hash, ti_int_show, "Int"};

static bool ti_float_eq(const void *a, const void *b) { return *(const double *)a == *(const double *)b; }
static int64_t ti_float_cmp(const void *a, const void *b) { return vow_cmp_float(*(const double *)a, *(const double *)b); }
static int64_t ti_float_hash(const void *a) {
    double d = *(const double *)a;
    if (d == 0) d = 0;
    int64_t bits;
    memcpy(&bits, &d, 8);
    return vow_hash_int(bits);
}
static VowStr *ti_float_show(const void *a) {
    char t[64];
    vow_fmt_float(t, sizeof t, *(const double *)a);
    return vow_str_cstr(t);
}
static const VowTI vow_ti_Float = {8, 0, 0, ti_float_eq, ti_float_cmp, ti_float_hash, ti_float_show, "Float"};

static bool ti_bool_eq(const void *a, const void *b) { return *(const bool *)a == *(const bool *)b; }
static int64_t ti_bool_cmp(const void *a, const void *b) { return vow_cmp_int(*(const bool *)a, *(const bool *)b); }
static int64_t ti_bool_hash(const void *a) { return *(const bool *)a ? 1231 : 1237; }
static VowStr *ti_bool_show(const void *a) { return vow_str_cstr(*(const bool *)a ? "true" : "false"); }
static const VowTI vow_ti_Bool = {sizeof(bool), 0, 0, ti_bool_eq, ti_bool_cmp, ti_bool_hash, ti_bool_show, "Bool"};

static bool ti_unit_eq(const void *a, const void *b) { (void)a; (void)b; return true; }
static int64_t ti_unit_cmp(const void *a, const void *b) { (void)a; (void)b; return 0; }
static int64_t ti_unit_hash(const void *a) { (void)a; return 0; }
static VowStr *ti_unit_show(const void *a) { (void)a; return vow_str_cstr("()"); }
static const VowTI vow_ti_Unit = {sizeof(VowUnit), 0, 0, ti_unit_eq, ti_unit_cmp, ti_unit_hash, ti_unit_show, "()"};

static void ti_str_retain(void *a) { vow_str_retain(*(VowStr **)a); }
static void ti_str_release(void *a) { vow_str_release(*(VowStr **)a); }
static bool ti_str_eq(const void *a, const void *b) { return vow_str_eq(*(VowStr *const *)a, *(VowStr *const *)b); }
static int64_t ti_str_cmp(const void *a, const void *b) { return vow_str_cmp(*(VowStr *const *)a, *(VowStr *const *)b); }
static int64_t ti_str_hash(const void *a) {
    VowStr *s = *(VowStr *const *)a;
    return vow_hash_bytes(s->data, s->len);
}
static VowStr *ti_str_show(const void *a) {
    VowSB b = {0};
    vow_sb_push_quoted(&b, *(VowStr *const *)a);
    return vow_sb_finish(&b);
}
static const VowTI vow_ti_Str = {sizeof(VowStr *), ti_str_retain, ti_str_release, ti_str_eq, ti_str_cmp, ti_str_hash, ti_str_show, "Str"};

/* ------------------------------------------------------------------ lists */

typedef struct VowList {
    int64_t rc;
    int64_t len, cap;
    const VowTI *ti;
    char *data;
} VowList;

static VowList *vow_list_new(const VowTI *ti, int64_t cap) {
    VowList *l = vow_alloc(sizeof(VowList));
    l->rc = 1;
    l->len = 0;
    l->cap = cap;
    l->ti = ti;
    l->data = cap ? vow_alloc(cap * ti->size) : 0;
    return l;
}
static inline void vow_list_retain(VowList *l) { l->rc++; }
static void vow_list_release(VowList *l) {
    if (--l->rc == 0) {
        if (l->ti->release)
            for (int64_t i = 0; i < l->len; i++) l->ti->release(l->data + i * l->ti->size);
        free(l->data);
        free(l);
    }
}
static VowList *vow_list_clone(VowList *l, int64_t cap) {
    if (cap < l->len) cap = l->len;
    VowList *n = vow_list_new(l->ti, cap);
    if (l->len) memcpy(n->data, l->data, l->len * l->ti->size);
    n->len = l->len;
    if (l->ti->retain)
        for (int64_t i = 0; i < n->len; i++) l->ti->retain(n->data + i * l->ti->size);
    return n;
}
/* Make *lp uniquely owned so it can be mutated in place. */
static inline VowList *vow_list_unique(VowList **lp) {
    VowList *l = *lp;
    if (l->rc != 1) {
        VowList *n = vow_list_clone(l, l->len);
        vow_list_release(l);
        *lp = n;
        return n;
    }
    return l;
}
static void vow_list_grow(VowList *l, int64_t need) {
    if (need > l->cap) {
        int64_t nc = l->cap ? l->cap * 2 : 4;
        while (nc < need) nc *= 2;
        l->data = vow_realloc(l->data, nc * l->ti->size);
        l->cap = nc;
    }
}
__attribute__((noreturn, cold)) static void vow_index_oob(int64_t i, int64_t len) {
    char m[128];
    snprintf(m, sizeof m, "index %lld out of bounds for length %lld", (long long)i, (long long)len);
    vow_panic_c(m);
}
static inline void *vow_list_at(VowList *l, int64_t i) {
    if ((uint64_t)i >= (uint64_t)l->len) vow_index_oob(i, l->len);
    return l->data + i * l->ti->size;
}
static inline void *vow_list_at_mut(VowList **lp, int64_t i) {
    VowList *l = vow_list_unique(lp);
    if ((uint64_t)i >= (uint64_t)l->len) vow_index_oob(i, l->len);
    return l->data + i * l->ti->size;
}
/* push takes ownership of *x (moves the bytes in). */
static inline void vow_list_push_move(VowList **lp, const void *x) {
    VowList *l = vow_list_unique(lp);
    vow_list_grow(l, l->len + 1);
    memcpy(l->data + l->len * l->ti->size, x, l->ti->size);
    l->len++;
}
/* extern-facing push: borrows x and retains it. */
static void vow_list_push(VowList **lp, const void *x, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    vow_list_grow(l, l->len + 1);
    char *dst = l->data + l->len * l->ti->size;
    memcpy(dst, x, l->ti->size);
    if (l->ti->retain) l->ti->retain(dst);
    l->len++;
}
static int64_t vow_list_len(VowList *l, const VowTI *ti) { (void)ti; return l->len; }
static void vow_list_get(VowList *l, int64_t i, const VowTI *ti, void *out) {
    (void)ti;
    void *p = vow_list_at(l, i);
    memcpy(out, p, l->ti->size);
    if (l->ti->retain) l->ti->retain(out);
}
static void vow_list_set(VowList **lp, int64_t i, const void *x, const VowTI *ti) {
    (void)ti;
    void *p = vow_list_at_mut(lp, i);
    VowList *l = *lp;
    if (l->ti->release) l->ti->release(p);
    memcpy(p, x, l->ti->size);
    if (l->ti->retain) l->ti->retain(p);
}
static void vow_list_pop(VowList **lp, const VowTI *ti, void *out) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    if (l->len == 0) vow_panic_c("pop from an empty list");
    l->len--;
    memcpy(out, l->data + l->len * l->ti->size, l->ti->size);
}
static void vow_list_insert(VowList **lp, int64_t i, const void *x, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    if (i < 0 || i > l->len) vow_index_oob(i, l->len);
    vow_list_grow(l, l->len + 1);
    int64_t sz = l->ti->size;
    memmove(l->data + (i + 1) * sz, l->data + i * sz, (l->len - i) * sz);
    memcpy(l->data + i * sz, x, sz);
    if (l->ti->retain) l->ti->retain(l->data + i * sz);
    l->len++;
}
static void vow_list_remove_at(VowList **lp, int64_t i, const VowTI *ti, void *out) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    if ((uint64_t)i >= (uint64_t)l->len) vow_index_oob(i, l->len);
    int64_t sz = l->ti->size;
    memcpy(out, l->data + i * sz, sz);
    memmove(l->data + i * sz, l->data + (i + 1) * sz, (l->len - i - 1) * sz);
    l->len--;
}
static void vow_list_clear(VowList **lp, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    if (l->ti->release)
        for (int64_t i = 0; i < l->len; i++) l->ti->release(l->data + i * l->ti->size);
    l->len = 0;
}
static void vow_list_truncate(VowList **lp, int64_t n, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    if (n < 0) n = 0;
    if (n >= l->len) return;
    if (l->ti->release)
        for (int64_t i = n; i < l->len; i++) l->ti->release(l->data + i * l->ti->size);
    l->len = n;
}
static VowList *vow_list_slice(VowList *l, int64_t lo, int64_t hi, const VowTI *ti) {
    (void)ti;
    if (lo < 0 || hi > l->len || lo > hi) {
        char m[160];
        snprintf(m, sizeof m, "slice %lld..%lld out of bounds for length %lld", (long long)lo, (long long)hi, (long long)l->len);
        vow_panic_c(m);
    }
    VowList *n = vow_list_new(l->ti, hi - lo);
    int64_t sz = l->ti->size;
    if (hi > lo) memcpy(n->data, l->data + lo * sz, (hi - lo) * sz);
    n->len = hi - lo;
    if (l->ti->retain)
        for (int64_t i = 0; i < n->len; i++) l->ti->retain(n->data + i * sz);
    return n;
}
static VowList *vow_list_concat(VowList *a, VowList *b) {
    VowList *n = vow_list_clone(a, a->len + b->len);
    int64_t sz = a->ti->size;
    if (b->len) memcpy(n->data + a->len * sz, b->data, b->len * sz);
    if (a->ti->retain)
        for (int64_t i = 0; i < b->len; i++) a->ti->retain(n->data + (a->len + i) * sz);
    n->len = a->len + b->len;
    return n;
}
static void vow_list_append(VowList **lp, VowList *b, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    vow_list_grow(l, l->len + b->len);
    int64_t sz = l->ti->size;
    if (b->len) memcpy(l->data + l->len * sz, b->data, b->len * sz);
    if (l->ti->retain)
        for (int64_t i = 0; i < b->len; i++) l->ti->retain(l->data + (l->len + i) * sz);
    l->len += b->len;
}
static void vow_list_reverse(VowList **lp, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    int64_t sz = l->ti->size;
    char tmp[256];
    char *t = sz <= 256 ? tmp : vow_alloc(sz);
    for (int64_t i = 0, j = l->len - 1; i < j; i++, j--) {
        memcpy(t, l->data + i * sz, sz);
        memcpy(l->data + i * sz, l->data + j * sz, sz);
        memcpy(l->data + j * sz, t, sz);
    }
    if (t != tmp) free(t);
}
static VowList *vow_list_repeat(const void *x, int64_t n, const VowTI *ti) {
    if (n < 0) vow_panic_c("negative repeat count");
    VowList *l = vow_list_new(ti, n);
    for (int64_t i = 0; i < n; i++) {
        memcpy(l->data + i * ti->size, x, ti->size);
        if (ti->retain) ti->retain(l->data + i * ti->size);
    }
    l->len = n;
    return l;
}
static const VowTI *vow_sort_ti;
static int vow_sort_cmp(const void *a, const void *b) { return (int)vow_sort_ti->cmp(a, b); }
static void vow_merge_sort(char *a, char *tmp, int64_t n, int64_t sz, const VowTI *ti) {
    if (n < 2) return;
    if (n <= 16) {
        for (int64_t i = 1; i < n; i++)
            for (int64_t j = i; j > 0 && ti->cmp(a + (j - 1) * sz, a + j * sz) > 0; j--) {
                memcpy(tmp, a + j * sz, sz);
                memcpy(a + j * sz, a + (j - 1) * sz, sz);
                memcpy(a + (j - 1) * sz, tmp, sz);
            }
        return;
    }
    int64_t m = n / 2;
    vow_merge_sort(a, tmp, m, sz, ti);
    vow_merge_sort(a + m * sz, tmp, n - m, sz, ti);
    int64_t i = 0, j = m, k = 0;
    while (i < m && j < n) {
        if (ti->cmp(a + j * sz, a + i * sz) < 0) memcpy(tmp + (k++) * sz, a + (j++) * sz, sz);
        else memcpy(tmp + (k++) * sz, a + (i++) * sz, sz);
    }
    while (i < m) memcpy(tmp + (k++) * sz, a + (i++) * sz, sz);
    while (j < n) memcpy(tmp + (k++) * sz, a + (j++) * sz, sz);
    memcpy(a, tmp, n * sz);
}
/* LSD radix sort on int64 (8 passes of 8 bits, sign bit flipped). */
static void vow_sort_ints(int64_t *a, int64_t n) {
    if (n < 64) {
        for (int64_t i = 1; i < n; i++) {
            int64_t x = a[i], j = i - 1;
            while (j >= 0 && a[j] > x) { a[j + 1] = a[j]; j--; }
            a[j + 1] = x;
        }
        return;
    }
    uint64_t *src = (uint64_t *)a, *buf = vow_alloc(n * sizeof(uint64_t)), *dst = buf;
    for (int64_t i = 0; i < n; i++) src[i] ^= 0x8000000000000000ULL;
    for (int shift = 0; shift < 64; shift += 8) {
        int64_t count[257] = {0};
        for (int64_t i = 0; i < n; i++) count[((src[i] >> shift) & 0xff) + 1]++;
        if (count[((src[0] >> shift) & 0xff) + 1] == n) continue; /* all equal in this byte */
        for (int b = 0; b < 256; b++) count[b + 1] += count[b];
        for (int64_t i = 0; i < n; i++) dst[count[(src[i] >> shift) & 0xff]++] = src[i];
        uint64_t *t = src; src = dst; dst = t;
    }
    if (src != (uint64_t *)a) memcpy(a, src, n * sizeof(uint64_t));
    for (int64_t i = 0; i < n; i++) ((uint64_t *)a)[i] ^= 0x8000000000000000ULL;
    free(buf);
}
static void vow_list_sort(VowList **lp, const VowTI *ti) {
    (void)ti;
    VowList *l = vow_list_unique(lp);
    if (l->len < 2) return;
    if (l->ti == &vow_ti_Int) {
        vow_sort_ints((int64_t *)l->data, l->len); /* ints: stability is irrelevant */
        return;
    }
    char *tmp = vow_alloc(l->len * l->ti->size);
    vow_merge_sort(l->data, tmp, l->len, l->ti->size, l->ti);
    free(tmp);
}
static bool vow_list_eq(VowList *a, VowList *b) {
    if (a == b) return true;
    if (a->len != b->len) return false;
    for (int64_t i = 0; i < a->len; i++)
        if (!a->ti->eq(a->data + i * a->ti->size, b->data + i * a->ti->size)) return false;
    return true;
}
static int64_t vow_list_cmp(VowList *a, VowList *b) {
    int64_t n = a->len < b->len ? a->len : b->len;
    for (int64_t i = 0; i < n; i++) {
        int64_t c = a->ti->cmp(a->data + i * a->ti->size, b->data + i * a->ti->size);
        if (c) return c;
    }
    return vow_cmp_int(a->len, b->len);
}
static int64_t vow_list_hash(VowList *a) {
    int64_t h = 7;
    for (int64_t i = 0; i < a->len; i++) h = vow_hash_int(h * 31 + a->ti->hash(a->data + i * a->ti->size));
    return h;
}
static VowStr *vow_list_show(VowList *a) {
    VowSB b = {0};
    vow_sb_push(&b, "[", 1);
    for (int64_t i = 0; i < a->len; i++) {
        if (i) vow_sb_push(&b, ", ", 2);
        vow_sb_push_str_owned(&b, a->ti->show(a->data + i * a->ti->size));
    }
    vow_sb_push(&b, "]", 1);
    return vow_sb_finish(&b);
}
static bool vow_list_contains(VowList *l, const void *x, const VowTI *ti) {
    (void)ti;
    for (int64_t i = 0; i < l->len; i++)
        if (l->ti->eq(l->data + i * l->ti->size, x)) return true;
    return false;
}
static int64_t vow_list_index_of(VowList *l, const void *x, const VowTI *ti) {
    (void)ti;
    for (int64_t i = 0; i < l->len; i++)
        if (l->ti->eq(l->data + i * l->ti->size, x)) return i;
    return -1;
}
static VowStr *vow_list_join(VowList *l, VowStr *sep) {
    VowSB b = {0};
    for (int64_t i = 0; i < l->len; i++) {
        if (i) vow_sb_push_str(&b, sep);
        vow_sb_push_str(&b, ((VowStr **)l->data)[i]);
    }
    return vow_sb_finish(&b);
}

/* ------------------------------------------------------------------ maps (ordered) */

typedef struct VowMap {
    int64_t rc;
    int64_t len, cap; /* entries */
    const VowTI *kti, *vti;
    int64_t esz, voff;
    char *entries;
    int32_t *index; /* -1 empty, else entry idx */
    int64_t icap;
} VowMap;

static VowMap *vow_map_new(const VowTI *kti, const VowTI *vti) {
    VowMap *m = vow_alloc(sizeof(VowMap));
    m->rc = 1;
    m->len = 0;
    m->cap = 0;
    m->kti = kti;
    m->vti = vti;
    int64_t al = 8;
    m->voff = (kti->size + al - 1) / al * al;
    m->esz = (m->voff + vti->size + al - 1) / al * al;
    if (m->esz == 0) m->esz = 8;
    m->entries = 0;
    m->index = 0;
    m->icap = 0;
    return m;
}
static inline void vow_map_retain(VowMap *m) { m->rc++; }
static void vow_map_release(VowMap *m) {
    if (--m->rc == 0) {
        for (int64_t i = 0; i < m->len; i++) {
            char *e = m->entries + i * m->esz;
            if (m->kti->release) m->kti->release(e);
            if (m->vti->release) m->vti->release(e + m->voff);
        }
        free(m->entries);
        free(m->index);
        free(m);
    }
}
static void vow_map_reindex(VowMap *m, int64_t icap) {
    free(m->index);
    m->icap = icap;
    m->index = vow_alloc(icap * sizeof(int32_t));
    for (int64_t i = 0; i < icap; i++) m->index[i] = -1;
    for (int64_t i = 0; i < m->len; i++) {
        uint64_t h = (uint64_t)m->kti->hash(m->entries + i * m->esz);
        int64_t s = h & (icap - 1);
        while (m->index[s] != -1) s = (s + 1) & (icap - 1);
        m->index[s] = (int32_t)i;
    }
}
static VowMap *vow_map_clone(VowMap *m) {
    VowMap *n = vow_alloc(sizeof(VowMap));
    *n = *m;
    n->rc = 1;
    n->cap = m->len;
    n->entries = m->len ? vow_alloc(m->len * m->esz) : 0;
    if (m->len) memcpy(n->entries, m->entries, m->len * m->esz);
    for (int64_t i = 0; i < n->len; i++) {
        char *e = n->entries + i * n->esz;
        if (n->kti->retain) n->kti->retain(e);
        if (n->vti->retain) n->vti->retain(e + n->voff);
    }
    n->index = 0;
    n->icap = 0;
    if (m->icap) {
        n->icap = m->icap;
        n->index = vow_alloc(m->icap * sizeof(int32_t));
        memcpy(n->index, m->index, m->icap * sizeof(int32_t));
    }
    return n;
}
static inline VowMap *vow_map_unique(VowMap **mp) {
    VowMap *m = *mp;
    if (m->rc != 1) {
        VowMap *n = vow_map_clone(m);
        vow_map_release(m);
        *mp = n;
        return n;
    }
    return m;
}
static int64_t vow_map_find(VowMap *m, const void *k) {
    if (!m->icap) return -1;
    uint64_t h = (uint64_t)m->kti->hash(k);
    int64_t s = h & (m->icap - 1);
    while (m->index[s] != -1) {
        int32_t i = m->index[s];
        if (m->kti->eq(m->entries + i * m->esz, k)) return i;
        s = (s + 1) & (m->icap - 1);
    }
    return -1;
}
/* Insert or replace; borrows k and v (retains them). */
static void vow_map_insert(VowMap **mp, const void *k, const void *v, const VowTI *kt, const VowTI *vt) {
    (void)kt; (void)vt;
    VowMap *m = vow_map_unique(mp);
    int64_t i = vow_map_find(m, k);
    if (i >= 0) {
        char *e = m->entries + i * m->esz;
        if (m->vti->release) m->vti->release(e + m->voff);
        memcpy(e + m->voff, v, m->vti->size);
        if (m->vti->retain) m->vti->retain(e + m->voff);
        return;
    }
    if (m->len + 1 > m->cap) {
        m->cap = m->cap ? m->cap * 2 : 8;
        m->entries = vow_realloc(m->entries, m->cap * m->esz);
    }
    char *e = m->entries + m->len * m->esz;
    memcpy(e, k, m->kti->size);
    if (m->kti->retain) m->kti->retain(e);
    memcpy(e + m->voff, v, m->vti->size);
    if (m->vti->retain) m->vti->retain(e + m->voff);
    m->len++;
    if (m->len * 2 > m->icap) vow_map_reindex(m, m->icap ? m->icap * 2 : 16);
    else {
        uint64_t h = (uint64_t)m->kti->hash(e);
        int64_t s = h & (m->icap - 1);
        while (m->index[s] != -1) s = (s + 1) & (m->icap - 1);
        m->index[s] = (int32_t)(m->len - 1);
    }
}
/* Insert taking ownership of k and v (used by literals). */
static void vow_map_insert_move(VowMap **mp, void *k, void *v) {
    VowMap *m = *mp;
    vow_map_insert(mp, k, v, 0, 0);
    if (m->kti->release) m->kti->release(k);
    if (m->vti->release) m->vti->release(v);
}
static int64_t vow_map_len(VowMap *m, const VowTI *kt, const VowTI *vt) { (void)kt; (void)vt; return m->len; }
static bool vow_map_contains(VowMap *m, const void *k, const VowTI *kt, const VowTI *vt) { (void)kt; (void)vt; return vow_map_find(m, k) >= 0; }
static void *vow_map_at(VowMap *m, const void *k) {
    int64_t i = vow_map_find(m, k);
    if (i < 0) {
        VowStr *ks = m->kti->show(k);
        char msg[256];
        snprintf(msg, sizeof msg, "key %.*s not found in map", (int)(ks->len > 200 ? 200 : ks->len), ks->data);
        vow_panic_c(msg);
    }
    return m->entries + i * m->esz + m->voff;
}
static void *vow_map_at_mut(VowMap **mp, const void *k) {
    vow_map_unique(mp);
    return vow_map_at(*mp, k);
}
/* get with presence flag; copies (retains) the value into out */
static bool vow_map_lookup(VowMap *m, const void *k, void *out) {
    int64_t i = vow_map_find(m, k);
    if (i < 0) return false;
    char *v = m->entries + i * m->esz + m->voff;
    memcpy(out, v, m->vti->size);
    if (m->vti->retain) m->vti->retain(out);
    return true;
}
static bool vow_map_remove(VowMap **mp, const void *k, const VowTI *kt, const VowTI *vt) {
    (void)kt; (void)vt;
    if (vow_map_find(*mp, k) < 0) return false;
    VowMap *m = vow_map_unique(mp);
    int64_t i = vow_map_find(m, k);
    char *e = m->entries + i * m->esz;
    if (m->kti->release) m->kti->release(e);
    if (m->vti->release) m->vti->release(e + m->voff);
    memmove(e, e + m->esz, (m->len - i - 1) * m->esz);
    m->len--;
    vow_map_reindex(m, m->icap);
    return true;
}
static void vow_map_clear(VowMap **mp, const VowTI *kt, const VowTI *vt) {
    (void)kt; (void)vt;
    VowMap *m = vow_map_unique(mp);
    for (int64_t i = 0; i < m->len; i++) {
        char *e = m->entries + i * m->esz;
        if (m->kti->release) m->kti->release(e);
        if (m->vti->release) m->vti->release(e + m->voff);
    }
    m->len = 0;
    if (m->icap) vow_map_reindex(m, m->icap);
}
static VowList *vow_map_keys(VowMap *m, const VowTI *kt, const VowTI *vt) {
    (void)kt; (void)vt;
    VowList *l = vow_list_new(m->kti, m->len);
    for (int64_t i = 0; i < m->len; i++) {
        memcpy(l->data + i * m->kti->size, m->entries + i * m->esz, m->kti->size);
        if (m->kti->retain) m->kti->retain(l->data + i * m->kti->size);
    }
    l->len = m->len;
    return l;
}
static VowList *vow_map_values(VowMap *m, const VowTI *kt, const VowTI *vt) {
    (void)kt; (void)vt;
    VowList *l = vow_list_new(m->vti, m->len);
    for (int64_t i = 0; i < m->len; i++) {
        memcpy(l->data + i * m->vti->size, m->entries + i * m->esz + m->voff, m->vti->size);
        if (m->vti->retain) m->vti->retain(l->data + i * m->vti->size);
    }
    l->len = m->len;
    return l;
}
static bool vow_map_eq(VowMap *a, VowMap *b) {
    if (a == b) return true;
    if (a->len != b->len) return false;
    for (int64_t i = 0; i < a->len; i++) {
        char *e = a->entries + i * a->esz;
        int64_t j = vow_map_find(b, e);
        if (j < 0) return false;
        if (!a->vti->eq(e + a->voff, b->entries + j * b->esz + b->voff)) return false;
    }
    return true;
}
static int64_t vow_map_hash(VowMap *a) {
    int64_t h = 0; /* order-independent */
    for (int64_t i = 0; i < a->len; i++) {
        char *e = a->entries + i * a->esz;
        h ^= vow_hash_int(a->kti->hash(e) * 31 + a->vti->hash(e + a->voff));
    }
    return h;
}
static VowStr *vow_map_show(VowMap *a, bool is_set) {
    VowSB b = {0};
    if (is_set) vow_sb_push(&b, "Set{", 4);
    else vow_sb_push(&b, "{", 1);
    for (int64_t i = 0; i < a->len; i++) {
        if (i) vow_sb_push(&b, ", ", 2);
        char *e = a->entries + i * a->esz;
        vow_sb_push_str_owned(&b, a->kti->show(e));
        if (!is_set) {
            vow_sb_push(&b, ": ", 2);
            vow_sb_push_str_owned(&b, a->vti->show(e + a->voff));
        }
    }
    vow_sb_push(&b, "}", 1);
    return vow_sb_finish(&b);
}
/* sets are maps with unit values */
static VowMap *vow_set_new(const VowTI *t) { return vow_map_new(t, &vow_ti_Unit); }
static void vow_set_add(VowMap **mp, const void *k, const VowTI *t) {
    (void)t;
    VowUnit u = 0;
    vow_map_insert(mp, k, &u, 0, 0);
}
static bool vow_set_contains(VowMap *m, const void *k, const VowTI *t) { (void)t; return vow_map_find(m, k) >= 0; }
static bool vow_set_remove(VowMap **mp, const void *k, const VowTI *t) { (void)t; return vow_map_remove(mp, k, 0, 0); }
static int64_t vow_set_len(VowMap *m, const VowTI *t) { (void)t; return m->len; }
static VowList *vow_set_to_list(VowMap *m, const VowTI *t) { (void)t; return vow_map_keys(m, 0, 0); }
static VowMap *vow_list_to_set(VowList *l, const VowTI *t) {
    (void)t;
    VowMap *m = vow_set_new(l->ti);
    for (int64_t i = 0; i < l->len; i++) vow_set_add(&m, l->data + i * l->ti->size, 0);
    return m;
}

/* ------------------------------------------------------------------ closures */

typedef struct VowClosure VowClosure;
struct VowClosure {
    int64_t rc;
    void *fn;
    void (*drop)(VowClosure *);
};
static inline void vow_clo_retain(VowClosure *c) {
    if (c->rc != VOW_IMMORTAL) c->rc++;
}
static inline void vow_clo_release(VowClosure *c) {
    if (c->rc != VOW_IMMORTAL && --c->rc == 0) {
        if (c->drop) c->drop(c);
        free(c);
    }
}
static void ti_clo_retain(void *a) { vow_clo_retain(*(VowClosure **)a); }
static void ti_clo_release(void *a) { vow_clo_release(*(VowClosure **)a); }
static VowStr *ti_clo_show(const void *a) { (void)a; return vow_str_cstr("<fn>"); }

/* ------------------------------------------------------------------ Str methods */

static int64_t vow_str_len(VowStr *s) { return s->len; }
static VowStr *vow_str_concat(VowStr *a, VowStr *b) {
    VowStr *s = vow_str_alloc(a->len + b->len);
    s->rc = 1;
    s->len = a->len + b->len;
    memcpy(s->data, a->data, a->len);
    memcpy(s->data + a->len, b->data, b->len);
    s->data[s->len] = 0;
    return s;
}
static VowStr *vow_str_slice(VowStr *s, int64_t lo, int64_t hi) {
    if (lo < 0 || hi > s->len || lo > hi) {
        char m[160];
        snprintf(m, sizeof m, "string slice %lld..%lld out of bounds for length %lld", (long long)lo, (long long)hi, (long long)s->len);
        vow_panic_c(m);
    }
    if (lo < s->len && ((uint8_t)s->data[lo] & 0xC0) == 0x80) vow_panic_c("string slice does not start on a character boundary");
    if (hi < s->len && ((uint8_t)s->data[hi] & 0xC0) == 0x80) vow_panic_c("string slice does not end on a character boundary");
    return vow_str_new(s->data + lo, hi - lo);
}
static int64_t vow_str_find(VowStr *s, VowStr *sub) {
    if (sub->len == 0) return 0;
    if (sub->len > s->len) return -1;
    for (int64_t i = 0; i + sub->len <= s->len; i++)
        if (s->data[i] == sub->data[0] && memcmp(s->data + i, sub->data, sub->len) == 0) return i;
    return -1;
}
static bool vow_str_contains(VowStr *s, VowStr *sub) { return vow_str_find(s, sub) >= 0; }
static bool vow_str_starts_with(VowStr *s, VowStr *p) { return p->len <= s->len && memcmp(s->data, p->data, p->len) == 0; }
static bool vow_str_ends_with(VowStr *s, VowStr *p) { return p->len <= s->len && memcmp(s->data + s->len - p->len, p->data, p->len) == 0; }
static VowList *vow_str_split(VowStr *s, VowStr *sep) {
    VowList *l = vow_list_new(&vow_ti_Str, 4);
    if (sep->len == 0) {
        for (int64_t i = 0; i < s->len;) {
            int64_t j = i + 1;
            while (j < s->len && ((uint8_t)s->data[j] & 0xC0) == 0x80) j++;
            VowStr *p = vow_str_new(s->data + i, j - i);
            vow_list_push_move(&l, &p);
            i = j;
        }
        return l;
    }
    int64_t start = 0;
    for (int64_t i = 0; i + sep->len <= s->len;) {
        if (memcmp(s->data + i, sep->data, sep->len) == 0) {
            VowStr *p = vow_str_new(s->data + start, i - start);
            vow_list_push_move(&l, &p);
            i += sep->len;
            start = i;
        } else i++;
    }
    VowStr *p = vow_str_new(s->data + start, s->len - start);
    vow_list_push_move(&l, &p);
    return l;
}
static VowList *vow_str_lines(VowStr *s) {
    VowList *l = vow_list_new(&vow_ti_Str, 4);
    int64_t start = 0;
    for (int64_t i = 0; i < s->len; i++) {
        if (s->data[i] == '\n') {
            int64_t end = i;
            if (end > start && s->data[end - 1] == '\r') end--;
            VowStr *p = vow_str_new(s->data + start, end - start);
            vow_list_push_move(&l, &p);
            start = i + 1;
        }
    }
    if (start < s->len) {
        VowStr *p = vow_str_new(s->data + start, s->len - start);
        vow_list_push_move(&l, &p);
    }
    return l;
}
static VowList *vow_str_words(VowStr *s) {
    VowList *l = vow_list_new(&vow_ti_Str, 4);
    int64_t i = 0;
    while (i < s->len) {
        while (i < s->len && (s->data[i] == ' ' || s->data[i] == '\t' || s->data[i] == '\n' || s->data[i] == '\r')) i++;
        int64_t st = i;
        while (i < s->len && !(s->data[i] == ' ' || s->data[i] == '\t' || s->data[i] == '\n' || s->data[i] == '\r')) i++;
        if (i > st) {
            VowStr *p = vow_str_new(s->data + st, i - st);
            vow_list_push_move(&l, &p);
        }
    }
    return l;
}
static VowList *vow_str_chars(VowStr *s) {
    VowStr empty = {VOW_IMMORTAL, 0};
    return vow_str_split(s, &empty);
}
static VowList *vow_str_bytes(VowStr *s) {
    VowList *l = vow_list_new(&vow_ti_Int, s->len);
    for (int64_t i = 0; i < s->len; i++) ((int64_t *)l->data)[i] = (uint8_t)s->data[i];
    l->len = s->len;
    return l;
}
static int64_t vow_str_byte_at(VowStr *s, int64_t i) {
    if ((uint64_t)i >= (uint64_t)s->len) vow_index_oob(i, s->len);
    return (uint8_t)s->data[i];
}
static int64_t vow_str_char_count(VowStr *s) {
    int64_t n = 0;
    for (int64_t i = 0; i < s->len; i++)
        if (((uint8_t)s->data[i] & 0xC0) != 0x80) n++;
    return n;
}
static int is_ws(char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r'; }
static VowStr *vow_str_trim(VowStr *s) {
    int64_t a = 0, b = s->len;
    while (a < b && is_ws(s->data[a])) a++;
    while (b > a && is_ws(s->data[b - 1])) b--;
    return vow_str_new(s->data + a, b - a);
}
static VowStr *vow_str_trim_start(VowStr *s) {
    int64_t a = 0;
    while (a < s->len && is_ws(s->data[a])) a++;
    return vow_str_new(s->data + a, s->len - a);
}
static VowStr *vow_str_trim_end(VowStr *s) {
    int64_t b = s->len;
    while (b > 0 && is_ws(s->data[b - 1])) b--;
    return vow_str_new(s->data, b);
}
static VowStr *vow_str_to_upper(VowStr *s) {
    VowStr *r = vow_str_new(s->data, s->len);
    for (int64_t i = 0; i < r->len; i++)
        if (r->data[i] >= 'a' && r->data[i] <= 'z') r->data[i] -= 32;
    return r;
}
static VowStr *vow_str_to_lower(VowStr *s) {
    VowStr *r = vow_str_new(s->data, s->len);
    for (int64_t i = 0; i < r->len; i++)
        if (r->data[i] >= 'A' && r->data[i] <= 'Z') r->data[i] += 32;
    return r;
}
static VowStr *vow_str_replace(VowStr *s, VowStr *from, VowStr *to) {
    if (from->len == 0) { vow_str_retain(s); return s; }
    VowSB b = {0};
    int64_t i = 0;
    while (i < s->len) {
        if (i + from->len <= s->len && memcmp(s->data + i, from->data, from->len) == 0) {
            vow_sb_push_str(&b, to);
            i += from->len;
        } else {
            vow_sb_push(&b, s->data + i, 1);
            i++;
        }
    }
    return vow_sb_finish(&b);
}
static VowStr *vow_str_repeat(VowStr *s, int64_t n) {
    if (n < 0) vow_panic_c("negative repeat count");
    VowSB b = {0};
    for (int64_t i = 0; i < n; i++) vow_sb_push_str(&b, s);
    return vow_sb_finish(&b);
}
static int64_t vow_str_parse_int(VowStr *s, bool *ok) {
    *ok = false;
    if (s->len == 0 || s->len > 30) return 0;
    char buf[40];
    memcpy(buf, s->data, s->len);
    buf[s->len] = 0;
    char *end;
    errno = 0;
    long long v = strtoll(buf, &end, 10);
    if (errno || *end || end == buf || buf[0] == ' ' || buf[0] == '+') return 0;
    *ok = true;
    return v;
}
static double vow_str_parse_float(VowStr *s, bool *ok) {
    *ok = false;
    if (s->len == 0 || s->len > 60) return 0;
    char buf[64];
    memcpy(buf, s->data, s->len);
    buf[s->len] = 0;
    char *end;
    double v = strtod(buf, &end);
    if (*end || end == buf || buf[0] == ' ') return 0;
    *ok = true;
    return v;
}
static VowStr *vow_str_from_byte(int64_t b) {
    if (b < 0 || b > 255) vow_panic_c("byte value out of range 0..255");
    char c = (char)b;
    return vow_str_new(&c, 1);
}
static VowStr *vow_str_from_code(int64_t cp) {
    char buf[4];
    int n;
    if (cp < 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)) vow_panic_c("invalid Unicode code point");
    if (cp < 0x80) { buf[0] = (char)cp; n = 1; }
    else if (cp < 0x800) { buf[0] = (char)(0xC0 | (cp >> 6)); buf[1] = (char)(0x80 | (cp & 0x3F)); n = 2; }
    else if (cp < 0x10000) { buf[0] = (char)(0xE0 | (cp >> 12)); buf[1] = (char)(0x80 | ((cp >> 6) & 0x3F)); buf[2] = (char)(0x80 | (cp & 0x3F)); n = 3; }
    else { buf[0] = (char)(0xF0 | (cp >> 18)); buf[1] = (char)(0x80 | ((cp >> 12) & 0x3F)); buf[2] = (char)(0x80 | ((cp >> 6) & 0x3F)); buf[3] = (char)(0x80 | (cp & 0x3F)); n = 4; }
    return vow_str_new(buf, n);
}
static int64_t vow_str_code_at(VowStr *s, int64_t i) {
    if ((uint64_t)i >= (uint64_t)s->len) vow_index_oob(i, s->len);
    uint8_t c = (uint8_t)s->data[i];
    if (c < 0x80) return c;
    int n = c >= 0xF0 ? 3 : c >= 0xE0 ? 2 : 1;
    int64_t cp = c & (0x3F >> n);
    for (int k = 1; k <= n && i + k < s->len; k++) cp = (cp << 6) | ((uint8_t)s->data[i + k] & 0x3F);
    return cp;
}
static VowStr *vow_str_quote(VowStr *s) { return ti_str_show(&s); }
static int64_t vow_str_hash(VowStr *s) { return vow_hash_bytes(s->data, s->len); }

/* ------------------------------------------------------------------ numbers */

static double vow_int_to_float(int64_t x) { return (double)x; }
static int64_t vow_float_to_int(double x) {
    if (isnan(x) || x >= 9.2233720368547758e18 || x < -9.2233720368547758e18) vow_panic_c("float value out of Int range");
    return (int64_t)x;
}
static int64_t vow_int_abs(int64_t x) { return x < 0 ? vow_neg(x) : x; }
static int64_t vow_int_pow(int64_t b, int64_t e) {
    if (e < 0) vow_panic_c("negative exponent in Int.pow");
    int64_t r = 1;
    while (e) {
        if (e & 1) r = vow_mul(r, b);
        e >>= 1;
        if (e) b = vow_mul(b, b);
    }
    return r;
}
static VowStr *vow_int_to_str(int64_t x) { return ti_int_show(&x); }
static VowStr *vow_float_to_str(double x) { return ti_float_show(&x); }
static VowStr *vow_float_fixed(double x, int64_t d) {
    char t[512];
    if (d < 0 || d > 100) vow_panic_c("decimals out of range 0..100");
    snprintf(t, sizeof t, "%.*f", (int)d, x);
    return vow_str_cstr(t);
}
static double vow_float_sqrt(double x) { return sqrt(x); }
static double vow_float_abs(double x) { return fabs(x); }
static double vow_float_floor(double x) { return floor(x); }
static double vow_float_ceil(double x) { return ceil(x); }
static double vow_float_round(double x) { return round(x); }
static double vow_float_pow(double x, double y) { return pow(x, y); }
static double vow_float_ln(double x) { return log(x); }
static double vow_float_exp(double x) { return exp(x); }
static double vow_float_sin(double x) { return sin(x); }
static double vow_float_cos(double x) { return cos(x); }
static double vow_float_tan(double x) { return tan(x); }
static double vow_float_atan2(double y, double x) { return atan2(y, x); }
static bool vow_float_is_nan(double x) { return isnan(x); }
static bool vow_float_is_finite(double x) { return isfinite(x); }
static int64_t vow_float_hash(double x) { return ti_float_hash(&x); }
static int64_t vow_int_hash(int64_t x) { return vow_hash_int(x); }

/* ------------------------------------------------------------------ io, fs, env, time, rand, proc */

static int vow_argc;
static char **vow_argv;

static VowUnit vow_print_str(VowStr *s) {
    fwrite(s->data, 1, s->len, stdout);
    fputc('\n', stdout);
    return 0;
}
static VowUnit vow_write_str(VowStr *s) {
    fwrite(s->data, 1, s->len, stdout);
    return 0;
}
static VowUnit vow_eprint_str(VowStr *s) {
    fflush(stdout);
    fwrite(s->data, 1, s->len, stderr);
    fputc('\n', stderr);
    return 0;
}
static VowUnit vow_flush(void) { fflush(stdout); return 0; }
__attribute__((noreturn)) static void vow_panic_str(VowStr *s) {
    char *m = vow_alloc(s->len + 1);
    memcpy(m, s->data, s->len);
    m[s->len] = 0;
    vow_panic_c(m);
}
static VowStr *vow_read_line(bool *ok) {
    VowSB b = {0};
    int c;
    *ok = false;
    while ((c = getchar()) != EOF) {
        *ok = true;
        if (c == '\n') break;
        char ch = (char)c;
        vow_sb_push(&b, &ch, 1);
    }
    if (b.len && b.p[b.len - 1] == '\r') b.len--;
    return vow_sb_finish(&b);
}
static VowStr *vow_read_all(void) {
    VowSB b = {0};
    char buf[65536];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, stdin)) > 0) vow_sb_push(&b, buf, (int64_t)n);
    return vow_sb_finish(&b);
}
static char *vow_cpath(VowStr *s) {
    char *p = vow_alloc(s->len + 1);
    memcpy(p, s->data, s->len);
    p[s->len] = 0;
    return p;
}
static VowStr *vow_errno_str(const char *what, VowStr *path) {
    VowSB b = {0};
    vow_sb_push(&b, what, (int64_t)strlen(what));
    vow_sb_push(&b, " ", 1);
    vow_sb_push_str(&b, path);
    vow_sb_push(&b, ": ", 2);
    const char *e = strerror(errno);
    vow_sb_push(&b, e, (int64_t)strlen(e));
    return vow_sb_finish(&b);
}
/* fs functions return the content or an error message, with *ok set */
static VowStr *vow_fs_read(VowStr *path, bool *ok) {
    char *p = vow_cpath(path);
    FILE *f = fopen(p, "rb");
    free(p);
    if (!f) { *ok = false; return vow_errno_str("cannot read", path); }
    VowSB b = {0};
    char buf[65536];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, f)) > 0) vow_sb_push(&b, buf, (int64_t)n);
    fclose(f);
    *ok = true;
    return vow_sb_finish(&b);
}
static VowStr *vow_fs_write(VowStr *path, VowStr *data, bool append, bool *ok) {
    char *p = vow_cpath(path);
    FILE *f = fopen(p, append ? "ab" : "wb");
    free(p);
    if (!f) { *ok = false; return vow_errno_str("cannot write", path); }
    fwrite(data->data, 1, data->len, f);
    fclose(f);
    *ok = true;
    return vow_str_new("", 0);
}
static bool vow_fs_exists(VowStr *path) {
    char *p = vow_cpath(path);
    struct stat st;
    bool r = stat(p, &st) == 0;
    free(p);
    return r;
}
static bool vow_fs_is_dir(VowStr *path) {
    char *p = vow_cpath(path);
    struct stat st;
    bool r = stat(p, &st) == 0 && S_ISDIR(st.st_mode);
    free(p);
    return r;
}
static VowList *vow_fs_list_dir(VowStr *path, bool *ok) {
    char *p = vow_cpath(path);
    DIR *d = opendir(p);
    free(p);
    VowList *l = vow_list_new(&vow_ti_Str, 8);
    if (!d) { *ok = false; return l; }
    struct dirent *e;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        VowStr *s = vow_str_cstr(e->d_name);
        vow_list_push_move(&l, &s);
    }
    closedir(d);
    vow_list_sort(&l, 0);
    *ok = true;
    return l;
}
static VowStr *vow_fs_remove(VowStr *path, bool *ok) {
    char *p = vow_cpath(path);
    int r = remove(p);
    free(p);
    if (r) { *ok = false; return vow_errno_str("cannot remove", path); }
    *ok = true;
    return vow_str_new("", 0);
}
static VowStr *vow_fs_mkdir(VowStr *path, bool *ok) {
    char *p = vow_cpath(path);
    int r = mkdir(p, 0777);
    free(p);
    if (r && errno != EEXIST) { *ok = false; return vow_errno_str("cannot create directory", path); }
    *ok = true;
    return vow_str_new("", 0);
}
static VowList *vow_env_args(void) {
    VowList *l = vow_list_new(&vow_ti_Str, vow_argc);
    for (int i = 0; i < vow_argc; i++) {
        VowStr *s = vow_str_cstr(vow_argv[i]);
        vow_list_push_move(&l, &s);
    }
    return l;
}
static VowStr *vow_env_get(VowStr *name, bool *ok) {
    char *n = vow_cpath(name);
    const char *v = getenv(n);
    free(n);
    *ok = v != 0;
    return vow_str_cstr(v ? v : "");
}
static int64_t vow_time_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}
static int64_t vow_time_mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}
static VowUnit vow_time_sleep_ms(int64_t ms) {
    if (ms <= 0) return 0;
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000};
    nanosleep(&ts, 0);
    return 0;
}
static uint64_t vow_rng_state = 0;
static uint64_t vow_rng_next(void) {
    if (!vow_rng_state) {
        const char *seed = getenv("VOW_SEED");
        vow_rng_state = seed ? (uint64_t)strtoull(seed, 0, 10) * 2654435761ull + 1 : (uint64_t)vow_time_mono_ns() ^ (uint64_t)getpid();
    }
    uint64_t z = (vow_rng_state += 0x9e3779b97f4a7c15ull);
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
    return z ^ (z >> 31);
}
static int64_t vow_rand_int(int64_t lo, int64_t hi) {
    if (hi <= lo) vow_panic_c("rand.int needs lo < hi");
    uint64_t span = (uint64_t)hi - (uint64_t)lo;
    return lo + (int64_t)(vow_rng_next() % span);
}
static double vow_rand_float(void) { return (double)(vow_rng_next() >> 11) / 9007199254740992.0; }
static VowUnit vow_rand_seed(int64_t s) { vow_rng_state = (uint64_t)s * 2654435761ull + 1; return 0; }
__attribute__((noreturn)) static void vow_proc_exit(int64_t code) {
    fflush(stdout);
    exit((int)code);
}
/* Run a command; returns exit code (or -1) and captures stdout. */
static int64_t vow_proc_run(VowStr *cmd, VowList *args, VowStr **out) {
    int pipefd[2];
    if (pipe(pipefd)) { *out = vow_str_cstr(strerror(errno)); return -1; }
    fflush(stdout);
    pid_t pid = fork();
    if (pid < 0) { *out = vow_str_cstr(strerror(errno)); return -1; }
    if (pid == 0) {
        dup2(pipefd[1], 1);
        close(pipefd[0]);
        close(pipefd[1]);
        char **argv = vow_alloc((args->len + 2) * sizeof(char *));
        argv[0] = vow_cpath(cmd);
        for (int64_t i = 0; i < args->len; i++) argv[i + 1] = vow_cpath(((VowStr **)args->data)[i]);
        argv[args->len + 1] = 0;
        execvp(argv[0], argv);
        fprintf(stderr, "cannot run %s: %s\n", argv[0], strerror(errno));
        _exit(127);
    }
    close(pipefd[1]);
    VowSB b = {0};
    char buf[65536];
    ssize_t n;
    while ((n = read(pipefd[0], buf, sizeof buf)) > 0) vow_sb_push(&b, buf, n);
    close(pipefd[0]);
    int status;
    waitpid(pid, &status, 0);
    *out = vow_sb_finish(&b);
    return WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}

/* ------------------------------------------------------------------ tests */

typedef void (*VowTestFn)(void);
static int vow_run_tests(int n, const char **names, VowTestFn *fns, const char *filter) {
    int passed = 0, failed = 0, skipped = 0;
    for (int i = 0; i < n; i++) {
        if (filter && !strstr(names[i], filter)) { skipped++; continue; }
        fflush(stdout);
        fflush(stderr);
        int errpipe[2];
        if (pipe(errpipe)) { perror("pipe"); return 2; }
        pid_t pid = fork();
        if (pid == 0) {
            close(errpipe[0]);
            dup2(errpipe[1], 2);
            vow_test_name = names[i];
            fns[i]();
            fflush(stdout);
            _exit(0);
        }
        close(errpipe[1]);
        VowSB err = {0};
        char buf[4096];
        ssize_t r;
        while ((r = read(errpipe[0], buf, sizeof buf)) > 0) vow_sb_push(&err, buf, r);
        close(errpipe[0]);
        int st;
        waitpid(pid, &st, 0);
        if (WIFEXITED(st) && WEXITSTATUS(st) == 0) {
            passed++;
            printf("ok    %s\n", names[i]);
        } else {
            failed++;
            printf("FAIL  %s\n", names[i]);
            if (err.len) {
                vow_sb_push(&err, "", 0);
                err.p[err.len] = 0;
                /* indent stderr */
                char *line = err.p;
                while (line && *line) {
                    char *nl = strchr(line, '\n');
                    if (nl) *nl = 0;
                    printf("      %s\n", line);
                    line = nl ? nl + 1 : 0;
                }
            } else if (WIFSIGNALED(st)) {
                printf("      killed by signal %d\n", WTERMSIG(st));
            }
        }
        free(err.p);
    }
    printf("\n%d passed, %d failed", passed, failed);
    if (skipped) printf(", %d filtered out", skipped);
    printf("\n");
    return failed ? 1 : 0;
}

/* ------------------------------------------------------------------ generic type infos */

static void ti_list_retain(void *a) { vow_list_retain(*(VowList **)a); }
static void ti_list_release(void *a) { vow_list_release(*(VowList **)a); }
static bool ti_list_eq(const void *a, const void *b) { return vow_list_eq(*(VowList *const *)a, *(VowList *const *)b); }
static int64_t ti_list_cmp(const void *a, const void *b) { return vow_list_cmp(*(VowList *const *)a, *(VowList *const *)b); }
static int64_t ti_list_hash(const void *a) { return vow_list_hash(*(VowList *const *)a); }
static VowStr *ti_list_show(const void *a) { return vow_list_show(*(VowList *const *)a); }
static const VowTI vow_ti_List = {sizeof(VowList *), ti_list_retain, ti_list_release, ti_list_eq, ti_list_cmp, ti_list_hash, ti_list_show, "List"};

static void ti_map_retain(void *a) { vow_map_retain(*(VowMap **)a); }
static void ti_map_release(void *a) { vow_map_release(*(VowMap **)a); }
static bool ti_map_eq(const void *a, const void *b) { return vow_map_eq(*(VowMap *const *)a, *(VowMap *const *)b); }
static int64_t ti_map_cmp(const void *a, const void *b) { (void)a; (void)b; return 0; }
static int64_t ti_map_hash(const void *a) { return vow_map_hash(*(VowMap *const *)a); }
static VowStr *ti_map_show(const void *a) { return vow_map_show(*(VowMap *const *)a, false); }
static VowStr *ti_set_show(const void *a) { return vow_map_show(*(VowMap *const *)a, true); }
static const VowTI vow_ti_Map = {sizeof(VowMap *), ti_map_retain, ti_map_release, ti_map_eq, ti_map_cmp, ti_map_hash, ti_map_show, "Map"};
static const VowTI vow_ti_Set = {sizeof(VowMap *), ti_map_retain, ti_map_release, ti_map_eq, ti_map_cmp, ti_map_hash, ti_set_show, "Set"};
static const VowTI vow_ti_Fn = {sizeof(VowClosure *), ti_clo_retain, ti_clo_release, 0, 0, 0, ti_clo_show, "fn"};
static VowStr *vow_bool_to_str(bool b) { return vow_str_cstr(b ? "true" : "false"); }
