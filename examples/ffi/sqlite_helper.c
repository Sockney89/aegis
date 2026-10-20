#include <stdio.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#define SQLITE_CALL __cdecl
static HMODULE sqlite_library;
#define LOAD_SYMBOL(name) \
    *(void **)(&name) = (void *)GetProcAddress(sqlite_library, #name)
#else
#include <dlfcn.h>
#define SQLITE_CALL
static void *sqlite_library;
#define LOAD_SYMBOL(name) *(void **)(&name) = dlsym(sqlite_library, #name)
#endif

typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;

typedef int (SQLITE_CALL *open_fn)(const char *, sqlite3 **);
typedef int (SQLITE_CALL *close_fn)(sqlite3 *);
typedef int (SQLITE_CALL *prepare_fn)(sqlite3 *, const char *, int, sqlite3_stmt **, const char **);
typedef int (SQLITE_CALL *bind_text_fn)(sqlite3_stmt *, int, const char *, int, void (SQLITE_CALL *)(void *));
typedef int (SQLITE_CALL *bind_int64_fn)(sqlite3_stmt *, int, long long);
typedef int (SQLITE_CALL *step_fn)(sqlite3_stmt *);
typedef long long (SQLITE_CALL *column_int64_fn)(sqlite3_stmt *, int);
typedef const unsigned char *(SQLITE_CALL *column_text_fn)(sqlite3_stmt *, int);
typedef int (SQLITE_CALL *column_bytes_fn)(sqlite3_stmt *, int);
typedef int (SQLITE_CALL *finalize_fn)(sqlite3_stmt *);
typedef long long (SQLITE_CALL *last_insert_rowid_fn)(sqlite3 *);
typedef int (SQLITE_CALL *changes_fn)(sqlite3 *);
typedef const char *(SQLITE_CALL *errmsg_fn)(sqlite3 *);

static open_fn sqlite3_open;
static close_fn sqlite3_close;
static prepare_fn sqlite3_prepare_v2;
static bind_text_fn sqlite3_bind_text;
static bind_int64_fn sqlite3_bind_int64;
static step_fn sqlite3_step;
static column_int64_fn sqlite3_column_int64;
static column_text_fn sqlite3_column_text;
static column_bytes_fn sqlite3_column_bytes;
static finalize_fn sqlite3_finalize;
static last_insert_rowid_fn sqlite3_last_insert_rowid;
static changes_fn sqlite3_changes;
static errmsg_fn sqlite3_errmsg;

static sqlite3 *database;
static char error_message[512];
static char result_buffer[1024 * 1024];
static size_t result_length;

enum { SQLITE_OK = 0, SQLITE_ROW = 100, SQLITE_DONE = 101 };

static void set_error(const char *message) {
    snprintf(error_message, sizeof(error_message), "%s", message ? message : "SQLite operation failed");
}

static int load_sqlite(void) {
    if (sqlite_library) return 1;
#ifdef _WIN32
    sqlite_library = LoadLibraryA("winsqlite3.dll");
    if (!sqlite_library) sqlite_library = LoadLibraryA("sqlite3.dll");
#else
    sqlite_library = dlopen("libsqlite3.so.0", RTLD_NOW | RTLD_LOCAL);
    if (!sqlite_library) sqlite_library = dlopen("libsqlite3.so", RTLD_NOW | RTLD_LOCAL);
    if (!sqlite_library) sqlite_library = dlopen("libsqlite3.dylib", RTLD_NOW | RTLD_LOCAL);
#endif
    if (!sqlite_library) {
        set_error("could not load SQLite (expected winsqlite3.dll or sqlite3.dll)");
        return 0;
    }

    LOAD_SYMBOL(sqlite3_open);
    LOAD_SYMBOL(sqlite3_close);
    LOAD_SYMBOL(sqlite3_prepare_v2);
    LOAD_SYMBOL(sqlite3_bind_text);
    LOAD_SYMBOL(sqlite3_bind_int64);
    LOAD_SYMBOL(sqlite3_step);
    LOAD_SYMBOL(sqlite3_column_int64);
    LOAD_SYMBOL(sqlite3_column_text);
    LOAD_SYMBOL(sqlite3_column_bytes);
    LOAD_SYMBOL(sqlite3_finalize);
    LOAD_SYMBOL(sqlite3_last_insert_rowid);
    LOAD_SYMBOL(sqlite3_changes);
    LOAD_SYMBOL(sqlite3_errmsg);
    if (!sqlite3_open || !sqlite3_close || !sqlite3_prepare_v2 || !sqlite3_bind_text ||
        !sqlite3_bind_int64 || !sqlite3_step || !sqlite3_column_int64 ||
        !sqlite3_column_text || !sqlite3_column_bytes || !sqlite3_finalize ||
        !sqlite3_last_insert_rowid || !sqlite3_changes || !sqlite3_errmsg) {
        set_error("SQLite library is missing required sqlite3 symbols");
        return 0;
    }
    return 1;
}

static void clear_result(void) {
    result_length = 0;
    result_buffer[0] = '\0';
}

static int append_bytes(const char *text, size_t length) {
    if (length >= sizeof(result_buffer) - result_length) {
        set_error("SQLite JSON response exceeds the 1 MiB response limit");
        clear_result();
        return 0;
    }
    memcpy(result_buffer + result_length, text, length);
    result_length += length;
    result_buffer[result_length] = '\0';
    return 1;
}

static int append_text(const char *text) {
    return append_bytes(text, strlen(text));
}

static int append_quoted(const unsigned char *text, size_t length) {
    static const char hex[] = "0123456789abcdef";
    if (!append_text("\"")) return 0;
    for (size_t i = 0; i < length; i++) {
        unsigned char c = text[i];
        if (c == '"' || c == '\\') {
            char escaped[2] = { '\\', (char)c };
            if (!append_bytes(escaped, sizeof(escaped))) return 0;
        } else if (c < 0x20) {
            char escaped[6] = { '\\', 'u', '0', '0', hex[c >> 4], hex[c & 0x0f] };
            if (!append_bytes(escaped, sizeof(escaped))) return 0;
        } else if (!append_bytes((const char *)&c, 1)) {
            return 0;
        }
    }
    return append_text("\"");
}

static int prepare(const char *sql, sqlite3_stmt **statement) {
    const char *tail = NULL;
    int rc = sqlite3_prepare_v2(database, sql, -1, statement, &tail);
    if (rc != SQLITE_OK) set_error(sqlite3_errmsg(database));
    return rc == SQLITE_OK;
}

static int append_todo(sqlite3_stmt *statement) {
    const unsigned char *title = sqlite3_column_text(statement, 1);
    int title_length = sqlite3_column_bytes(statement, 1);
    if (!append_text("{\"id\":")) return 0;
    char number[32];
    snprintf(number, sizeof(number), "%lld", sqlite3_column_int64(statement, 0));
    if (!append_text(number) || !append_text(",\"title\":")) return 0;
    if (!append_quoted(title ? title : (const unsigned char *)"", title ? (size_t)title_length : 0)) return 0;
    snprintf(number, sizeof(number), ",\"done\":%s}", sqlite3_column_int64(statement, 2) ? "true" : "false");
    return append_text(number);
}

static const char *find_todo(long long id) {
    sqlite3_stmt *statement = NULL;
    clear_result();
    if (!prepare("SELECT id, title, done FROM todos WHERE id = ?", &statement)) return "";
    if (sqlite3_bind_int64(statement, 1, id) != SQLITE_OK) {
        set_error(sqlite3_errmsg(database));
        sqlite3_finalize(statement);
        return "";
    }
    int rc = sqlite3_step(statement);
    if (rc == SQLITE_ROW) {
        if (!append_todo(statement)) {
            sqlite3_finalize(statement);
            return "";
        }
    } else if (rc != SQLITE_DONE) {
        set_error(sqlite3_errmsg(database));
        sqlite3_finalize(statement);
        clear_result();
        return "";
    } else {
        append_text("null");
    }
    sqlite3_finalize(statement);
    return result_buffer;
}

int todo_db_open(const char *path) {
    error_message[0] = '\0';
    if (!load_sqlite()) return 1;
    int rc = sqlite3_open(path, &database);
    if (rc != SQLITE_OK) {
        set_error(database ? sqlite3_errmsg(database) : "could not open SQLite database");
        if (database) sqlite3_close(database);
        database = NULL;
        return 1;
    }
    sqlite3_stmt *statement = NULL;
    if (!prepare("CREATE TABLE IF NOT EXISTS todos (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0)", &statement)) {
        sqlite3_close(database);
        database = NULL;
        return 1;
    }
    rc = sqlite3_step(statement);
    sqlite3_finalize(statement);
    if (rc != SQLITE_DONE) {
        set_error(sqlite3_errmsg(database));
        sqlite3_close(database);
        database = NULL;
        return 1;
    }
    return 0;
}

const char *todo_db_error(void) {
    return error_message;
}

const char *todo_list_json(void) {
    sqlite3_stmt *statement = NULL;
    clear_result();
    if (!prepare("SELECT id, title, done FROM todos ORDER BY id DESC", &statement)) return "";
    if (!append_text("[")) {
        sqlite3_finalize(statement);
        return "";
    }
    int first = 1;
    int rc;
    while ((rc = sqlite3_step(statement)) == SQLITE_ROW) {
        if (!first && !append_text(",")) break;
        if (!append_todo(statement)) break;
        first = 0;
    }
    if (rc != SQLITE_DONE) {
        if (error_message[0] == '\0') set_error(sqlite3_errmsg(database));
        sqlite3_finalize(statement);
        clear_result();
        return "";
    }
    sqlite3_finalize(statement);
    if (!append_text("]")) return "";
    error_message[0] = '\0';
    return result_buffer;
}

const char *todo_create(const char *title, long long title_length) {
    sqlite3_stmt *statement = NULL;
    if (!prepare("INSERT INTO todos (title) VALUES (?)", &statement)) return "";
    if (sqlite3_bind_text(statement, 1, title, (int)title_length, (void (SQLITE_CALL *)(void *))-1) != SQLITE_OK) {
        set_error(sqlite3_errmsg(database));
        sqlite3_finalize(statement);
        return "";
    }
    int rc = sqlite3_step(statement);
    sqlite3_finalize(statement);
    if (rc != SQLITE_DONE) {
        set_error(sqlite3_errmsg(database));
        return "";
    }
    error_message[0] = '\0';
    return find_todo(sqlite3_last_insert_rowid(database));
}

const char *todo_set_done(long long id, long long done) {
    sqlite3_stmt *statement = NULL;
    if (!prepare("UPDATE todos SET done = ? WHERE id = ?", &statement)) return "";
    if (sqlite3_bind_int64(statement, 1, done ? 1 : 0) != SQLITE_OK ||
        sqlite3_bind_int64(statement, 2, id) != SQLITE_OK) {
        set_error(sqlite3_errmsg(database));
        sqlite3_finalize(statement);
        return "";
    }
    int rc = sqlite3_step(statement);
    sqlite3_finalize(statement);
    if (rc != SQLITE_DONE) {
        set_error(sqlite3_errmsg(database));
        return "";
    }
    if (sqlite3_changes(database) == 0) {
        error_message[0] = '\0';
        return "null";
    }
    error_message[0] = '\0';
    return find_todo(id);
}

long long todo_delete(long long id) {
    sqlite3_stmt *statement = NULL;
    if (!prepare("DELETE FROM todos WHERE id = ?", &statement)) return -1;
    sqlite3_bind_int64(statement, 1, id);
    int rc = sqlite3_step(statement);
    sqlite3_finalize(statement);
    if (rc != SQLITE_DONE) {
        set_error(sqlite3_errmsg(database));
        return -1;
    }
    error_message[0] = '\0';
    return sqlite3_changes(database);
}
