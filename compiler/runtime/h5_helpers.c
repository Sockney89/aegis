/* ------------------------------------------------------------------ */
/* H5: module verification (SHA-256) + swap audit log.                  */
/* ------------------------------------------------------------------ */

#ifdef _WIN32
#include <wincrypt.h>
#pragma comment(lib, "crypt32.lib")

static int sha256_file(const char *path, unsigned char *out) {
    if (path == NULL || out == NULL) return -1;
    FILE *f = fopen(path, "rb");
    if (f == NULL) return -1;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    rewind(f);
    if (sz < 0) { fclose(f); return -1; }
    unsigned char *buf = (sz > 0) ? (unsigned char *)malloc((size_t)sz) : NULL;
    if (sz > 0 && (buf == NULL || fread(buf, 1, (size_t)sz, f) != (size_t)sz)) {
        free(buf); fclose(f); return -1;
    }
    fclose(f);
    HCRYPTPROV prov = 0;
    HCRYPTHASH hash = 0;
    if (!CryptAcquireContextA(&prov, NULL, NULL, PROV_RSA_AES, CRYPT_VERIFYCONTEXT)) {
        free(buf); return -1;
    }
    if (!CryptCreateHash(prov, CALG_SHA_256, 0, 0, &hash)) {
        CryptReleaseContext(prov, 0); free(buf); return -1;
    }
    if (sz > 0 && !CryptHashData(hash, buf, (DWORD)sz, 0)) {
        CryptDestroyHash(hash); CryptReleaseContext(prov, 0); free(buf); return -1;
    }
    DWORD len = 32;
    if (!CryptGetHashParam(hash, HP_HASHVAL, out, &len, 0)) {
        CryptDestroyHash(hash); CryptReleaseContext(prov, 0); free(buf); return -1;
    }
    CryptDestroyHash(hash);
    CryptReleaseContext(prov, 0);
    free(buf);
    return 0;
}
#else
#include <dlfcn.h>

static void *g_crypto = NULL;
static int (*g_SHA256_Init)(void *) = NULL;
static int (*g_SHA256_Update)(void *, const void *, size_t) = NULL;
static int (*g_SHA256_Final)(unsigned char *, void *) = NULL;

static int sha256_crypto_ready(void) {
    if (g_crypto != NULL) return g_crypto != (void *)-1;
    g_crypto = dlopen("libcrypto.so.3", RTLD_NOW | RTLD_LOCAL);
    if (g_crypto == NULL) g_crypto = dlopen("libcrypto.so.1.1", RTLD_NOW | RTLD_LOCAL);
    if (g_crypto == NULL) g_crypto = dlopen("libcrypto.so", RTLD_NOW | RTLD_LOCAL);
    if (g_crypto == NULL) { g_crypto = (void *)-1; return 0; }
    g_SHA256_Init = (int (*)(void *))dlsym(g_crypto, "SHA256_Init");
    g_SHA256_Update = (int (*)(void *, const void *, size_t))dlsym(g_crypto, "SHA256_Update");
    g_SHA256_Final = (int (*)(unsigned char *, void *))dlsym(g_crypto, "SHA256_Final");
    if (g_SHA256_Init == NULL || g_SHA256_Update == NULL || g_SHA256_Final == NULL) {
        g_crypto = (void *)-1; return 0;
    }
    return 1;
}

#define SHA256_CTX_SIZE 112

static int sha256_file(const char *path, unsigned char *out) {
    if (path == NULL || out == NULL) return -1;
    if (!sha256_crypto_ready()) return -1;
    FILE *f = fopen(path, "rb");
    if (f == NULL) return -1;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    rewind(f);
    if (sz < 0) { fclose(f); return -1; }
    unsigned char *buf = (sz > 0) ? (unsigned char *)malloc((size_t)sz) : NULL;
    if (sz > 0 && (buf == NULL || fread(buf, 1, (size_t)sz, f) != (size_t)sz)) {
        free(buf); fclose(f); return -1;
    }
    fclose(f);
    unsigned char ctx[SHA256_CTX_SIZE];
    memset(ctx, 0, sizeof(ctx));
    g_SHA256_Init(ctx);
    if (sz > 0) g_SHA256_Update(ctx, buf, (size_t)sz);
    g_SHA256_Final(out, ctx);
    free(buf);
    return 0;
}
#endif

int64_t aegis_sha256_file(const char *path, char *out_hex) {
    if (path == NULL || out_hex == NULL) return -1;
    unsigned char hash[32];
    if (sha256_file(path, hash) != 0) return -1;
    static const char hex[] = "0123456789abcdef";
    for (int i = 0; i < 32; i++) {
        out_hex[i*2] = hex[hash[i] >> 4];
        out_hex[i*2+1] = hex[hash[i] & 0x0f];
    }
    out_hex[64] = '\0';
    return 0;
}

int64_t aegis_module_verify(const char *path) {
    if (path == NULL || path[0] == '\0') return -1;
    size_t plen = strlen(path);
    char *sigpath = (char *)malloc(plen + 5);
    if (sigpath == NULL) return -1;
    memcpy(sigpath, path, plen);
    memcpy(sigpath + plen, ".sig", 5);
    FILE *f = fopen(sigpath, "r");
    free(sigpath);
    if (f == NULL) return -1;
    char expected[65];
    if (fgets(expected, sizeof(expected), f) == NULL) {
        fclose(f); return -1;
    }
    fclose(f);
    size_t el = strlen(expected);
    while (el > 0 && (expected[el-1] == '\n' || expected[el-1] == '\r' || expected[el-1] == ' ')) {
        expected[--el] = '\0';
    }
    if (el != 64) return -1;
    char actual[65];
    if (aegis_sha256_file(path, actual) != 0) return -1;
    if (memcmp(expected, actual, 64) != 0) return -1;
    return 0;
}

int64_t aegis_swap_audit(const char *workspace, const char *module_path, int64_t result) {
    if (workspace == NULL || module_path == NULL) return -1;
    char dirpath[4096];
    snprintf(dirpath, sizeof(dirpath), "%s/.aegis", workspace);
#ifdef _WIN32
    _mkdir(dirpath);
#else
    mkdir(dirpath, 0755);
#endif
    char filepath[4096];
    snprintf(filepath, sizeof(filepath), "%s/swap_audit.log", dirpath);
    FILE *f = fopen(filepath, "a");
    if (f == NULL) return -1;
    time_t now = time(NULL);
    fprintf(f, "%ld swap path=%s result=%ld\n", (long)now, module_path, (long)result);
    fclose(f);
    return 0;
}
