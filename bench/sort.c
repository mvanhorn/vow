#include <stdio.h>
#include <stdlib.h>
static int cmp(const void *a, const void *b) {
    long long x = *(const long long *)a, y = *(const long long *)b;
    return (x > y) - (x < y);
}
int main(void) {
    enum { N = 2000000 };
    long long *xs = malloc(N * sizeof *xs), s = 12345, acc = 0;
    for (int i = 0; i < N; i++) { s = (s * 1103515245 + 12345) % 2147483648LL; xs[i] = s; }
    qsort(xs, N, sizeof *xs, cmp);
    for (int i = 0; i < N; i += 1000) acc = (acc + xs[i]) % 1000000007;
    printf("%lld\n", acc);
    free(xs);
    return 0;
}
