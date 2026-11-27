#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
/* Returns 0 on success, -1 on a bad port. */
static int parse_port(const char *s, long *out) {
    char *end;
    errno = 0;
    *out = strtol(s, &end, 10);
    return (errno || *end) ? -1 : 0;
}
int main(void) {
    long port;
    parse_port("80x", &port);
    printf("configured\n");
    return 0;
}
