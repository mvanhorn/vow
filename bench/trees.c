#include <stdio.h>
#include <stdlib.h>
typedef struct Tree { struct Tree *l, *r; } Tree;
static Tree *make(int d) { Tree *t = malloc(sizeof *t); if (d == 0) { t->l = t->r = NULL; } else { t->l = make(d - 1); t->r = make(d - 1); } return t; }
static long long check(Tree *t) { return t->l ? 1 + check(t->l) + check(t->r) : 1; }
static void drop(Tree *t) { if (t->l) { drop(t->l); drop(t->r); } free(t); }
int main(void) { long long total = 0; for (int i = 0; i < 20; i++) { Tree *t = make(16); total += check(t); drop(t); } printf("%lld\n", total); return 0; }
