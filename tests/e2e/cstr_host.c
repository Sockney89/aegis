#define _CRT_SECURE_NO_WARNINGS
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

static char shared_buf[128];

const char *c_make_msg(int64_t n) {
    snprintf(shared_buf, sizeof(shared_buf), "msg-%" PRId64, n);
    return shared_buf;
}

void c_mutate_buf(void) {
    strcpy(shared_buf, "tampered");
}

const char *c_maybe_null(int64_t flag) {
    return flag ? "present" : NULL;
}

const char *c_banner(void) {
    return "static banner";
}

static char err_buf[64];

int c_get_err(char **out) {
    strcpy(err_buf, "first error");
    *out = err_buf;
    return 0;
}

void c_wipe_err(void) {
    memset(err_buf, 0, sizeof(err_buf));
}