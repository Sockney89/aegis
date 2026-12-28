# OAuth2 / OIDC

`stdlib/oauth.aegis` provides OAuth2 and OpenID Connect flow helpers: PKCE
values, authorization URLs, token requests and ID-token validation. It
performs no network I/O - send the built requests with the `http` module.

```aegis
let oauth = Oauth {}
let verifier = oauth.code_verifier()
let challenge = oauth.code_challenge(verifier)
let state = oauth.state()
let url = oauth.authorize_url("https://id.example/authorize", "client-1", "https://app.example/cb", "openid profile", state, challenge)
```

## PKCE (RFC 7636)

| Method | Returns | Notes |
| --- | --- | --- |
| `random_string(n)` | `Str` | CSPRNG characters from `A-Z a-z 0-9 - . _ ~` |
| `code_verifier()` | `Str` | 64-character verifier |
| `code_challenge(verifier)` | `Str` | SHA-256 challenge: base64url-encoded SHA-256 of the verifier |
| `state()` / `nonce()` | `Str` | 32-character random values |

## Authorization URL

| Method | Returns | Notes |
| --- | --- | --- |
| `authorize_url(endpoint, client_id, redirect_uri, scope, state, challenge)` | `Str` | `response_type=code`, PKCE with the SHA-256 method; every value percent-encoded |

Empty `scope`/`state` are omitted, and an endpoint that already has a query
string keeps it. The redirect carries the authorization `code` and the same
`state`; compare it before exchanging the code.

## Token endpoint

| Method | Returns | Notes |
| --- | --- | --- |
| `token_request_code(code, redirect_uri, client_id, verifier)` | `Str` | authorization code exchange with the PKCE verifier |
| `token_request_refresh(refresh_token, client_id)` | `Str` | refresh grant |
| `token_request_client_credentials(client_id, client_secret, scope)` | `Str` | client credentials grant |
| `parse_token_response(body)` | `Result[TokenResponse, Str]` | parses a token or error document |
| `basic_header(client_id, client_secret)` | `Str` | `Authorization: Basic ...` |
| `bearer_header(token)` | `Str` | `Authorization: Bearer ...` |

The request builders return `application/x-www-form-urlencoded` bodies; post
them to the token endpoint with that content type. `TokenResponse` carries
`access_token`, `token_type`, `expires_in`, `refresh_token`, `scope` and
`id_token` (missing optional members are `""` / `0`). An OAuth error document
is returned as `err("code: description")`, and a response without
`access_token` is an error too.

## JSON field reads

| Method | Returns | Notes |
| --- | --- | --- |
| `json_str(j, key)` | `Str` | string member of a JSON object (`""` when absent or not a string) |
| `json_int(j, key)` | `Int` | integer member (`0` when absent or not an integer) |

## OIDC ID token validation

```aegis
let oidc = Oidc {}
match oidc.verify_id_token(id_token, jwks_text, "https://id.example", "client-1", now, 60, nonce) {
    ok(claims) => println(claims),
    err(e) => println("rejected: " + e),
}
```

| Method | Returns | Notes |
| --- | --- | --- |
| `verify_rs256(token, jwks)` | `Result[Str, Str]` | RS256 JWT check against a JWKS document; returns the payload |
| `verify_id_token(token, jwks, issuer, client_id, now, leeway, nonce)` | `Result[Str, Str]` | signature plus `iss`/`aud`/`azp`/`exp`/`iat` (`nonce` when non-empty); returns the claims payload |
| `jwks_key(jwks, kid)` | `Json` | matching RSA JWK, or `Json::Null` |
| `rsa_public_der(n, e)` | `Str` | PKCS#1 DER built from a JWK's base64url modulus/exponent |
| `audience_contains(claims, client_id)` | `Bool` | `aud` (string or list) contains the client |
| `audience_count(claims)` | `Int` | number of `aud` entries |
| `der_len(n)` / `der_uint(raw)` | `Str` | DER length/INTEGER encoding helpers |

The JWKS is passed as JSON text and claims come back as text - parse them
with `JsonParser` when you need individual fields. `alg` must be `RS256`:
`none` and HMAC algorithms are rejected, so a JWKS token cannot be downgraded.
`kid` selects the key; when the header has no `kid`, a JWKS with exactly one
RSA key is accepted. Signature checking uses `rsa_verify_sha256_der`.
