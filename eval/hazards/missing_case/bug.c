#include <stdio.h>
enum status { ACTIVE, SUSPENDED, CLOSED };
static int fee(enum status s) {
    switch (s) {
    case ACTIVE: return 0;
    case SUSPENDED: return 5;
    }
    return 0;
}
int main(void) { printf("%d\n", fee(CLOSED)); return 0; }
