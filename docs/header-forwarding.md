# Request Header Forwarding

Freeside does not blindly proxy client headers to Splash. The filtering rule
lives in one place, `src/http.rs`:

- `FORWARDED_CLIENT_HEADERS` – the client-header allowlist.
- `build_upstream_headers` – builds the complete upstream `HeaderMap` for every
  forwarded request (`POST /v1/chat/completions`, `/v1/completions`,
  `/v1/responses`, and forwarded `GET`/`DELETE /v1/responses/{id}`).

## What Splash actually reads (Splash 1.9.1)

| Request header | Splash behavior |
| --- | --- |
| `Host` | Must be exactly one and match the bind address/loopback/`--allowed-host`. Reqwest generates it for the loopback upstream URL. |
| `Content-Type` | Required on JSON body routes; must be `application/json` or `application/*+json`, otherwise `415`. |
| `Content-Length` | Required on body routes and must describe the final body. |
| `Content-Encoding` | Zero or one; absent or `identity` is accepted, anything else returns `415`. |
| `Authorization` (Bearer) / `x-api-key` | Only checked when Splash runs with `--api-key`. Freeside injects its own `Authorization` only when `splash.apiKey` is configured. |
| `Transfer-Encoding` | Explicitly rejected by Splash with `400`. |
| `Origin` | Validated against Splash's `--allowed-origin`/same-origin; mismatches return `403`. |
| `Access-Control-Request-Method` / `Access-Control-Request-Headers` | Only relevant to `OPTIONS` preflight, which Freeside has no route for. |

All other client headers (`Accept`, `Accept-Encoding`, `User-Agent`, `Cookie`,
`Referer`, `X-Forwarded-*`, `Forwarded`, `OpenAI-*`, `Anthropic-*`,
`X-Request-Id`, etc.) are ignored by Splash and are not forwarded.

## Freeside's policy

### Forwarded client headers (allowlist)

Only these headers are copied from the client request:

- `Content-Type`
- `Content-Encoding`

Each is forwarded only when the client sent **exactly one** header field. If a
client sends duplicate `Content-Type` or `Content-Encoding` fields, Freeside
drops that header entirely rather than forwarding an ambiguous or combined
value; Splash then applies its normal validation (`415` where a required or
valid value is missing/invalid). This prevents duplicate-header smuggling and
keeps Splash's at-most-one expectation intact.

### Generated / managed upstream headers

- `Host`: never copied from the client; reqwest sets it from the loopback
  Splash URL (`127.0.0.1:<splash.port>`).
- `Content-Length`: always set to the exact final body length returned by
  `ReceivedRequest::into_forward_body` – correct for inline bodies, rewritten
  alias bodies, and spooled/streaming bodies. The client's value is never used.
- `Authorization: Bearer <splash.apiKey>`: added only when `splash.apiKey` is
  configured.
- Note: the reqwest HTTP client library itself always attaches its built-in
  default `Accept: */*` to outgoing requests. This is generated locally, is not
  copied from the client, and is ignored by Splash; a client's own `Accept`
  header is still dropped.

### Always dropped

Client `Authorization`, `x-api-key`, `Origin`, `Cookie`, `Referer`,
`User-Agent`, `X-Forwarded-*`, `Forwarded`, `OpenAI-*`, `Anthropic-*`,
`X-Request-Id`, `Accept*`, all other non-allowlisted headers, and all
hop-by-hop headers (`Connection`, `Keep-Alive`, `Proxy-Authenticate`,
`Proxy-Authorization`, `TE`, `Trailer`, `Transfer-Encoding`, `Upgrade`,
`Proxy-Connection`).

## Rationale

- **Auth:** Client credentials are never forwarded; only the operator's
  configured internal `splash.apiKey` is used toward Splash.
- **Origin / CORS:** A browser POST to Freeside at `http://127.0.0.1:8000`
  carries `Origin: http://127.0.0.1:8000`, while the upstream `Host` is
  `127.0.0.1:8001`. Forwarding `Origin` would make Splash reject the request
  with `403`. Freeside does not implement CORS or `OPTIONS`, so `Origin` and
  the `Access-Control-Request-*` family are dropped.
- **Content-Encoding:** Forwarding the single client value preserves Splash's
  own `415` behavior for unsupported encodings instead of silently decoding or
  hiding them.
- **Hop-by-hop / framing:** Connection management, chunking and length framing
  belong to Freeside/reqwest; client framing headers are never forwarded.

Response headers from Splash are handled separately and unchanged: hop-by-hop
headers and `Content-Length` are filtered/regenerated as needed by the
streaming response path.
