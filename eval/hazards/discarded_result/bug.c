#include <ctype.h>
#include <stdio.h>
#include <string.h>
static char *trim(char *s) {
    while (isspace((unsigned char)*s)) s++;
    char *e = s + strlen(s);
    while (e > s && isspace((unsigned char)e[-1])) e--;
    *e = 0;
    return s;
}
int main(void) {
    char name[] = "  Ada  ";
    trim(name);
    printf("[%s]\n", name);
    return 0;
}
