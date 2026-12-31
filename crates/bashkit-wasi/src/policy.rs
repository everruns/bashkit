//! The configuration given to `bashkit_init`, and the HTTP grant check.

use std::collections::HashSet;
use std::time::Duration;

use bashkit::{
    Credential, ExecutionLimits, ExecutionProfile, ExecutionProfileName, FsLimits, HttpLimits,
    MemoryLimits, NetworkAllowlist, PythonLimits, SessionLimits, TypeScriptLimits,
};
use url::{Host, Url};

use crate::wire::Reader;

pub struct Config {
    pub profile: ExecutionProfileName,
    pub username: String,
    pub cwd: Option<String>,
    pub hostname: Option<String>,
    pub env: Vec<(String, String)>,
    pub commands: Commands,
    pub limits: Vec<(String, u64)>,
    /// `/` is the caller's filesystem, not the default one.
    pub caller_root: bool,
    pub http: Vec<HttpGrant>,
    pub hooks: HashSet<String>,
    /// Commands that the host implements.
    pub host_commands: Vec<String>,
}

impl Config {
    pub fn decode(data: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(data);
        let version = r.u8()?;
        if version != crate::INTERFACE_VERSION {
            return Err(format!(
                "the host speaks interface version {version}, this module has version {}",
                crate::INTERFACE_VERSION
            ));
        }
        let profile = match r.str()?.as_str() {
            "standard" => ExecutionProfileName::Standard,
            "hardened" => ExecutionProfileName::Hardened,
            "interactive" => ExecutionProfileName::Interactive,
            other => return Err(format!("unknown profile {other}")),
        };
        let username = r.str()?;
        bashkit::validate_username(&username)?;
        let cwd = r.opt_str()?;
        let hostname = r.opt_str()?;
        for (value, name) in [(&cwd, "cwd"), (&hostname, "hostname")] {
            if value.as_deref() == Some("") {
                return Err(format!("{name} must not be empty"));
            }
        }
        let env = (0..r.u32()?)
            .map(|_| Ok((r.str()?, r.str()?)))
            .collect::<Result<_, String>>()?;
        let names = (0..r.u32()?)
            .map(|_| r.str())
            .collect::<Result<HashSet<_>, _>>()?;
        let limits = (0..r.u32()?)
            .map(|_| Ok((r.str()?, r.u64()?)))
            .collect::<Result<_, String>>()?;
        let caller_root = r.bool()?;
        let mut http = Vec::new();
        for _ in 0..r.u32()? {
            let url = r.str()?;
            check_grant(&url)?;
            let access = match r.str()?.as_str() {
                "read_only" => Access::ReadOnly,
                "read_write" => Access::ReadWrite,
                "full" => Access::Full,
                other => return Err(format!("unknown access {other}")),
            };
            let private = r.bool()?;
            let credential = if r.bool()? {
                if url == "*" || url.contains("://*.") {
                    return Err(format!("a credential needs an exact host: {url}"));
                }
                let credential = match r.str()?.as_str() {
                    "bearer" => Credential::bearer(r.str()?),
                    "header" => Credential::header(r.str()?, r.str()?),
                    other => return Err(format!("unknown credential {other}")),
                };
                Some((credential, r.opt_str()?))
            } else {
                None
            };
            http.push(HttpGrant {
                url,
                access,
                private,
                credential,
            });
        }
        let hooks = (0..r.u32()?)
            .map(|_| r.str())
            .collect::<Result<HashSet<_>, _>>()?;
        let host_commands = (0..r.u32()?).map(|_| r.str()).collect::<Result<_, _>>()?;
        Ok(Config {
            profile,
            username,
            cwd,
            hostname,
            env,
            commands: Commands::new(names),
            limits,
            caller_root,
            http,
            hooks,
            host_commands,
        })
    }
}

/// `*`, or `scheme://host[:port][/path]` where the host may start with `*.`.
/// Every host's grants pass here, whatever it checks itself.
fn check_grant(grant: &str) -> Result<(), String> {
    let valid = grant == "*"
        || Url::parse(&grant.replacen("://*.", "://", 1)).is_ok_and(|url| {
            let written = grant.split_once("://").map_or("", |(_, rest)| rest);
            let host = written.split('/').next().unwrap_or_default();
            matches!(url.scheme(), "http" | "https")
                && !host.is_empty()
                && !host.trim_start_matches("*.").contains('*')
                && !host.contains('@')
                && !grant.contains(['?', '#', '\\'])
                && !grant.contains(char::is_whitespace)
        });
    if valid {
        Ok(())
    } else {
        Err(format!(
            "expected * or scheme://host[:port][/path], e.g. https://api.github.com: {grant}"
        ))
    }
}

/// Commands that exist only when named; naming one installs its whole group.
const RUNTIMES: [(&str, &[&str]); 3] = [
    ("python", &["python", "python3"]),
    ("typescript", &["ts", "typescript", "node", "deno", "bun"]),
    ("git", &["git"]),
];

pub struct Commands {
    all: bool,
    names: HashSet<String>,
}

impl Commands {
    fn new(names: HashSet<String>) -> Self {
        Commands {
            all: names.contains("*"),
            names,
        }
    }

    /// Whether `group` or one of its commands is named.
    pub fn runtime(&self, group: &str) -> bool {
        RUNTIMES.iter().any(|(g, members)| {
            *g == group
                && (self.names.contains(group) || members.iter().any(|m| self.names.contains(*m)))
        })
    }

    /// The `builtin_filter`: runtime commands follow their group, `*` keeps the rest.
    pub fn keeps(&self, name: &str) -> bool {
        match RUNTIMES.iter().find(|(_, members)| members.contains(&name)) {
            Some((group, _)) => self.runtime(group),
            None => self.all || self.names.contains(name),
        }
    }
}

pub struct Limits {
    pub execution: ExecutionLimits,
    pub session: SessionLimits,
    pub memory: MemoryLimits,
    pub http: HttpLimits,
    pub python: PythonLimits,
    pub typescript: TypeScriptLimits,
    /// `None`: a caller's root with no filesystem limits set, which owns its quota.
    pub fs: Option<FsLimits>,
}

impl Limits {
    pub fn new(
        profile: &ExecutionProfile,
        values: &[(String, u64)],
        caller_root: bool,
    ) -> Result<Self, String> {
        let mut l = Limits {
            execution: profile.execution_limits().clone(),
            session: profile.session_limits().clone(),
            memory: profile.memory_limits().clone(),
            http: profile.http_limits().clone(),
            python: profile.python_limits().clone(),
            typescript: profile.typescript_limits().clone(),
            fs: (!caller_root).then(|| profile.filesystem_limits().clone()),
        };
        let (e, s, m) = (&mut l.execution, &mut l.session, &mut l.memory);
        for (name, v) in values {
            // usize is 32 bits on wasm32: larger counts saturate.
            let (v, n, d) = (
                *v,
                usize::try_from(*v).unwrap_or(usize::MAX),
                Duration::from_millis(*v),
            );
            match name.as_str() {
                "timeout" => e.timeout = d,
                "parser_timeout" => e.parser_timeout = d,
                "max_commands" => e.max_commands = n,
                "max_loop_iterations" => e.max_loop_iterations = n,
                "max_total_loop_iterations" => e.max_total_loop_iterations = n,
                "max_function_depth" => e.max_function_depth = n,
                "max_work_units" => e.max_work_units = v,
                "max_aggregate_input_bytes" => e.max_aggregate_input_bytes = v,
                "max_live_intermediate_bytes" => e.max_live_intermediate_bytes = v,
                "max_input_bytes" => e.max_input_bytes = n,
                "max_ast_depth" => e.max_ast_depth = n,
                "max_parser_operations" => e.max_parser_operations = n,
                "max_stdout_bytes" => e.max_stdout_bytes = n,
                "max_stderr_bytes" => e.max_stderr_bytes = n,
                "max_subst_depth" => e.max_subst_depth = n,
                "max_subshell_depth" => e.max_subshell_depth = n,
                "max_file_descriptors" => e.max_file_descriptors = n,
                "max_history_entries" => e.max_history_entries = n,
                "max_history_bytes" => e.max_history_bytes = n,
                "max_history_output_bytes" => e.max_history_output_bytes = n,
                "max_word_split_fields" => e.max_word_split_fields = n,
                "max_word_split_bytes" => e.max_word_split_bytes = n,
                "max_background_jobs" => e.max_background_jobs = n,
                "max_total_commands" => s.max_total_commands = v,
                "max_exec_calls" => s.max_exec_calls = v,
                "max_variable_count" => m.max_variable_count = n,
                "max_total_variable_bytes" => m.max_total_variable_bytes = n,
                "max_array_entries" => m.max_array_entries = n,
                "max_function_count" => m.max_function_count = n,
                "max_function_body_bytes" => m.max_function_body_bytes = n,
                "http_timeout" => l.http.timeout = d,
                "http_max_response_bytes" => l.http.max_response_bytes = n,
                "python_max_duration" => l.python.common.max_duration = d,
                "python_max_memory" => l.python.common.max_memory = n,
                "python_max_call_depth" => l.python.common.max_call_depth = n,
                "typescript_max_duration" => l.typescript.common.max_duration = d,
                "typescript_max_memory" => l.typescript.common.max_memory = n,
                "typescript_max_call_depth" => l.typescript.common.max_call_depth = n,
                "typescript_max_allocations" => l.typescript.max_allocations = n,
                "max_total_bytes" => fs_limits(&mut l.fs).max_total_bytes = v,
                "max_file_size" => fs_limits(&mut l.fs).max_file_size = v,
                "max_file_count" => fs_limits(&mut l.fs).max_file_count = v,
                "max_dir_count" => fs_limits(&mut l.fs).max_dir_count = v,
                "max_path_depth" => fs_limits(&mut l.fs).max_path_depth = n,
                "max_filename_length" => fs_limits(&mut l.fs).max_filename_length = n,
                "max_path_length" => fs_limits(&mut l.fs).max_path_length = n,
                _ => return Err(format!("unknown limit: {name}")),
            }
        }
        Ok(l)
    }
}

/// A caller's root starts unlimited once any filesystem limit is set.
fn fs_limits(fs: &mut Option<FsLimits>) -> &mut FsLimits {
    fs.get_or_insert_with(FsLimits::unlimited)
}

/// What a grant allows.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Access {
    ReadOnly,
    ReadWrite,
    Full,
}

pub struct HttpGrant {
    pub url: String,
    access: Access,
    private: bool,
    pub credential: Option<(Credential, Option<String>)>,
}

impl HttpGrant {
    fn allows(&self, method: &str) -> bool {
        match method.to_ascii_uppercase().as_str() {
            "GET" | "HEAD" => true,
            "POST" | "PUT" | "PATCH" => self.access >= Access::ReadWrite,
            _ => self.access == Access::Full,
        }
    }
}

/// Bashkit's own URL match; `*.domain` is matched here, then checked as the concrete host.
fn matches(grant: &str, url: &Url, raw: &str) -> bool {
    if grant == "*" {
        return true;
    }
    let pattern = match grant.split_once("://*.") {
        Some((scheme, rest)) => {
            let (domain, tail) = rest.split_at(rest.find([':', '/']).unwrap_or(rest.len()));
            match url.host_str() {
                Some(host) if host.ends_with(&format!(".{}", domain.to_ascii_lowercase())) => {
                    format!("{scheme}://{host}{tail}")
                }
                _ => return false,
            }
        }
        None => grant.to_string(),
    };
    NetworkAllowlist::new()
        .block_private_ips(false)
        .allow(pattern)
        .is_allowed(raw)
}

pub struct Http(Vec<HttpGrant>);

impl Http {
    pub fn new(grants: Vec<HttpGrant>) -> Self {
        Http(grants)
    }

    pub fn grants(&self) -> &[HttpGrant] {
        &self.0
    }

    /// Bashkit's allowlist for the grants; it has no wildcards, so `*` and `*.domain` allow all.
    pub fn allowlist(&self) -> NetworkAllowlist {
        let wildcard = self
            .0
            .iter()
            .any(|g| g.url == "*" || g.url.contains("://*."));
        let allowlist = if wildcard {
            NetworkAllowlist::allow_all()
        } else {
            NetworkAllowlist::new().allow_many(self.0.iter().map(|g| g.url.clone()))
        };
        allowlist.block_private_ips(!self.0.iter().any(|g| g.private))
    }

    /// Whether a grant is for this host, whatever the path and method.
    pub fn grants_host(&self, host: &str, port: u16) -> bool {
        ["http", "https"].iter().any(|scheme| {
            let raw = format!("{scheme}://{host}:{port}/");
            Url::parse(&raw).is_ok_and(|url| {
                self.0.iter().any(|g| {
                    let path = g.url.split_once("://").and_then(|(scheme, rest)| {
                        rest.find('/').map(|at| scheme.len() + "://".len() + at)
                    });
                    matches(&g.url[..path.unwrap_or(g.url.len())], &url, &raw)
                })
            })
        })
    }

    /// Whether a grant allows the request, and if so whether it may reach private IPs;
    /// the error is the reason for `HttpTransportError::Denied`.
    pub fn check(&self, method: &str, url: &str) -> Result<bool, String> {
        let parsed = Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
        let shown = format!("{}{}", parsed.origin().ascii_serialization(), parsed.path());
        let (mut matched, mut allowed, mut private) = (false, false, false);
        for grant in self.0.iter().filter(|g| matches(&g.url, &parsed, url)) {
            matched = true;
            if grant.allows(method) {
                allowed = true;
                private |= grant.private;
            }
        }
        if !allowed {
            return Err(if matched {
                format!("{method} is not granted for {shown}")
            } else {
                format!("URL not in allowlist: {shown}")
            });
        }
        let ip = match parsed.host() {
            Some(Host::Ipv4(ip)) => Some(ip.into()),
            Some(Host::Ipv6(ip)) => Some(ip.into()),
            _ => None,
        };
        if let Some(ip) = ip.filter(|ip| !private && bashkit::is_private_ip(ip)) {
            return Err(format!(
                "request to private/reserved IP {ip} blocked (SSRF protection)"
            ));
        }
        Ok(private)
    }
}
