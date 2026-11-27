#include <stdio.h>
#include <stdlib.h>
int main(void) {
    int *original = malloc(3 * sizeof *original);
    original[0] = 1; original[1] = 2; original[2] = 3;
    int *draft = original;
    draft[0] = 99;
    printf("%d\n", original[0]);
    return 0;
}
