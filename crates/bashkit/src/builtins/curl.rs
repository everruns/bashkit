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
//! - Each redirect is checked against the allowlist before it is followed
//! - Compression decompression is size-limited to prevent zip bombs
//! - Ordered data parts are size-checked before each append or file read

pub(crate) mod args;
mod options;
#[cfg(feature = "http_client")]
mod transfer;
#[cfg(feature = "http_client")]
mod wget;

use async_trait::async_trait;
use options::{CurlOptions, WgetOptions};

#[cfg(feature = "http_client")]
use super::limits::CURL_MAX_REQUEST_BODY_BYTES;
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
    /// Verbatim like `Binary`, and joined to the part before it without `&`.
    Json,
}

#[cfg_attr(not(feature = "http_client"), allow(dead_code))]
struct CurlDataPart {
    kind: CurlDataKind,
    value: String,
}

const CURL_HELP: &str = "Usage: curl [OPTIONS] URL...
Transfer data from or to a server.

Short options combine (-fsSL) and take their value attached (-ofile) or as the
next argument. An option that bashkit cannot honor is an error.

Request:
  -X, --request METHOD\trequest method
  -I, --head\t\tfetch headers only
  -H, --header HEADER\tadd header (\"Name: Value\"); @file reads them
  -d, --data DATA\tsend data; @file strips CR/LF
      --data-raw DATA\tsend literal data; @ has no special meaning
      --data-binary DATA\tsend binary data; @file is verbatim
      --data-urlencode DATA\tURL-encode data or @file contents
      --json DATA\tsend JSON, with the headers for it
  -G, --get\t\tappend data options to the URL query
      --url-query DATA\tappend URL-encoded data to the URL query
  -F, --form NAME=VALUE\tmultipart form data; @file, <file, ;type=, ;filename=
      --form-string N=V\tmultipart form data, taken literally
  -T, --upload-file FILE\tupload FILE with PUT
  -u, --user USER:PASS\tbasic authentication
      --oauth2-bearer TOKEN\tbearer authentication
  -A, --user-agent STRING\tcustom user agent
  -e, --referer URL\treferer URL
  -b, --cookie NAME=VALUE\tsend cookies
  -r, --range RANGE\tfetch only these bytes
      --compressed\trequest and decompress compressed response
      --proto, --proto-redir LIST\tallowed protocols, as =https

Response:
  -L, --location\tfollow redirects
      --max-redirs NUM\tmaximum number of redirects
      --post301, --post302, --post303\tkeep POST after such a redirect
  -f, --fail\t\tno output and exit 22 on HTTP errors
      --fail-with-body\texit 22 on HTTP errors, with the output
      --fail-early\tstop at the first URL that fails
  -m, --max-time SECONDS\tmaximum time for each transfer
      --connect-timeout SECONDS\tconnection timeout
      --max-filesize BYTES\trefuse larger responses
      --retry NUM\ttry again after timeouts and temporary HTTP errors
      --retry-delay, --retry-max-time SECONDS
      --retry-all-errors, --retry-connrefused

Output:
  -o, --output FILE\twrite to FILE; one for each URL
  -O, --remote-name\twrite to a file named as in the URL
      --remote-name-all\t-O for every URL
  -J, --remote-header-name\twith -O, take the name from the server
      --output-dir DIR, --create-dirs, --no-clobber
  -C, --continue-at OFFSET\tresume a transfer; - for the size of the file
  -R, --remote-time\tset the time of the file as on the server
  -i, --include\t\tput the response headers in the output
  -D, --dump-header FILE\twrite the response headers to FILE
  -w, --write-out FORMAT\tprint FORMAT after each transfer
  -s, --silent\t\tdo not print errors
  -S, --show-error\twith -s, print errors
  -v, --verbose\t\tprint the request and response headers to stderr

  -h, --help\t\tdisplay this help and exit
  -V, --version\t\toutput version information and exit
";

/// The curl builtin - transfer data from URLs. `CURL_HELP` has the options,
/// `args.rs` what happens with the others.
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
        let options = match CurlOptions::parse(ctx.args) {
            Ok(options) => options,
            Err(usage) => return Ok(*usage),
        };
        if options.help {
            return Ok(ExecResult::ok(CURL_HELP));
        }
        if options.version {
            return Ok(ExecResult::ok("curl 8.7.1 (bashkit)\n"));
        }
        #[cfg(feature = "http_client")]
        if let Some(client) = ctx.http_client {
            return transfer::run(client, &ctx, &options).await;
        }
        Ok(no_network("curl", &options.urls[0]))
    }
}

/// The answer where the host gave the shell no network.
fn no_network(name: &str, url: &str) -> ExecResult {
    ExecResult::err(
        format!(
            "{name}: network access not configured\nURL: {url}\n\
             Note: Network builtins require the 'http_client' feature and\n\
             URL allowlist configuration for security.\n"
        ),
        1,
    )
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
        if index != 0 && !matches!(part.kind, CurlDataKind::Json) {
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
        CurlDataKind::Data | CurlDataKind::Binary | CurlDataKind::Json => {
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
            CurlDataKind::Binary | CurlDataKind::Json => contents,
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
            _ => part.value.as_bytes().to_vec(),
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

const WGET_HELP: &str = "Usage: wget [OPTION]... [URL]...
Download files from the web. An option that bashkit cannot honor is an error.

  -q, --quiet\t\tquiet mode
  -nv, --no-verbose\tone line for each file
  -o, --output-file FILE\tlog messages to FILE
  -a, --append-output FILE\tappend messages to FILE
  -i, --input-file FILE\tdownload the URLs in FILE
  -O, --output-document FILE\twrite documents to FILE (- for stdout)
  -P, --directory-prefix DIR\tsave files in DIR
  -nc, --no-clobber\tskip files that exist
  -c, --continue\tresume getting a file
  -S, --server-response\tprint server response
      --spider\t\tdon't download, just check if URL exists
  -T, --timeout SECONDS\ttimeout for all operations
      --connect-timeout SECONDS\tconnection timeout
  -t, --tries NUM\taccepted; a request is sent once
      --max-redirect NUM\tmaximum number of redirects
      --header \"H: V\"\tadd custom header
  -U, --user-agent STRING\tcustom user agent
      --referer URL\treferer URL
      --user USER, --password PASS\tbasic authentication
      --post-data DATA, --post-file FILE\tPOST data
      --method METHOD\trequest method
      --body-data DATA, --body-file FILE\tdata for --method
      --no-cache\tdisallow server-cached data
      --save-headers\tput the response headers in the file
      --content-on-error\tsave the content of HTTP errors
      --content-disposition\ttake the file name from the server
      --trust-server-names\ttake the file name from the last redirect

  -h, --help\t\tdisplay this help and exit
  -V, --version\t\toutput version information and exit
";

/// The wget builtin - download files from URLs. `WGET_HELP` has the options,
/// `args.rs` what happens with the others.
///
/// Note: Network access requires the 'http_client' feature and proper
/// URL allowlist configuration.
///
/// # Security
///
/// - Response size is limited to prevent memory exhaustion
/// - Only URLs in the allowlist can be accessed, also after a redirect
pub struct Wget;

#[async_trait]
impl Builtin for Wget {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        let options = match WgetOptions::parse(ctx.args) {
            Ok(options) => options,
            Err(usage) => return Ok(*usage),
        };
        if options.help {
            return Ok(ExecResult::ok(WGET_HELP));
        }
        if options.version {
            return Ok(ExecResult::ok("GNU Wget 1.21 (bashkit)\n"));
        }
        #[cfg(feature = "http_client")]
        if let Some(client) = ctx.http_client {
            return wget::run(client, &ctx, &options).await;
        }
        let url = options.urls.first().map_or("", String::as_str);
        Ok(no_network("wget", url))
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
            // wget keeps the query in the name.
            return match parsed.query() {
                Some(query) => format!("{filename}?{}", query.replace('/', "%2F")),
                None => filename.to_string(),
            };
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
        assert_eq!(result.exit_code, 2);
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
