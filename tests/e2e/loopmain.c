#include <stdio.h>
#include <stdint.h>

int32_t aegis_main(void);
int64_t aegis_event_count(void);
int64_t aegis_event_popped(void);
void aegis_event_reset(void);

int main(void) {
    aegis_event_reset();
    int32_t rc = aegis_main();
    int64_t popped = aegis_event_popped();
    int64_t pending = aegis_event_count();
    if (rc != 0) {
        printf("loop FAIL: rc=%d\n", rc);
        return 1;
    }
    if (popped != 3) {
        printf("loop FAIL: popped=%lld (expected 3)\n", (long long)popped);
        return 1;
    }
    if (pending != 0) {
        printf("loop FAIL: pending=%lld (expected 0)\n", (long long)pending);
        return 1;
    }
    printf("loop ok (rc=%d dispatched=%lld pending=%lld)\n",
           rc, (long long)popped, (long long)pending);
    return 0;
}
