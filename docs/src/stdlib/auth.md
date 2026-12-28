# Auth

`stdlib/auth.aegis` provides basic auth and cookie helpers.

```aegis
let a = Auth {}
let token = a.basic_encode("user", "pass")
let decoded = a.basic_decode("Basic " + token)
let v = a.cookie_get("a=1; b=2", "b")

let token = a.jwt_sign(`{"sub":"123"}`, "secret")
let payload = a.jwt_verify(token, "secret")
```

## New in 0.1.4

- const_time_eq(a, b) - constant-time string equality.

`basic_decode` returns the decoded `user:password` string or `""` when the
header is malformed. `cookie_get` returns `""` when the named cookie is not
present. `jwt_sign` creates an HS256 token from the supplied JSON payload text;
`jwt_verify` returns the payload text or `""` when the token has the wrong shape
or signature. The caller is responsible for validating payload claims such as
expiry and issuer.

## Hashing

| Method | Returns | Notes |
| --- | --- | --- |
| `sha1_hex(s)` | `Str` | legacy SHA-1 hex - interop only, not collision resistant |
| `blake2b_hex(s)` | `Str` | BLAKE2b-256 hex |

Both hash by byte length, so binary strings (embedded NUL bytes) are hashed
in full.

## JWT

| Method | Returns | Notes |
| --- | --- | --- |
| `jwt_sign(payload, secret)` | `Str` | HS256 token |
| `jwt_sign_alg(payload, secret, alg)` | `Result[Str, Str]` | explicit algorithm (HS256 today) |
| `jwt_verify(token, secret)` | `Str` | payload, or `""` on failure |
| `jwt_verify_alg(token, secret, alg)` | `Result[Str, Str]` | header alg must match; `none` always rejected |
| `jwt_claims(token, secret, now, leeway)` | `Result[Json, Str]` | verifies and checks `exp`/`nbf`/`iat` |

Signatures are compared in constant time, and a token whose header says
`alg: none` is rejected rather than trusted.

## RSA

| Method | Returns | Notes |
| --- | --- | --- |
| `rsa_verify_sha256(pem, msg, sig_hex)` | `Bool` | PKCS#1 v1.5 SHA-256 signature check against a PEM public key |
| `rsa_verify_sha256_der(der, msg, sig_hex)` | `Bool` | same check with a raw DER key (PKCS#1 or SubjectPublicKeyInfo) |
| `pem_body(pem)` | `Str` | the base64 body of a PEM blob (armor lines dropped) |

Verification works with both `BEGIN PUBLIC KEY` (SubjectPublicKeyInfo) and
`BEGIN RSA PUBLIC KEY` (PKCS#1) keys. It is a pure check - no private key ever
enters the process - and returns `false` when the platform has no RSA support.

## X.509

```aegis
let x509 = X509 {}
match x509.parse(pem_text) {
    ok(c) => println(c.subject_cn + " valid until " + c.not_after),
    err(e) => println("bad cert: " + e),
}
```

| Method | Returns | Notes |
| --- | --- | --- |
| `X509.parse(cert)` | `Result[Cert, Str]` | PEM (`BEGIN CERTIFICATE`) or raw DER |
| `Cert.is_valid_at(now)` | `Bool` | `now` (Unix seconds) inside `[not_before, not_after]` |
| `Cert.is_expired_at(now)` | `Bool` | `now` past `not_after` |

`Cert` carries `subject_cn`, `issuer_cn`, `not_before`, `not_after` (ISO-8601
UTC text) plus `not_before_unix` and `not_after_unix` (Unix seconds). Only the
public fields are read - the certificate signature is **not** verified; use
`rsa_verify_sha256` against the issuer key when authenticity matters. A
malformed certificate is an `err`, never a crash.
