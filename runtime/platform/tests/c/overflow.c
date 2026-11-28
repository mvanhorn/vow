/* A stack overflow the compiled entry check cannot see (every frame is
   larger than the runtime's margin) must still report
   "panic: stack overflow" and exit with 101, through the runtime's guard
   fault handler. */
#include "vow_platform.h"

static int down(int n) {
    volatile char frame[1 << 20];
    frame[0] = (char)n;
    frame[sizeof frame - 1] = (char)n;
    return down(n + 1) + frame[0];
}

int main(void) {
    vow_rt_init();
    return down(0);
}
