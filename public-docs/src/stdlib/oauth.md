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
