#include <stdint.h>
#include <stdio.h>

extern int64_t aegis_add(int64_t a, int64_t b);
extern int64_t aegis_scale(int64_t x);
extern int64_t aegis_count(void);

int main(void) {
    if (aegis_add(20, 22) != 42) {
        printf("aegis_add failed\n");
        return 1;
    }
    if (aegis_scale(7) != 42) {
        printf("aegis_scale failed\n");
        return 2;
    }
    if (aegis_count() != 3) {
        printf("aegis_count failed\n");
        return 3;
    }
    printf("export lib OK\n");
    return 0;
}
