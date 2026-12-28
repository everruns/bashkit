//! Curl and wget builtins - transfer data from URLs
//!
//! Note: These builtins require the `http_client` feature and proper configuration.
//! Network access is restricted by allowlist for security.
//!
//! # Security
//!
//! - URLs must match the configured allowlist
//! - Response size is limited (default: 10MB) to prevent memory exhaustion
//! - Timeouts prevent hanging on unresponsive servers
//! - Multipart field names/filenames are sanitized to prevent header injection (issue #985)
//! - Redirects are not followed automatically (to prevent allowlist bypass)
//! - Compression decompression is size-limited to prevent zip bombs
//! - Ordered data parts are size-checked before each append or file read

use async_trait::async_trait;

#[cfg(feature = "http_client")]
use super::limits::{CURL_MAX_REDIRECTS as MAX_REDIRECTS, CURL_MAX_REQUEST_BODY_BYTES};
#[cfg(feature = "http_client")]
use super::resolve_path;
use super::{Builtin, Context};
use crate::error::Result;
use crate::interpreter::ExecResult;

// Default curl requests should look like the curl version bashkit advertises.
// The lower-level HttpClient keeps its bashkit UA for non-curl callers.
#[cfg(feature = "http_client")]
const DEFAULT_CURL_USER_AGENT: &str = "curl/8.7.1";

#[derive(Clone, Copy)]
enum CurlDataKind {
    Data,
    Raw,
    Binary,
    UrlEncode,
}

#[cfg_attr(not(feature = "http_client"), allow(dead_code))]
struct CurlDataPart {
    kind: CurlDataKind,
    value: String,
}

/// The curl builtin - transfer data from URLs.
///
/// Usage: curl [OPTIONS] URL
///
/// Options:
///   -s, --silent       Silent mode (no progress)
///   -o FILE            Write output to FILE
///   -X METHOD          Specify request method (GET, POST, PUT, DELETE, HEAD)
///   -d DATA            Send data in request body (implies POST if no -X)
///   --data-raw DATA    Send literal data without @file interpretation
///   --data-binary DATA Send data verbatim; @file reads binary bytes
///   --data-urlencode DATA URL-encode data or @file contents
///   -G, --get          Append data options to the URL query
///   -H HEADER          Add header to request (format: "Name: Value")
///   -I, --head         Fetch headers only (HEAD request)
///   -f, --fail         Fail silently on HTTP errors (no output)
///   -L, --location     Follow redirects (up to 10 redirects)
///   -w FORMAT          Write output format after transfer
///   --compressed       Request compressed response and decompress
///   -u, --user U:P     Basic authentication (user:password)
///   -A, --user-agent S Custom user agent string
///   -e, --referer URL  Referer URL
///   -m, --max-time S   Maximum time in seconds for operation
///   --connect-timeout S Maximum time in seconds for connection
///   -v, --verbose      Verbose output
///
/// Note: Network access requires the 'http_client' feature and proper
/// URL allowlist configuration. Without configuration, all requests
/// will fail with an access denied error.
///
/// # Security
///
/// - Response size is limited to prevent memory exhaustion (applies to decompressed size too)
/// - Redirects require each URL to be in the allowlist
/// - Timeouts prevent hanging on slow servers
/// - --compressed decompression is size-limited to prevent zip bombs
pub struct Curl;

#[async_trait]
impl Builtin for Curl {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: curl [OPTIONS] URL\nTransfer data from or to a server.\n\n  -s, --silent\tsilent mode\n  -o FILE\twrite output to FILE\n  -X METHOD\trequest method (GET, POST, PUT, DELETE, HEAD)\n  -d, --data DATA\tsend data; @file strips CR/LF\n  --data-raw DATA\tsend literal data; @ has no special meaning\n  --data-binary DATA\tsend binary data; @file is verbatim\n  --data-urlencode DATA\tURL-encode data or @file contents\n  -G, --get\tappend data options to the URL query\n  -H, --header HEADER\tadd header (\"Name: Value\")\n  -I, --head\tfetch headers only\n  -f, --fail\tfail silently on HTTP errors\n  -L, --location\tfollow redirects\n  -w, --write-out FORMAT\twrite output format after transfer\n  --compressed\trequest and decompress compressed response\n  -u, --user USER:PASS\tbasic authentication\n  -A, --user-agent STRING\tcustom user agent\n  -e, --referer URL\treferer URL\n  -m, --max-time SECONDS\tmaximum time for operation\n  --connect-timeout SECONDS\tconnection timeout\n  -F, --form FIELD\tmultipart form data\n  -v, --verbose\tverbose output\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("curl 8.7.1 (bashkit)"),
        ) {
            return Ok(r);
        }
        // Parse arguments
        let mut silent = false;
        let mut verbose = false;
        let mut output_file: Option<String> = None;
        let mut method = "GET".to_string();
        let mut data_parts: Vec<CurlDataPart> = Vec::new();
        let mut headers: Vec<String> = Vec::new();
        let mut head_only = false;
        let mut fail_on_error = false;
        let mut follow_redirects = false;
        let mut write_out: Option<String> = None;
        let mut compressed = false;
        let mut user_auth: Option<String> = None;
        let mut user_agent: Option<String> = None;
        let mut referer: Option<String> = None;
        let mut max_time: Option<u64> = None;
        let mut connect_timeout: Option<u64> = None;
        let mut url: Option<String> = None;
        let mut form_fields: Vec<String> = Vec::new();
        let mut get_mode = false;
        let mut explicit_method = false;
        let mut data_implies_post = false;

        let mut i = 0;
        while i < ctx.args.len() {
            let arg = &ctx.args[i];
            match arg.as_str() {
                "-s" | "--silent" => silent = true,
                "-v" | "--verbose" => verbose = true,
                "-f" | "--fail" => fail_on_error = true,
                "-L" | "--location" => follow_redirects = true,
                "--compressed" => compressed = true,
                "-I" | "--head" => {
                    head_only = true;
                    method = "HEAD".to_string();
                    explicit_method = true;
                }
                "-o" => {
                    i += 1;
                    if i < ctx.args.len() {
                        output_file = Some(ctx.args[i].clone());
                    }
                }
                "-X" => {
                    i += 1;
                    if i < ctx.args.len() {
                        method = ctx.args[i].clone().to_uppercase();
                        explicit_method = true;
                    }
                }
                "-d" | "--data" => {
                    i += 1;
                    if i < ctx.args.len() {
                        data_parts.push(CurlDataPart {
                            kind: CurlDataKind::Data,
                            value: ctx.args[i].clone(),
                        });
                        data_implies_post = true;
                    }
                }
                "--data-raw" => {
                    i += 1;
                    if i < ctx.args.len() {
                        data_parts.push(CurlDataPart {
                            kind: CurlDataKind::Raw,
                            value: ctx.args[i].clone(),
                        });
                        data_implies_post = true;
                    }
                }
                "--data-binary" => {
                    i += 1;
                    if i < ctx.args.len() {
                        data_parts.push(CurlDataPart {
                            kind: CurlDataKind::Binary,
                            value: ctx.args[i].clone(),
                        });
                        data_implies_post = true;
                    }
                }
                "--data-urlencode" => {
                    i += 1;
                    if i < ctx.args.len() {
                        data_parts.push(CurlDataPart {
                            kind: CurlDataKind::UrlEncode,
                            value: ctx.args[i].clone(),
                        });
                        data_implies_post = true;
                    }
                }
                "-G" | "--get" => get_mode = true,
                "-H" | "--header" => {
                    i += 1;
                    if i < ctx.args.len() {
                        headers.push(ctx.args[i].clone());
                    }
                }
                "-w" | "--write-out" => {
                    i += 1;
                    if i < ctx.args.len() {
                        write_out = Some(ctx.args[i].clone());
                    }
                }
                "-u" | "--user" => {
                    i += 1;
                    if i < ctx.args.len() {
                        user_auth = Some(ctx.args[i].clone());
                    }
                }
                "-A" | "--user-agent" => {
                    i += 1;
                    if i < ctx.args.len() {
                        user_agent = Some(ctx.args[i].clone());
                    }
                }
                "-e" | "--referer" => {
                    i += 1;
                    if i < ctx.args.len() {
                        referer = Some(ctx.args[i].clone());
                    }
                }
                "-m" | "--max-time" => {
                    i += 1;
                    if i < ctx.args.len() {
                        max_time = ctx.args[i].parse().ok();
                    }
                }
                "--connect-timeout" => {
                    i += 1;
                    if i < ctx.args.len() {
                        connect_timeout = ctx.args[i].parse().ok();
                    }
                }
                "-F" | "--form" => {
                    i += 1;
                    if i < ctx.args.len() {
                        form_fields.push(ctx.args[i].clone());
                        data_implies_post = true;
                    }
                }
                _ if arg.starts_with("-d") && arg.len() > 2 => {
                    data_parts.push(CurlDataPart {
                        kind: CurlDataKind::Data,
                        value: arg[2..].to_string(),
                    });
                    data_implies_post = true;
                }
                _ if arg.starts_with("--data=") => {
                    data_parts.push(CurlDataPart {
                        kind: CurlDataKind::Data,
                        value: arg[7..].to_string(),
                    });
                    data_implies_post = true;
                }
                _ if arg.starts_with("--data-raw=") => {
                    data_parts.push(CurlDataPart {
                        kind: CurlDataKind::Raw,
                        value: arg[11..].to_string(),
                    });
                    data_implies_post = true;
                }
                _ if arg.starts_with("--data-binary=") => {
                    data_parts.push(CurlDataPart {
                        kind: CurlDataKind::Binary,
                        value: arg[14..].to_string(),
                    });
                    data_implies_post = true;
                }
                _ if arg.starts_with("--data-urlencode=") => {
                    data_parts.push(CurlDataPart {
                        kind: CurlDataKind::UrlEncode,
                        value: arg[17..].to_string(),
                    });
                    data_implies_post = true;
                }
                _ if !arg.starts_with('-') => {
                    url = Some(arg.clone());
                }
                _ => {
                    // Ignore unknown options for compatibility
                }
            }
            i += 1;
        }

        if data_implies_post && !get_mode && !explicit_method {
            method = "POST".to_string();
        }

        // Validate URL before resolving @file bodies. This keeps failed/no-network
        // invocations from forcing host/VFS reads or large allocations.
        let url = match url {
            Some(u) => u,
            None => {
                return Ok(ExecResult::err("curl: no URL specified\n".to_string(), 3));
            }
        };

        // Validate multipart field names early to reject injection attempts
        // even when network is not configured (defense in depth).
        for field in &form_fields {
            if let Some(eq_pos) = field.find('=') {
                let name = &field[..eq_pos];
                if let Err(e) = sanitize_multipart_name(name, "field name") {
                    return Ok(ExecResult::err(e, 2));
                }
            }
        }

        // Check if network is configured
        #[cfg(feature = "http_client")]
        {
            if let Some(http_client) = ctx.http_client {
                if let Err(e) = http_client.enforce_url_security(&url).await {
                    return Ok(curl_network_error_result(e));
                }
                let data_body = match resolve_data_body(
                    &data_parts,
                    get_mode,
                    ctx.stdin,
                    ctx.cwd,
                    ctx.fs.as_ref(),
                )
                .await
                {
                    Ok(body) => body,
                    Err(result) => return Ok(*result),
                };
                let request_url = if get_mode {
                    match append_data_to_url(&url, data_body.as_deref()) {
                        Ok(url) => url,
                        Err(result) => return Ok(*result),
                    }
                } else {
                    url.clone()
                };
                return execute_curl_request(
                    http_client,
                    &request_url,
                    &method,
                    (!get_mode).then_some(data_body.as_deref()).flatten(),
                    &headers,
                    head_only,
                    silent,
                    verbose,
                    fail_on_error,
                    follow_redirects,
                    write_out.as_deref(),
                    output_file.as_deref(),
                    compressed,
                    user_auth.as_deref(),
                    user_agent.as_deref(),
                    referer.as_deref(),
                    max_time,
                    connect_timeout,
                    &form_fields,
                    &ctx,
                )
                .await;
            }
        }

        // Network not configured
        let _ = (
            silent,
            verbose,
            output_file,
            method,
            data_parts,
            headers,
            head_only,
            fail_on_error,
            follow_redirects,
            write_out,
            compressed,
            user_auth,
            user_agent,
            referer,
            max_time,
            connect_timeout,
            form_fields,
            get_mode,
            explicit_method,
            data_implies_post,
        );

        Ok(ExecResult::err(
            format!(
                "curl: network access not configured\nURL: {}\n\
                 Note: Network builtins require the 'http_client' feature and\n\
                 URL allowlist configuration for security.\n",
                url
            ),
            1,
        ))
    }
}

#[cfg(feature = "http_client")]
fn curl_network_error_result(e: impl std::fmt::Display) -> ExecResult {
    let error_msg = e.to_string();
    let exit_code = if error_msg.contains("access denied") {
        7
    } else if error_msg.contains("timeout") || error_msg.contains("timed out") {
        28
    } else if error_msg.contains("response too large") {
        63
    } else if error_msg.contains("invalid URL") {
        3
    } else {
        1
    };

    ExecResult::err(format!("curl: {}\n", error_msg), exit_code)
}

#[cfg(feature = "http_client")]
fn curl_data_file_error(path: &str) -> ExecResult {
    ExecResult::err(
        format!(
            "curl: Failed reading data file {}: No such file or directory\n",
            path
        ),
        26,
    )
}

#[cfg(feature = "http_client")]
fn curl_body_too_large_error() -> ExecResult {
    ExecResult::err(
        format!(
            "curl: request body too large (max {} bytes)\n",
            CURL_MAX_REQUEST_BODY_BYTES
        ),
        2,
    )
}

#[cfg(feature = "http_client")]
async fn resolve_data_body(
    parts: &[CurlDataPart],
    get_mode: bool,
    stdin: Option<&crate::StreamData>,
    cwd: &std::path::Path,
    fs: &dyn crate::fs::FileSystem,
) -> std::result::Result<Option<Vec<u8>>, Box<ExecResult>> {
    if parts.is_empty() {
        return Ok(None);
    }

    // THREAT[TM-NET-028]: Grow one capped aggregate and reject file metadata
    // that cannot fit before asking the VFS to allocate/read its contents.
    let mut body = Vec::new();
    let mut stdin_available = true;
    for (index, part) in parts.iter().enumerate() {
        if index != 0 {
            append_curl_data_bytes(&mut body, b"&")?;
        }
        let bytes = resolve_curl_data_part(
            part,
            get_mode,
            stdin,
            &mut stdin_available,
            cwd,
            fs,
            body.len(),
        )
        .await?;
        append_curl_data_bytes(&mut body, &bytes)?;
    }
    Ok(Some(body))
}

#[cfg(feature = "http_client")]
async fn resolve_curl_data_part(
    part: &CurlDataPart,
    get_mode: bool,
    stdin: Option<&crate::StreamData>,
    stdin_available: &mut bool,
    cwd: &std::path::Path,
    fs: &dyn crate::fs::FileSystem,
    aggregate_len: usize,
) -> std::result::Result<Vec<u8>, Box<ExecResult>> {
    let file = match part.kind {
        CurlDataKind::Raw => None,
        CurlDataKind::Data | CurlDataKind::Binary => {
            part.value.strip_prefix('@').map(|p| (p, None))
        }
        CurlDataKind::UrlEncode => parse_urlencode_file(&part.value),
    };

    let bytes = if let Some((path, name)) = file {
        let contents = if path == "-" {
            let contents = if *stdin_available {
                stdin
                    .map(crate::StreamData::as_bytes)
                    .unwrap_or_default()
                    .to_vec()
            } else {
                Vec::new()
            };
            *stdin_available = false;
            contents
        } else {
            let resolved = resolve_path(cwd, path);
            let meta = fs
                .stat(&resolved)
                .await
                .map_err(|_| Box::new(curl_data_file_error(path)))?;
            let prefix_len = name.map_or(0, |name| name.len() + 1);
            let remaining = CURL_MAX_REQUEST_BODY_BYTES
                .saturating_sub(aggregate_len)
                .saturating_sub(prefix_len);
            if meta.size > remaining as u64 {
                return Err(Box::new(curl_body_too_large_error()));
            }
            fs.read_file(&resolved)
                .await
                .map_err(|_| Box::new(curl_data_file_error(path)))?
        };

        match part.kind {
            CurlDataKind::Data => contents
                .into_iter()
                .filter(|byte| !matches!(byte, b'\r' | b'\n'))
                .collect(),
            CurlDataKind::Binary => contents,
            CurlDataKind::UrlEncode => {
                let mut encoded = Vec::new();
                if let Some(name) = name {
                    encoded.extend_from_slice(name.as_bytes());
                    encoded.push(b'=');
                }
                encode_curl_data_into(&contents, &mut encoded, get_mode)?;
                encoded
            }
            CurlDataKind::Raw => unreachable!("raw data never treats @ as a file"),
        }
    } else {
        match part.kind {
            CurlDataKind::UrlEncode => encode_inline_urlencode(&part.value, get_mode)?,
            CurlDataKind::Data | CurlDataKind::Raw | CurlDataKind::Binary => {
                part.value.as_bytes().to_vec()
            }
        }
    };

    if aggregate_len.saturating_add(bytes.len()) > CURL_MAX_REQUEST_BODY_BYTES {
        return Err(Box::new(curl_body_too_large_error()));
    }
    Ok(bytes)
}

#[cfg(feature = "http_client")]
fn parse_urlencode_file(value: &str) -> Option<(&str, Option<&str>)> {
    if let Some(path) = value.strip_prefix('@') {
        return Some((path, None));
    }
    let at = value.find('@')?;
    if value.find('=').is_none_or(|equals| at < equals) {
        Some((&value[at + 1..], Some(&value[..at])))
    } else {
        None
    }
}

#[cfg(feature = "http_client")]
fn encode_inline_urlencode(
    value: &str,
    lowercase_escapes: bool,
) -> std::result::Result<Vec<u8>, Box<ExecResult>> {
    let (name, content) = match value.split_once('=') {
        Some((name, content)) => (Some(name), content),
        None => (None, value),
    };
    let mut encoded = Vec::new();
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        encoded.extend_from_slice(name.as_bytes());
        encoded.push(b'=');
    }
    encode_curl_data_into(content.as_bytes(), &mut encoded, lowercase_escapes)?;
    Ok(encoded)
}

#[cfg(feature = "http_client")]
fn encode_curl_data_into(
    input: &[u8],
    output: &mut Vec<u8>,
    lowercase_escapes: bool,
) -> std::result::Result<(), Box<ExecResult>> {
    for byte in input {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                append_curl_data_bytes(output, &[*byte])?;
            }
            b' ' => append_curl_data_bytes(output, b"+")?,
            _ => {
                let hex = if lowercase_escapes {
                    b"0123456789abcdef"
                } else {
                    b"0123456789ABCDEF"
                };
                append_curl_data_bytes(
                    output,
                    &[b'%', hex[(byte >> 4) as usize], hex[(byte & 0x0f) as usize]],
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(feature = "http_client")]
fn append_curl_data_bytes(
    output: &mut Vec<u8>,
    bytes: &[u8],
) -> std::result::Result<(), Box<ExecResult>> {
    if output.len().saturating_add(bytes.len()) > CURL_MAX_REQUEST_BODY_BYTES {
        return Err(Box::new(curl_body_too_large_error()));
    }
    output.extend_from_slice(bytes);
    Ok(())
}

#[cfg(feature = "http_client")]
fn append_data_to_url(
    url: &str,
    data: Option<&[u8]>,
) -> std::result::Result<String, Box<ExecResult>> {
    let Some(data) = data.filter(|data| !data.is_empty()) else {
        return Ok(url.to_string());
    };
    let data = std::str::from_utf8(data).map_err(|_| {
        Box::new(ExecResult::err(
            "curl: data used with -G must form a valid URL query\n".to_string(),
            3,
        ))
    })?;
    let (base, fragment) = url
        .split_once('#')
        .map_or((url, None), |(base, fragment)| (base, Some(fragment)));
    let separator = if base.ends_with('?') || base.ends_with('&') {
        ""
    } else if base.contains('?') {
        "&"
    } else {
        "?"
    };
    let mut combined = String::with_capacity(url.len().saturating_add(data.len() + 1));
    combined.push_str(base);
    combined.push_str(separator);
    combined.push_str(data);
    if let Some(fragment) = fragment {
        combined.push('#');
        combined.push_str(fragment);
    }
    Ok(combined)
}

#[cfg(feature = "http_client")]
fn append_multipart_bytes(body: &mut Vec<u8>, bytes: &[u8]) -> std::result::Result<(), String> {
    if body.len().saturating_add(bytes.len()) > CURL_MAX_REQUEST_BODY_BYTES {
        return Err(format!(
            "curl: request body too large: exceeded {} bytes limit\n",
            CURL_MAX_REQUEST_BODY_BYTES
        ));
    }
    body.extend_from_slice(bytes);
    Ok(())
}

/// Sanitize a multipart field name or filename to prevent header injection.
/// Rejects CR/LF characters (which could inject headers) and escapes quoted-string
/// metacharacters so names cannot terminate `Content-Disposition` parameters.
fn sanitize_multipart_name(value: &str, label: &str) -> std::result::Result<String, String> {
    if value.contains('\r') || value.contains('\n') {
        return Err(format!(
            "curl: multipart {} contains illegal newline characters\n",
            label
        ));
    }

    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == '\\' || ch == '"' {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    Ok(escaped)
}

/// Execute the actual curl request when http_client feature is enabled.
#[cfg(feature = "http_client")]
#[allow(clippy::too_many_arguments)]
async fn execute_curl_request(
    http_client: &crate::network::HttpClient,
    url: &str,
    method: &str,
    data: Option<&[u8]>,
    headers: &[String],
    head_only: bool,
    _silent: bool,
    verbose: bool,
    fail_on_error: bool,
    follow_redirects: bool,
    write_out: Option<&str>,
    output_file: Option<&str>,
    compressed: bool,
    user_auth: Option<&str>,
    user_agent: Option<&str>,
    referer: Option<&str>,
    max_time: Option<u64>,
    connect_timeout: Option<u64>,
    form_fields: &[String],
    ctx: &Context<'_>,
) -> Result<ExecResult> {
    use crate::network::Method;

    // Parse method
    let http_method = match method {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        "PATCH" => Method::Patch,
        _ => {
            return Ok(ExecResult::err(
                format!("curl: unsupported method: {}\n", method),
                1,
            ));
        }
    };

    // Parse headers and add custom ones
    let mut header_pairs: Vec<(String, String)> = Vec::new();
    for header in headers {
        if let Some((name, value)) = header.split_once(':') {
            // Preserve invalid syntax for the HTTP client to reject.
            header_pairs.push((
                name.to_string(),
                value.trim_matches([' ', '\t']).to_string(),
            ));
        }
    }

    if data.is_some() && form_fields.is_empty() && !has_header(&header_pairs, "content-type") {
        header_pairs.push((
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ));
    }

    // Add --compressed header (request gzip/deflate)
    if compressed {
        header_pairs.push(("Accept-Encoding".to_string(), "gzip, deflate".to_string()));
    }

    // Add basic auth header
    if let Some(auth) = user_auth {
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(auth);
        header_pairs.push(("Authorization".to_string(), format!("Basic {}", encoded)));
    }

    // Add the user agent after custom -H headers so -A can override them.
    if let Some(ua) = user_agent {
        header_pairs.retain(|(name, _)| !name.eq_ignore_ascii_case("user-agent"));
        header_pairs.push(("User-Agent".to_string(), ua.to_string()));
    } else if !has_header(&header_pairs, "user-agent") {
        header_pairs.push((
            "User-Agent".to_string(),
            DEFAULT_CURL_USER_AGENT.to_string(),
        ));
    }

    // Add referer
    if let Some(ref_url) = referer {
        header_pairs.push(("Referer".to_string(), ref_url.to_string()));
    }

    // Verbose output buffer
    let mut verbose_output = String::new();

    // Validate the initial URL before reading upload files or buffering bodies.
    if (!form_fields.is_empty() || data.is_some())
        && let Err(e) = http_client.validate_url(url).await
    {
        return Ok(ExecResult::err(format!("curl: {}\n", e), 4));
    }

    if let Some(data) = data
        && data.len() > CURL_MAX_REQUEST_BODY_BYTES
    {
        return Ok(ExecResult::err(
            format!(
                "curl: request body too large: exceeded {} bytes limit\n",
                CURL_MAX_REQUEST_BODY_BYTES
            ),
            26,
        ));
    }

    // Build multipart body if -F fields are present
    let multipart_body: Option<Vec<u8>> = if !form_fields.is_empty() {
        // Random like curl's own, so that no field can contain it by design
        // and the request does not carry the host's clock (TM-INF-018).
        let boundary = match super::random::random_bytes(12) {
            Ok(bytes) => bytes.iter().fold("----bashkit".to_string(), |text, b| {
                format!("{text}{b:02x}")
            }),
            Err(e) => return Ok(ExecResult::err(format!("curl: {e}\n"), 2)),
        };
        header_pairs.push((
            "Content-Type".to_string(),
            format!("multipart/form-data; boundary={}", boundary),
        ));
        let mut body = Vec::new();
        for field in form_fields {
            if let Some(eq_pos) = field.find('=') {
                let name = &field[..eq_pos];
                let value = &field[eq_pos + 1..];

                // Sanitize field name to prevent header injection
                let safe_name = match sanitize_multipart_name(name, "field name") {
                    Ok(n) => n,
                    Err(e) => return Ok(ExecResult::err(e, 2)),
                };

                if let Err(e) =
                    append_multipart_bytes(&mut body, format!("--{}\r\n", boundary).as_bytes())
                {
                    return Ok(ExecResult::err(e, 26));
                }
                if let Some(file_path) = value.strip_prefix('@') {
                    // File upload: key=@filepath[;type=mime]
                    let (path, mime) = if let Some(semi) = file_path.find(';') {
                        let p = &file_path[..semi];
                        let rest = &file_path[semi + 1..];
                        let m = rest
                            .strip_prefix("type=")
                            .unwrap_or("application/octet-stream");
                        if m.bytes()
                            .any(|b| b == b'\r' || b == b'\n' || b == 0 || b.is_ascii_control())
                        {
                            return Ok(ExecResult::err(
                                "curl: invalid characters in multipart MIME type\n".to_string(),
                                2,
                            ));
                        }
                        (p, m.to_string())
                    } else {
                        (file_path, guess_mime(file_path))
                    };
                    let resolved = resolve_path(ctx.cwd, path);
                    let metadata = match ctx.fs.stat(&resolved).await {
                        Ok(metadata) => metadata,
                        Err(e) => {
                            return Ok(ExecResult::err(
                                format!("curl: failed to read upload file {}: {}\n", path, e),
                                26,
                            ));
                        }
                    };
                    let filename = std::path::Path::new(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file".to_string());

                    // Sanitize filename to prevent header injection
                    let safe_filename = match sanitize_multipart_name(&filename, "filename") {
                        Ok(n) => n,
                        Err(e) => return Ok(ExecResult::err(e, 2)),
                    };

                    let disposition = format!(
                        "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                        safe_name, safe_filename
                    );
                    let content_type = format!("Content-Type: {}\r\n\r\n", mime);
                    let remaining = CURL_MAX_REQUEST_BODY_BYTES
                        .saturating_sub(body.len())
                        .saturating_sub(disposition.len())
                        .saturating_sub(content_type.len())
                        as u64;
                    if metadata.size > remaining {
                        return Ok(curl_body_too_large_error());
                    }

                    if let Err(e) = append_multipart_bytes(&mut body, disposition.as_bytes()) {
                        return Ok(ExecResult::err(e, 26));
                    }
                    if let Err(e) = append_multipart_bytes(&mut body, content_type.as_bytes()) {
                        return Ok(ExecResult::err(e, 26));
                    }
                    let file_content = match ctx.fs.read_file(&resolved).await {
                        Ok(content) => content,
                        Err(e) => {
                            return Ok(ExecResult::err(
                                format!("curl: failed to read upload file {}: {}\n", path, e),
                                26,
                            ));
                        }
                    };
                    if let Err(e) = append_multipart_bytes(&mut body, &file_content) {
                        return Ok(ExecResult::err(e, 26));
                    }
                } else {
                    // Text field: key=value
                    if let Err(e) = append_multipart_bytes(
                        &mut body,
                        format!(
                            "Content-Disposition: form-data; name=\"{}\"\r\n\r\n",
                            safe_name
                        )
                        .as_bytes(),
                    ) {
                        return Ok(ExecResult::err(e, 26));
                    }
                    if let Err(e) = append_multipart_bytes(&mut body, value.as_bytes()) {
                        return Ok(ExecResult::err(e, 26));
                    }
                }
                if let Err(e) = append_multipart_bytes(&mut body, b"\r\n") {
                    return Ok(ExecResult::err(e, 26));
                }
            }
        }
        if let Err(e) =
            append_multipart_bytes(&mut body, format!("--{}--\r\n", boundary).as_bytes())
        {
            return Ok(ExecResult::err(e, 26));
        }
        Some(body)
    } else {
        None
    };

    // Make the request
    let mut current_body = if let Some(body) = multipart_body {
        Some(body)
    } else {
        data.map(|d| d.to_vec())
    };
    let mut current_method = http_method;
    let mut current_headers = header_pairs.clone();
    let mut current_url = url.to_string();
    let mut redirect_count = 0;

    loop {
        if verbose {
            verbose_output.push_str(&format!("> {} {} HTTP/1.1\r\n", method, current_url));
            for (name, value) in &current_headers {
                verbose_output.push_str(&format!("> {}: {}\r\n", name, value));
            }
            verbose_output.push_str(">\r\n");
        }

        let result = ctx
            .run_budgeted(http_client.request_with_timeouts(
                current_method,
                &current_url,
                current_body.as_deref(),
                &current_headers,
                max_time,
                connect_timeout,
            ))
            .await?;

        match result {
            Ok(mut response) => {
                if verbose {
                    verbose_output.push_str(&format!("< HTTP/1.1 {}\r\n", response.status));
                    for (name, value) in &response.headers {
                        verbose_output.push_str(&format!("< {}: {}\r\n", name, value));
                    }
                    verbose_output.push_str("<\r\n");
                }

                // Handle redirects if -L flag is set
                if follow_redirects
                    && (response.status == 301
                        || response.status == 302
                        || response.status == 303
                        || response.status == 307
                        || response.status == 308)
                {
                    redirect_count += 1;
                    if redirect_count > MAX_REDIRECTS {
                        return Ok(ExecResult::err(
                            format!("curl: maximum redirects ({}) exceeded\n", MAX_REDIRECTS),
                            47,
                        ));
                    }

                    // Find Location header
                    if let Some((_, location)) = response
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                    {
                        let prev_url = current_url.clone();
                        current_url = resolve_redirect_url(&prev_url, location);

                        // THREAT[TM-NET]: Strip sensitive headers on cross-origin
                        // redirect to prevent credential leakage (issue #998).
                        if !same_origin(&prev_url, &current_url) {
                            current_headers.retain(|(name, _)| {
                                !SENSITIVE_HEADERS
                                    .iter()
                                    .any(|s| name.eq_ignore_ascii_case(s))
                            });
                        }

                        // THREAT[TM-NET]: Per RFC 9110 §15.4, convert POST to GET
                        // on 301/302, and convert any non-GET/HEAD method to GET
                        // on 303, dropping the request body in both cases.
                        if (matches!(response.status, 301 | 302)
                            && matches!(current_method, Method::Post))
                            || (response.status == 303
                                && !matches!(current_method, Method::Get | Method::Head))
                        {
                            current_method = Method::Get;
                            current_body = None;
                        }

                        continue;
                    }
                }

                // Check for HTTP errors if -f flag is set
                if fail_on_error && response.status >= 400 {
                    return Ok(ExecResult {
                        stdout: crate::StreamData::new(),
                        stderr: format!(
                            "curl: (22) The requested URL returned error: {}\n",
                            response.status
                        )
                        .into(),
                        exit_code: 22,
                        control_flow: crate::interpreter::ControlFlow::None,
                        ..Default::default()
                    });
                }

                // Get response body, potentially decompressing
                let body_bytes = if compressed {
                    // Check Content-Encoding header
                    let encoding = response
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-encoding"))
                        .map(|(_, v)| v.as_str());

                    match encoding {
                        Some("gzip") => {
                            decompress_gzip(&response.body, http_client.max_response_bytes())?
                        }
                        Some("deflate") => {
                            decompress_deflate(&response.body, http_client.max_response_bytes())?
                        }
                        _ => std::mem::take(&mut response.body),
                    }
                } else {
                    std::mem::take(&mut response.body)
                };
                // The compressed input is no longer needed after decoding;
                // uncompressed bodies have already moved out without copying.
                response.body = Vec::new();

                // Keep response bytes canonical for files, redirects, and
                // pipelines. Only text consumers may decode invalid UTF-8.
                let output = if head_only {
                    // For -I, output headers
                    let mut header_output = format!("HTTP/1.1 {} OK\r\n", response.status);
                    for (name, value) in &response.headers {
                        header_output.push_str(&format!("{}: {}\r\n", name, value));
                    }
                    header_output.push_str("\r\n");
                    header_output.into_bytes()
                } else {
                    body_bytes
                };

                // Write to file if -o specified
                if let Some(file_path) = output_file {
                    let full_path = resolve_path(ctx.cwd, file_path);
                    if let Err(e) = ctx.fs.write_file(&full_path, &output).await {
                        return Ok(ExecResult::err(
                            format!("curl: failed to write to {}: {}\n", file_path, e),
                            23,
                        ));
                    }
                    // Output write-out format if specified
                    let mut stdout = verbose_output;
                    if let Some(fmt) = write_out {
                        stdout.push_str(&format_write_out(fmt, &response, output.len()));
                    }
                    return Ok(ExecResult::ok(stdout));
                }

                // Append write-out format if specified
                let write_out_text =
                    write_out.map(|fmt| format_write_out(fmt, &response, output.len()));
                let mut final_output = if verbose_output.is_empty() {
                    output
                } else {
                    let mut prefixed = verbose_output.into_bytes();
                    prefixed.extend_from_slice(&output);
                    prefixed
                };
                if let Some(text) = write_out_text {
                    final_output.extend_from_slice(text.as_bytes());
                }

                return Ok(ExecResult::ok(final_output));
            }
            Err(e) => {
                return Ok(curl_network_error_result(e));
            }
        }
    }
}

/// Guess MIME type from file extension
#[cfg(feature = "http_client")]
fn guess_mime(path: &str) -> String {
    match std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
    {
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("html" | "htm") => "text/html",
        Some("txt" | "log" | "csv") => "text/plain",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("pdf") => "application/pdf",
        Some("gz" | "tgz") => "application/gzip",
        Some("tar") => "application/x-tar",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

/// Resolve a redirect URL which may be relative.
#[cfg(feature = "http_client")]
fn resolve_redirect_url(base: &str, location: &str) -> String {
    if location.starts_with("http://") || location.starts_with("https://") {
        location.to_string()
    } else if location.starts_with('/') {
        // Absolute path - combine with base scheme, host, and port
        if let Ok(base_url) = url::Url::parse(base) {
            let host = base_url.host_str().unwrap_or("");
            if let Some(port) = base_url.port() {
                format!("{}://{}:{}{}", base_url.scheme(), host, port, location)
            } else {
                format!("{}://{}{}", base_url.scheme(), host, location)
            }
        } else {
            location.to_string()
        }
    } else {
        // Relative path
        if let Ok(base_url) = url::Url::parse(base)
            && let Ok(resolved) = base_url.join(location)
        {
            return resolved.to_string();
        }
        location.to_string()
    }
}

/// Check if two URLs have the same origin (scheme + host + port).
#[cfg(feature = "http_client")]
fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a_url), Ok(b_url)) = (url::Url::parse(a), url::Url::parse(b)) else {
        return false;
    };
    a_url.scheme() == b_url.scheme()
        && a_url.host_str() == b_url.host_str()
        && a_url.port_or_known_default() == b_url.port_or_known_default()
}

/// Sensitive headers that must not be forwarded cross-origin on redirect.
#[cfg(feature = "http_client")]
const SENSITIVE_HEADERS: &[&str] = &["authorization", "cookie", "proxy-authorization"];

#[cfg(feature = "http_client")]
fn has_header(headers: &[(String, String)], needle: &str) -> bool {
    headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(needle))
}

/// Format the -w/--write-out output.
#[cfg(feature = "http_client")]
fn format_write_out(fmt: &str, response: &crate::network::Response, size: usize) -> String {
    let mut output = fmt.to_string();
    output = output.replace("%{http_code}", &response.status.to_string());
    output = output.replace("%{size_download}", &size.to_string());
    output = output.replace("%{content_type}", {
        response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    });
    output = output.replace("\\n", "\n");
    output = output.replace("\\t", "\t");
    output
}

/// Decompress gzip data with size limit.
///
/// Returns error if decompressed size exceeds max_size (prevents zip bombs).
#[cfg(feature = "http_client")]
fn decompress_gzip(data: &[u8], max_size: usize) -> Result<Vec<u8>> {
    use flate2::read::GzDecoder;
    use std::io::Read;

    let mut decoder = GzDecoder::new(data);
    let mut decompressed = Vec::new();
    let mut buffer = [0u8; 8192];

    loop {
        match decoder.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if decompressed.len() + n > max_size {
                    return Err(crate::error::Error::Network(format!(
                        "decompressed response too large: exceeded {} bytes limit",
                        max_size
                    )));
                }
                decompressed.extend_from_slice(&buffer[..n]);
            }
            Err(e) => {
                return Err(crate::error::Error::Network(format!(
                    "gzip decompression failed: {}",
                    e
                )));
            }
        }
    }

    Ok(decompressed)
}

/// Decompress deflate data with size limit.
///
/// Returns error if decompressed size exceeds max_size (prevents zip bombs).
#[cfg(feature = "http_client")]
fn decompress_deflate(data: &[u8], max_size: usize) -> Result<Vec<u8>> {
    use flate2::read::DeflateDecoder;
    use std::io::Read;

    let mut decoder = DeflateDecoder::new(data);
    let mut decompressed = Vec::new();
    let mut buffer = [0u8; 8192];

    loop {
        match decoder.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if decompressed.len() + n > max_size {
                    return Err(crate::error::Error::Network(format!(
                        "decompressed response too large: exceeded {} bytes limit",
                        max_size
                    )));
                }
                decompressed.extend_from_slice(&buffer[..n]);
            }
            Err(e) => {
                return Err(crate::error::Error::Network(format!(
                    "deflate decompression failed: {}",
                    e
                )));
            }
        }
    }

    Ok(decompressed)
}

/// The wget builtin - download files from URLs.
///
/// Usage: wget [OPTIONS] URL
///
/// Options:
///   -q, --quiet        Quiet mode (no progress output)
///   -O FILE            Write output to FILE (use '-' for stdout)
///   --spider           Don't download, just check if URL exists
///   --header "H: V"    Add custom header
///   -U, --user-agent S Custom user agent string
///   --post-data DATA   POST data with request
///   -t, --tries N      Number of retries (ignored, for compatibility)
///   -T, --timeout S    Timeout in seconds for all operations
///   --connect-timeout S Timeout in seconds for connection
///
/// Note: Network access requires the 'http_client' feature and proper
/// URL allowlist configuration.
///
/// # Security
///
/// - Response size is limited to prevent memory exhaustion
/// - Only URLs in the allowlist can be accessed
pub struct Wget;

#[async_trait]
impl Builtin for Wget {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: wget [OPTIONS] URL\nDownload files from the web.\n\n  -q, --quiet\tquiet mode\n  -O FILE\twrite output to FILE (use '-' for stdout)\n  --spider\tdon't download, just check if URL exists\n  --header \"H: V\"\tadd custom header\n  -U, --user-agent STRING\tcustom user agent\n  --post-data DATA\tPOST data with request\n  -t, --tries NUM\tnumber of retries\n  -T, --timeout SECONDS\ttimeout for all operations\n  --connect-timeout SECONDS\tconnection timeout\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("GNU Wget 1.21 (bashkit)"),
        ) {
            return Ok(r);
        }
        // Parse arguments
        let mut quiet = false;
        let mut output_file: Option<String> = None;
        let mut spider = false;
        let mut headers: Vec<String> = Vec::new();
        let mut user_agent: Option<String> = None;
        let mut post_data: Option<String> = None;
        let mut timeout: Option<u64> = None;
        let mut connect_timeout: Option<u64> = None;
        let mut url: Option<String> = None;

        let mut i = 0;
        while i < ctx.args.len() {
            let arg = &ctx.args[i];
            match arg.as_str() {
                "-q" | "--quiet" => quiet = true,
                "--spider" => spider = true,
                "-O" => {
                    i += 1;
                    if i < ctx.args.len() {
                        output_file = Some(ctx.args[i].clone());
                    }
                }
                "--header" => {
                    i += 1;
                    if i < ctx.args.len() {
                        headers.push(ctx.args[i].clone());
                    }
                }
                "-U" | "--user-agent" => {
                    i += 1;
                    if i < ctx.args.len() {
                        user_agent = Some(ctx.args[i].clone());
                    }
                }
                "--post-data" => {
                    i += 1;
                    if i < ctx.args.len() {
                        post_data = Some(ctx.args[i].clone());
                    }
                }
                "-t" | "--tries" => {
                    // Ignore retry count (for compatibility)
                    i += 1;
                }
                "-T" | "--timeout" => {
                    i += 1;
                    if i < ctx.args.len() {
                        timeout = ctx.args[i].parse().ok();
                    }
                }
                "--connect-timeout" => {
                    i += 1;
                    if i < ctx.args.len() {
                        connect_timeout = ctx.args[i].parse().ok();
                    }
                }
                _ if !arg.starts_with('-') => {
                    url = Some(arg.clone());
                }
                _ => {
                    // Ignore unknown options
                }
            }
            i += 1;
        }

        // Validate URL
        let url = match url {
            Some(u) => u,
            None => {
                return Ok(ExecResult::err("wget: missing URL\n".to_string(), 1));
            }
        };

        // Check if network is configured
        #[cfg(feature = "http_client")]
        {
            if let Some(http_client) = ctx.http_client {
                return execute_wget_request(
                    http_client,
                    &url,
                    quiet,
                    spider,
                    output_file.as_deref(),
                    &headers,
                    user_agent.as_deref(),
                    post_data.as_deref(),
                    timeout,
                    connect_timeout,
                    &ctx,
                )
                .await;
            }
        }

        // Network not configured
        let _ = (
            quiet,
            output_file,
            spider,
            headers,
            user_agent,
            post_data,
            timeout,
            connect_timeout,
        );

        Ok(ExecResult::err(
            format!(
                "wget: network access not configured\nURL: {}\n\
                 Note: Network builtins require the 'http_client' feature and\n\
                 URL allowlist configuration for security.\n",
                url
            ),
            1,
        ))
    }
}

/// Execute the actual wget request when http_client feature is enabled.
#[cfg(feature = "http_client")]
#[allow(clippy::too_many_arguments)]
async fn execute_wget_request(
    http_client: &crate::network::HttpClient,
    url: &str,
    quiet: bool,
    spider: bool,
    output_file: Option<&str>,
    headers: &[String],
    user_agent: Option<&str>,
    post_data: Option<&str>,
    timeout: Option<u64>,
    connect_timeout: Option<u64>,
    ctx: &Context<'_>,
) -> Result<ExecResult> {
    use crate::network::Method;

    // Build header pairs
    let mut header_pairs: Vec<(String, String)> = Vec::new();
    for header in headers {
        if let Some((name, value)) = header.split_once(':') {
            // Preserve invalid syntax for the HTTP client to reject.
            header_pairs.push((
                name.to_string(),
                value.trim_matches([' ', '\t']).to_string(),
            ));
        }
    }

    // Add custom user agent
    if let Some(ua) = user_agent {
        header_pairs.push(("User-Agent".to_string(), ua.to_string()));
    }

    // Determine method and body
    let (method, body) = if spider {
        (Method::Head, None)
    } else if post_data.is_some() {
        (Method::Post, post_data.map(|d| d.as_bytes()))
    } else {
        (Method::Get, None)
    };

    let result = ctx
        .run_budgeted(http_client.request_with_timeouts(
            method,
            url,
            body,
            &header_pairs,
            timeout,
            connect_timeout,
        ))
        .await?;

    match result {
        Ok(response) => {
            // Spider mode - just check if accessible
            if spider {
                if response.status >= 200 && response.status < 400 {
                    let msg = if quiet {
                        String::new()
                    } else {
                        format!(
                            "Spider mode enabled. Check if remote file exists.\nHTTP request sent, awaiting response... {} OK\nRemote file exists.\n",
                            response.status
                        )
                    };
                    return Ok(ExecResult::ok(msg));
                } else {
                    return Ok(ExecResult::err(
                        format!(
                            "Remote file does not exist -- broken link!!!\n\
                             HTTP request sent, awaiting response... {} Error\n",
                            response.status
                        ),
                        8,
                    ));
                }
            }

            // Determine output filename
            let output_path = if let Some(file) = output_file {
                if file == "-" {
                    // Output to stdout
                    return Ok(ExecResult::ok(response.body));
                }
                file.to_string()
            } else {
                // Extract filename from URL
                extract_filename_from_url(url)
            };

            // Progress output
            let mut stderr_msg = String::new();
            if !quiet {
                stderr_msg.push_str(&format!(
                    "Connecting to {}... connected.\n\
                     HTTP request sent, awaiting response... {} OK\n\
                     Length: {} [{}]\n\
                     Saving to: '{}'\n\n",
                    extract_host_from_url(url),
                    response.status,
                    response.body.len(),
                    response
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("application/octet-stream"),
                    output_path
                ));
            }

            // Write to file
            let full_path = resolve_path(ctx.cwd, &output_path);
            if let Err(e) = ctx.fs.write_file(&full_path, &response.body).await {
                return Ok(ExecResult::err(
                    format!("wget: failed to write to {}: {}\n", output_path, e),
                    1,
                ));
            }

            if !quiet {
                stderr_msg.push_str(&format!(
                    "'{}' saved [{}/{}]\n",
                    output_path,
                    response.body.len(),
                    response.body.len()
                ));
            }

            Ok(ExecResult {
                stdout: crate::StreamData::new(),
                stderr: stderr_msg.into(),
                exit_code: 0,
                control_flow: crate::interpreter::ControlFlow::None,
                ..Default::default()
            })
        }
        Err(e) => {
            let error_msg = e.to_string();

            // Determine appropriate exit code
            let exit_code = if error_msg.contains("access denied") || error_msg.contains("timeout")
            {
                4 // Network failure
            } else {
                1 // General error
            };

            Ok(ExecResult::err(format!("wget: {}\n", error_msg), exit_code))
        }
    }
}

/// Extract filename from URL for wget default output.
#[cfg(feature = "http_client")]
fn extract_filename_from_url(url: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url) {
        let path = parsed.path();
        if let Some(filename) = path.rsplit('/').next()
            && !filename.is_empty()
        {
            return filename.to_string();
        }
    }
    "index.html".to_string()
}

/// Extract host from URL for wget progress output.
#[cfg(feature = "http_client")]
fn extract_host_from_url(url: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url)
        && let Some(host) = parsed.host_str()
    {
        return host.to_string();
    }
    "unknown".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::fs::{FileSystem, InMemoryFs};

    async fn run_curl(args: &[&str]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Curl.execute(ctx).await.unwrap()
    }

    async fn run_wget(args: &[&str]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: None,
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Wget.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_curl_no_url() {
        let result = run_curl(&[]).await;
        assert_ne!(result.exit_code, 0);
        assert!(result.stderr.contains("no URL specified"));
    }

    #[tokio::test]
    async fn test_curl_with_url_no_network() {
        let result = run_curl(&["https://example.com"]).await;
        // Should fail gracefully without network config
        assert_ne!(result.exit_code, 0);
        assert!(result.stderr.contains("network access not configured"));
    }

    #[tokio::test]
    async fn test_wget_no_url() {
        let result = run_wget(&[]).await;
        assert_ne!(result.exit_code, 0);
        assert!(result.stderr.contains("missing URL"));
    }

    #[tokio::test]
    async fn test_wget_with_url_no_network() {
        let result = run_wget(&["https://example.com"]).await;
        assert_ne!(result.exit_code, 0);
        assert!(result.stderr.contains("network access not configured"));
    }

    async fn run_curl_with_stdin_and_fs(
        args: &[&str],
        stdin: Option<&str>,
        files: &[(&str, &[u8])],
    ) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        for (path, content) in files {
            fs.write_file(std::path::Path::new(path), content)
                .await
                .unwrap();
        }
        let mut variables = HashMap::new();
        let env = HashMap::new();
        let mut cwd = PathBuf::from("/");

        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            args: &args,
            env: &env,
            variables: &mut variables,
            cwd: &mut cwd,
            fs,
            stdin: crate::builtins::test_stream_opt(stdin),
            #[cfg(feature = "http_client")]
            http_client: None,
            #[cfg(feature = "git")]
            git_client: None,
            #[cfg(feature = "ssh")]
            ssh_client: None,
            shell: None,
        };

        Curl.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_curl_data_at_stdin() {
        let result =
            run_curl_with_stdin_and_fs(&["-d", "@-", "https://example.com"], Some("hello"), &[])
                .await;
        assert!(result.stderr.contains("network access not configured"));
    }

    #[tokio::test]
    async fn test_curl_data_at_file() {
        let result = run_curl_with_stdin_and_fs(
            &["-d", "@/data.json", "https://example.com"],
            None,
            &[("/data.json", b"{\"key\":\"value\"}")],
        )
        .await;
        assert!(result.stderr.contains("network access not configured"));
    }

    #[tokio::test]
    async fn test_curl_data_at_file_not_found_without_network_does_not_read() {
        let result =
            run_curl_with_stdin_and_fs(&["-d", "@/missing.json", "https://example.com"], None, &[])
                .await;
        assert_ne!(result.exit_code, 0);
        assert!(result.stderr.contains("network access not configured"));
    }

    #[tokio::test]
    async fn test_curl_data_at_file_without_url_does_not_read() {
        let result = run_curl_with_stdin_and_fs(&["-d", "@/missing.json"], None, &[]).await;
        assert_ne!(result.exit_code, 0);
        assert_eq!(result.exit_code, 3);
        assert!(result.stderr.contains("no URL specified"));
    }

    #[tokio::test]
    async fn test_curl_data_at_stdin_none() {
        let result =
            run_curl_with_stdin_and_fs(&["-d", "@-", "https://example.com"], None, &[]).await;
        assert!(result.stderr.contains("network access not configured"));
    }

    #[tokio::test]
    async fn test_curl_data_literal_no_at() {
        // Regular -d without @ prefix should pass through unchanged
        let result =
            run_curl_with_stdin_and_fs(&["-d", "plain-data", "https://example.com"], None, &[])
                .await;
        assert!(result.stderr.contains("network access not configured"));
    }

    #[test]
    fn test_sanitize_multipart_name_escapes_backslash_before_quote() {
        let result = sanitize_multipart_name("foo\\\"; filename=evil", "field name").unwrap();
        assert_eq!(result, "foo\\\\\\\"; filename=evil");
    }

    #[cfg(feature = "http_client")]
    mod network_tests {
        use super::*;

        #[tokio::test]
        async fn test_curl_data_at_stdin_body_too_large() {
            let fs = InMemoryFs::new();
            let large_body = crate::StreamData::from("x".repeat(CURL_MAX_REQUEST_BODY_BYTES + 1));
            let parts = [CurlDataPart {
                kind: CurlDataKind::Data,
                value: "@-".to_string(),
            }];
            let result = resolve_data_body(
                &parts,
                false,
                Some(&large_body),
                std::path::Path::new("/"),
                &fs,
            )
            .await;

            let err = result.expect_err("oversize stdin body should be rejected");
            assert_eq!(err.exit_code, 2);
            assert!(err.stderr.contains("request body too large"));
        }

        #[test]
        fn test_extract_filename_from_url() {
            assert_eq!(
                extract_filename_from_url("https://example.com/file.txt"),
                "file.txt"
            );
            assert_eq!(
                extract_filename_from_url("https://example.com/path/to/document.pdf"),
                "document.pdf"
            );
            assert_eq!(
                extract_filename_from_url("https://example.com/"),
                "index.html"
            );
            assert_eq!(
                extract_filename_from_url("https://example.com"),
                "index.html"
            );
        }

        #[test]
        fn test_resolve_redirect_url_absolute() {
            let base = "https://example.com/original";
            assert_eq!(
                resolve_redirect_url(base, "https://other.com/new"),
                "https://other.com/new"
            );
        }

        #[test]
        fn test_resolve_redirect_url_absolute_path() {
            let base = "https://example.com/original/path";
            assert_eq!(
                resolve_redirect_url(base, "/new/path"),
                "https://example.com/new/path"
            );
        }

        #[test]
        fn test_resolve_redirect_url_relative() {
            let base = "https://example.com/original/";
            assert_eq!(
                resolve_redirect_url(base, "relative"),
                "https://example.com/original/relative"
            );
        }

        #[test]
        fn test_resolve_redirect_url_preserves_port() {
            let base = "http://localhost:8080/original";
            assert_eq!(
                resolve_redirect_url(base, "/new/path"),
                "http://localhost:8080/new/path"
            );
        }

        #[test]
        fn test_resolve_redirect_url_no_port() {
            let base = "https://example.com/original";
            assert_eq!(
                resolve_redirect_url(base, "/new"),
                "https://example.com/new"
            );
        }

        #[test]
        fn test_same_origin_true() {
            assert!(same_origin(
                "https://example.com/path1",
                "https://example.com/path2"
            ));
        }

        #[test]
        fn test_same_origin_false_different_host() {
            assert!(!same_origin(
                "https://example.com/path",
                "https://other.com/path"
            ));
        }

        #[test]
        fn test_same_origin_false_different_port() {
            assert!(!same_origin(
                "http://localhost:8080/path",
                "http://localhost:9090/path"
            ));
        }

        #[test]
        fn test_same_origin_false_different_scheme() {
            assert!(!same_origin(
                "http://example.com/path",
                "https://example.com/path"
            ));
        }

        #[test]
        fn test_sensitive_headers_stripped_cross_origin() {
            let headers = vec![
                ("Authorization".to_string(), "Bearer secret".to_string()),
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Cookie".to_string(), "session=abc".to_string()),
            ];
            let mut filtered = headers.clone();
            filtered.retain(|(name, _)| {
                !SENSITIVE_HEADERS
                    .iter()
                    .any(|s| name.eq_ignore_ascii_case(s))
            });
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].0, "Content-Type");
        }

        #[test]
        fn test_sanitize_multipart_name_normal() {
            let result = sanitize_multipart_name("field1", "field name").unwrap();
            assert_eq!(result, "field1");
        }

        #[test]
        fn test_sanitize_multipart_name_escapes_quotes() {
            let result = sanitize_multipart_name("fie\"ld", "field name").unwrap();
            assert_eq!(result, "fie\\\"ld");
        }

        #[test]
        fn test_sanitize_multipart_name_rejects_cr() {
            let result = sanitize_multipart_name("field\r\nInjected: header", "field name");
            assert!(result.is_err());
            assert!(result.unwrap_err().contains("illegal newline"));
        }

        #[test]
        fn test_sanitize_multipart_name_rejects_lf() {
            let result = sanitize_multipart_name("field\nInjected: header", "field name");
            assert!(result.is_err());
            assert!(result.unwrap_err().contains("illegal newline"));
        }

        #[test]
        fn test_sanitize_multipart_name_rejects_bare_cr() {
            let result = sanitize_multipart_name("field\rname", "filename");
            assert!(result.is_err());
        }

        #[tokio::test]
        async fn test_curl_multipart_field_name_with_quotes() {
            // Field name with quotes should be escaped, not cause injection
            let result = run_curl_with_stdin_and_fs(
                &["-F", "fie\"ld=value", "https://example.com"],
                None,
                &[],
            )
            .await;
            // Should reach network error (field name accepted after escaping)
            assert!(result.stderr.contains("network access not configured"));
        }

        #[tokio::test]
        async fn test_curl_multipart_field_name_with_newline_rejected() {
            // Field name with newline must be rejected
            let result = run_curl_with_stdin_and_fs(
                &["-F", "field\r\nInjected: evil=value", "https://example.com"],
                None,
                &[],
            )
            .await;
            assert_ne!(result.exit_code, 0);
            assert!(result.stderr.contains("illegal newline"));
        }

        #[tokio::test]
        async fn test_curl_multipart_normal_field_works() {
            // Normal field names should work fine
            let result = run_curl_with_stdin_and_fs(
                &["-F", "username=alice", "https://example.com"],
                None,
                &[],
            )
            .await;
            // Should reach network error (multipart built successfully)
            assert!(result.stderr.contains("network access not configured"));
        }
        struct ReadCountingFs {
            inner: InMemoryFs,
            reads: Arc<std::sync::atomic::AtomicUsize>,
            reported_size: Option<u64>,
        }

        impl crate::fs::FileSystemExt for ReadCountingFs {}

        #[async_trait::async_trait]
        impl FileSystem for ReadCountingFs {
            async fn read_file(&self, path: &std::path::Path) -> Result<Vec<u8>> {
                self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.inner.read_file(path).await
            }

            async fn write_file(&self, path: &std::path::Path, content: &[u8]) -> Result<()> {
                self.inner.write_file(path, content).await
            }

            async fn append_file(&self, path: &std::path::Path, content: &[u8]) -> Result<()> {
                self.inner.append_file(path, content).await
            }

            async fn mkdir(&self, path: &std::path::Path, recursive: bool) -> Result<()> {
                self.inner.mkdir(path, recursive).await
            }

            async fn remove(&self, path: &std::path::Path, recursive: bool) -> Result<()> {
                self.inner.remove(path, recursive).await
            }

            async fn stat(&self, path: &std::path::Path) -> Result<crate::fs::Metadata> {
                let mut metadata = self.inner.stat(path).await?;
                if let Some(size) = self.reported_size {
                    metadata.size = size;
                }
                Ok(metadata)
            }

            async fn read_dir(&self, path: &std::path::Path) -> Result<Vec<crate::fs::DirEntry>> {
                self.inner.read_dir(path).await
            }

            async fn exists(&self, path: &std::path::Path) -> Result<bool> {
                self.inner.exists(path).await
            }

            async fn rename(&self, from: &std::path::Path, to: &std::path::Path) -> Result<()> {
                self.inner.rename(from, to).await
            }

            async fn copy(&self, from: &std::path::Path, to: &std::path::Path) -> Result<()> {
                self.inner.copy(from, to).await
            }

            async fn symlink(
                &self,
                target: &std::path::Path,
                link: &std::path::Path,
            ) -> Result<()> {
                self.inner.symlink(target, link).await
            }

            async fn read_link(&self, path: &std::path::Path) -> Result<std::path::PathBuf> {
                self.inner.read_link(path).await
            }

            async fn chmod(&self, path: &std::path::Path, mode: u32) -> Result<()> {
                self.inner.chmod(path, mode).await
            }

            async fn set_modified_time(
                &self,
                path: &std::path::Path,
                time: crate::time_compat::SystemTime,
            ) -> Result<()> {
                self.inner.set_modified_time(path, time).await
            }
        }

        #[tokio::test]
        async fn test_curl_oversized_data_file_rejected_before_read() {
            let inner = InMemoryFs::new();
            inner
                .write_file(std::path::Path::new("/large.bin"), b"tiny sentinel")
                .await
                .unwrap();
            let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let fs = ReadCountingFs {
                inner,
                reads: reads.clone(),
                reported_size: Some(CURL_MAX_REQUEST_BODY_BYTES as u64 + 1),
            };
            let parts = [CurlDataPart {
                kind: CurlDataKind::Binary,
                value: "@/large.bin".to_string(),
            }];

            let result =
                resolve_data_body(&parts, false, None, std::path::Path::new("/"), &fs).await;

            let error = result.expect_err("oversized file should be rejected");
            assert_eq!(error.exit_code, 2);
            assert!(error.stderr.contains("request body too large"));
            assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        }

        #[tokio::test]
        async fn test_curl_multipart_blocked_url_does_not_read_upload_file() {
            let inner = InMemoryFs::new();
            inner
                .write_file(std::path::Path::new("/large.bin"), b"large upload")
                .await
                .unwrap();
            let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let fs: Arc<dyn FileSystem> = Arc::new(ReadCountingFs {
                inner,
                reads: reads.clone(),
                reported_size: None,
            });
            let mut bash = crate::Bash::builder()
                .fs(fs)
                .network(crate::NetworkAllowlist::new())
                .build();

            let result = bash
                .exec("curl -s -F file=@/large.bin https://blocked.example")
                .await
                .unwrap();

            assert_ne!(result.exit_code, 0);
            assert!(result.stderr.contains("access denied"));
            assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        }

        struct OkTransport;

        #[async_trait::async_trait]
        impl crate::network::HttpTransport for OkTransport {
            async fn execute(
                &self,
                _request: crate::network::HttpTransportRequest,
            ) -> std::result::Result<crate::network::Response, crate::network::HttpTransportError>
            {
                Ok(crate::network::Response {
                    status: 200,
                    headers: vec![],
                    body: b"ok".to_vec(),
                })
            }
        }

        #[tokio::test]
        async fn test_curl_multipart_oversized_upload_file_rejected_before_read() {
            let inner = InMemoryFs::new();
            inner
                .write_file(std::path::Path::new("/large.bin"), b"tiny sentinel")
                .await
                .unwrap();
            let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let fs: Arc<dyn FileSystem> = Arc::new(ReadCountingFs {
                inner,
                reads: reads.clone(),
                reported_size: Some(CURL_MAX_REQUEST_BODY_BYTES as u64 + 1),
            });
            let mut bash = crate::Bash::builder()
                .fs(fs)
                .network(crate::NetworkAllowlist::allow_all())
                .http_transport(Arc::new(OkTransport))
                .build();

            let result = bash
                .exec("curl -s -F file=@/large.bin https://example.com")
                .await
                .unwrap();

            assert_eq!(result.exit_code, 2);
            assert!(result.stderr.contains("request body too large"));
            assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
        }

        #[tokio::test]
        async fn test_curl_multipart_missing_upload_file_returns_error() {
            let mut bash = crate::Bash::builder()
                .network(crate::NetworkAllowlist::allow_all())
                .http_transport(Arc::new(OkTransport))
                .build();

            let result = bash
                .exec("curl -s -F file=@/missing.bin https://example.com")
                .await
                .unwrap();

            assert_eq!(result.exit_code, 26);
            assert!(
                result
                    .stderr
                    .contains("failed to read upload file /missing.bin")
            );
        }

        #[tokio::test]
        async fn test_curl_multipart_type_rejects_crlf_injection() {
            let mut bash = crate::Bash::builder()
                .network(crate::NetworkAllowlist::allow_all())
                .http_transport(Arc::new(OkTransport))
                .build();
            bash.fs()
                .write_file(std::path::Path::new("/up.txt"), b"hello")
                .await
                .unwrap();

            let result = bash
                .exec("curl -s -F $'file=@/up.txt;type=text/plain\\r\\nX-Injected: yes' https://example.com")
                .await
                .unwrap();
            assert_eq!(result.exit_code, 2);
            assert!(
                result
                    .stderr
                    .contains("invalid characters in multipart MIME type"),
                "stderr: {}",
                result.stderr
            );
        }

        #[tokio::test]
        async fn test_curl_303_converts_put_to_get_and_drops_body() {
            use crate::network::{
                HttpTransport, HttpTransportError, HttpTransportRequest, Method, Response,
            };
            use std::sync::Mutex;

            type SeenRequests = Arc<Mutex<Vec<(Method, Option<Vec<u8>>)>>>;

            struct Redirect303Transport {
                seen: SeenRequests,
            }

            #[async_trait::async_trait]
            impl HttpTransport for Redirect303Transport {
                async fn execute(
                    &self,
                    request: HttpTransportRequest,
                ) -> std::result::Result<Response, HttpTransportError> {
                    let mut seen = self.seen.lock().unwrap();
                    let first = seen.is_empty();
                    seen.push((request.method, request.body));
                    if first {
                        Ok(Response {
                            status: 303,
                            headers: vec![(
                                "Location".to_string(),
                                "https://example.com/final".to_string(),
                            )],
                            body: Vec::new(),
                        })
                    } else {
                        Ok(Response {
                            status: 200,
                            headers: Vec::new(),
                            body: b"done".to_vec(),
                        })
                    }
                }
            }

            let seen = Arc::new(Mutex::new(Vec::new()));
            let mut bash = crate::Bash::builder()
                .network(crate::NetworkAllowlist::allow_all())
                .http_transport(Arc::new(Redirect303Transport { seen: seen.clone() }))
                .build();

            let result = bash
                .exec("curl -s -L -X PUT -d 'secret-body' https://example.com/start")
                .await
                .unwrap();
            assert_eq!(result.exit_code, 0, "stderr: {}", result.stderr);
            assert_eq!(result.stdout, "done");

            let requests = seen.lock().unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0].0, Method::Put);
            assert_eq!(requests[0].1.as_deref(), Some(&b"secret-body"[..]));
            assert_eq!(requests[1].0, Method::Get);
            assert_eq!(requests[1].1, None);
        }
    }
}
