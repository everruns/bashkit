//! System information builtins (hostname, uname, whoami, id, nproc)
//!
//! These builtins return configurable virtual values to prevent
//! information disclosure about the host system.
//!
//! Security rationale: Real system information could be used for:
//! - Fingerprinting the host for targeted attacks
//! - Identifying the environment for escape attempts
//! - Correlating activity across tenants

use async_trait::async_trait;

use super::arg_parser::{OptArg, gnu_getopt};
use super::{Builtin, Context};
use crate::error::Result;
use crate::interpreter::ExecResult;

/// Default virtual hostname.
/// Using a clearly fake name prevents confusion with real hosts.
pub const DEFAULT_HOSTNAME: &str = "bashkit-sandbox";

/// Default virtual username.
pub const DEFAULT_USERNAME: &str = "sandbox";

/// Virtual CPU count reported by `nproc` (and, later, `/proc/cpuinfo`).
/// A constant so the host core count is never exposed (TM-INF-008).
pub const VIRTUAL_NPROC: u64 = 4;

/// Kernel release reported by `uname -r` and `/proc/version`.
pub const VIRTUAL_KERNEL_RELEASE: &str = "5.15.0-sandbox";

/// Kernel version reported by `uname -v` and `/proc/version`.
pub const VIRTUAL_KERNEL_VERSION: &str = "#1 SMP PREEMPT sandbox";

/// Hardcoded virtual user ID.
pub const SANDBOX_UID: u32 = 1000;

/// Hardcoded virtual group ID.
pub const SANDBOX_GID: u32 = 1000;

/// The hostname builtin - returns configurable virtual hostname.
///
/// Real hostname is never exposed to prevent host fingerprinting.
pub struct Hostname {
    hostname: String,
}

impl Hostname {
    /// Create a new Hostname builtin with default hostname.
    pub fn new() -> Self {
        Self {
            hostname: DEFAULT_HOSTNAME.to_string(),
        }
    }

    /// Create a new Hostname builtin with custom hostname.
    pub fn with_hostname(hostname: impl Into<String>) -> Self {
        Self {
            hostname: hostname.into(),
        }
    }
}

impl Default for Hostname {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Builtin for Hostname {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: hostname\nDisplay the virtual hostname.\n\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("hostname (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        // Display forms of the name; anything else would set it.
        match ctx
            .args
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["-s" | "--short"] => {
                let short = self.hostname.split('.').next().unwrap_or("");
                return Ok(ExecResult::ok(format!("{short}\n")));
            }
            ["-f" | "--fqdn" | "--long" | "-A" | "--all-fqdns"] => {
                return Ok(ExecResult::ok(format!("{}\n", self.hostname)));
            }
            ["-d" | "--domain"] => {
                let domain = self.hostname.split_once('.').map_or("", |(_, d)| d);
                return Ok(ExecResult::ok(format!("{domain}\n")));
            }
            _ => {}
        }
        if let Some(arg) = ctx.args.iter().find(|a| a.len() > 1 && a.starts_with('-')) {
            return Ok(super::invalid_option("hostname", arg, 255));
        }
        // Ignore any attempts to set hostname
        if !ctx.args.is_empty() {
            return Ok(ExecResult::err(
                "hostname: cannot set hostname in virtual mode\n",
                1,
            ));
        }

        Ok(ExecResult::ok(format!("{}\n", self.hostname)))
    }
}

/// The uname builtin - returns configurable system information.
///
/// Prevents disclosure of:
/// - Kernel version (could reveal vulnerabilities)
/// - Architecture (could inform exploit selection)
/// - Host machine name
pub struct Uname {
    hostname: String,
}

impl Uname {
    /// Create a new Uname builtin with default hostname.
    pub fn new() -> Self {
        Self {
            hostname: DEFAULT_HOSTNAME.to_string(),
        }
    }

    /// Create a new Uname builtin with custom hostname.
    pub fn with_hostname(hostname: impl Into<String>) -> Self {
        Self {
            hostname: hostname.into(),
        }
    }
}

impl Default for Uname {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Builtin for Uname {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: uname [OPTION]...\nPrint virtual system information.\n\n  -a, --all\t\t\tprint all information\n  -s, --kernel-name\t\tprint the kernel name\n  -n, --nodename\t\tprint the network node hostname\n  -r, --kernel-release\t\tprint the kernel release\n  -v, --kernel-version\t\tprint the kernel version\n  -m, --machine\t\t\tprint the machine hardware name\n  -o, --operating-system\tprint the operating system\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("uname (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        let mut show_all = false;
        let mut show_kernel = false;
        let mut show_nodename = false;
        let mut show_release = false;
        let mut show_version = false;
        let mut show_machine = false;
        let mut show_os = false;

        // Reject unknown options like GNU uname; short flags bundle per-char.
        for arg in ctx.args {
            match arg.as_str() {
                "-a" | "--all" => show_all = true,
                "--kernel-name" => show_kernel = true,
                "--nodename" => show_nodename = true,
                "--kernel-release" => show_release = true,
                "--kernel-version" => show_version = true,
                "--machine" => show_machine = true,
                "--operating-system" => show_os = true,
                "--processor" | "--hardware-platform" => {}
                _ if arg.starts_with("--") => {
                    return Ok(super::invalid_option("uname", arg, 1));
                }
                _ if arg.starts_with('-') && arg.len() > 1 => {
                    for c in arg[1..].chars() {
                        match c {
                            'a' => show_all = true,
                            's' => show_kernel = true,
                            'n' => show_nodename = true,
                            'r' => show_release = true,
                            'v' => show_version = true,
                            'm' => show_machine = true,
                            'o' => show_os = true,
                            'p' | 'i' => {}
                            _ => {
                                return Ok(super::invalid_option("uname", &format!("-{c}"), 1));
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // Default to kernel name if no options
        if !show_all
            && !show_kernel
            && !show_nodename
            && !show_release
            && !show_version
            && !show_machine
            && !show_os
        {
            show_kernel = true;
        }

        let mut parts = Vec::new();

        if show_all || show_kernel {
            parts.push("Linux".to_string());
        }
        if show_all || show_nodename {
            parts.push(self.hostname.clone());
        }
        if show_all || show_release {
            parts.push(VIRTUAL_KERNEL_RELEASE.to_string());
        }
        if show_all || show_version {
            parts.push(VIRTUAL_KERNEL_VERSION.to_string());
        }
        if show_all || show_machine {
            parts.push("x86_64".to_string());
        }
        if show_all || show_os {
            parts.push("GNU/Linux".to_string());
        }

        Ok(ExecResult::ok(format!("{}\n", parts.join(" "))))
    }
}

/// The whoami builtin - returns configurable virtual username.
pub struct Whoami {
    username: String,
}

impl Whoami {
    /// Create a new Whoami builtin with default username.
    pub fn new() -> Self {
        Self {
            username: DEFAULT_USERNAME.to_string(),
        }
    }

    /// Create a new Whoami builtin with custom username.
    pub fn with_username(username: impl Into<String>) -> Self {
        Self {
            username: username.into(),
        }
    }
}

impl Default for Whoami {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Builtin for Whoami {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: whoami\nPrint the user name associated with the current effective user ID.\n\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("whoami (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        match gnu_getopt("whoami", ctx.args, "", &[], true, 1) {
            Ok((_, operands)) => {
                if let Some(operand) = operands.first() {
                    return Ok(ExecResult::err(
                        format!("whoami: extra operand '{operand}'\n"),
                        1,
                    ));
                }
            }
            Err(usage) => return Ok(usage),
        }
        Ok(ExecResult::ok(format!("{}\n", self.username)))
    }
}

/// The id builtin - returns configurable virtual user/group IDs.
pub struct Id {
    username: String,
}

impl Id {
    /// Create a new Id builtin with default username.
    pub fn new() -> Self {
        Self {
            username: DEFAULT_USERNAME.to_string(),
        }
    }

    /// Create a new Id builtin with custom username.
    pub fn with_username(username: impl Into<String>) -> Self {
        Self {
            username: username.into(),
        }
    }
}

impl Default for Id {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Builtin for Id {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: id [OPTION]... [USER]...\nPrint virtual user and group information.\n\n  -u, --user\tprint only the effective user ID\n  -g, --group\tprint only the effective group ID\n  -G, --groups\tprint all group IDs\n  -n, --name\tprint a name instead of a number (with -u, -g or -G)\n  -r, --real\tprint the real ID instead of the effective ID\n  -z, --zero\tdelimit entries with NUL characters\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("id (bashkit) 0.1"),
        ) {
            return Ok(r);
        }

        let (opts, users) = match gnu_getopt(
            "id",
            ctx.args,
            "agGnruzZ",
            &[
                ("context", OptArg::No, 'Z'),
                ("group", OptArg::No, 'g'),
                ("groups", OptArg::No, 'G'),
                ("name", OptArg::No, 'n'),
                ("real", OptArg::No, 'r'),
                ("user", OptArg::No, 'u'),
                ("zero", OptArg::No, 'z'),
            ],
            true,
            1,
        ) {
            Ok(parsed) => parsed,
            Err(usage) => return Ok(usage),
        };
        let fail = |message: &str| Ok(ExecResult::err(format!("id: {message}\n"), 1));
        let has = |key: char| opts.iter().any(|opt| opt.key == key);
        if has('Z') {
            return fail("--context (-Z) works only on an SELinux-enabled kernel");
        }
        // One user with one group: `-g` and `-G` agree, and real and
        // effective IDs are the same.
        let choices = ['u', 'g', 'G'].into_iter().filter(|key| has(*key)).count();
        if choices > 1 {
            return fail("cannot print \"only\" of more than one choice");
        }
        if choices == 0 && (has('n') || has('r')) {
            return fail("cannot print only names or real IDs in default format");
        }
        if choices == 0 && has('z') {
            return fail("option --zero not permitted in default format");
        }
        let line = if choices == 0 {
            format!(
                "uid={}({}) gid={}({}) groups={}({})",
                SANDBOX_UID, self.username, SANDBOX_GID, self.username, SANDBOX_GID, self.username
            )
        } else if has('n') {
            self.username.clone()
        } else if has('u') {
            SANDBOX_UID.to_string()
        } else {
            SANDBOX_GID.to_string()
        };
        let end = if has('z') { '\0' } else { '\n' };
        if users.is_empty() {
            return Ok(ExecResult::ok(format!("{line}{end}")));
        }
        let mut output = String::new();
        let mut errors = super::OperandErrors::default();
        for user in &users {
            if *user == self.username || *user == SANDBOX_UID.to_string() {
                output.push_str(&format!("{line}{end}"));
            } else {
                errors.note(format!("id: '{user}': no such user"));
            }
        }
        Ok(errors.finish(ExecResult::ok(output)))
    }
}

/// The nproc builtin - prints the virtual processor count.
///
/// Honors `OMP_NUM_THREADS` / `OMP_THREAD_LIMIT` and `--ignore=N` like GNU.
pub struct Nproc;

#[async_trait]
impl Builtin for Nproc {
    async fn execute(&self, ctx: Context<'_>) -> Result<ExecResult> {
        if let Some(r) = super::check_help_version(
            ctx.args,
            "Usage: nproc [OPTION]...\nPrint the number of processing units available.\n\n  --all\tprint the number of installed processors\n  --ignore=N\tif possible, exclude N processing units\n  --help\tdisplay this help and exit\n  --version\toutput version information and exit\n",
            Some("nproc (bashkit) 0.1"),
        ) {
            return Ok(r);
        }
        let mut all = false;
        let mut ignore = 0u64;
        let mut args = ctx.args.iter();
        while let Some(arg) = args.next() {
            let value = match arg.as_str() {
                "--all" => {
                    all = true;
                    continue;
                }
                "--ignore" => args.next().map(String::as_str),
                a if a.starts_with("--ignore=") => Some(&a[9..]),
                a if a.starts_with('-') => return Ok(super::invalid_option("nproc", a, 1)),
                a => {
                    return Ok(ExecResult::err(format!("nproc: extra operand '{a}'\n"), 1));
                }
            };
            match value.and_then(|v| v.parse::<u64>().ok()) {
                Some(n) => ignore = n,
                None => {
                    return Ok(ExecResult::err(
                        format!("nproc: invalid number: '{}'\n", value.unwrap_or("")),
                        1,
                    ));
                }
            }
        }
        let mut n = VIRTUAL_NPROC;
        if !all {
            let env = |k: &str| {
                ctx.env
                    .get(k)
                    .and_then(|v| v.split(',').next()?.trim().parse::<u64>().ok())
                    .filter(|v| *v > 0)
            };
            if let Some(t) = env("OMP_NUM_THREADS") {
                n = t;
            }
            if let Some(limit) = env("OMP_THREAD_LIMIT") {
                n = n.min(limit);
            }
        }
        Ok(ExecResult::ok(format!(
            "{}\n",
            n.saturating_sub(ignore).max(1)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::InMemoryFs;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    async fn run_builtin<B: Builtin>(builtin: &B, args: &[&str]) -> ExecResult {
        let fs = Arc::new(InMemoryFs::new());
        let env = HashMap::new();
        let mut variables = HashMap::new();
        let mut cwd = PathBuf::from("/home/user");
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

        builtin.execute(ctx).await.unwrap()
    }

    #[tokio::test]
    async fn test_hostname_returns_sandbox() {
        let result = run_builtin(&Hostname::new(), &[]).await;
        assert_eq!(result.stdout, "bashkit-sandbox\n");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn test_hostname_custom() {
        let result = run_builtin(&Hostname::with_hostname("my-host"), &[]).await;
        assert_eq!(result.stdout, "my-host\n");
        assert_eq!(result.exit_code, 0);
    }

    #[tokio::test]
    async fn test_hostname_cannot_set() {
        let result = run_builtin(&Hostname::new(), &["evil.com"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("cannot set"));
    }

    #[tokio::test]
    async fn test_uname_default() {
        let result = run_builtin(&Uname::new(), &[]).await;
        assert_eq!(result.stdout, "Linux\n");
    }

    #[tokio::test]
    async fn test_uname_all() {
        let result = run_builtin(&Uname::new(), &["-a"]).await;
        assert!(result.stdout.contains("Linux"));
        assert!(result.stdout.contains("bashkit-sandbox"));
        assert!(result.stdout.contains("x86_64"));
    }

    #[tokio::test]
    async fn test_uname_custom_hostname() {
        let result = run_builtin(&Uname::with_hostname("custom-host"), &["-n"]).await;
        assert_eq!(result.stdout, "custom-host\n");
    }

    #[tokio::test]
    async fn test_uname_nodename() {
        let result = run_builtin(&Uname::new(), &["-n"]).await;
        assert_eq!(result.stdout, "bashkit-sandbox\n");
    }

    #[tokio::test]
    async fn test_whoami() {
        let result = run_builtin(&Whoami::new(), &[]).await;
        assert_eq!(result.stdout, "sandbox\n");
    }

    #[tokio::test]
    async fn test_whoami_custom() {
        let result = run_builtin(&Whoami::with_username("alice"), &[]).await;
        assert_eq!(result.stdout, "alice\n");
    }

    #[tokio::test]
    async fn test_id_default() {
        let result = run_builtin(&Id::new(), &[]).await;
        assert!(result.stdout.contains("uid=1000"));
        assert!(result.stdout.contains("gid=1000"));
        assert!(result.stdout.contains("sandbox"));
    }

    #[tokio::test]
    async fn test_id_custom_username() {
        let result = run_builtin(&Id::with_username("bob"), &[]).await;
        assert!(result.stdout.contains("uid=1000(bob)"));
        assert!(result.stdout.contains("gid=1000(bob)"));
    }

    #[tokio::test]
    async fn test_id_user() {
        let result = run_builtin(&Id::new(), &["-u"]).await;
        assert_eq!(result.stdout, "1000\n");
    }

    #[tokio::test]
    async fn test_id_group() {
        let result = run_builtin(&Id::new(), &["-g"]).await;
        assert_eq!(result.stdout, "1000\n");
    }

    #[tokio::test]
    async fn test_uname_rejects_unknown_option() {
        let result = run_builtin(&Uname::new(), &["-Q"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }

    #[tokio::test]
    async fn test_id_rejects_unknown_option() {
        let result = run_builtin(&Id::new(), &["-Q"]).await;
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains("invalid option -- 'Q'"));
    }
}
