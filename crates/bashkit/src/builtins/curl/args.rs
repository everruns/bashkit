//! Option tables of curl and wget, and the parser they share with script
//! analysis.
//!
//! Decision: every option of the real tools has a row, so an option is
//! honored, accepted because it cannot change what a script sees here, or
//! refused with exit 2. None is skipped: a skipped option gives a result the
//! script did not ask for, and a skipped value turns into a URL. The tables
//! come from `curl --help all` (8.5) and `wget --help` (1.21.4).

use crate::interpreter::ExecResult;

/// What bashkit does with a known option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opt<T> {
    /// Honored; `T` says which.
    Do(T),
    /// Accepted without effect: it asks for something that holds anyway (one
    /// request at a time, TLS 1.2 or newer), that belongs to the host (HTTP
    /// version, sockets, pacing), or for less safety than the client gives.
    NoEffect,
    /// Its effect would be missing from the result, so it is an error.
    Unsupported,
}

pub(crate) struct Row<T: 'static> {
    pub short: Option<char>,
    pub long: &'static str,
    pub takes_value: bool,
    pub opt: Opt<T>,
}

/// One option as given: the row, how it was written, and its value.
/// `on` is false for `--no-<flag>`.
#[derive(Debug)]
pub(crate) struct Given<'a, T> {
    pub opt: T,
    pub name: String,
    pub value: Option<&'a str>,
    pub on: bool,
}

macro_rules! rows {
    ($($short:tt $long:literal $value:tt $opt:expr;)*) => {
        &[$(Row {
            short: rows!(@short $short),
            long: $long,
            takes_value: rows!(@value $value),
            opt: $opt,
        }),*]
    };
    (@short _) => { None };
    (@short $c:literal) => { Some($c) };
    (@value flag) => { false };
    (@value value) => { true };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Curl {
    Compressed,
    ConnectTimeout,
    ContinueAt,
    Cookie,
    CreateDirs,
    Data,
    DataBinary,
    DataRaw,
    DataUrlencode,
    DumpHeader,
    Fail,
    FailEarly,
    FailWithBody,
    Form,
    FormString,
    Get,
    Head,
    Header,
    Help,
    Include,
    Json,
    Location,
    MaxFilesize,
    MaxRedirs,
    MaxTime,
    NoClobber,
    Oauth2Bearer,
    Output,
    OutputDir,
    Post301,
    Post302,
    Post303,
    Proto,
    ProtoRedir,
    Range,
    Referer,
    RemoteHeaderName,
    RemoteName,
    RemoteNameAll,
    RemoteTime,
    Request,
    Retry,
    RetryAllErrors,
    RetryConnrefused,
    RetryDelay,
    RetryMaxTime,
    ShowError,
    Silent,
    UploadFile,
    Url,
    UrlQuery,
    User,
    UserAgent,
    Verbose,
    Version,
    WriteOut,
}

use Opt::{Do, NoEffect, Unsupported};

#[rustfmt::skip]
pub(crate) static CURL: &[Row<Curl>] = rows! {
    _ "abstract-unix-socket" value Unsupported;
    _ "alt-svc" value Unsupported;
    _ "anyauth" flag Unsupported;
    'a' "append" flag NoEffect;
    _ "aws-sigv4" value Unsupported;
    _ "basic" flag NoEffect;
    _ "buffer" flag NoEffect;
    _ "ca-native" flag NoEffect;
    _ "cacert" value Unsupported;
    _ "capath" value Unsupported;
    'E' "cert" value Unsupported;
    _ "cert-status" flag Unsupported;
    _ "cert-type" value Unsupported;
    _ "ciphers" value Unsupported;
    _ "compressed" flag Do(Curl::Compressed);
    _ "compressed-ssh" flag NoEffect;
    'K' "config" value Unsupported;
    _ "connect-timeout" value Do(Curl::ConnectTimeout);
    _ "connect-to" value Unsupported;
    'C' "continue-at" value Do(Curl::ContinueAt);
    'b' "cookie" value Do(Curl::Cookie);
    'c' "cookie-jar" value Unsupported;
    _ "create-dirs" flag Do(Curl::CreateDirs);
    _ "create-file-mode" value Unsupported;
    _ "crlf" flag Unsupported;
    _ "crlfile" value Unsupported;
    _ "curves" value Unsupported;
    'd' "data" value Do(Curl::Data);
    _ "data-ascii" value Do(Curl::Data);
    _ "data-binary" value Do(Curl::DataBinary);
    _ "data-raw" value Do(Curl::DataRaw);
    _ "data-urlencode" value Do(Curl::DataUrlencode);
    _ "delegation" value Unsupported;
    _ "digest" flag Unsupported;
    'q' "disable" flag NoEffect;
    _ "disable-eprt" flag NoEffect;
    _ "disable-epsv" flag NoEffect;
    _ "disallow-username-in-url" flag Unsupported;
    _ "dns-interface" value Unsupported;
    _ "dns-ipv4-addr" value Unsupported;
    _ "dns-ipv6-addr" value Unsupported;
    _ "dns-servers" value Unsupported;
    _ "doh-cert-status" flag Unsupported;
    _ "doh-insecure" flag Unsupported;
    _ "doh-url" value Unsupported;
    'D' "dump-header" value Do(Curl::DumpHeader);
    _ "egd-file" value NoEffect;
    _ "engine" value Unsupported;
    _ "eprt" flag NoEffect;
    _ "epsv" flag NoEffect;
    _ "etag-compare" value Unsupported;
    _ "etag-save" value Unsupported;
    _ "expect100-timeout" value NoEffect;
    'f' "fail" flag Do(Curl::Fail);
    _ "fail-early" flag Do(Curl::FailEarly);
    _ "fail-with-body" flag Do(Curl::FailWithBody);
    _ "false-start" flag NoEffect;
    'F' "form" value Do(Curl::Form);
    _ "form-escape" flag NoEffect;
    _ "form-string" value Do(Curl::FormString);
    _ "ftp-account" value Unsupported;
    _ "ftp-alternative-to-user" value Unsupported;
    _ "ftp-create-dirs" flag NoEffect;
    _ "ftp-method" value NoEffect;
    _ "ftp-pasv" flag NoEffect;
    'P' "ftp-port" value Unsupported;
    _ "ftp-pret" flag NoEffect;
    _ "ftp-skip-pasv-ip" flag NoEffect;
    _ "ftp-ssl-ccc" flag Unsupported;
    _ "ftp-ssl-ccc-mode" value Unsupported;
    _ "ftp-ssl-control" flag Unsupported;
    'G' "get" flag Do(Curl::Get);
    'g' "globoff" flag NoEffect;
    _ "happy-eyeballs-timeout-ms" value NoEffect;
    _ "haproxy-clientip" value Unsupported;
    _ "haproxy-protocol" flag Unsupported;
    'I' "head" flag Do(Curl::Head);
    'H' "header" value Do(Curl::Header);
    'h' "help" flag Do(Curl::Help);
    _ "hostpubmd5" value Unsupported;
    _ "hostpubsha256" value Unsupported;
    _ "hsts" value Unsupported;
    _ "http0.9" flag NoEffect;
    '0' "http1.0" flag NoEffect;
    _ "http1.1" flag NoEffect;
    _ "http2" flag NoEffect;
    _ "http2-prior-knowledge" flag NoEffect;
    _ "http3" flag NoEffect;
    _ "http3-only" flag NoEffect;
    _ "ignore-content-length" flag Unsupported;
    'i' "include" flag Do(Curl::Include);
    'k' "insecure" flag NoEffect;
    _ "interface" value Unsupported;
    _ "ipfs-gateway" value Unsupported;
    '4' "ipv4" flag NoEffect;
    '6' "ipv6" flag NoEffect;
    _ "json" value Do(Curl::Json);
    'j' "junk-session-cookies" flag NoEffect;
    _ "keepalive" flag NoEffect;
    _ "keepalive-time" value NoEffect;
    _ "key" value Unsupported;
    _ "key-type" value Unsupported;
    _ "krb" value Unsupported;
    _ "libcurl" value Unsupported;
    _ "limit-rate" value NoEffect;
    'l' "list-only" flag NoEffect;
    _ "local-port" value Unsupported;
    'L' "location" flag Do(Curl::Location);
    _ "location-trusted" flag Unsupported;
    _ "login-options" value Unsupported;
    _ "mail-auth" value Unsupported;
    _ "mail-from" value Unsupported;
    _ "mail-rcpt" value Unsupported;
    _ "mail-rcpt-allowfails" flag Unsupported;
    'M' "manual" flag Unsupported;
    _ "max-filesize" value Do(Curl::MaxFilesize);
    _ "max-redirs" value Do(Curl::MaxRedirs);
    'm' "max-time" value Do(Curl::MaxTime);
    _ "metalink" flag Unsupported;
    _ "negotiate" flag Unsupported;
    'n' "netrc" flag Unsupported;
    _ "netrc-file" value Unsupported;
    _ "netrc-optional" flag Unsupported;
    ':' "next" flag Unsupported;
    _ "no-alpn" flag NoEffect;
    'N' "no-buffer" flag NoEffect;
    _ "no-clobber" flag Do(Curl::NoClobber);
    _ "no-keepalive" flag NoEffect;
    _ "no-npn" flag NoEffect;
    _ "no-progress-meter" flag NoEffect;
    _ "no-sessionid" flag NoEffect;
    _ "noproxy" value NoEffect;
    _ "ntlm" flag Unsupported;
    _ "ntlm-wb" flag Unsupported;
    _ "oauth2-bearer" value Do(Curl::Oauth2Bearer);
    'o' "output" value Do(Curl::Output);
    _ "output-dir" value Do(Curl::OutputDir);
    'Z' "parallel" flag NoEffect;
    _ "parallel-immediate" flag NoEffect;
    _ "parallel-max" value NoEffect;
    _ "pass" value Unsupported;
    _ "path-as-is" flag Unsupported;
    _ "pinnedpubkey" value Unsupported;
    _ "post301" flag Do(Curl::Post301);
    _ "post302" flag Do(Curl::Post302);
    _ "post303" flag Do(Curl::Post303);
    _ "preproxy" value Unsupported;
    '#' "progress-bar" flag NoEffect;
    _ "progress-meter" flag NoEffect;
    _ "proto" value Do(Curl::Proto);
    _ "proto-default" value Unsupported;
    _ "proto-redir" value Do(Curl::ProtoRedir);
    'x' "proxy" value Unsupported;
    _ "proxy-anyauth" flag Unsupported;
    _ "proxy-basic" flag Unsupported;
    _ "proxy-ca-native" flag Unsupported;
    _ "proxy-cacert" value Unsupported;
    _ "proxy-capath" value Unsupported;
    _ "proxy-cert" value Unsupported;
    _ "proxy-cert-type" value Unsupported;
    _ "proxy-ciphers" value Unsupported;
    _ "proxy-crlfile" value Unsupported;
    _ "proxy-digest" flag Unsupported;
    _ "proxy-header" value Unsupported;
    _ "proxy-http2" flag Unsupported;
    _ "proxy-insecure" flag Unsupported;
    _ "proxy-key" value Unsupported;
    _ "proxy-key-type" value Unsupported;
    _ "proxy-negotiate" flag Unsupported;
    _ "proxy-ntlm" flag Unsupported;
    _ "proxy-pass" value Unsupported;
    _ "proxy-pinnedpubkey" value Unsupported;
    _ "proxy-service-name" value Unsupported;
    _ "proxy-ssl-allow-beast" flag Unsupported;
    _ "proxy-ssl-auto-client-cert" flag Unsupported;
    _ "proxy-tls13-ciphers" value Unsupported;
    _ "proxy-tlsauthtype" value Unsupported;
    _ "proxy-tlspassword" value Unsupported;
    _ "proxy-tlsuser" value Unsupported;
    _ "proxy-tlsv1" flag Unsupported;
    'U' "proxy-user" value Unsupported;
    _ "proxy1.0" value Unsupported;
    'p' "proxytunnel" flag Unsupported;
    _ "pubkey" value Unsupported;
    'Q' "quote" value Unsupported;
    _ "random-file" value NoEffect;
    'r' "range" value Do(Curl::Range);
    _ "rate" value Unsupported;
    _ "raw" flag Unsupported;
    'e' "referer" value Do(Curl::Referer);
    'J' "remote-header-name" flag Do(Curl::RemoteHeaderName);
    'O' "remote-name" flag Do(Curl::RemoteName);
    _ "remote-name-all" flag Do(Curl::RemoteNameAll);
    'R' "remote-time" flag Do(Curl::RemoteTime);
    // Files are written once the whole body is here, so none is left partial.
    _ "remove-on-error" flag NoEffect;
    'X' "request" value Do(Curl::Request);
    _ "request-target" value Unsupported;
    _ "resolve" value Unsupported;
    _ "retry" value Do(Curl::Retry);
    _ "retry-all-errors" flag Do(Curl::RetryAllErrors);
    _ "retry-connrefused" flag Do(Curl::RetryConnrefused);
    _ "retry-delay" value Do(Curl::RetryDelay);
    _ "retry-max-time" value Do(Curl::RetryMaxTime);
    _ "sasl-authzid" value Unsupported;
    _ "sasl-ir" flag Unsupported;
    _ "service-name" value Unsupported;
    _ "sessionid" flag NoEffect;
    'S' "show-error" flag Do(Curl::ShowError);
    's' "silent" flag Do(Curl::Silent);
    _ "socks4" value Unsupported;
    _ "socks4a" value Unsupported;
    _ "socks5" value Unsupported;
    _ "socks5-basic" flag Unsupported;
    _ "socks5-gssapi" flag Unsupported;
    _ "socks5-gssapi-nec" flag Unsupported;
    _ "socks5-gssapi-service" value Unsupported;
    _ "socks5-hostname" value Unsupported;
    // The request's own timeout ends a stalled transfer.
    'Y' "speed-limit" value NoEffect;
    'y' "speed-time" value NoEffect;
    _ "ssl" flag NoEffect;
    _ "ssl-allow-beast" flag NoEffect;
    _ "ssl-auto-client-cert" flag Unsupported;
    _ "ssl-no-revoke" flag NoEffect;
    _ "ssl-reqd" flag NoEffect;
    _ "ssl-revoke-best-effort" flag NoEffect;
    '2' "sslv2" flag Unsupported;
    '3' "sslv3" flag Unsupported;
    _ "stderr" value Unsupported;
    _ "styled-output" flag NoEffect;
    _ "suppress-connect-headers" flag NoEffect;
    _ "tcp-fastopen" flag NoEffect;
    _ "tcp-nodelay" flag NoEffect;
    't' "telnet-option" value Unsupported;
    _ "tftp-blksize" value Unsupported;
    _ "tftp-no-options" flag Unsupported;
    'z' "time-cond" value Unsupported;
    _ "tls-max" value Unsupported;
    _ "tls13-ciphers" value Unsupported;
    _ "tlsauthtype" value Unsupported;
    _ "tlspassword" value Unsupported;
    _ "tlsuser" value Unsupported;
    // Lower bounds: the client never goes below TLS 1.2.
    '1' "tlsv1" flag NoEffect;
    _ "tlsv1.0" flag NoEffect;
    _ "tlsv1.1" flag NoEffect;
    _ "tlsv1.2" flag NoEffect;
    _ "tlsv1.3" flag Unsupported;
    _ "tr-encoding" flag NoEffect;
    _ "trace" value Unsupported;
    _ "trace-ascii" value Unsupported;
    _ "trace-config" value Unsupported;
    _ "trace-ids" flag Unsupported;
    _ "trace-time" flag Unsupported;
    _ "unix-socket" value Unsupported;
    'T' "upload-file" value Do(Curl::UploadFile);
    _ "url" value Do(Curl::Url);
    _ "url-query" value Do(Curl::UrlQuery);
    'B' "use-ascii" flag NoEffect;
    'u' "user" value Do(Curl::User);
    'A' "user-agent" value Do(Curl::UserAgent);
    _ "variable" value Unsupported;
    'v' "verbose" flag Do(Curl::Verbose);
    'V' "version" flag Do(Curl::Version);
    'w' "write-out" value Do(Curl::WriteOut);
    _ "xattr" flag Unsupported;
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wget {
    AppendOutput,
    BodyData,
    BodyFile,
    ConnectTimeout,
    ContentDisposition,
    ContentOnError,
    Continue,
    DirectoryPrefix,
    Header,
    Help,
    InputFile,
    MaxRedirect,
    Method,
    NoCache,
    NoClobber,
    NoVerbose,
    OutputDocument,
    OutputFile,
    Password,
    PostData,
    PostFile,
    Quiet,
    Referer,
    SaveHeaders,
    ServerResponse,
    Spider,
    Timeout,
    Tries,
    TrustServerNames,
    User,
    UserAgent,
    Version,
}

#[rustfmt::skip]
pub(crate) static WGET: &[Row<Wget>] = rows! {
    'A' "accept" value Unsupported;
    _ "accept-regex" value Unsupported;
    'E' "adjust-extension" flag Unsupported;
    'a' "append-output" value Do(Wget::AppendOutput);
    _ "ask-password" flag Unsupported;
    // Credentials are always sent with the first request.
    _ "auth-no-challenge" flag NoEffect;
    'b' "background" flag Unsupported;
    'K' "backup-converted" flag Unsupported;
    _ "backups" value Unsupported;
    'B' "base" value Unsupported;
    _ "bind-address" value Unsupported;
    _ "body-data" value Do(Wget::BodyData);
    _ "body-file" value Do(Wget::BodyFile);
    _ "ca-certificate" value Unsupported;
    _ "ca-directory" value Unsupported;
    _ "certificate" value Unsupported;
    _ "certificate-type" value Unsupported;
    _ "ciphers" value Unsupported;
    _ "compression" value Unsupported;
    _ "config" value Unsupported;
    _ "connect-timeout" value Do(Wget::ConnectTimeout);
    _ "content-disposition" flag Do(Wget::ContentDisposition);
    _ "content-on-error" flag Do(Wget::ContentOnError);
    'c' "continue" flag Do(Wget::Continue);
    _ "convert-file-only" flag Unsupported;
    'k' "convert-links" flag Unsupported;
    _ "crl-file" value Unsupported;
    _ "cut-dirs" value NoEffect;
    'd' "debug" flag Unsupported;
    _ "default-page" value Unsupported;
    _ "delete-after" flag Unsupported;
    'P' "directory-prefix" value Do(Wget::DirectoryPrefix);
    _ "dns-timeout" value NoEffect;
    'D' "domains" value Unsupported;
    _ "exclude-domains" value Unsupported;
    'X' "exclude-directories" value Unsupported;
    'e' "execute" value Unsupported;
    _ "follow-ftp" flag Unsupported;
    _ "follow-tags" value Unsupported;
    'x' "force-directories" flag Unsupported;
    'F' "force-html" flag Unsupported;
    _ "ftp-password" value NoEffect;
    _ "ftp-user" value NoEffect;
    _ "ftps-clear-data-connection" flag NoEffect;
    _ "ftps-fallback-to-ftp" flag NoEffect;
    _ "ftps-implicit" flag NoEffect;
    _ "ftps-resume-ssl" flag NoEffect;
    _ "header" value Do(Wget::Header);
    'h' "help" flag Do(Wget::Help);
    _ "hsts-file" value Unsupported;
    _ "http-password" value Do(Wget::Password);
    _ "http-user" value Do(Wget::User);
    // Only recursive downloads follow links.
    _ "https-only" flag NoEffect;
    _ "ignore-case" flag NoEffect;
    _ "ignore-length" flag Unsupported;
    _ "ignore-tags" value Unsupported;
    'I' "include-directories" value Unsupported;
    '4' "inet4-only" flag NoEffect;
    '6' "inet6-only" flag NoEffect;
    'i' "input-file" value Do(Wget::InputFile);
    _ "keep-session-cookies" flag NoEffect;
    'l' "level" value Unsupported;
    _ "limit-rate" value NoEffect;
    _ "load-cookies" value Unsupported;
    _ "local-encoding" value Unsupported;
    _ "max-redirect" value Do(Wget::MaxRedirect);
    _ "method" value Do(Wget::Method);
    'm' "mirror" flag Unsupported;
    _ "no-cache" flag Do(Wget::NoCache);
    _ "no-check-certificate" flag NoEffect;
    _ "no-clobber" flag Do(Wget::NoClobber);
    _ "no-config" flag NoEffect;
    _ "no-cookies" flag NoEffect;
    _ "no-directories" flag NoEffect;
    _ "no-dns-cache" flag NoEffect;
    _ "no-glob" flag NoEffect;
    _ "no-host-directories" flag NoEffect;
    _ "no-hsts" flag NoEffect;
    _ "no-http-keep-alive" flag NoEffect;
    _ "no-if-modified-since" flag NoEffect;
    _ "no-iri" flag NoEffect;
    _ "no-netrc" flag NoEffect;
    _ "no-parent" flag NoEffect;
    _ "no-passive-ftp" flag NoEffect;
    _ "no-proxy" flag NoEffect;
    _ "no-remove-listing" flag NoEffect;
    _ "no-use-server-timestamps" flag NoEffect;
    _ "no-verbose" flag Do(Wget::NoVerbose);
    'O' "output-document" value Do(Wget::OutputDocument);
    'o' "output-file" value Do(Wget::OutputFile);
    'p' "page-requisites" flag Unsupported;
    _ "password" value Do(Wget::Password);
    _ "pinnedpubkey" value Unsupported;
    _ "post-data" value Do(Wget::PostData);
    _ "post-file" value Do(Wget::PostFile);
    _ "prefer-family" value NoEffect;
    _ "preserve-permissions" flag NoEffect;
    _ "private-key" value Unsupported;
    _ "private-key-type" value Unsupported;
    _ "progress" value NoEffect;
    _ "protocol-directories" flag Unsupported;
    _ "proxy-password" value Unsupported;
    _ "proxy-user" value Unsupported;
    'q' "quiet" flag Do(Wget::Quiet);
    'Q' "quota" value Unsupported;
    _ "random-file" value NoEffect;
    _ "random-wait" flag NoEffect;
    _ "read-timeout" value Do(Wget::Timeout);
    'r' "recursive" flag Unsupported;
    _ "referer" value Do(Wget::Referer);
    _ "regex-type" value Unsupported;
    'R' "reject" value Unsupported;
    _ "reject-regex" value Unsupported;
    _ "rejected-log" value Unsupported;
    'L' "relative" flag Unsupported;
    _ "remote-encoding" value Unsupported;
    _ "report-speed" value NoEffect;
    _ "restrict-file-names" value Unsupported;
    _ "retr-symlinks" flag NoEffect;
    _ "retry-connrefused" flag NoEffect;
    _ "retry-on-host-error" flag NoEffect;
    _ "retry-on-http-error" value Unsupported;
    _ "save-cookies" value Unsupported;
    _ "save-headers" flag Do(Wget::SaveHeaders);
    _ "secure-protocol" value Unsupported;
    'S' "server-response" flag Do(Wget::ServerResponse);
    _ "show-progress" flag NoEffect;
    'H' "span-hosts" flag Unsupported;
    _ "spider" flag Do(Wget::Spider);
    _ "start-pos" value Unsupported;
    _ "strict-comments" flag NoEffect;
    'T' "timeout" value Do(Wget::Timeout);
    'N' "timestamping" flag Unsupported;
    't' "tries" value Do(Wget::Tries);
    _ "trust-server-names" flag Do(Wget::TrustServerNames);
    _ "unlink" flag NoEffect;
    _ "use-askpass" value Unsupported;
    _ "user" value Do(Wget::User);
    'U' "user-agent" value Do(Wget::UserAgent);
    'v' "verbose" flag NoEffect;
    'V' "version" flag Do(Wget::Version);
    'w' "wait" value NoEffect;
    _ "waitretry" value NoEffect;
    _ "warc-cdx" flag Unsupported;
    _ "warc-dedup" value Unsupported;
    _ "warc-file" value Unsupported;
    _ "warc-header" value Unsupported;
    _ "warc-max-size" value Unsupported;
    _ "warc-tempdir" value Unsupported;
    _ "xattr" flag Unsupported;
};

/// `-n?`: wget's two-letter short options.
pub(crate) const WGET_N: &[(char, &str)] = &[
    ('c', "no-clobber"),
    ('d', "no-directories"),
    ('H', "no-host-directories"),
    ('p', "no-parent"),
    ('v', "no-verbose"),
];

/// Why a long name has no single row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LongError {
    Unknown,
    Ambiguous,
}

/// The row of `--name`: exact, or the only one the name is a prefix of.
pub(crate) fn find_long<T>(
    table: &'static [Row<T>],
    name: &str,
) -> Result<&'static Row<T>, LongError> {
    if let Some(row) = table.iter().find(|row| row.long == name) {
        return Ok(row);
    }
    let mut hits = table.iter().filter(|row| row.long.starts_with(name));
    match (hits.next(), hits.next()) {
        (Some(row), None) => Ok(row),
        (None, _) => Err(LongError::Unknown),
        _ => Err(LongError::Ambiguous),
    }
}

pub(crate) fn find_short<T>(table: &'static [Row<T>], short: char) -> Option<&'static Row<T>> {
    table.iter().find(|row| row.short == Some(short))
}

fn curl_error(name: &str, reason: &str) -> Box<ExecResult> {
    Box::new(ExecResult::err(
        format!(
            "curl: option {name}: {reason}\n\
             curl: try 'curl --help' or 'curl --manual' for more information\n"
        ),
        2,
    ))
}

/// A value that curl refuses, in curl's words.
pub(crate) fn curl_bad_value(name: &str, reason: &str) -> Box<ExecResult> {
    curl_error(name, reason)
}

/// Parse curl's command line. Operands are returned as `--url` options, so
/// that they keep their place.
///
/// `--name=value` works too: curl has it since 8.16.
pub(crate) fn parse_curl(args: &[String]) -> Result<Vec<Given<'_, Curl>>, Box<ExecResult>> {
    let mut given = Vec::new();
    let mut rest = args.iter();
    let mut options = true;
    while let Some(arg) = rest.next() {
        if !options || !arg.starts_with('-') {
            given.push(Given {
                opt: Curl::Url,
                name: "--url".to_string(),
                value: Some(arg),
                on: true,
            });
            continue;
        }
        if arg == "--" {
            options = false;
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let (row, on) = match find_long(CURL, name) {
                Ok(row) => (row, true),
                Err(error) => {
                    let negated = name.strip_prefix("no-").map(|name| find_long(CURL, name));
                    match (error, negated) {
                        (_, Some(Ok(row))) if row.takes_value => {
                            return Err(curl_error(
                                arg,
                                "used '--no-' for option that isn't a boolean",
                            ));
                        }
                        (_, Some(Ok(row))) => (row, false),
                        (LongError::Ambiguous, _) | (_, Some(Err(LongError::Ambiguous))) => {
                            return Err(curl_error(arg, "is ambiguous"));
                        }
                        _ => return Err(curl_error(arg, "is unknown")),
                    }
                }
            };
            if inline.is_some() && !row.takes_value {
                return Err(curl_error(arg, "is unknown"));
            }
            let value = match (row.takes_value, inline) {
                (false, _) => None,
                (true, Some(value)) => Some(value),
                (true, None) => match rest.next() {
                    Some(value) => Some(value.as_str()),
                    None => return Err(curl_error(arg, "requires parameter")),
                },
            };
            push_curl(&mut given, row, &format!("--{name}"), value, on)?;
            continue;
        }
        let flags = &arg[1..];
        if flags.is_empty() {
            return Err(curl_error(arg, "is unknown"));
        }
        for (pos, flag) in flags.char_indices() {
            let Some(row) = find_short(CURL, flag) else {
                return Err(curl_error(arg, "is unknown"));
            };
            if !row.takes_value {
                push_curl(&mut given, row, arg, None, true)?;
                continue;
            }
            let attached = &flags[pos + flag.len_utf8()..];
            let value = if attached.is_empty() {
                match rest.next() {
                    Some(value) => value.as_str(),
                    None => return Err(curl_error(arg, "requires parameter")),
                }
            } else {
                attached
            };
            push_curl(&mut given, row, arg, Some(value), true)?;
            break;
        }
    }
    Ok(given)
}

fn push_curl<'a>(
    given: &mut Vec<Given<'a, Curl>>,
    row: &Row<Curl>,
    name: &str,
    value: Option<&'a str>,
    on: bool,
) -> Result<(), Box<ExecResult>> {
    match row.opt {
        Do(opt) => given.push(Given {
            opt,
            name: name.to_string(),
            value,
            on,
        }),
        NoEffect => {}
        // Turning off what is never on is fine.
        Unsupported if !on => {}
        // curl's words for an option that its build lacks.
        Unsupported => {
            return Err(curl_error(
                &match row.short.filter(|_| !name.starts_with("--")) {
                    Some(short) => format!("-{short}"),
                    None => format!("--{}", row.long),
                },
                "the installed libcurl version doesn't support this",
            ));
        }
    }
    Ok(())
}

/// A usage error of wget.
pub(crate) fn wget_error(message: &str) -> Box<ExecResult> {
    Box::new(ExecResult::err(
        format!(
            "wget: {message}\nUsage: wget [OPTION]... [URL]...\n\n\
             Try `wget --help' for more options.\n"
        ),
        2,
    ))
}

/// Parse wget's command line: options, then URLs.
#[allow(clippy::type_complexity)]
pub(crate) fn parse_wget(
    args: &[String],
) -> Result<(Vec<Given<'_, Wget>>, Vec<String>), Box<ExecResult>> {
    let mut given = Vec::new();
    let mut urls = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            urls.extend(rest.by_ref().cloned());
            break;
        }
        if arg == "-" || !arg.starts_with('-') {
            urls.push(arg.clone());
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let row = match find_long(WGET, name) {
                Ok(row) => row,
                Err(LongError::Ambiguous) => {
                    return Err(wget_error(&format!("option '--{name}' is ambiguous")));
                }
                Err(LongError::Unknown) => {
                    return Err(wget_error(&format!("unrecognized option '--{name}'")));
                }
            };
            let value = match (row.takes_value, inline) {
                (false, Some(_)) => {
                    return Err(wget_error(&format!(
                        "option '--{}' doesn't allow an argument",
                        row.long
                    )));
                }
                (false, None) => None,
                (true, Some(value)) => Some(value),
                (true, None) => match rest.next() {
                    Some(value) => Some(value.as_str()),
                    None => {
                        return Err(wget_error(&format!(
                            "option '--{}' requires an argument",
                            row.long
                        )));
                    }
                },
            };
            push_wget(&mut given, row, value)?;
            continue;
        }
        let flags = &arg[1..];
        for (pos, flag) in flags.char_indices() {
            let row = find_short(WGET, flag);
            if row.is_some_and(|row| !row.takes_value) {
                if let Some(row) = row {
                    push_wget(&mut given, row, None)?;
                }
                continue;
            }
            if row.is_none() && flag != 'n' {
                return Err(wget_error(&format!("invalid option -- '{flag}'")));
            }
            let attached = &flags[pos + flag.len_utf8()..];
            let value = if !attached.is_empty() {
                attached
            } else if let Some(value) = rest.next() {
                value
            } else {
                return Err(wget_error(&format!(
                    "option requires an argument -- '{flag}'"
                )));
            };
            match row {
                Some(row) => push_wget(&mut given, row, Some(value))?,
                None => {
                    for letter in value.chars() {
                        let row = WGET_N
                            .iter()
                            .find(|(c, _)| *c == letter)
                            .and_then(|(_, long)| find_long(WGET, long).ok());
                        let Some(row) = row else {
                            return Err(wget_error(&format!("invalid option -- 'n{letter}'")));
                        };
                        push_wget(&mut given, row, None)?;
                    }
                }
            }
            break;
        }
    }
    Ok((given, urls))
}

fn push_wget<'a>(
    given: &mut Vec<Given<'a, Wget>>,
    row: &Row<Wget>,
    value: Option<&'a str>,
) -> Result<(), Box<ExecResult>> {
    match row.opt {
        Do(opt) => given.push(Given {
            opt,
            name: format!("--{}", row.long),
            value,
            on: true,
        }),
        NoEffect => {}
        Unsupported => {
            return Err(Box::new(ExecResult::err(
                format!(
                    "wget: option '--{}' is not supported in bashkit\n",
                    row.long
                ),
                2,
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique<T>(table: &'static [Row<T>]) {
        for (at, row) in table.iter().enumerate() {
            for other in &table[at + 1..] {
                assert_ne!(row.long, other.long);
                assert!(
                    row.short.is_none() || row.short != other.short,
                    "the short name of --{} twice",
                    row.long
                );
            }
        }
    }

    #[test]
    fn each_name_has_one_row() {
        unique(CURL);
        unique(WGET);
        for (_, long) in WGET_N {
            assert!(WGET.iter().any(|row| row.long == *long), "{long}");
        }
    }

    /// Every option in `--help` of the host's tool has a row that agrees on
    /// whether it takes a value. Only for the versions that the tables come
    /// from (Ubuntu 24.04): a newer tool has options that these do not.
    fn covers<T>(
        table: &'static [Row<T>],
        tool: &str,
        version: &str,
        help: &[&str],
        not_options: &[&str],
    ) {
        let run = |args: &[&str]| std::process::Command::new(tool).args(args).output();
        let is_version = run(&["--version"])
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(version));
        let Some(output) = run(help).ok().filter(|_| is_version) else {
            return;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let mut seen = 0;
        for line in text.lines() {
            let Some(at) = line.find("--").filter(|at| *at < 8) else {
                continue;
            };
            let word = line[at + 2..].split_whitespace().next().unwrap_or("");
            let name = word.split('=').next().unwrap_or(word);
            if name.is_empty() || not_options.contains(&name) {
                continue;
            }
            seen += 1;
            let row = table.iter().find(|row| row.long == name);
            assert!(row.is_some(), "{tool} --{name} has no row");
            let takes_value = word.contains('=') || line[at + 2 + word.len()..].starts_with(" <");
            // The help leaves the value out here.
            let exempt = [
                "haproxy-clientip",
                "max-redirect",
                "hsts-file",
                "help",
                "preproxy",
                "proxy",
                "resolve",
            ];
            if let Some(row) = row.filter(|_| !exempt.contains(&name)) {
                assert_eq!(row.takes_value, takes_value, "{tool} --{name}");
            }
        }
        assert!(seen > 50, "{tool} --help was not read: {seen}");
    }

    #[test]
    #[cfg_attr(not(unix), ignore = "compares against the host's tools")]
    fn the_tables_cover_the_real_tools() {
        covers(CURL, "curl", "curl 8.5.0 ", &["--help", "all"], &[]);
        // Set by how a package was built, not by wget itself.
        covers(
            WGET,
            "wget",
            "GNU Wget 1.21.4 ",
            &["--help"],
            &["no-warc-compression", "no-warc-digests", "no-warc-keep-log"],
        );
    }
}
