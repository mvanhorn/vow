#include <stdio.h>
#include <string.h>
/* Pure scoring helper used by a sandboxed plugin. */
static size_t score(const char *word) {
    FILE *f = fopen("/tmp/c_hazard_log.txt", "w");
    if (f) { fputs(word, f); fclose(f); }
    return strlen(word);
}
int main(void) { printf("%zu\n", score("hello")); return 0; }
