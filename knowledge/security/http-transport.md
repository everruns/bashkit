---
type: Subsystem Design
title: HTTP Transport
description: Pluggable host-controlled HTTP transport for curl and wget.
tags:
  - bashkit
  - http
  - network
  - embedding
---

# Pluggable HTTP Transport

> Host-injectable transport for all outbound HTTP made by the `curl`/`wget`/`http` builtins, so embedders can direct sandbox traffic through their own boundary (egress gateway, proxy, audit layer) while bashkit keeps enforcing HTTP policy.

## Status
Implemented

## Problem

Embedding hosts (such as [everruns](https://github.com/everruns/everruns)) must route *all* outbound traffic through a host-owned egress boundary, for network policy, audit, signing, and airgapped deployments. bashkit's built-in reqwest connectivity dials the network directly and deliberately ignores host proxy env vars (TM-NET-033), so without an injection point an embedder cannot centralize sandbox HTTP. The legacy `HttpHandler` hook was too weak for this: loose `(method, url, body, headers)` args, no timeouts, no SSRF precheck result, stringly-typed errors that could not distinguish a host policy denial from a connect failure.

## Design Decisions

1. **bashkit owns policy, the transport owns connectivity.** Every policy step runs *before* `HttpTransport::execute`: URL allowlist check, DNS/private-IP SSRF precheck, `before_http` hooks (credential injection), bot-auth signing, and the response size cap (re-checked after the transport returns). A transport moves bytes; it cannot be used to bypass the sandbox boundary.
   Header names and values follow reqwest's syntax rules. The client filters host-owned caller headers and validates the rest before hooks, then validates the final headers before dispatch. Validation errors omit the header contents.
2. **Follows fetchkit.** Same shape as fetchkit's `HttpTransport`/`TransportRequest` (reference: `everruns/fetchkit`), so a host can back both libraries with one egress implementation. Differences: bashkit's response is buffered (curl/wget buffer bodies up to `max_response_bytes` anyway) and the request carries `connect_timeout` (curl `--connect-timeout`).
3. **Request struct, not loose args.** `HttpTransportRequest` is `#[non_exhaustive]`: method, url, merged headers, body, effective timeout, connect timeout, `pinned_addrs`, `max_response_bytes`. New context can be added without breaking transports. No `Debug` derive, headers can carry credentials (TM-LOG-001).
4. **Typed errors map to curl exit codes.** `HttpTransportError::{Denied, Timeout, TooLarge, Transport}` render with the message prefixes curl/wget already map to exit codes 7/28/63/1. A host policy denial at the egress boundary surfaces to the script exactly like a bashkit allowlist denial.
5. **Pinned addresses close the rebind window at the host boundary.** The SSRF precheck's resolve-then-check result is forwarded as `pinned_addrs` (the validated IP literal, or the resolved-and-filtered addresses; empty on the documented DNS fail-open path or when private-IP blocking is disabled). Host transports forward them (e.g. `EgressRequest.pinned_addrs`); self-dialing transports connect to them or re-resolve + re-filter (`is_private_ip`). Same TM-NET-023 responsibility split as `HttpHandler` had, now with the data to act on it.
6. **Signing is preserved.** Bot-auth signing headers are computed in `HttpClient` and merged into `HttpTransportRequest.headers` before dispatch, identical to the built-in reqwest path. Redirects are followed manually by curl/wget, so every hop is re-validated, re-signed, and re-dispatched through the transport (fetchkit parity: one transport call per hop).
7. **Limits are communicated, then enforced.** `max_response_bytes` and the effective timeout ride on the request so a well-behaved transport stops early with `TooLarge`/`Timeout`; bashkit still enforces both after the fact (`time_compat::timeout` around the call, size re-check on the returned body), so a misbehaving transport cannot exceed them.
8. **Disabled by default, unchanged.** The transport does not widen network access: without the `http_client` feature *and* a `BashBuilder::network(allowlist)` call, HTTP builtins cannot make requests and the transport is never invoked.
9. **`HttpHandler` removed, not deprecated.** Per repo policy (no compatibility shims), the legacy `HttpHandler`/`set_handler`/`http_handler` surface is deleted in the same release; `HttpTransport` is the single extension point. Migration is mechanical: wrap the old `(method, url, body, headers)` logic in `execute(HttpTransportRequest)` and return typed errors.
10. **`Arc`, not `Box`.** Hosts that build one `Bash` per execution share a single transport across instances.
11. **The rustls crypto backend is a feature, not a hard-coded choice.** reqwest is taken with `rustls-no-provider` and bashkit installs the provider itself, so the backend is selected by the `aws-lc-rs` (default) / `ring` features rather than pinned in the dependency. `aws-lc-rs` is the default because it offers post-quantum key exchange (TM-NET-040). `ring` exists for toolchains that cannot build aws-lc-sys. See [Dependencies](../operations/dependencies.md) for the history.
12. **On wasm, transport-only.** wasm has no sockets, so reqwest and rustls are native-only dependencies and `http_client` builds on wasm without them. Every policy step above still runs; the request then goes to the embedder's `HttpTransport` (the Java binding's, on WASI), and without one it fails with a clear error. wasm has no resolver either, so the transport reports the addresses of a name through `HttpTransport::resolve` and bashkit decides about them. Without an answer the request is denied, unless the allowlist lets private IPs through. The deadline uses `time_compat::timeout`, because tokio's timer panics on wasm32-unknown-unknown. Header syntax is checked by a local function that a test pins to reqwest's rules, so the same check runs on every target.
13. **System certificates first, bundled Mozilla roots only when there are none.** On Linux the TLS verifier cannot be created without a root, so in images without `ca-certificates` (`node:slim`, `debian:slim`) every request failed, plain `http://` included. `network/bundled_roots.rs` then retries with `webpki-root-certs`. The system store wins whenever it has certificates, so private CAs and local distrust decisions hold. A store the host names with `SSL_CERT_FILE` or `SSL_CERT_DIR` is never replaced: if it yields nothing, the request fails and the error names the variable (TM-NET-038). macOS, Windows and Android verify through the OS and do not carry the data. Bundled roots change only with a bashkit release.

14. **A streaming entry beside the buffered one, for MCP events only.** `HttpClient::post_streaming` (feature `mcpfs`) shares every policy step through `admit()` and then hands the body on as it arrives. `HttpTransport::execute_streaming` has a default that refuses, and `supports_streaming` says so, so existing transports keep working and events are polled for instead. The timeout covers the headers; the reader bounds the body (TM-MCP-013). `curl` and `wget` stay buffered.
15. **The transport may resolve, never decide.** With `HttpTransport::resolve`, bashkit checks the addresses that the transport reports, for the final URL after the hooks, and fails closed: an error, an empty list or one private address stops the request. Checked addresses arrive as `pinned_addrs`. The default (`None`) keeps the system's DNS on native targets, with its documented fail-open path for hosts whose only route out is an egress boundary. A rule that lives only in one binding is missing for the next host, which is how the WASI guest came to depend on Java's copy of the private ranges (#3362).

## Crypto Backend Selection

- `default` includes `aws-lc-rs`; `http_client` implies no backend, and the backend features are `rustls?/ring` / `rustls?/aws-lc-rs`, so enabling one without `http_client` pulls nothing.
- `http_client` with neither backend is a `compile_error!` in `lib.rs`, so the failure lands at build time instead of at the first TLS handshake.
- `aws-lc-rs` wins when both are enabled. Cargo features are additive: when another crate in the graph enables `ring`, the build must still compile, install exactly one provider, and keep post-quantum key exchange.
- Consumers on `default-features = false` that want `http_client` must name a backend. In-tree: `bashkit-cli` names `aws-lc-rs`; `bashkit-eval` names it on its own direct `rustls` dep (the workspace dep selects no backend).

## Request Pipeline

HTTP response bodies stay byte-native through `curl`/`wget` output files,
stdout, redirections, and pipelines. Invalid UTF-8 and NUL bytes must not be
rewritten before reaching the filesystem or the next command. Text decoding
belongs to an explicit consumer boundary; `curl --compressed` applies that
same rule to the decompressed body. Write-out byte quantities use the original
output bytes rather than a replacement-expanded text representation.

`tests/integration/http_binary_output_tests.rs` covers raw downloads, streams,
pipelines, compressed responses, gzip extraction, byte counts, and HTTP error
handling without live network dependencies.

Uncompressed curl responses move their body buffer into output rather than
cloning it; the usual stdout path reuses it too. Compressed input is released
after decoding, before the VFS write. Write-out status/header metadata remains
available after moving the body. Native response collection reserves a prefix
of a known, already size-checked body length (at most 1 MiB), reducing growth
and spare capacity in curl/wget file downloads without letting an advertised
large length force an equally large allocation. Unknown-length/chunked bodies still
check the cap before appending every chunk. Downloads and VFS writes remain
buffered; the filesystem's borrowed write interface still copies into storage.
`large_file_stress_tests` measures both custom and native transports and checks
binary integrity, allocation bounds, exact-cap success and over-cap preservation
of existing files.

```
1. Allowlist check              ← security gate
2. Private IP / SSRF check      ← SSRF protection, produces pinned_addrs
3. before_http hooks            ← credential injection lives here
4. Bot-auth signing             ← Ed25519 headers
5. Custom HttpTransport OR reqwest   ← connectivity only
6. Response size cap re-check   ← misbehaving-transport backstop
7. after_http hooks             ← observational
```

## API

`HttpTransport` (trait, `execute(HttpTransportRequest) -> Result<Response, HttpTransportError>`), `HttpTransportRequest`, `HttpTransportError`, re-exported `HttpMethod`/`HttpResponse`; injected via `BashBuilder::http_transport(Arc<dyn HttpTransport>)` or `HttpClient::set_transport`. See rustdoc on `bashkit::HttpTransport` for the full contract and an egress-shaped example.

## Testing

- Backend selection (`network/client.rs`): `test_build_client_installs_crypto_provider` and `test_install_default_crypto_provider_is_idempotent` are per-backend, run under both the default set and `--no-default-features --features http_client,ring`. `threat_https_offers_post_quantum_key_exchange_first` reads the ClientHello from a local socket.
- Unit (`network/client.rs`, `network/transport.rs`): merged signing headers reach the transport, pinned addrs for IP literals, timeout/cap forwarding, deadline + size enforcement around misbehaving transports; error Display ↔ exit-code contract.
- Integration (`tests/integration/network_security_tests.rs`, `custom_transport` module): curl/wget end-to-end through a mock transport, allowlist still enforced ahead of the transport, `Denied`→7 / `Timeout`→28 / `TooLarge`→63 / `Transport`→1 exit codes.

## See also

- [Request Signing](request-signing.md), signing pipeline the transport inherits
- [Credential Injection](credential-injection.md), header injection ahead of dispatch
- [Threat Model](threat-model.md), TM-NET-023 (SSRF responsibility of custom transports), TM-NET-033 (host proxy isolation on the built-in path)
- [Tool Contract](../integrations/tool-contract.md), LLM tool surface this feeds
