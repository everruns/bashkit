//! What wget does for each URL.

use std::borrow::Cow;

use super::options::{WgetBody, WgetOptions};
use super::transfer::{
    Hop, basic_auth, disposition_name, header, header_block, reason, split_header,
};
use super::{extract_filename_from_url, extract_host_from_url};
use crate::builtins::limits::{CURL_MAX_REQUEST_BODY_BYTES, WGET_MAX_REDIRECTS};
use crate::builtins::{Context, resolve_path};
use crate::error::Result;
use crate::interpreter::ExecResult;
use crate::network::{HttpClient, Method, Response};

struct Wget<'a, 'c> {
    client: &'a HttpClient,
    ctx: &'a Context<'c>,
    options: &'a WgetOptions,
    out: Vec<u8>,
    /// What goes to stderr, or to the file of `-o`.
    log: String,
    /// Whether the file of `-O` was begun.
    has_document: bool,
    /// The body of `--post-file` and `--body-file`, once it was read.
    body: Option<Vec<u8>>,
}

fn missing(path: &str) -> String {
    format!("{path}: No such file or directory\n")
}

pub(super) async fn run(
    client: &HttpClient,
    ctx: &Context<'_>,
    options: &WgetOptions,
) -> Result<ExecResult> {
    let mut wget = Wget {
        client,
        ctx,
        options,
        out: Vec::new(),
        log: String::new(),
        has_document: false,
        body: None,
    };
    let mut urls = options.urls.clone();
    if let Some(list) = &options.input_file {
        let found = match wget.read_input(list).await {
            Ok(text) => {
                let text = String::from_utf8_lossy(&text);
                let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
                lines.map(str::to_string).collect()
            }
            Err(message) => {
                wget.log.push_str(&message);
                Vec::new()
            }
        };
        if found.is_empty() {
            wget.say(format!("No URLs found in {list}.\n"));
        }
        urls.extend(found);
    }
    let mut code = 0;
    for url in &urls {
        ctx.consume_budget_work(1)?;
        // GNU: the lowest status wins, apart from success.
        let failed = wget.fetch(url).await?;
        if failed != 0 && (code == 0 || failed < code) {
            code = failed;
        }
    }
    let mut result = ExecResult {
        stdout: wget.out.into(),
        exit_code: code,
        ..Default::default()
    };
    if let Some((file, append)) = &options.log {
        let path = resolve_path(ctx.cwd, file);
        let written = match append {
            true => ctx.fs.append_file(&path, wget.log.as_bytes()).await,
            false => ctx.fs.write_file(&path, wget.log.as_bytes()).await,
        };
        if let Err(e) = written {
            result.stderr = format!("{}{file}: {e}\n", wget.log).into();
            result.exit_code = 1;
        }
    } else {
        result.stderr = wget.log.into();
    }
    Ok(result)
}

impl Wget<'_, '_> {
    /// Log a line of the normal, long output.
    fn say(&mut self, line: impl AsRef<str>) {
        if !self.options.quiet && !self.options.no_verbose {
            self.log.push_str(line.as_ref());
        }
    }

    async fn read_input(&self, path: &str) -> std::result::Result<Vec<u8>, String> {
        if path == "-" {
            return Ok(self.ctx.stdin_bytes().unwrap_or_default().to_vec());
        }
        let resolved = resolve_path(self.ctx.cwd, path);
        let meta = self.ctx.fs.stat(&resolved).await;
        // THREAT[TM-NET-028]: refuse by size before the VFS reads it.
        if meta.map_err(|_| missing(path))?.size > CURL_MAX_REQUEST_BODY_BYTES as u64 {
            return Err(format!(
                "wget: {path}: too large (max {CURL_MAX_REQUEST_BODY_BYTES} bytes)\n"
            ));
        }
        let bytes = self.ctx.fs.read_file(&resolved).await;
        bytes.map_err(|_| missing(path))
    }

    async fn size(&self, file: &str) -> Option<u64> {
        let path = resolve_path(self.ctx.cwd, file);
        self.ctx.fs.stat(&path).await.ok().map(|meta| meta.size)
    }

    fn headers(&self) -> Vec<(String, String)> {
        let options = self.options;
        let mut headers: Vec<(String, String)> = Vec::new();
        for line in &options.headers {
            // An empty one takes away all that were given before it.
            if line.is_empty() {
                headers.clear();
            }
            headers.extend(split_header(line));
        }
        let mut add = |name: &str, value: String| headers.push((name.to_string(), value));
        if let Some(agent) = options.user_agent.as_ref().filter(|a| !a.is_empty()) {
            add("User-Agent", agent.clone());
        }
        if let Some(referer) = &options.referer {
            add("Referer", referer.clone());
        }
        if options.user.is_some() || options.password.is_some() {
            let part = |part: &Option<String>| part.clone().unwrap_or_default();
            add(
                "Authorization",
                basic_auth(&part(&options.user), &part(&options.password)),
            );
        }
        if options.no_cache {
            add("Cache-Control", "no-cache".to_string());
            add("Pragma", "no-cache".to_string());
        }
        headers
    }

    /// Fetch one URL and return its exit status.
    async fn fetch(&mut self, url: &str) -> Result<i32> {
        let options = self.options;
        // THREAT[TM-NET-028]: check the policy before a file is read.
        if let Err(e) = self.client.enforce_url_security(url).await {
            return Ok(self.network_error(e));
        }
        let method = match options.method.as_deref() {
            _ if options.spider => Method::Head,
            None => Method::Get,
            Some(name) => match Method::from_name(name) {
                Some(method) => method,
                None => {
                    self.log
                        .push_str(&format!("wget: unsupported method: {name}\n"));
                    return Ok(1);
                }
            },
        };
        if self.body.is_none() && !options.spider {
            self.body = match &options.body {
                None => None,
                Some(WgetBody::Text(text)) => Some(text.clone().into_bytes()),
                Some(WgetBody::File(path)) => match self.read_input(path).await {
                    Ok(bytes) => Some(bytes),
                    Err(message) => {
                        self.log.push_str(&format!("BODY data file {message}"));
                        return Ok(3);
                    }
                },
            };
        }
        let mut headers = self.headers();
        if self.body.is_some() && !super::has_header(&headers, "content-type") {
            headers.push((
                "Content-Type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ));
        }
        let planned = self.place(&extract_filename_from_url(url));
        let to_document = options.output_document.is_some();
        if options.no_clobber && !to_document && self.size(&planned).await.is_some() {
            self.say(format!(
                "File '{planned}' already there; not retrieving.\n\n"
            ));
            return Ok(0);
        }
        let mut offset = 0;
        if options.resume && !options.spider {
            let file = options.output_document.as_ref().unwrap_or(&planned);
            if file != "-" {
                offset = self.size(file).await.unwrap_or_default();
            }
            if offset > 0 {
                headers.push(("Range".to_string(), format!("bytes={offset}-")));
            }
        }

        let mut hop = Hop {
            url: url.to_string(),
            method,
            body: self.body.clone(),
            headers,
        };
        if options.spider {
            self.say("Spider mode enabled. Check if remote file exists.\n");
        }
        let limit = options.max_redirect.unwrap_or(u64::MAX);
        // THREAT[TM-NET-041]: bashkit's own bound holds whatever is asked.
        let limit = limit.min(u64::from(WGET_MAX_REDIRECTS));
        let mut redirects = 0;
        let response = loop {
            let host = extract_host_from_url(&hop.url);
            let result = self
                .ctx
                .run_budgeted(self.client.request_within(
                    hop.method,
                    &hop.url,
                    hop.body.as_deref(),
                    &hop.headers,
                    options.timeout,
                    options.connect_timeout,
                ))
                .await?;
            let response = match result {
                Ok(response) => response,
                Err(e) => return Ok(self.network_error(e)),
            };
            self.say(format!(
                "Connecting to {host}... connected.\n\
                 HTTP request sent, awaiting response... {} {}\n",
                response.status,
                reason(response.status)
            ));
            if options.server_response && !options.quiet {
                for line in header_block(&response).lines().filter(|l| !l.is_empty()) {
                    self.log.push_str(&format!("  {line}\n"));
                }
            }
            let Some(next) = hop.target(&response) else {
                break response;
            };
            self.say(format!("Location: {next} [following]\n"));
            redirects += 1;
            if redirects > limit {
                if !options.quiet {
                    self.log
                        .push_str(&format!("{limit} redirections exceeded.\n"));
                }
                return Ok(8);
            }
            hop.follow(next, response.status, false);
        };
        self.store(&hop.url, planned, offset, response).await
    }

    /// Put the answer where it belongs.
    async fn store(
        &mut self,
        url: &str,
        planned: String,
        offset: u64,
        response: Response,
    ) -> Result<i32> {
        let options = self.options;
        let is_error = response.status >= 400;
        if options.spider {
            if is_error {
                self.say("Remote file does not exist -- broken link!!!\n\n");
                return Ok(8);
            }
            self.say("Remote file exists.\n\n");
            return Ok(0);
        }
        if offset > 0 && response.status == 416 {
            self.say("\n    The file is already fully retrieved; nothing to do.\n\n");
            return Ok(0);
        }
        if is_error {
            if options.no_verbose {
                self.log.push_str(&format!("{url}:\n"));
            }
            if !options.quiet {
                self.log.push_str(&format!(
                    "ERROR {}: {}.\n",
                    response.status,
                    reason(response.status)
                ));
            }
        }
        let code = if is_error { 8 } else { 0 };
        let has_body = !is_error || options.content_on_error;
        let kind = header(&response, "content-type").unwrap_or("application/octet-stream");
        self.say(match has_body {
            true => format!("Length: {} [{kind}]\n", response.body.len()),
            false => String::new(),
        });
        // A large file is not copied on its way to the disk.
        let bytes: Cow<'_, [u8]> = match (has_body, options.save_headers) {
            (false, _) => Cow::Borrowed(&[]),
            (true, false) => Cow::Borrowed(&response.body),
            (true, true) => {
                let mut bytes = header_block(&response).into_bytes();
                bytes.extend_from_slice(&response.body);
                Cow::Owned(bytes)
            }
        };
        let resumes = offset > 0 && response.status == 206;
        let (file, written) = match options.output_document.as_deref() {
            Some("-") => {
                // THREAT[TM-NET-041]: with many URLs the response limit counts for
                // what they print together.
                let max = self.client.max_response_bytes();
                if self.out.len().saturating_add(bytes.len()) > max.saturating_add(64 * 1024) {
                    self.log.push_str(&format!(
                        "wget: response too large: all output together exceeds {max} bytes\n"
                    ));
                    return Ok(1);
                }
                self.out.extend_from_slice(&bytes);
                ("-".to_string(), Ok(()))
            }
            // All URLs go into the one file, which is there even after an
            // error.
            Some(file) => {
                let path = resolve_path(self.ctx.cwd, file);
                let first = !std::mem::replace(&mut self.has_document, true);
                let written = if resumes || !first {
                    self.ctx.fs.append_file(&path, &bytes).await
                } else {
                    self.ctx.fs.write_file(&path, &bytes).await
                };
                (file.to_string(), written)
            }
            None if !has_body => return Ok(code),
            None => {
                let mut file = planned;
                if options.trust_server_names {
                    file = self.place(&extract_filename_from_url(url));
                }
                if options.content_disposition
                    && let Some(name) = disposition_name(&response)
                {
                    file = self.place(&name);
                }
                if !options.resume && self.size(&file).await.is_some() {
                    file = self.unused_name(&file).await;
                }
                let path = resolve_path(self.ctx.cwd, &file);
                if options.directory.is_some()
                    && let Some(parent) = path.parent()
                {
                    // The write below says what is wrong.
                    let _ = self.ctx.fs.mkdir(parent, true).await;
                }
                let written = match resumes {
                    true => self.ctx.fs.append_file(&path, &bytes).await,
                    false => self.ctx.fs.write_file(&path, &bytes).await,
                };
                (file, written)
            }
        };
        if let Err(e) = written {
            self.log
                .push_str(&format!("wget: failed to write to {file}: {e}\n"));
            return Ok(if options.output_document.is_some() {
                1
            } else {
                3
            });
        }
        if has_body {
            let size = response.body.len();
            if options.no_verbose {
                self.log
                    .push_str(&format!("URL:{url} [{size}/{size}] -> \"{file}\" [1]\n"));
            } else if file == "-" {
                self.say(format!(
                    "Saving to: 'STDOUT'\n\nwritten to stdout [{size}/{size}]\n\n"
                ));
            } else {
                self.say(format!(
                    "Saving to: '{file}'\n\n'{file}' saved [{size}/{size}]\n\n"
                ));
            }
        }
        Ok(code)
    }

    /// `-P` in front of a name.
    fn place(&self, name: &str) -> String {
        match &self.options.directory {
            Some(dir) => format!("{}/{name}", dir.trim_end_matches('/')),
            None => name.to_string(),
        }
    }

    /// `name.1` and so on: wget keeps the file that is there.
    async fn unused_name(&self, name: &str) -> String {
        let mut n = 1u32;
        loop {
            let numbered = format!("{name}.{n}");
            // A name with a number this high is written over.
            if n >= 1000 || self.size(&numbered).await.is_none() {
                return numbered;
            }
            n += 1;
        }
    }

    fn network_error(&mut self, error: crate::error::Error) -> i32 {
        let message = error.to_string();
        self.log.push_str(&format!("wget: {message}\n"));
        if message.contains("access denied") || message.contains("timeout") {
            4 // Network failure
        } else {
            1 // General error
        }
    }
}
