#include <stdio.h>
#include <string.h>
struct entry { const char *name; int age; };
static struct entry users[] = {{"ann", 30}};
static int *lookup(const char *name) {
    for (size_t i = 0; i < sizeof users / sizeof *users; i++)
        if (strcmp(users[i].name, name) == 0) return &users[i].age;
    return NULL;
}
int main(void) {
    int *age = lookup("bob");
    printf("%d\n", *age + 1);
    return 0;
}
