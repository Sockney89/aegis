#include <stdint.h>

/* I1 gate: an exact uint32_t boundary — no widening shim on either side. */
uint32_t aegis_width_u32(uint32_t x) {
    return x;
}