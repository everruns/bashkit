//! What curl does for each URL, and the redirects it shares with wget.
//!
//! Decision: `-s` hides what curl says about a failed transfer, as the real
//! one does. It does not hide what only bashkit can say: that the policy of
//! the host refused a URL, or that one of bashkit's own limits was met.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::options::{CurlOptions, FormContent, FormField, Output, Protocols};
use super::{
    DEFAULT_CURL_USER_AGENT, SENSITIVE_HEADERS, append_data_to_url, append_multipart_bytes,
    curl_body_too_large_error, curl_data_file_error, curl_network_error_result, decompress_deflate,
    decompress_gzip, guess_mime, has_header, resolve_data_body, resolve_redirect_url, same_origin,
    sanitize_multipart_name,
};
use crate::builtins::limits::{
    CURL_MAX_REDIRECTS, CURL_MAX_REQUEST_BODY_BYTES, CURL_MAX_RETRY_WAIT_SECONDS,
};
use crate::builtins::{Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;
use crate::network::{HttpClient, Method, Response};
use crate::time_compat::Instant;

/// The words after a status code.
pub(super) fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        507 => "Insufficient Storage",
        511 => "Network Authentication Required",
        _ => "",
    }
}

/// The status line and headers as they stand in front of a body.
pub(super) fn header_block(response: &Response) -> String {
    let status = format!("{} {}", response.status, reason(response.status));
    let mut block = format!("HTTP/1.1 {}\r\n", status.trim_end());
    for (name, value) in &response.headers {
        block.push_str(&format!("{name}: {value}\r\n"));
    }
    block.push_str("\r\n");
    block
}

pub(super) fn header<'r>(response: &'r Response, name: &str) -> Option<&'r str> {
    let found = |(key, _): &&(String, String)| key.eq_ignore_ascii_case(name);
    response.headers.iter().find(found).map(|(_, v)| v.as_str())
}

/// One request, which a redirect turns into the next.
#[derive(Clone)]
pub(super) struct Hop {
    pub url: String,
    pub method: Method,
    pub body: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
}

impl Hop {
    /// Where `response` leads, if it is a redirect.
    pub(super) fn target(&self, response: &Response) -> Option<String> {
        if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return None;
        }
        header(response, "location").map(|location| resolve_redirect_url(&self.url, location))
    }

    /// Go to `url`. `keep_post` is for `--post301` and the like.
    pub(super) fn follow(&mut self, url: String, status: u16, keep_post: bool) {
        // THREAT[TM-NET]: Strip sensitive headers on cross-origin
        // redirect to prevent credential leakage (issue #998).
        if !same_origin(&self.url, &url) {
            self.headers.retain(|(name, _)| {
                !SENSITIVE_HEADERS
                    .iter()
                    .any(|s| name.eq_ignore_ascii_case(s))
            });
        }
        // THREAT[TM-NET]: Per RFC 9110 §15.4, convert POST to GET
        // on 301/302, and convert any non-GET/HEAD method to GET
        // on 303, dropping the request body in both cases.
        let posts = matches!(self.method, Method::Post);
        if !(posts && keep_post)
            && ((matches!(status, 301 | 302) && posts)
                || (status == 303 && !matches!(self.method, Method::Get | Method::Head)))
        {
            self.method = Method::Get;
            self.body = None;
        }
        self.url = url;
    }
}

/// `Name: value` as given on a command line; `None` if there is no colon.
pub(super) fn split_header(line: &str) -> Option<(String, String)> {
    let (name, value) = line.split_once(':')?;
    // Preserve invalid syntax for the HTTP client to reject.
    Some((
        name.to_string(),
        value.trim_matches([' ', '\t']).to_string(),
    ))
}

pub(super) fn basic_auth(user: &str, password: &str) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
    format!("Basic {encoded}")
}

/// The file name in `Content-Disposition`, without any directory.
pub(super) fn disposition_name(response: &Response) -> Option<String> {
    let value = header(response, "content-disposition")?;
    let at = value.to_ascii_lowercase().find("filename=")? + "filename=".len();
    let rest = value.get(at..)?;
    let name = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest.split(';').next()?.trim(),
    };
    // THREAT[TM-NET-041]: the server chooses this name, so it stays in the
    // directory of the download.
    let name = name.rsplit(['/', '\\']).next()?;
    is_file_name(name).then(|| name.to_string())
}

fn is_file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.chars().any(char::is_control)
}

/// What a failed transfer means for the exit status and `%{errormsg}`.
struct Failure {
    code: i32,
    message: String,
    /// Shown also with `-s`, see the top of this file.
    always_shown: bool,
}

impl Failure {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            always_shown: false,
        }
    }

    fn shown(code: i32, message: impl Into<String>) -> Self {
        Self {
            always_shown: true,
            ..Self::new(code, message)
        }
    }

    fn network(error: impl std::fmt::Display) -> Self {
        let result = curl_network_error_result(error);
        let message = result.stderr.to_string();
        let message = message.trim_start_matches("curl: ").trim_end().to_string();
        // The host's allowlist, its hooks and the limits here.
        let always_shown = matches!(result.exit_code, 3 | 7 | 63)
            || message.contains("cancelled by before_http hook");
        Self {
            code: result.exit_code,
            message,
            always_shown,
        }
    }

    fn line(&self) -> String {
        // Policy errors keep their text; the rest is numbered as in curl.
        if self.always_shown {
            format!("curl: {}\n", self.message)
        } else {
            format!("curl: ({}) {}\n", self.code, self.message)
        }
    }

    /// Whether `--retry` tries again.
    fn is_transient(&self, options: &CurlOptions) -> bool {
        // A policy or a limit gives the same answer again.
        !self.always_shown
            && (self.code == 28
                || options.retry_all_errors
                || (options.retry_connrefused && self.code == 1))
    }
}

/// What is known about a transfer at its end, for `-w`.
#[derive(Default)]
struct Report {
    status: u16,
    size: usize,
    header_size: usize,
    header_count: usize,
    uploaded: usize,
    redirects: u32,
    redirect_url: Option<String>,
    url: String,
    effective_url: String,
    method: &'static str,
    file: String,
    content_type: String,
    headers: Vec<(String, String)>,
    elapsed: Duration,
    index: usize,
    exit_code: i32,
    error: String,
}

const TIMES: &[&str] = &[
    "time_appconnect",
    "time_connect",
    "time_namelookup",
    "time_pretransfer",
    "time_redirect",
    "time_starttransfer",
];

impl Report {
    fn new(url: &str, method: Method, index: usize) -> Self {
        Self {
            url: url.to_string(),
            effective_url: url.to_string(),
            method: method.as_str(),
            index,
            ..Self::default()
        }
    }

    fn variable(&self, name: &str) -> Option<String> {
        let speed = |size: usize| {
            let seconds = self.elapsed.as_secs_f64().max(1e-6);
            format!("{:.0}", size as f64 / seconds)
        };
        let scheme = || self.effective_url.split("://").next().unwrap_or("");
        Some(match name {
            "http_code" | "response_code" => format!("{:03}", self.status),
            "http_connect" => "000".to_string(),
            "size_download" => self.size.to_string(),
            "size_upload" => self.uploaded.to_string(),
            "size_header" => self.header_size.to_string(),
            "num_headers" => self.header_count.to_string(),
            "num_redirects" => self.redirects.to_string(),
            "num_connects" => (self.redirects + u32::from(self.status != 0)).to_string(),
            "redirect_url" => self.redirect_url.clone().unwrap_or_default(),
            "url" => self.url.clone(),
            "url_effective" => self.effective_url.clone(),
            "method" => self.method.to_string(),
            "filename_effective" => self.file.clone(),
            "content_type" => self.content_type.clone(),
            "scheme" => scheme().to_ascii_uppercase(),
            "http_version" => if self.status == 0 { "0" } else { "1.1" }.to_string(),
            "urlnum" => self.index.to_string(),
            "exitcode" => self.exit_code.to_string(),
            "errormsg" => self.error.clone(),
            "time_total" => format!("{:.6}", self.elapsed.as_secs_f64()),
            "speed_download" => speed(self.size),
            "speed_upload" => speed(self.uploaded),
            // Not known here, which curl shows in the same way.
            _ if TIMES.contains(&name) => "0.000000".to_string(),
            "local_ip" | "remote_ip" | "referer" | "ftp_entry_path" | "certs" => String::new(),
            "local_port"
            | "remote_port"
            | "num_certs"
            | "conn_id"
            | "xfer_id"
            | "size_request"
            | "ssl_verify_result"
            | "proxy_ssl_verify_result" => "0".to_string(),
            "json" => self.json(),
            "header_json" => self.header_json(),
            _ => return None,
        })
    }

    fn json(&self) -> String {
        let mut map = serde_json::Map::new();
        for name in [
            "content_type",
            "errormsg",
            "exitcode",
            "filename_effective",
            "http_code",
            "http_version",
            "method",
            "num_connects",
            "num_headers",
            "num_redirects",
            "redirect_url",
            "response_code",
            "scheme",
            "size_download",
            "size_header",
            "size_upload",
            "speed_download",
            "speed_upload",
            "time_total",
            "url",
            "url_effective",
            "urlnum",
        ] {
            let text = self.variable(name).unwrap_or_default();
            let is_text = matches!(
                name,
                "content_type"
                    | "errormsg"
                    | "filename_effective"
                    | "http_version"
                    | "method"
                    | "redirect_url"
                    | "scheme"
                    | "url"
                    | "url_effective"
            );
            let value = if text.is_empty() {
                serde_json::Value::Null
            } else if is_text {
                text.into()
            } else if name == "time_total" {
                text.parse::<f64>().unwrap_or_default().into()
            } else {
                text.parse::<u64>().unwrap_or_default().into()
            };
            map.insert(name.to_string(), value);
        }
        serde_json::Value::Object(map).to_string()
    }

    fn header_json(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for (name, _) in &self.headers {
            let name = name.to_ascii_lowercase();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let lines: Vec<String> = names
            .iter()
            .map(|name| {
                let values: Vec<&str> = self
                    .headers
                    .iter()
                    .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str())
                    .collect();
                format!("{}:{}", serde_json::json!(name), serde_json::json!(values))
            })
            .collect();
        format!("{{{}\n}}", lines.join(",\n"))
    }

    /// Expand the `-w` format into `out` and `err`.
    fn write(&self, format: &str, out: &mut Vec<u8>, err: &mut String) {
        let mut text = String::new();
        let mut to_stderr = false;
        let mut rest = format;
        let flush = |text: &mut String, to_stderr: bool, out: &mut Vec<u8>, err: &mut String| {
            if to_stderr {
                err.push_str(text);
            } else {
                out.extend_from_slice(text.as_bytes());
            }
            text.clear();
        };
        let mut unknown = String::new();
        while let Some(at) = rest.find(['%', '\\']) {
            text.push_str(&rest[..at]);
            let tail = &rest[at..];
            rest = &tail[1..];
            if tail.starts_with('\\') {
                let next = rest.chars().next();
                match next {
                    Some('n') => text.push('\n'),
                    Some('r') => text.push('\r'),
                    Some('t') => text.push('\t'),
                    Some(other) => text.extend(['\\', other]),
                    None => text.push('\\'),
                }
                rest = &rest[next.map_or(0, char::len_utf8)..];
            } else if let Some(after) = rest.strip_prefix('%') {
                text.push('%');
                rest = after;
            } else if let Some((name, after)) =
                rest.strip_prefix('{').and_then(|r| r.split_once('}'))
            {
                rest = after;
                match name {
                    "stderr" | "stdout" => {
                        flush(&mut text, to_stderr, out, err);
                        to_stderr = name == "stderr";
                    }
                    // The rest is for a transfer that failed.
                    "onerror" if self.exit_code != 0 => {}
                    "onerror" => {
                        rest = "";
                        break;
                    }
                    _ => match self.variable(name) {
                        Some(value) => text.push_str(&value),
                        None => unknown
                            .push_str(&format!("curl: unknown --write-out variable: '{name}'\n")),
                    },
                }
            } else if let Some((name, after)) =
                rest.strip_prefix("header{").and_then(|r| r.split_once('}'))
            {
                rest = after;
                let found = |(key, _): &&(String, String)| key.eq_ignore_ascii_case(name);
                if let Some((_, value)) = self.headers.iter().find(found) {
                    text.push_str(value);
                }
            } else {
                text.push('%');
            }
        }
        text.push_str(rest);
        flush(&mut text, to_stderr, out, err);
        err.push_str(&unknown);
    }
}

/// One curl command.
struct Curl<'a, 'c> {
    client: &'a HttpClient,
    ctx: &'a Context<'c>,
    options: &'a CurlOptions,
    /// Headers of the command line, once its files were read.
    headers: Option<Vec<(String, String)>>,
    out: Vec<u8>,
    err: String,
    /// `-d` data or the multipart body, once it was read.
    data: Option<Option<Vec<u8>>>,
    query: Option<Vec<u8>>,
    multipart: Option<(String, Vec<u8>)>,
    write_out: Option<String>,
}

/// Run a curl command that has a client and at least one URL.
pub(super) async fn run(
    client: &HttpClient,
    ctx: &Context<'_>,
    options: &CurlOptions,
) -> Result<ExecResult> {
    let mut curl = Curl {
        client,
        ctx,
        options,
        headers: None,
        out: Vec::new(),
        err: String::new(),
        data: None,
        query: None,
        multipart: None,
        write_out: None,
    };
    if !options.silent {
        curl.err.push_str(&options.warnings);
        if options.outputs.len() > options.urls.len() {
            curl.err
                .push_str("Warning: Got more output options than URLs\n");
        }
    }
    let mut code = 0;
    if let Some(format) = &options.write_out {
        curl.write_out = Some(match format.strip_prefix('@') {
            Some(path) => match curl.read_input(path).await {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(failed) => return Ok(*failed),
            },
            None => format.clone(),
        });
    }
    for index in 0..options.urls.len() {
        code = match curl.transfer(index).await? {
            Ok(code) => code,
            // The command itself is wrong, whatever the URL.
            Err(usage) => return Ok(curl.finish_with(*usage)),
        };
        if code != 0 && options.fail_early {
            break;
        }
    }
    Ok(curl.finish(code))
}

type Usage<T> = std::result::Result<T, Box<ExecResult>>;

impl Curl<'_, '_> {
    fn finish(self, code: i32) -> ExecResult {
        ExecResult {
            stdout: self.out.into(),
            stderr: self.err.into(),
            exit_code: code,
            ..Default::default()
        }
    }

    fn finish_with(self, usage: ExecResult) -> ExecResult {
        ExecResult {
            stdout: self.out.into(),
            stderr: format!("{}{}", self.err, usage.stderr).into(),
            ..usage
        }
    }

    fn method(&self) -> Method {
        let options = self.options;
        if options.head {
            Method::Head
        } else if !options.uploads.is_empty() {
            Method::Put
        } else if !options.form.is_empty() || (!options.data.is_empty() && !options.get) {
            Method::Post
        } else {
            Method::Get
        }
    }

    /// The contents of the file `path`, or of stdin for `-`.
    async fn read_input(&self, path: &str) -> Usage<Vec<u8>> {
        if path == "-" {
            return Ok(self.ctx.stdin_bytes().unwrap_or_default().to_vec());
        }
        let resolved = resolve_path(self.ctx.cwd, path);
        let missing = |_| Box::new(curl_data_file_error(path));
        let meta = self.ctx.fs.stat(&resolved).await.map_err(missing)?;
        // THREAT[TM-NET-028]: refuse by size before the VFS reads it.
        if meta.size > CURL_MAX_REQUEST_BODY_BYTES as u64 {
            return Err(Box::new(curl_body_too_large_error()));
        }
        self.ctx.fs.read_file(&resolved).await.map_err(missing)
    }

    /// `-H` and the options that stand for a header.
    async fn read_headers(&self) -> Usage<Vec<(String, String)>> {
        let options = self.options;
        let mut lines = Vec::new();
        for given in &options.headers {
            let Some(path) = given.strip_prefix('@') else {
                lines.push(given.clone());
                continue;
            };
            let text = self.read_input(path).await?;
            let text = String::from_utf8_lossy(&text);
            lines.extend(
                text.lines()
                    .map(|line| line.trim_end_matches('\r').to_string()),
            );
        }
        let mut headers = Vec::new();
        let mut removed = Vec::new();
        for line in lines {
            if let Some((name, value)) = split_header(&line) {
                if value.is_empty() {
                    // `-H 'Accept:'` takes a header away.
                    removed.push(name);
                } else {
                    headers.push((name, value));
                }
            } else if let Some(name) = line.strip_suffix(';') {
                // `-H 'X-Empty;'` sends one without a value.
                headers.push((name.to_string(), String::new()));
            }
        }
        let mut add = |name: &str, value: String| headers.push((name.to_string(), value));
        if options.compressed {
            add("Accept-Encoding", "gzip, deflate".to_string());
        }
        if let Some(user) = &options.user {
            // Without a password curl asks for one, which is empty here.
            let (user, password) = user.split_once(':').unwrap_or((user, ""));
            add("Authorization", basic_auth(user, password));
        }
        if let Some(token) = &options.bearer {
            add("Authorization", format!("Bearer {token}"));
        }
        if let Some(referer) = options.referer.as_ref().filter(|r| !r.is_empty()) {
            add("Referer", referer.clone());
        }
        if !options.cookies.is_empty() {
            add("Cookie", options.cookies.join(";"));
        }
        if let Some(range) = &options.range {
            add("Range", format!("bytes={range}"));
        }
        // What `-H` neither set nor took away.
        let mut default = |name: &str, value: &str| {
            let was_removed = removed
                .iter()
                .any(|r: &String| r.eq_ignore_ascii_case(name));
            if !was_removed && !has_header(&headers, name) {
                headers.push((name.to_string(), value.to_string()));
            }
        };
        if options.json {
            default("Content-Type", "application/json");
            default("Accept", "application/json");
        } else if !options.data.is_empty() && !options.get {
            default("Content-Type", "application/x-www-form-urlencoded");
        }
        match &options.user_agent {
            None => default("User-Agent", DEFAULT_CURL_USER_AGENT),
            // -A wins over a User-Agent of -H.
            Some(agent) => {
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case("user-agent"));
                if !agent.is_empty() {
                    headers.push(("User-Agent".to_string(), agent.clone()));
                }
            }
        }
        Ok(headers)
    }

    /// Print why a transfer failed, unless `-s` hides it.
    fn report_failure(&mut self, failure: &Failure) {
        if !self.options.silent || self.options.show_error || failure.always_shown {
            self.err.push_str(&failure.line());
        }
    }

    /// Fetch the URL at `index`. The inner error ends the whole command.
    async fn transfer(&mut self, index: usize) -> Result<Usage<i32>> {
        let options = self.options;
        let url = &options.urls[index];
        let method = match options.request.as_deref().map(str::to_uppercase) {
            None => self.method(),
            Some(name) => match Method::from_name(&name) {
                Some(method) => method,
                None => {
                    return Ok(Err(Box::new(ExecResult::err(
                        format!("curl: unsupported method: {name}\n"),
                        1,
                    ))));
                }
            },
        };
        // THREAT[TM-NET-028]: check the policy before reading the files that
        // the request would carry.
        let hop = match self.client.enforce_url_security(url).await {
            Err(e) => Err(Failure::network(e)),
            Ok(_) => match self.prepare(index, method).await {
                Ok(hop) => Ok(hop),
                Err(usage) => return Ok(Err(usage)),
            },
        };
        let mut waited = Duration::ZERO;
        let mut left = options.retry;
        let mut delay = Duration::from_secs(1);
        loop {
            let started = Instant::now();
            let mut report = Report::new(url, method, index);
            let result = match &hop {
                Err(failure) => Err(Failure {
                    message: failure.message.clone(),
                    ..*failure
                }),
                Ok(hop) => {
                    self.attempt(hop.clone(), index, &mut report, started)
                        .await?
                }
            };
            // `Err` with status 22 is `-f`, which counts as an HTTP error.
            let retry_after = match &result {
                _ if left == 0 => None,
                Ok(after) => after.clone().map(|after| ("HTTP error", after)),
                Err(failure) if failure.code == 22 => {
                    let again = options.retry_all_errors || is_transient_status(report.status);
                    again.then(|| {
                        let after = report.headers.iter();
                        let mut after =
                            after.filter(|(k, _)| k.eq_ignore_ascii_case("retry-after"));
                        ("HTTP error", after.next().map(|(_, v)| v.clone()))
                    })
                }
                Err(failure) => failure.is_transient(options).then_some((
                    if failure.code == 28 {
                        "timeout"
                    } else {
                        "(retrying all errors)"
                    },
                    None,
                )),
            };
            if let Err(failure) = &result {
                self.report_failure(failure);
            }
            if let Some((why, after)) = retry_after {
                let asked = after
                    .and_then(|after| after.trim().parse::<u64>().ok())
                    .map(Duration::from_secs);
                let pause = options
                    .retry_delay
                    .unwrap_or_else(|| asked.unwrap_or(delay));
                // THREAT[TM-DOS-057]: all pauses together stay under the cap,
                // and none is shorter than the shortest that curl can ask for.
                let pause = pause.max(Duration::from_millis(1));
                let cap = self
                    .ctx
                    .wait_cap(Duration::from_secs(CURL_MAX_RETRY_WAIT_SECONDS));
                let spent = waited.saturating_add(pause);
                if spent <= cap && options.retry_max_time.is_none_or(|limit| spent <= limit) {
                    if !options.silent {
                        self.err.push_str(&format!(
                            "Warning: Problem : {why}. Will retry in {} seconds. {left} retries left.\n",
                            pause.as_secs()
                        ));
                    }
                    self.ctx.run_budgeted(self.ctx.timer().sleep(pause)).await?;
                    self.ctx.consume_budget_work(1)?;
                    waited = spent;
                    left -= 1;
                    delay = delay.saturating_mul(2).min(Duration::from_secs(600));
                    continue;
                }
            }
            let code = match result {
                Ok(_) => 0,
                Err(failure) => {
                    report.error = failure.message;
                    failure.code
                }
            };
            report.exit_code = code;
            report.elapsed = started.elapsed();
            if let Some(format) = &self.write_out {
                report.write(format, &mut self.out, &mut self.err);
            }
            return Ok(Ok(code));
        }
    }

    /// The first request for the URL at `index`.
    async fn prepare(&mut self, index: usize, method: Method) -> Usage<Hop> {
        let options = self.options;
        let mut url = options.urls[index].clone();
        if self.headers.is_none() {
            self.headers = Some(self.read_headers().await?);
        }
        let mut headers = self.headers.clone().unwrap_or_default();
        if self.query.is_none() {
            let parts = &options.url_query;
            let query = resolve_data_body(
                parts,
                true,
                self.ctx.stdin,
                self.ctx.cwd,
                self.ctx.fs.as_ref(),
            )
            .await?;
            self.query = Some(query.unwrap_or_default());
        }
        url = append_data_to_url(&url, self.query.as_deref())?;
        if self.data.is_none() {
            self.data = Some(
                resolve_data_body(
                    &options.data,
                    options.get,
                    self.ctx.stdin,
                    self.ctx.cwd,
                    self.ctx.fs.as_ref(),
                )
                .await?,
            );
        }
        let data = self.data.clone().flatten();
        let mut body = None;
        if options.get {
            url = append_data_to_url(&url, data.as_deref())?;
        } else {
            body = data;
        }
        if !options.form.is_empty() {
            if self.multipart.is_none() {
                self.multipart = Some(self.build_multipart(&options.form).await?);
            }
            if let Some((boundary, bytes)) = &self.multipart {
                headers.push((
                    "Content-Type".to_string(),
                    format!("multipart/form-data; boundary={boundary}"),
                ));
                body = Some(bytes.clone());
            }
        }
        if let Some(file) = options.uploads.get(index).filter(|file| !file.is_empty()) {
            let stdin = matches!(file.as_str(), "-" | ".");
            body = Some(self.read_input(if stdin { "-" } else { file }).await?);
            if !stdin {
                url = add_upload_name(&url, file);
            }
        }
        Ok(Hop {
            url,
            method,
            body,
            headers,
        })
    }

    async fn build_multipart(&self, fields: &[FormField]) -> Usage<(String, Vec<u8>)> {
        let failed = |message: String, code: i32| Box::new(ExecResult::err(message, code));
        // Random like curl's own, so that no field can contain it by design
        // and the request does not carry the host's clock (TM-INF-018).
        let boundary = crate::builtins::random::random_bytes(12)
            .map_err(|e| failed(format!("curl: {e}\n"), 2))?
            .iter()
            .fold("----bashkit".to_string(), |text, b| {
                format!("{text}{b:02x}")
            });
        let mut body = Vec::new();
        for field in fields {
            // Sanitize names to prevent header injection
            let name =
                sanitize_multipart_name(&field.name, "field name").map_err(|e| failed(e, 2))?;
            let mut mime = field.mime.clone();
            if mime
                .as_ref()
                .is_some_and(|m| m.chars().any(char::is_control))
            {
                return Err(failed(
                    "curl: invalid characters in multipart MIME type\n".to_string(),
                    2,
                ));
            }
            let mut filename = field.filename.clone();
            let mut contents = Vec::new();
            match &field.content {
                FormContent::Text(text) => contents.extend_from_slice(text.as_bytes()),
                FormContent::File(path) | FormContent::Contents(path) => {
                    if matches!(field.content, FormContent::File(_)) {
                        let own_name = || {
                            Path::new(path)
                                .file_name()
                                .map_or("file".to_string(), |n| n.to_string_lossy().into_owned())
                        };
                        filename = Some(filename.unwrap_or_else(own_name));
                        mime = Some(mime.unwrap_or_else(|| guess_mime(path)));
                    }
                    if path != "-" {
                        let resolved = resolve_path(self.ctx.cwd, path);
                        let meta = self.ctx.fs.stat(&resolved).await.map_err(|e| {
                            failed(
                                format!("curl: failed to read upload file {path}: {e}\n"),
                                26,
                            )
                        })?;
                        let room = CURL_MAX_REQUEST_BODY_BYTES.saturating_sub(body.len());
                        if meta.size > room as u64 {
                            return Err(Box::new(curl_body_too_large_error()));
                        }
                    }
                    contents = self.read_input(path).await?;
                }
            }
            let mut head =
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
            if let Some(filename) = filename {
                let filename =
                    sanitize_multipart_name(&filename, "filename").map_err(|e| failed(e, 2))?;
                head.push_str(&format!("; filename=\"{filename}\""));
            }
            head.push_str("\r\n");
            if let Some(mime) = mime {
                head.push_str(&format!("Content-Type: {mime}\r\n"));
            }
            head.push_str("\r\n");
            for bytes in [head.as_bytes(), &contents, b"\r\n"] {
                append_multipart_bytes(&mut body, bytes).map_err(|e| failed(e, 26))?;
            }
        }
        append_multipart_bytes(&mut body, format!("--{boundary}--\r\n").as_bytes())
            .map_err(|e| failed(e, 26))?;
        Ok((boundary, body))
    }

    /// Send `hop` and what it leads to, and put the answer where it belongs.
    /// `Ok(Some(..))` is an HTTP error to try again, with its `Retry-After`.
    #[allow(clippy::type_complexity)]
    async fn attempt(
        &mut self,
        mut hop: Hop,
        index: usize,
        report: &mut Report,
        started: Instant,
    ) -> Result<std::result::Result<Option<Option<String>>, Failure>> {
        let options = self.options;
        let mut file = match self.output_name(index) {
            Ok(file) => file,
            Err(failure) => return Ok(Err(failure)),
        };
        let offset = match &options.continue_at {
            None => 0,
            Some(offset) if offset != "-" => offset.parse().unwrap_or_default(),
            Some(_) => match &file {
                Some(file) => self.file_size(file).await.unwrap_or_default(),
                None => 0,
            },
        };
        if offset > 0 {
            hop.headers
                .push(("Range".to_string(), format!("bytes={offset}-")));
        }
        let mut allowed = options.proto;
        // Header blocks that -i and -I put in front of the body.
        let mut shown_headers = Vec::new();
        let mut dumped = String::new();
        let mut response = loop {
            if let Some(scheme) = allowed.and_then(|p: Protocols| p.refused(&hop.url)) {
                return Ok(Err(Failure::new(
                    1,
                    format!("Protocol \"{scheme}\" not supported or disabled in libcurl"),
                )));
            }
            report.method = hop.method.as_str();
            report.effective_url.clone_from(&hop.url);
            report.uploaded = hop.body.as_ref().map_or(0, Vec::len);
            if options.verbose {
                self.err.push_str(&format!(
                    "> {} {} HTTP/1.1\r\n",
                    hop.method.as_str(),
                    hop.url
                ));
                for (name, value) in &hop.headers {
                    self.err.push_str(&format!("> {name}: {value}\r\n"));
                }
                self.err.push_str(">\r\n");
            }
            // -m covers all redirects together.
            let time_left = match options.max_time {
                Some(limit) => match limit.checked_sub(started.elapsed()) {
                    Some(left) if !left.is_zero() => Some(left),
                    _ => return Ok(Err(timed_out(limit))),
                },
                None => None,
            };
            let result = self
                .ctx
                .run_budgeted(self.client.request_within(
                    hop.method,
                    &hop.url,
                    hop.body.as_deref(),
                    &hop.headers,
                    time_left,
                    options.connect_timeout,
                ))
                .await?;
            let response = match result {
                Ok(response) => response,
                Err(e) => return Ok(Err(Failure::network(e))),
            };
            let block = header_block(&response);
            if options.verbose {
                for line in block.lines() {
                    self.err.push_str(&format!("< {line}\r\n"));
                }
            }
            report.header_size += block.len();
            report.header_count = response.headers.len();
            report.status = response.status;
            report.headers.clone_from(&response.headers);
            report.content_type = header(&response, "content-type").unwrap_or("").to_string();
            if options.include || options.head {
                shown_headers.extend_from_slice(block.as_bytes());
            }
            if options.dump_header.is_some() {
                dumped.push_str(&block);
            }
            let Some(next) = hop.target(&response) else {
                break response;
            };
            if !options.location {
                report.redirect_url = Some(next);
                break response;
            }
            report.redirects += 1;
            // THREAT[TM-NET-041]: bashkit's own bound holds whatever is asked.
            let limit = options
                .max_redirs
                .unwrap_or(u64::MAX)
                .min(u64::from(CURL_MAX_REDIRECTS));
            if u64::from(report.redirects) > limit {
                report.redirects -= 1;
                let failure = if options.max_redirs == Some(limit) {
                    Failure::new(47, format!("Maximum ({limit}) redirects followed"))
                } else {
                    Failure::shown(47, format!("maximum redirects ({limit}) exceeded"))
                };
                if let Err(failure) = self.dump_headers(&dumped).await {
                    return Ok(Err(failure));
                }
                return Ok(Err(failure));
            }
            let keep_post = options.keep_post.contains(&response.status);
            hop.follow(next, response.status, keep_post);
            allowed = options.proto_redir.or(options.proto);
        };
        if let Err(failure) = self.dump_headers(&dumped).await {
            return Ok(Err(failure));
        }

        report.size = response.body.len();
        let is_error = response.status >= 400;
        let http_error = || {
            Failure::new(
                22,
                format!("The requested URL returned error: {}", response.status),
            )
        };
        if options.fail && is_error {
            if options.include {
                let written = self
                    .write_output(file.as_deref(), &shown_headers, false)
                    .await;
                if let Err(failure) = written {
                    return Ok(Err(failure));
                }
            }
            return Ok(Err(http_error()));
        }
        let failed = (options.fail_with_body && is_error).then(http_error);
        let mut append = false;
        if offset > 0 && !is_error {
            if response.status == 206 {
                append = file.is_some();
            } else if response.body.len() as u64 == offset {
                // The entire document is already downloaded.
                return Ok(Ok(None));
            } else {
                return Ok(Err(Failure::new(
                    33,
                    "HTTP server doesn't seem to support byte ranges. Cannot resume.",
                )));
            }
        } else if offset > 0 && response.status == 416 {
            // Nothing is left to fetch.
            return Ok(Ok(None));
        }
        if options
            .max_filesize
            .is_some_and(|limit| response.body.len() as u64 > limit)
        {
            return Ok(Err(Failure::new(63, "Maximum file size exceeded")));
        }

        let mut output = shown_headers;
        if !options.head {
            // Keep response bytes canonical for files, redirects, and
            // pipelines. Only text consumers may decode invalid UTF-8.
            let raw = std::mem::take(&mut response.body);
            let encoding = header(&response, "content-encoding").filter(|_| options.compressed);
            let max = self.client.max_response_bytes();
            let body = match encoding {
                Some("gzip" | "x-gzip") => decompress_gzip(&raw, max),
                Some("deflate") => decompress_deflate(&raw, max),
                _ => Ok(raw),
            };
            match body {
                Ok(body) if output.is_empty() => output = body,
                Ok(body) => output.extend_from_slice(&body),
                Err(e) => {
                    let message = e.to_string();
                    let code = if message.contains("too large") {
                        63
                    } else {
                        61
                    };
                    return Ok(Err(Failure::shown(code, message)));
                }
            }
        }
        if options.remote_header_name
            && options.outputs.get(index) == Some(&Output::Remote)
            && let Some(name) = disposition_name(&response)
        {
            let path = self.place(&name);
            // curl does not let a server name a file that is there already.
            if self.file_size(&path).await.is_some() {
                return Ok(Err(Failure::new(23, "Failed writing header")));
            }
            file = Some(path);
        }
        if options.no_clobber
            && let Some(path) = &file
        {
            match self.unused_name(path).await {
                Some(name) => file = Some(name),
                None => {
                    return Ok(Err(Failure::new(
                        23,
                        "Failure writing output to destination",
                    )));
                }
            }
        }
        if let Err(failure) = self.write_output(file.as_deref(), &output, append).await {
            return Ok(Err(failure));
        }
        if let Some(path) = &file {
            report.file.clone_from(path);
            if options.remote_time
                && let Some(modified) = header(&response, "last-modified")
                && let Ok(modified) = chrono::DateTime::parse_from_rfc2822(modified)
            {
                let path = resolve_path(self.ctx.cwd, path);
                let modified = crate::time_compat::from_chrono(modified);
                let _ = self.ctx.fs.set_modified_time(&path, modified).await;
            }
        }
        Ok(match failed {
            Some(failure) => Err(failure),
            None if is_transient_status(response.status) => {
                Ok(Some(header(&response, "retry-after").map(str::to_string)))
            }
            None => Ok(None),
        })
    }

    /// `--output-dir` in front of a name.
    fn place(&self, name: &str) -> String {
        match &self.options.output_dir {
            Some(dir) => format!("{}/{name}", dir.trim_end_matches('/')),
            None => name.to_string(),
        }
    }

    /// The file for the URL at `index`; `None` is stdout.
    fn output_name(&self, index: usize) -> std::result::Result<Option<String>, Failure> {
        match self.options.output(index) {
            Output::Stdout => Ok(None),
            Output::File(name) => Ok(Some(self.place(&name))),
            Output::Remote => match remote_name(&self.options.urls[index]) {
                Some(name) => Ok(Some(self.place(&name))),
                None => Err(Failure::new(23, "Remote file name has no length")),
            },
        }
    }

    async fn file_size(&self, file: &str) -> Option<u64> {
        let path = resolve_path(self.ctx.cwd, file);
        self.ctx.fs.stat(&path).await.ok().map(|meta| meta.size)
    }

    /// `--no-clobber`: `name`, or `name.1` to `name.100` if it is taken.
    async fn unused_name(&self, name: &str) -> Option<String> {
        if self.file_size(name).await.is_none() {
            return Some(name.to_string());
        }
        for n in 1..=100 {
            let numbered = format!("{name}.{n}");
            if self.file_size(&numbered).await.is_none() {
                return Some(numbered);
            }
        }
        None
    }

    async fn dump_headers(&mut self, headers: &str) -> std::result::Result<(), Failure> {
        match self.options.dump_header.as_deref() {
            None => Ok(()),
            Some("-") => self.write_output(None, headers.as_bytes(), false).await,
            Some(file) => {
                self.write_output(Some(file), headers.as_bytes(), false)
                    .await
            }
        }
    }

    /// Write `bytes` to `file`, or to stdout.
    async fn write_output(
        &mut self,
        file: Option<&str>,
        bytes: &[u8],
        append: bool,
    ) -> std::result::Result<(), Failure> {
        let Some(file) = file else {
            // THREAT[TM-NET-041]: with many URLs the response limit counts for
            // what they print together, or `curl U U U ...` would add up.
            let max = self.client.max_response_bytes();
            if self.out.len().saturating_add(bytes.len()) > max.saturating_add(64 * 1024) {
                return Err(Failure::shown(
                    63,
                    format!("response too large: all output together exceeds {max} bytes"),
                ));
            }
            self.out.extend_from_slice(bytes);
            return Ok(());
        };
        let path: PathBuf = resolve_path(self.ctx.cwd, file);
        if self.options.create_dirs
            && let Some(parent) = path.parent()
        {
            // The write below says what is wrong.
            let _ = self.ctx.fs.mkdir(parent, true).await;
        }
        let written = match append {
            true => self.ctx.fs.append_file(&path, bytes).await,
            false => self.ctx.fs.write_file(&path, bytes).await,
        };
        written.map_err(|e| Failure::shown(23, format!("failed to write to {file}: {e}")))
    }
}

fn timed_out(limit: Duration) -> Failure {
    Failure::new(
        28,
        format!(
            "Operation timed out after {} milliseconds",
            limit.as_millis()
        ),
    )
}

fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

/// `-O`: the last part of the URL's path as it was given.
fn remote_name(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let (_, name) = rest.rsplit_once('/')?;
    is_file_name(name).then(|| name.to_string())
}

/// `-T file http://host/dir/`: the name of the file goes on the URL.
fn add_upload_name(url: &str, file: &str) -> String {
    let (base, query) = match url.find(['?', '#']) {
        Some(at) => url.split_at(at),
        None => (url, ""),
    };
    let path = base.split_once("://").map_or(base, |(_, rest)| rest);
    if path.contains('/') && !path.ends_with('/') {
        return url.to_string();
    }
    let slash = if path.ends_with('/') { "" } else { "/" };
    let name = file.rsplit('/').next().unwrap_or(file);
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("{base}{slash}{encoded}{query}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_names_stay_in_the_directory() {
        assert_eq!(remote_name("http://a/b/c.txt?x=/y"), Some("c.txt".into()));
        for none in ["http://a", "http://a/", "http://a/b/..", "http://a/."] {
            assert_eq!(remote_name(none), None, "{none}");
        }
        let named = |value: &str| {
            disposition_name(&Response {
                status: 200,
                headers: vec![("Content-Disposition".into(), value.into())],
                body: Vec::new(),
            })
        };
        assert_eq!(
            named("attachment; filename=\"../../etc/x\"").as_deref(),
            Some("x")
        );
        assert_eq!(
            named("attachment; filename=a.b; x=y").as_deref(),
            Some("a.b")
        );
        assert_eq!(named("attachment; filename=\"..\""), None);
        assert_eq!(named("attachment"), None);
    }

    #[test]
    fn upload_names() {
        assert_eq!(add_upload_name("http://a", "/x/f g"), "http://a/f%20g");
        assert_eq!(add_upload_name("http://a/d/?q", "f"), "http://a/d/f?q");
        assert_eq!(add_upload_name("http://a/d", "f"), "http://a/d");
    }

    #[test]
    fn write_out_formats() {
        let report = Report {
            status: 0,
            headers: vec![("X-A".into(), "1".into()), ("x-a".into(), "2".into())],
            ..Report::new("http://a/b", Method::Get, 0)
        };
        let expand = |format: &str| {
            let (mut out, mut err) = (Vec::new(), String::new());
            report.write(format, &mut out, &mut err);
            (String::from_utf8(out).unwrap(), err)
        };
        assert_eq!(expand(r"%{http_code}\n%%\q").0, "000\n%\\q");
        assert_eq!(expand("%header{x-a}|%{method").0, "1|%{method");
        assert_eq!(expand("a%{stderr}b%{stdout}c"), ("ac".into(), "b".into()));
        assert_eq!(expand("a%{onerror}b").0, "a");
        assert_eq!(expand("%{header_json}").0, "{\"x-a\":[\"1\",\"2\"]\n}");
        assert_eq!(
            expand("%{nope}"),
            (
                String::new(),
                "curl: unknown --write-out variable: 'nope'\n".into()
            )
        );
    }
}
