#include <stdio.h>
#include <stdlib.h>
#include <string.h>
/* Open-addressing string map; C has no standard hash map. */
typedef struct { char *k; long long v; } Slot;
static Slot *tab; static size_t cap = 16, len = 0;
static unsigned long long hash(const char *s) { unsigned long long h = 1469598103934665603ULL; while (*s) { h ^= (unsigned char)*s++; h *= 1099511628211ULL; } return h; }
static Slot *find(Slot *t, size_t c, const char *k) { size_t i = hash(k) & (c - 1); while (t[i].k && strcmp(t[i].k, k)) i = (i + 1) & (c - 1); return &t[i]; }
static void grow(void) {
    size_t nc = cap * 2; Slot *nt = calloc(nc, sizeof *nt);
    for (size_t i = 0; i < cap; i++) if (tab[i].k) *find(nt, nc, tab[i].k) = tab[i];
    free(tab); tab = nt; cap = nc;
}
int main(void) {
    tab = calloc(cap, sizeof *tab);
    long long s = 7; char buf[32];
    for (int i = 0; i < 1000000; i++) {
        s = (s * 1103515245 + 12345) % 2147483648LL;
        snprintf(buf, sizeof buf, "w%lld", s % 5000);
        Slot *e = find(tab, cap, buf);
        if (!e->k) { e->k = strdup(buf); e->v = 0; if (++len * 2 > cap) { grow(); e = find(tab, cap, buf); } }
        e->v++;
    }
    const char *best = ""; long long bestn = 0;
    for (size_t i = 0; i < cap; i++) if (tab[i].k && (tab[i].v > bestn || (tab[i].v == bestn && strcmp(tab[i].k, best) < 0))) { best = tab[i].k; bestn = tab[i].v; }
    printf("%zu %s %lld\n", len, best, bestn);
    return 0;
}
