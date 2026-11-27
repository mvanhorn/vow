#include <stdio.h>
#include <string.h>
/* Small open-addressing set; C has no standard map. */
#define CAP 16
static const char *slots[CAP];
static unsigned hash(const char *s) { unsigned h = 2166136261u; while (*s) { h ^= (unsigned char)*s++; h *= 16777619u; } return h; }
static void put(const char *k) { unsigned i = hash(k) % CAP; while (slots[i] && strcmp(slots[i], k)) i = (i + 1) % CAP; slots[i] = k; }
int main(void) {
    const char *ws[] = {"pear", "apple", "fig", "kiwi", "plum", "lime", "date", "nut"};
    for (int i = 0; i < 8; i++) put(ws[i]);
    int first = 1;
    for (int i = 0; i < CAP; i++) if (slots[i]) { printf(first ? "%s" : ",%s", slots[i]); first = 0; }
    printf("\n");
    return 0;
}
