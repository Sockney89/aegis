/* SQLite 3.54.0 amalgamation compiled for the Aegis --emit-exe gates: an
 * embedded single-threaded build with no loadable extensions, so the one-shot
 * link needs only -lm (POSIX) / -lws2_32 (Windows) and no pthread/dlopen. */
#define SQLITE_THREADSAFE 0
#define SQLITE_OMIT_LOAD_EXTENSION
#define SQLITE_OMIT_DEPRECATED
#include "sqlite3.c"