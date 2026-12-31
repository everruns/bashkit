//! What a curl or wget command line asks for, with every value checked.

#![cfg_attr(not(feature = "http_client"), allow(dead_code))]

use std::time::Duration;

use super::args::{Curl, Given, Wget, curl_bad_value, parse_curl, parse_wget, wget_error};
use super::{CurlDataKind, CurlDataPart, sanitize_multipart_name};
use crate::interpreter::ExecResult;

type Usage<T> = Result<T, Box<ExecResult>>;

const PROPER: &str = "expected a proper numerical parameter";
const POSITIVE: &str = "expected a positive numerical parameter";
const BADLY_USED: &str = "is badly used here";
const NOT_HERE: &str = "the installed libcurl version doesn't support this";

/// Longest time a script can give one request.
const MAX_REQUEST_TIME: Duration = Duration::from_secs(600);

/// `-m` and `-T`: seconds, with a fraction. Zero is no limit of its own.
fn seconds(value: &str) -> Result<Option<Duration>, &'static str> {
    match value.parse::<f64>() {
        Ok(n) if n.is_finite() && n < 0.0 => Err(POSITIVE),
        Ok(n) if n.is_finite() => Ok((n > 0.0).then(|| {
            Duration::from_secs_f64(n.min(MAX_REQUEST_TIME.as_secs_f64()))
                .max(Duration::from_millis(1))
        })),
        _ => Err(PROPER),
    }
}

fn whole_number(value: &str) -> Result<u64, &'static str> {
    match value.parse::<i128>() {
        Ok(n) if n < 0 => Err(POSITIVE),
        Ok(n) => u64::try_from(n).map_err(|_| PROPER),
        Err(_) => Err(PROPER),
    }
}

/// `--max-filesize`: bytes, or with `k`, `m` or `g`.
fn byte_size(value: &str) -> Option<u64> {
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match value[digits.len()..].to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        _ => return None,
    };
    digits.parse::<u64>().ok()?.checked_mul(unit)
}

/// Which protocols a transfer may use. There are only these two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Protocols {
    http: bool,
    https: bool,
}

impl Protocols {
    const ALL: Self = Self {
        http: true,
        https: true,
    };

    /// `--proto`: names after `=` (only these), `+` (also) or `-` (not).
    fn parse(list: &str) -> Self {
        let mut allowed = Self::ALL;
        for word in list.split(',') {
            let name = word.trim_start_matches(['=', '+', '-']);
            let modifier = &word[..word.len() - name.len()];
            if modifier.contains('=') {
                allowed = Self {
                    http: false,
                    https: false,
                };
            }
            let on = !modifier.contains('-');
            let name = name.to_ascii_lowercase();
            if name == "http" || name == "all" {
                allowed.http = on;
            }
            if name == "https" || name == "all" {
                allowed.https = on;
            }
        }
        allowed
    }

    /// The scheme of `url` if it is one that is switched off.
    pub(crate) fn refused(self, url: &str) -> Option<&'static str> {
        let scheme = url.split_once("://").map_or("", |(scheme, _)| scheme);
        if scheme.eq_ignore_ascii_case("http") && !self.http {
            Some("http")
        } else if scheme.eq_ignore_ascii_case("https") && !self.https {
            Some("https")
        } else {
            None
        }
    }
}

/// Where a body goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Output {
    Stdout,
    File(String),
    /// `-O`: the last part of the URL.
    Remote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FormContent {
    Text(String),
    /// `@path`: a file, sent with its name.
    File(String),
    /// `<path`: a field with the contents of a file.
    Contents(String),
}

/// One `-F` or `--form-string`.
#[derive(Clone, Debug)]
pub(crate) struct FormField {
    pub name: String,
    pub content: FormContent,
    pub mime: Option<String>,
    pub filename: Option<String>,
}

/// The next word of a `-F` value: quoted, or up to `;`.
fn form_word(rest: &mut &str) -> String {
    if let Some(quoted) = rest.strip_prefix('"') {
        let mut word = String::new();
        let mut chars = quoted.char_indices();
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' if quoted[at + 1..].starts_with(['\\', '"']) => {
                    word.extend(chars.next().map(|(_, c)| c));
                }
                '"' => {
                    let after = &quoted[at + 1..];
                    *rest = &after[after.find(';').unwrap_or(after.len())..];
                    return word;
                }
                _ => word.push(c),
            }
        }
        // No closing quote: the text is taken as it is.
    }
    let end = rest.find(';').unwrap_or(rest.len());
    let word = rest[..end].to_string();
    *rest = &rest[end..];
    word
}

fn form_field(option: &str, field: &str, warnings: &mut String) -> Usage<FormField> {
    let Some((name, value)) = field.split_once('=') else {
        return Err(curl_bad_value(option, BADLY_USED));
    };
    sanitize_multipart_name(name, "field name").map_err(|e| Box::new(ExecResult::err(e, 2)))?;
    // `=(` opens a nested multipart.
    if name.is_empty() && value.starts_with(['(', ')']) {
        return Err(curl_bad_value(option, NOT_HERE));
    }
    let marker = value.chars().next().filter(|c| matches!(c, '@' | '<'));
    let mut rest = if marker.is_some() { &value[1..] } else { value };
    let is_quoted = rest.starts_with('"');
    let word = form_word(&mut rest);
    // `@a,b` sends two files under one name.
    if marker == Some('@') && !is_quoted && word.contains(',') {
        return Err(curl_bad_value(option, NOT_HERE));
    }
    let content = match marker {
        Some('@') => FormContent::File(word),
        Some(_) => FormContent::Contents(word),
        None => FormContent::Text(word),
    };
    let mut parsed = FormField {
        name: name.to_string(),
        content,
        mime: None,
        filename: None,
    };
    let mut in_type = false;
    while let Some(next) = rest.strip_prefix(';') {
        rest = next.trim_start_matches([' ', '\t']);
        let lower = rest.to_ascii_lowercase();
        if !in_type && lower.starts_with("type=") {
            rest = &rest[5..];
            parsed.mime = Some(form_word(&mut rest));
            in_type = true;
        } else if lower.starts_with("filename=") {
            rest = &rest[9..];
            parsed.filename = Some(form_word(&mut rest));
            in_type = false;
        } else if lower.starts_with("headers=") || lower.starts_with("encoder=") {
            return Err(curl_bad_value(option, NOT_HERE));
        } else if in_type {
            // `type=text/html; charset=utf-8`
            let more = form_word(&mut rest);
            if let Some(mime) = &mut parsed.mime {
                mime.push_str("; ");
                mime.push_str(&more);
            }
        } else {
            let unknown = form_word(&mut rest);
            if !unknown.is_empty() {
                warnings.push_str(&format!("Warning: skip unknown form field: {unknown}\n"));
            }
        }
    }
    Ok(parsed)
}

/// Everything a curl command line asks for.
#[derive(Default)]
pub(crate) struct CurlOptions {
    pub urls: Vec<String>,
    pub outputs: Vec<Output>,
    pub uploads: Vec<String>,
    pub data: Vec<CurlDataPart>,
    pub url_query: Vec<CurlDataPart>,
    pub json: bool,
    pub form: Vec<FormField>,
    pub headers: Vec<String>,
    pub cookies: Vec<String>,
    pub request: Option<String>,
    pub user: Option<String>,
    pub bearer: Option<String>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub range: Option<String>,
    /// `-C`: an offset, or `-` for the size of the file.
    pub continue_at: Option<String>,
    pub dump_header: Option<String>,
    pub output_dir: Option<String>,
    pub write_out: Option<String>,
    pub max_time: Option<Duration>,
    pub connect_timeout: Option<Duration>,
    pub max_filesize: Option<u64>,
    pub max_redirs: Option<u64>,
    pub proto: Option<Protocols>,
    pub proto_redir: Option<Protocols>,
    pub retry: u64,
    pub retry_delay: Option<Duration>,
    pub retry_max_time: Option<Duration>,
    pub retry_connrefused: bool,
    pub retry_all_errors: bool,
    pub compressed: bool,
    pub create_dirs: bool,
    pub fail: bool,
    pub fail_early: bool,
    pub fail_with_body: bool,
    pub get: bool,
    pub head: bool,
    pub include: bool,
    pub location: bool,
    pub no_clobber: bool,
    /// Redirect statuses that keep a POST: `--post301` and the like.
    pub keep_post: Vec<u16>,
    pub remote_header_name: bool,
    pub remote_name_all: bool,
    pub remote_time: bool,
    pub show_error: bool,
    pub silent: bool,
    pub verbose: bool,
    pub help: bool,
    pub version: bool,
    /// Printed first, unless `-s`.
    pub warnings: String,
}

impl CurlOptions {
    pub(crate) fn parse(args: &[String]) -> Usage<Self> {
        let mut options = Self::default();
        for given in parse_curl(args)? {
            options.take(given)?;
            // These end the reading of the command line.
            if options.help || options.version {
                return Ok(options);
            }
        }
        options.check()?;
        Ok(options)
    }

    fn take(&mut self, given: Given<'_, Curl>) -> Usage<()> {
        let Given {
            opt,
            name,
            value,
            on,
        } = given;
        let value = value.unwrap_or_default();
        let bad = |reason: &str| curl_bad_value(&name, reason);
        let text = || Some(value.to_string());
        let data = |kind| CurlDataPart {
            kind,
            value: value.to_string(),
        };
        let time = || seconds(value).map_err(bad);
        match opt {
            Curl::Compressed => self.compressed = on,
            Curl::ConnectTimeout => self.connect_timeout = time()?,
            Curl::ContinueAt => {
                if value != "-" {
                    whole_number(value).map_err(bad)?;
                }
                self.continue_at = text();
            }
            Curl::Cookie => {
                // Without `=` it names a cookie file, which also turns on
                // the cookie engine.
                if !value.contains('=') {
                    return Err(bad(NOT_HERE));
                }
                self.cookies.push(value.to_string());
            }
            Curl::CreateDirs => self.create_dirs = on,
            Curl::Data => self.data.push(data(CurlDataKind::Data)),
            Curl::DataBinary => self.data.push(data(CurlDataKind::Binary)),
            Curl::DataRaw => self.data.push(data(CurlDataKind::Raw)),
            Curl::DataUrlencode => self.data.push(data(CurlDataKind::UrlEncode)),
            Curl::DumpHeader => self.dump_header = text(),
            Curl::Fail => self.fail = on,
            Curl::FailEarly => self.fail_early = on,
            Curl::FailWithBody => self.fail_with_body = on,
            Curl::Form => {
                let field = form_field(&name, value, &mut self.warnings)?;
                self.form.push(field);
            }
            Curl::FormString => {
                let Some((name, value)) = value.split_once('=') else {
                    return Err(bad(BADLY_USED));
                };
                sanitize_multipart_name(name, "field name")
                    .map_err(|e| Box::new(ExecResult::err(e, 2)))?;
                self.form.push(FormField {
                    name: name.to_string(),
                    content: FormContent::Text(value.to_string()),
                    mime: None,
                    filename: None,
                });
            }
            Curl::Get => self.get = on,
            Curl::Head => self.head = on,
            Curl::Header => self.headers.push(value.to_string()),
            Curl::Help => self.help = on,
            Curl::Include => self.include = on,
            Curl::Json => {
                self.json = true;
                self.data.push(data(CurlDataKind::Json));
            }
            Curl::Location => self.location = on,
            Curl::MaxFilesize => {
                let size = byte_size(value).ok_or_else(|| bad(BADLY_USED))?;
                self.max_filesize = Some(size).filter(|size| *size > 0);
            }
            // -1 is no limit, which leaves bashkit's own.
            Curl::MaxRedirs if value == "-1" => self.max_redirs = None,
            Curl::MaxRedirs => self.max_redirs = Some(whole_number(value).map_err(bad)?),
            Curl::MaxTime => self.max_time = time()?,
            Curl::NoClobber => self.no_clobber = on,
            Curl::Oauth2Bearer => self.bearer = text(),
            Curl::Output if value == "-" => self.outputs.push(Output::Stdout),
            Curl::Output => self.outputs.push(Output::File(value.to_string())),
            Curl::OutputDir => self.output_dir = text(),
            Curl::Post301 | Curl::Post302 | Curl::Post303 => {
                let status = match opt {
                    Curl::Post301 => 301,
                    Curl::Post302 => 302,
                    _ => 303,
                };
                self.keep_post.retain(|kept| *kept != status);
                if on {
                    self.keep_post.push(status);
                }
            }
            Curl::Proto => self.proto = Some(Protocols::parse(value)),
            Curl::ProtoRedir => self.proto_redir = Some(Protocols::parse(value)),
            Curl::Range => {
                let is_range = |c: char| c.is_ascii_digit() || matches!(c, '-' | ',' | ' ');
                if !value.contains('-') || !value.chars().all(is_range) {
                    return Err(bad(BADLY_USED));
                }
                self.range = text();
            }
            Curl::Referer => {
                // `;auto` sends the previous URL after a redirect.
                if value.ends_with(";auto") {
                    return Err(bad(NOT_HERE));
                }
                self.referer = text();
            }
            Curl::RemoteHeaderName => self.remote_header_name = on,
            Curl::RemoteName => {
                self.outputs
                    .push(if on { Output::Remote } else { Output::Stdout });
            }
            Curl::RemoteNameAll => self.remote_name_all = on,
            Curl::RemoteTime => self.remote_time = on,
            Curl::Request => self.request = text(),
            Curl::Retry => self.retry = whole_number(value).map_err(bad)?,
            Curl::RetryAllErrors => self.retry_all_errors = on,
            Curl::RetryConnrefused => self.retry_connrefused = on,
            Curl::RetryDelay => self.retry_delay = time()?,
            Curl::RetryMaxTime => self.retry_max_time = time()?,
            Curl::ShowError => self.show_error = on,
            Curl::Silent => self.silent = on,
            Curl::UploadFile => self.uploads.push(value.to_string()),
            Curl::Url => self.urls.push(value.to_string()),
            Curl::UrlQuery => self.url_query.push(match value.strip_prefix('+') {
                Some(raw) => CurlDataPart {
                    kind: CurlDataKind::Raw,
                    value: raw.to_string(),
                },
                None => data(CurlDataKind::UrlEncode),
            }),
            Curl::User => self.user = text(),
            Curl::UserAgent => self.user_agent = text(),
            Curl::Verbose => self.verbose = on,
            Curl::Version => self.version = on,
            Curl::WriteOut => {
                if value.contains("%output{") {
                    return Err(bad(NOT_HERE));
                }
                self.write_out = text();
            }
        }
        Ok(())
    }

    /// Options that do not go together, and a command line without a URL.
    fn check(&self) -> Usage<()> {
        let usage = |message: &str| {
            Err(Box::new(ExecResult::err(
                format!(
                    "{message}\ncurl: try 'curl --help' or 'curl --manual' for more information\n"
                ),
                2,
            )))
        };
        if self.fail && self.fail_with_body {
            return usage("curl: You must select either --fail or --fail-with-body, not both.");
        }
        // With -G the data goes to the URL.
        let requests: Vec<&str> = [
            (!self.data.is_empty() && !self.get, "POST (-d, --data)"),
            (!self.form.is_empty(), "multipart formpost (-F, --form)"),
            (!self.uploads.is_empty(), "PUT (-T, --upload-file)"),
            (self.head, "HEAD (-I, --head)"),
        ]
        .into_iter()
        .filter_map(|(given, what)| given.then_some(what))
        .collect();
        if let [first, second, ..] = requests[..] {
            return Err(Box::new(ExecResult::err(
                format!(
                    "Warning: You can only select one HTTP request method! \
                     You asked for both {first} and {second}.\n"
                ),
                2,
            )));
        }
        if self.urls.is_empty() {
            return usage("curl: (2) no URL specified");
        }
        Ok(())
    }

    /// Where the body of the URL at `index` goes.
    pub(crate) fn output(&self, index: usize) -> Output {
        self.outputs
            .get(index)
            .cloned()
            .unwrap_or(match self.remote_name_all {
                true => Output::Remote,
                false => Output::Stdout,
            })
    }
}

/// Everything a wget command line asks for.
#[derive(Default)]
pub(crate) struct WgetOptions {
    pub urls: Vec<String>,
    pub input_file: Option<String>,
    pub output_document: Option<String>,
    /// `-o` or `-a`: the file, and whether to add to it.
    pub log: Option<(String, bool)>,
    pub directory: Option<String>,
    pub headers: Vec<String>,
    pub method: Option<String>,
    pub body: Option<WgetBody>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub max_redirect: Option<u64>,
    pub timeout: Option<Duration>,
    pub connect_timeout: Option<Duration>,
    pub content_disposition: bool,
    pub content_on_error: bool,
    pub resume: bool,
    pub no_cache: bool,
    pub no_clobber: bool,
    pub no_verbose: bool,
    pub quiet: bool,
    pub save_headers: bool,
    pub server_response: bool,
    pub spider: bool,
    pub trust_server_names: bool,
    pub help: bool,
    pub version: bool,
}

pub(crate) enum WgetBody {
    Text(String),
    File(String),
}

fn invalid(name: &str, what: &str, value: &str) -> Box<ExecResult> {
    Box::new(ExecResult::err(
        format!("wget: {name}: Invalid {what} '{value}'\n"),
        2,
    ))
}

impl WgetOptions {
    pub(crate) fn parse(args: &[String]) -> Usage<Self> {
        let (given, urls) = parse_wget(args)?;
        let mut options = Self {
            urls,
            ..Self::default()
        };
        let mut posts = false;
        let mut has_body = false;
        for Given {
            opt, name, value, ..
        } in given
        {
            let value = value.unwrap_or_default();
            let text = || Some(value.to_string());
            let time = || seconds(value).map_err(|_| invalid(&name, "time period", value));
            let number = || {
                value
                    .parse::<u64>()
                    .map_err(|_| invalid(&name, "number", value))
            };
            match opt {
                Wget::AppendOutput => options.log = Some((value.to_string(), true)),
                Wget::BodyData | Wget::PostData => {
                    options.body = Some(WgetBody::Text(value.to_string()));
                    posts |= opt == Wget::PostData;
                    has_body |= opt == Wget::BodyData;
                }
                Wget::BodyFile | Wget::PostFile => {
                    options.body = Some(WgetBody::File(value.to_string()));
                    posts |= opt == Wget::PostFile;
                    has_body |= opt == Wget::BodyFile;
                }
                Wget::ConnectTimeout => options.connect_timeout = time()?,
                Wget::ContentDisposition => options.content_disposition = true,
                Wget::ContentOnError => options.content_on_error = true,
                Wget::Continue => options.resume = true,
                Wget::DirectoryPrefix => options.directory = text(),
                Wget::Header => options.headers.push(value.to_string()),
                Wget::Help => options.help = true,
                Wget::InputFile => options.input_file = text(),
                Wget::MaxRedirect => options.max_redirect = Some(number()?),
                Wget::Method => options.method = Some(value.to_uppercase()),
                Wget::NoCache => options.no_cache = true,
                Wget::NoClobber => options.no_clobber = true,
                Wget::NoVerbose => options.no_verbose = true,
                Wget::OutputDocument => options.output_document = text(),
                Wget::OutputFile => options.log = Some((value.to_string(), false)),
                Wget::Password => options.password = text(),
                Wget::Quiet => options.quiet = true,
                Wget::Referer => options.referer = text(),
                Wget::SaveHeaders => options.save_headers = true,
                Wget::ServerResponse => options.server_response = true,
                Wget::Spider => options.spider = true,
                Wget::Timeout => options.timeout = time()?,
                // Checked only: a failed request is not repeated.
                Wget::Tries if value == "inf" => {}
                Wget::Tries => {
                    number()?;
                }
                Wget::TrustServerNames => options.trust_server_names = true,
                Wget::User => options.user = text(),
                Wget::UserAgent => options.user_agent = text(),
                Wget::Version => options.version = true,
            }
        }
        if options.help || options.version {
            return Ok(options);
        }
        if options.quiet && options.no_verbose {
            options.no_verbose = false;
        }
        let conflict = |message: &str| Box::new(ExecResult::err(format!("{message}\n"), 1));
        if posts && (has_body || options.method.is_some()) {
            return Err(conflict(
                "You cannot use --post-data or --post-file along with --method. \
                 --method expects data through --body-data and --body-file options",
            ));
        }
        if has_body && options.method.is_none() {
            return Err(conflict(
                "You must specify a method through --method=HTTPMethod to use with \
                 --body-data or --body-file.",
            ));
        }
        if options.no_clobber && options.resume {
            options.no_clobber = false;
        }
        if options.urls.is_empty() && options.input_file.is_none() {
            let mut usage = wget_error("missing URL");
            usage.exit_code = 1;
            return Err(usage);
        }
        if posts {
            options.method = Some("POST".to_string());
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curl(args: &[&str]) -> Result<CurlOptions, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        CurlOptions::parse(&args).map_err(|e| e.stderr.to_string())
    }

    #[test]
    fn short_options_combine_and_take_attached_values() {
        let options = curl(&["-fsSLo", "out", "-XPUT", "-m2.5", "http://a"]).unwrap();
        assert!(options.fail && options.silent && options.show_error && options.location);
        assert_eq!(options.outputs, [Output::File("out".into())]);
        assert_eq!(options.request.as_deref(), Some("PUT"));
        assert_eq!(options.max_time, Some(Duration::from_millis(2500)));
        assert_eq!(options.urls, ["http://a"]);
    }

    #[test]
    fn protocol_lists() {
        let url = ["http://a", "https://a"];
        let refused = |list| url.map(|url| Protocols::parse(list).refused(url).is_some());
        assert_eq!(refused("=https"), [true, false]);
        assert_eq!(refused("-http"), [true, false]);
        assert_eq!(refused("=http,https"), [false, false]);
        assert_eq!(refused("-all,https"), [true, false]);
        assert_eq!(refused("foo"), [false, false]);
    }

    #[test]
    fn form_values() {
        let field = |value: &str| {
            let mut warnings = String::new();
            let field = form_field("-F", value, &mut warnings).unwrap();
            (field, warnings)
        };
        let (plain, warnings) = field("a=x;y");
        assert_eq!(plain.content, FormContent::Text("x".into()));
        assert_eq!(warnings, "Warning: skip unknown form field: y\n");
        let (typed, _) = field("a=@/f;type=text/html; charset=utf-8;filename=z");
        assert_eq!(typed.content, FormContent::File("/f".into()));
        assert_eq!(typed.mime.as_deref(), Some("text/html; charset=utf-8"));
        assert_eq!(typed.filename.as_deref(), Some("z"));
        let (quoted, _) = field(r#"a="q;\"w";type=a/b"#);
        assert_eq!(quoted.content, FormContent::Text("q;\"w".into()));
        assert_eq!(quoted.mime.as_deref(), Some("a/b"));
        for bad in ["novalue", "=(;type=a/b", "a=@b,c", "a=b;headers=x"] {
            assert!(form_field("-F", bad, &mut String::new()).is_err(), "{bad}");
        }
    }

    #[test]
    fn sizes_and_times() {
        assert_eq!(byte_size("10"), Some(10));
        assert_eq!(byte_size("2K"), Some(2048));
        assert_eq!(byte_size("1x"), None);
        assert_eq!(byte_size("99999999999999999999g"), None);
        assert_eq!(seconds("0"), Ok(None));
        assert_eq!(seconds("999999"), Ok(Some(MAX_REQUEST_TIME)));
        assert_eq!(seconds("-1"), Err(POSITIVE));
        for bad in ["x", "", "nan", "inf", "1s"] {
            assert_eq!(seconds(bad), Err(PROPER), "{bad}");
        }
    }
}
