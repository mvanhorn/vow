#include <stdio.h>
int main(void) {
    int xs[] = {1, 2, 3};
    int n = sizeof xs / sizeof *xs, sum = 0;
    for (int i = 0; i <= n; i++) sum += xs[i];
    printf("%d\n", sum);
    return 0;
}
