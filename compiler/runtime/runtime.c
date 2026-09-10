#include <stdio.h>
#include <stdlib.h>

void aegis_assert_fail(const char *msg) {
    fprintf(stderr, "AEGIS ASSERT FAILED: %s\n", msg);
    fflush(stderr);
    abort();
}