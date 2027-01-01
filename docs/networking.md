# Networking & HTTP

Bashkit's HTTP builtins, `curl`, `wget`, and `http`, are the only way a script
can reach the network, and they are **default-deny**. With no configuration, every
outbound request is blocked. You opt in host by host with a `NetworkAllowlist`.

With no configured client, all three commands fail nonzero and explain the
failure on stderr. To preview an HTTPie-style request without sending it, use
`http --offline POST https://example.com/api name=value`. Offline preview never
invokes the network transport or creates a download file. Verbose, header-only,
and output-file flags on ordinary `http` requests still require networking.

There is no DNS rebinding window, no automatic redirect following across hosts,
and no access to private or cloud-metadata IP ranges. Networking is a sandbox
boundary, not a convenience.

<svg viewBox="0 0 720 132" role="img" aria-label="Outbound HTTP request pipeline: builtin, allowlist gate, request signing, send" xmlns="http://www.w3.org/2000/svg" style="max-width:100%;height:auto;margin:1rem 0;">
  <rect x="0.5" y="0.5" width="719" height="131" fill="#ffffff" stroke="#0a1636" stroke-opacity="0.12"/>
  <g font-family="ui-monospace,monospace" font-size="13" fill="#0a1636">
    <rect x="20" y="44" width="118" height="44" rx="4" fill="#f5f5f5" stroke="#0a1636" stroke-opacity="0.3"/>
    <text x="79" y="64" text-anchor="middle">curl / wget</text>
    <text x="79" y="80" text-anchor="middle" fill="#404040">http</text>
    <rect x="190" y="44" width="138" height="44" rx="4" fill="#fff" stroke="#d4a43a" stroke-width="1.5"/>
    <text x="259" y="64" text-anchor="middle">allowlist</text>
    <text x="259" y="80" text-anchor="middle" fill="#404040" font-size="11">+ private-IP block</text>
    <rect x="380" y="44" width="138" height="44" rx="4" fill="#fff" stroke="#0a1636" stroke-opacity="0.3"/>
    <text x="449" y="64" text-anchor="middle">sign (opt-in)</text>
    <text x="449" y="80" text-anchor="middle" fill="#404040" font-size="11">bot-auth</text>
    <rect x="570" y="44" width="128" height="44" rx="4" fill="#0a1636"/>
    <text x="634" y="70" text-anchor="middle" fill="#ffffff">send →</text>
    <g stroke="#0a1636" stroke-opacity="0.5" fill="none">
      <path d="M138 66 H190" marker-end="url(#ar)"/>
      <path d="M328 66 H380" marker-end="url(#ar)"/>
      <path d="M518 66 H570" marker-end="url(#ar)"/>
    </g>
    <text x="259" y="118" text-anchor="middle" fill="#404040" font-size="11">blocked → request fails</text>
  </g>
  <defs>
    <marker id="ar" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
      <path d="M0 0 L10 5 L0 10 z" fill="#0a1636" fill-opacity="0.5"/>
    </marker>
  </defs>
</svg>

## Allowing hosts

```rust,no_run
use bashkit::{Bash, NetworkAllowlist};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let allowlist = NetworkAllowlist::new()
    .allow("https://api.example.com")          // entire host
    .allow("https://cdn.example.com/assets/"); // path prefix

let mut bash = Bash::builder().network(allowlist).build();

bash.exec("curl https://api.example.com/v1/users").await?;
# Ok(())
# }
```

### Pattern matching

A request matches an allowlist entry when:

- **Scheme** matches exactly, `https` is not `http`.
- **Host** matches exactly, no wildcards, no implicit subdomains.
- **Port** matches, defaults applied (443 for https, 80 for http).
- **Path** is a prefix, the entry's path must be a prefix of the request path. Path-scoped entries reject malformed percent escapes and encoded slashes,
  backslashes, and percent signs in the request path. This prevents repeated
  decoding from introducing new escapes.

This is literal-string matching by design: there is no DNS resolution at check
time, which closes the DNS-spoofing and rebinding classes of attack
(TM-NET-001/002).

### Built-in SSRF protection

Even for an allowed host, requests that resolve to private or reserved IP ranges
are refused at connect time (`127.0.0.0/8`, `10.0.0.0/8`, `172.16.0.0/12`,
`192.168.0.0/16`, `169.254.0.0/16` including cloud metadata, CGNAT, and the IPv6
equivalents). This blocks SSRF via DNS rebinding even if an allowlisted hostname
later resolves to an internal address (TM-NET-002/004/008). Override only when
you fully control the environment:

```rust,no_run
# use bashkit::NetworkAllowlist;
let allowlist = NetworkAllowlist::new()
    .allow("http://localhost:8080")
    .block_private_ips(false); // dangerous — testing only
```

`NetworkAllowlist::allow_all()` disables host checks entirely. Use it only for
fully trusted scripts.

#### With an HTTP transport of your own

If your program sends the requests (`Bash::builder().http_transport(...)`), Bashkit
still decides which addresses are allowed:

- Implement `HttpTransport::resolve` to report the addresses of a host name. If one
  is private, or there are none, the request is refused before your transport gets it.
- Connect to the addresses in `HttpTransportRequest::pinned_addrs`. A second lookup
  could give others.
- Without `resolve`, a native build looks names up with the system's DNS. WebAssembly
  has none, so there a request to a host name is refused, unless the allowlist has
  `block_private_ips(false)`.

In Java, `HttpTransport.resolve` and `Request.addresses()` do the same.

## Request timeout

One request may take 30 seconds (10 with the hardened profile). `curl
--max-time` changes that for one request, up to 10 minutes. The host sets the
default:

| Surface | Option |
|---|---|
| Rust | `Bash::builder().http_limits(HttpLimits::default().timeout(d))` |
| Python | `network={"allow": [...], "timeout_seconds": 120}` |
| Node | `network: { allow: [...], timeoutMs: 120_000 }` |
| CLI | `--http-timeout 120` |

The execution timeout still ends the whole script, so raise it as well.

## Response size

One answer may have 10 MiB (2 MiB with the hardened profile). A larger one is an
error. The host sets the limit, for example to clone a large repository:

| Surface | Option |
|---|---|
| Rust | `Bash::builder().http_limits(HttpLimits::default().max_response_bytes(n))` |
| Python | `network={"allow": [...], "max_response_bytes": 200_000_000}` |
| Node | `network: { allow: [...], maxResponseBytes: 200_000_000 }` |
| Java | `Limits.builder().httpMaxResponseBytes(n)` |
| CLI | `--http-max-response-bytes 200000000` |

A file in the virtual filesystem has a limit of its own, see
[Configuration](configuration.md).

## TLS certificates

HTTPS uses the system's certificates. On Linux, `SSL_CERT_FILE` and
`SSL_CERT_DIR` in the host process's environment select another store.

If a Linux system has no certificates at all, as in `node:slim` and
`debian:slim`, Bashkit uses the Mozilla root certificates it was built with.
Install `ca-certificates` in the image to get root updates without upgrading
Bashkit. If `SSL_CERT_FILE` or `SSL_CERT_DIR` is set but holds no usable
certificate, requests fail with an error that names the variable.

## curl and wget options

`curl` and `wget` read their options as the real tools do: `-fsSL`, `-XPOST`,
`-ofile`, `--max-time 5` and `--max-time=5` all work. An option is never
skipped. One that the tool does not know, or that cannot work in the sandbox,
ends the command with exit code 2 and a message on stderr, before any request:

```text
$ curl --proxy http://proxy:3128 https://api.example.com
curl: option --proxy: the installed libcurl version doesn't support this
curl: try 'curl --help' or 'curl --manual' for more information
```

Not supported are proxies, client certificates, cookie files, config files,
`--next`, and recursive `wget`. Options that only tune the connection, such as
`--http2`, `-4` or `--limit-rate`, are accepted and change nothing. `-k` is one
of them: certificates are always checked.

`-s` hides the message of a failed transfer, as in real curl; add `-S` to see
it. A refusal by the allowlist is always printed.

## curl data options

Repeated `-d`/`--data`, `--data-raw`, `--data-binary`, and
`--data-urlencode` values are joined with `&` in command-line order. `-d @file`
removes CR/LF bytes, `--data-binary @file` preserves the file exactly,
`--data-raw` treats a leading `@` literally, and `--data-urlencode` supports
both `@file` and `name@file`. Data requests default to
`application/x-www-form-urlencoded` unless a content type was supplied.

```bash
curl -d 'page=1' --data-urlencode 'query=hello world' https://api.example.com/search
curl -G -d 'page=1' --data-urlencode 'query=hello world' https://api.example.com/search
```

The second form sends a GET and appends the ordered data to the existing query.
The aggregate data is capped at 10 MB before dispatch; the URL allowlist still
applies to the final request.

## CLI

The CLI keeps network access off unless you ask for it:

```bash
# Blocked by default
bashkit -c 'curl https://example.com'

# Unrestricted outbound (trusted scripts only)
bashkit --http-allow-all -c 'curl https://example.com'
```

Per-host allowlisting is a library-level concern (`NetworkAllowlist`); the CLI
exposes the coarse `--http-allow-all` switch for trusted use.

## Observing and rewriting requests

HTTP requests flow through the same [hooks](../crates/bashkit/docs/hooks.md) pipeline as the rest of the
interpreter, so a host can observe, rewrite, or cancel an outbound request before
it leaves, useful for logging, header injection, or policy enforcement.

## See also

- [Credential injection](../crates/bashkit/docs/credential-injection.md), attach secrets to outbound
  requests without exposing them to the script.
- [Request signing](request-signing.md), cryptographic bot identity for signed
  outbound requests.
- [Security](security.md), the full sandbox boundary model.
