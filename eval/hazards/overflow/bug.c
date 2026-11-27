#include <stdio.h>
int main(void) {
    long long total = 9223372036854775000LL;
    for (int i = 0; i < 1000; i++) total += 1;
    printf("%lld\n", total);
    return 0;
}
