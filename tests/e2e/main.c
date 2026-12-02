#include <stdio.h>
#include <string.h>

typedef struct {
    unsigned char ok;
    long long payload;
} AegisResult;

typedef struct BankAccount {
    struct aegis_str *owner;
    long long balance;
} BankAccount;

typedef struct Order {
    unsigned char is_paid;
    long long __state;
} Order;

/* Generated ABI: aggregate-returning methods write the value into the
 * first (output) parameter and return void. */
extern void aegis_BankAccount_deposit(AegisResult *out, BankAccount *self, long long amount);
extern void aegis_Order_process_payment(Order *self);

/* S5: Str values crossing into Aegis are `aegis_str*` snapshots. */
struct aegis_str;
extern struct aegis_str *aegis_str_from_cstr(const char *c);

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "fail-requires") == 0) {
        BankAccount ba = {aegis_str_from_cstr("alice"), 100};
        AegisResult r;
        aegis_BankAccount_deposit(&r, &ba, -5);
        return 90; /* should never be reached */
    }

    /* positive path: deposit respects requires/ensures, returns ok */
    BankAccount ba = {aegis_str_from_cstr("alice"), 100};
    AegisResult r;
    aegis_BankAccount_deposit(&r, &ba, 50);
    if (!r.ok)
        return 10;
    if (r.payload != 0)
        return 13;
    if (ba.balance != 150)
        return 11;
    printf("deposit ok, balance=%lld\n", ba.balance);

    /* state machine transition + emitted event are no-ops on the happy path */
    Order o = {0, 0};
    aegis_Order_process_payment(&o);
    if (o.__state != 1) /* Paid = 1 */
        return 12;
    printf("order processed, state=%lld\n", o.__state);

    printf("ALL TESTS PASSED\n");
    return 0;
}