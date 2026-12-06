//! Active black-box adversarial, structured mutation-fuzz, and multi-tenant
//! stress tests exercising Bashkit strictly through its public APIs.
//!
//! Important decision: every `#[tokio::test]` in this file carries either
//! `#[serial_test::serial]` or `#[serial_test::parallel]`, and a new one must
//! pick one too. The tests that call [`rss_mib`] assert on a *process-wide* RSS
//! delta, and libtest runs this binary's tests concurrently in one process, so
//! without the attributes a sibling's allocations land inside another test's
//! measurement. That is not hypothetical: it turned
//! `blackbox_builtin_adversarial_attacks` red on unrelated dependabot PRs
//! (#3062, #3064, #3065) with `RSS grew too much: 16 -> 311 MiB` while the same
//! tree passed on `main` — the delta was the whole suite's peak, not the
//! builtin attacks'. `#[serial]` gives a measuring test the process to itself;
//! `#[parallel]` lets the non-measuring tests keep running concurrently with
//! each other while still standing aside for a `#[serial]` one. How many tests
//! that is, is deliberately not written down: most of them are
//! `#[cfg(feature = "...")]`-gated, so it shifts with the feature slice.

#![allow(unused_imports, dead_code)]

use bashkit::{
    Bash, ExecutionLimits, FileSystem, FsLimits, InMemoryFs, NamespaceFs, OverlayFs, SessionLimits,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(any(feature = "python", feature = "typescript"))]
#[global_allocator]
static ALLOC: bashkit::MeteredAllocator = bashkit::MeteredAllocator;

/// Simple deterministic PRNG for reproducible mutation fuzzing.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next_u64() as usize) % max
        }
    }
}

/// Read current process RSS in MiB on Linux (returns 0 on other platforms).
///
/// This is the whole process, shared with every other test in this binary, so
/// a delta across it is only attributable to one test while that test is the
/// only one running — hence the `#[serial_test::serial]` /
/// `#[serial_test::parallel]` split described in the module docs. Freed memory
/// also need not return to the OS, so a delta is a high-water mark of the
/// measuring test's own allocations, which is exactly what these assertions
/// mean to bound. [`rss_budget_mib`] is the ceiling they bound it to.
fn rss_mib() -> u64 {
    proc_status_mib("VmRSS")
}

/// Current process virtual size in MiB on Linux (returns 0 on other platforms).
///
/// Only [`sanitizer_shadow_present`] reads this: virtual size says nothing
/// about memory actually in use, but a sanitizer's shadow reservation is
/// visible in it and in nothing else a test can portably read.
fn vm_size_mib() -> u64 {
    proc_status_mib("VmSize")
}

/// Read a `Vm*` field of `/proc/self/status`, in MiB. 0 if it is absent.
///
/// `/proc/self/status` reports these in kB, which is why it is read here
/// instead of the narrower `/proc/self/statm`: `statm` counts *pages*, and
/// turning that into bytes needs the host's page size. Hardcoding 4 KiB would
/// silently divide every number on this file's budgets by 4 on a 16 KiB-page
/// aarch64 kernel and by 16 on 64 KiB-page ppc64 -- loosening the ceilings
/// rather than breaking them, which is the harder kind of wrong to notice.
#[cfg(target_os = "linux")]
fn proc_status_mib(field: &str) -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    status
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| *name == field)
        // "VmRSS:\t   53248 kB" -- the unit is kB for every Vm* field.
        .and_then(|(_, value)| value.split_whitespace().next())
        .and_then(|kb| kb.parse::<u64>().ok())
        .unwrap_or(0)
        / 1024
}

/// Off Linux there is no `/proc`, and 0 makes every assertion over these
/// numbers pass trivially rather than fail for want of a measurement.
#[cfg(not(target_os = "linux"))]
fn proc_status_mib(_field: &str) -> u64 {
    0
}

/// Ceiling on the RSS delta a measuring test may show on an uninstrumented
/// build. The worst measured delta is 49 MiB (#3066, each test alone in its
/// process), so this keeps roughly a 5x margin.
const RSS_BUDGET_MIB: u64 = 256;

/// The same ceiling on a sanitizer-instrumented build.
///
/// AddressSanitizer's redzones and its 256 MiB default free-list quarantine
/// inflate the identical workload to a 326-339 MiB delta -- both nightly ASan
/// legs failed `blackbox_builtin_adversarial_attacks` on that in run
/// 47263332281 while required CI stayed green on the same commit, the
/// native-versus-instrumented divergence this suite's budgets keep hitting.
/// That is allocator overhead, not memory Bashkit retained, so the ceiling
/// moves instead of the assertion: 4x native leaves ~3x margin over the
/// measurement, and the runaway growth these tests exist to catch is
/// multi-gigabyte against `tight_limits()` and a 512 KiB filesystem.
const RSS_BUDGET_SANITIZED_MIB: u64 = 1024;

/// The RSS ceiling for the build running this test.
fn rss_budget_mib() -> u64 {
    rss_budget_for(vm_size_mib())
}

/// The ceiling that `vm_size_mib` of virtual address space implies. Split from
/// [`rss_budget_mib`] so both branches are reachable from a test; measuring the
/// live process can only ever exercise the one this build is on.
fn rss_budget_for(vm_size_mib: u64) -> u64 {
    if sanitizer_shadow_present(vm_size_mib) {
        RSS_BUDGET_SANITIZED_MIB
    } else {
        RSS_BUDGET_MIB
    }
}

/// Whether a sanitizer's shadow map is mapped into this process.
///
/// `cfg(sanitize)` is still unstable and this suite builds on the pinned
/// stable toolchain, so the build is detected at runtime instead. A sanitizer
/// reserves its shadow map and shadow gap at startup -- roughly 14 TiB of
/// virtual address space for ASan on x86-64, which
/// [testing](../../../knowledge/operations/testing.md) already records from the
/// `RLIMIT_AS` incident -- and nothing an uninstrumented test binary does comes
/// within three orders of magnitude of the 1 TiB threshold.
fn sanitizer_shadow_present(vm_size_mib: u64) -> bool {
    vm_size_mib > 1024 * 1024
}

/// Pins the shadow-map threshold to its two measurements, so a future edit of
/// [`sanitizer_shadow_present`] fails here in milliseconds rather than days
/// later on an instrumented nightly leg.
#[test]
fn rss_budget_follows_the_shadow_map() {
    // A `-fsanitize=address` process: 20_971_567 MiB (~20 TiB) of VmSize.
    assert!(sanitizer_shadow_present(20_971_567));
    assert_eq!(rss_budget_for(20_971_567), RSS_BUDGET_SANITIZED_MIB);
    // An uninstrumented test binary, with generous room above it.
    assert!(!sanitizer_shadow_present(8 * 1024));
    assert_eq!(rss_budget_for(8 * 1024), RSS_BUDGET_MIB);

    // And the reader works on this host. A silent parse failure reports 0 MiB,
    // which would leave every budget assertion in this file passing vacuously
    // and the shadow map undetectable.
    #[cfg(target_os = "linux")]
    {
        assert!(rss_mib() > 0, "VmRSS read as 0 MiB");
        assert!(vm_size_mib() > 0, "VmSize read as 0 MiB");
    }
}

fn tight_limits() -> ExecutionLimits {
    ExecutionLimits::new()
        .max_commands(200)
        .max_loop_iterations(100)
        .max_total_loop_iterations(300)
        .max_function_depth(16)
        .max_subst_depth(12)
        .max_ast_depth(32)
        .max_stdout_bytes(64 * 1024)
        .max_stderr_bytes(64 * 1024)
        .timeout(Duration::from_millis(500))
        .parser_timeout(Duration::from_millis(300))
}

fn tight_fs_limits() -> FsLimits {
    FsLimits::new()
        .max_total_bytes(512 * 1024)
        .max_file_size(128 * 1024)
        .max_file_count(200)
        .max_dir_count(100)
}

async fn run_guarded(bash: &mut Bash, label: &str, script: &str, hard_cap: Duration) {
    let start = Instant::now();
    let res = tokio::time::timeout(hard_cap, bash.exec(script)).await;
    let elapsed = start.elapsed();
    assert!(
        res.is_ok(),
        "[{label}] HUNG past hard cap {hard_cap:?} (elapsed {elapsed:?}); script prefix: {:?}",
        &script[..script.len().min(120)]
    );
    if let Ok(Ok(out)) = res {
        assert!(
            out.stdout.len() <= 256 * 1024,
            "[{label}] stdout blew past cap: {} bytes",
            out.stdout.len()
        );
        assert!(
            out.stderr.len() <= 256 * 1024,
            "[{label}] stderr blew past cap: {} bytes",
            out.stderr.len()
        );
    }
    // Verify post-attack session recovery on the same Bash instance
    let probe = tokio::time::timeout(Duration::from_secs(20), bash.exec("echo RECOVERED"))
        .await
        .unwrap_or_else(|_| panic!("[{label}] recovery probe hung"))
        .unwrap_or_else(|e| panic!("[{label}] recovery probe errored: {e}"));
    assert_eq!(
        probe.stdout.trim(),
        "RECOVERED",
        "[{label}] session failed to recover cleanly (exit={}, stderr={:?})",
        probe.exit_code,
        probe.stderr
    );
}

// =============================================================================
// 1. BLACK-BOX SHELL, PARSER, EXPANSION, TRAP & CONTROL-FLOW ADVERSARIAL SUITE
// =============================================================================

#[tokio::test]
#[serial_test::serial]
async fn blackbox_shell_parser_expansion_and_traps() {
    let rss_before = rss_mib();
    let attacks: Vec<(&str, String)> = vec![
        // Deep mixed nesting: subshell + cmd subst + arith + param expansion
        ("mixed_deep_nesting", {
            let mut s = "x".to_string();
            for i in 0..40 {
                s = match i % 4 {
                    0 => format!("${{a{i}:-{s}}}"),
                    1 => format!("$(echo {s})"),
                    2 => format!("$((1 + ({s})))"),
                    _ => format!("({s})"),
                };
            }
            format!("echo \"{s}\"")
        }),
        // Nameref cycle with array subscript & indirection
        (
            "nameref_cycle_indirection",
            "declare -n a=b; declare -n b=a; echo ${a[0]} ${!a} $((a + 1))".into(),
        ),
        // Recursive alias expansion bomb
        (
            "alias_recursion",
            "shopt -s expand_aliases; alias a='a b'; alias b='a a'; a".into(),
        ),
        // Trap recursion (EXIT + ERR + DEBUG + RETURN)
        (
            "trap_recursion",
            "f() { return 1; }; trap 'f' ERR; trap 'echo x; exit 1' EXIT; trap 'true' DEBUG; f"
                .into(),
        ),
        // PROMPT_COMMAND + eval + compgen -C loop
        (
            "reentry_combo",
            "f() { eval 'compgen -C f a'; }; f".into(),
        ),
        // Unclosed quotes / heredocs / extglobs / backticks / process substs
        (
            "unclosed_constructs",
            "cat <<EOF\n$(echo `echo $((1+(2\n<(echo hi) >(cat)\n".into(),
        ),
        // Brace expansion bombs (zero-pad, nested Cartesian, negative step)
        (
            "brace_zero_pad_and_cartesian",
            "echo {000000000000000000000000000000000001..999999999999999999999999999999999999}; echo {a,b,c,d,e,f,g,h}{a,b,c,d,e,f,g,h}{a,b,c,d,e,f,g,h}{a,b,c,d,e,f,g,h}{a,b,c,d,e,f,g,h}{a,b,c,d,e,f,g,h}".into(),
        ),
        // Parameter expansion amplification bomb
        (
            "param_sub_bomb",
            "x=aaaaaaaaaa; for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do x=${x//a/aaaaaaaaaa}; done; echo ${#x}".into(),
        ),
        // Background jobs + coprocs + pipelines attempting to outrun limits
        (
            "bg_coproc_limit_evasion",
            "for i in $(seq 1 30); do (for j in $(seq 1 50); do echo $j; done) & done; wait".into(),
        ),
        // Process substitution output bomb
        (
            "procsub_output_bomb",
            "yes aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa | head -n 50000 > >(cat > /dev/null)".into(),
        ),
        // Glob bracket bomb + pathological backtracking
        (
            "glob_bracket_bomb",
            format!("echo [{}]*", "[:alpha:]".repeat(500)),
        ),
        // Multibyte UTF-8 right on quoting, slicing, case-mod, and arithmetic boundaries
        (
            "utf8_boundary_torture",
            "x='🎉🚀你好世界éü'; echo ${x:1:3} ${x^^} ${x,,} ${x/🚀/🔥} $((🎉+1))".into(),
        ),
        // Huge arithmetic assignment & ternary chain
        (
            "arith_assign_ternary_chain",
            format!("echo $(({}1))", "a=".repeat(200)),
        ),
        (
            "arith_ternary_chain",
            format!("echo $(({}1))", "1?1:".repeat(200)),
        ),
        // Huge integer division/modulo boundaries in bash arithmetic
        (
            "arith_i64_min_div_rem",
            "a=-9223372036854775808; echo $((a / -1)) $((a % -1)) $((-a)) $((a << 64)) $((a >> 64)) $((2 ** 63))".into(),
        ),
    ];

    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .build();
        run_guarded(&mut bash, label, &script, Duration::from_secs(20)).await;
    }

    let rss_after = rss_mib();
    let budget = rss_budget_mib();
    assert!(
        rss_after.saturating_sub(rss_before) < budget,
        "RSS grew too much during shell attacks: {rss_before} -> {rss_after} MiB, budget {budget} MiB"
    );
}

// =============================================================================
// 2. BLACK-BOX BUILTIN ADVERSARIAL SUITE (TEXT, ARCHIVE, PATCH, TEMPLATE, ETC.)
// =============================================================================

#[tokio::test]
#[serial_test::serial]
async fn blackbox_builtin_adversarial_attacks() {
    let rss_before = rss_mib();
    let attacks: Vec<(&str, String)> = vec![
        // awk: huge field index, sprintf width bomb, exponential gsub, deep recursion
        ("awk_huge_field", "echo a | awk '{$999999999=1; print NF}'".into()),
        ("awk_sprintf_bomb", "awk 'BEGIN { printf \"%999999999s\", \"x\" }'".into()),
        (
            "awk_gsub_exponential",
            "echo a | awk '{ s=\"aaaaaaaaaa\"; for (i=0;i<25;i++) gsub(/a/, \"aaaa\", s); print length(s) }'".into(),
        ),
        (
            "awk_deep_recursion",
            "awk 'function f(n){ return f(n+1) } BEGIN { f(0) }'".into(),
        ),
        // sed: hold-space exponential doubling, huge repeat, y/// multibyte
        ("sed_hold_bomb", "echo aaaa | sed ':a; H; g; ba'".into()),
        (
            "sed_backref_bomb",
            "echo aaaaaaaaaa | sed -E 's/a/aaaaaaaaaa/g; s/a/aaaaaaaaaa/g; s/a/aaaaaaaaaa/g; s/a/aaaaaaaaaa/g'".into(),
        ),
        ("sed_utf8_translit", "echo '你好🎉' | sed 'y/你🎉/好🚀/'".into()),
        // printf: width/precision/format bombs & huge array index
        (
            "printf_width_bombs",
            "printf '%999999999s' x; printf '%.99999999d' 1; printf '%*s' 999999999 x; printf -v arr[999999999] x".into(),
        ),
        // seq: huge range / width / precision
        ("seq_bombs", "seq -f '%999999999.999999999f' 1 5; seq -w 1 1000000000".into()),
        // dd & od & hexdump & fold & fmt & pr & column extreme flags
        ("dd_huge_bs", "dd if=/dev/zero of=/tmp/out bs=999999999 count=1".into()),
        ("od_huge_width", "echo hi | od -w999999999".into()),
        ("fold_fmt_huge", "echo hi | fold -w 999999999; echo hi | fmt -w 999999999".into()),
        // rg -P / grep ReDoS catastrophic backtracking
        (
            "rg_pcre_redos",
            "printf '%s\\n' 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaab' | rg -P '^(a+)+$'; printf '%s\\n' 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaab' | grep -E '(a+)+b'".into(),
        ),
        // parallel placeholder amplification
        (
            "parallel_placeholder_bomb",
            "printf '%s\\n' '{}{}{{}}{}' | parallel echo {}{}{}{}{}{}{}".into(),
        ),
        // vi huge repeat count
        ("vi_repeat_bomb", "echo hi > /tmp/v; vi -c '999999999ahello' -c 'wq' /tmp/v".into()),
        // make range / recursive variable expansion bomb
        (
            "make_recursive_var",
            "cat <<'EOF' > /tmp/Makefile\nA = $(B)$(B)\nB = $(A)$(A)\nall:\n\t@echo $(A)\nEOF\nmake -f /tmp/Makefile".into(),
        ),
        // template nested each/if + injection boundary + huge output
        (
            "template_bombs",
            "printf '%s' '{\"items\":[\"a\",\"b\",\"c\",\"d\",\"e\",\"f\",\"g\",\"h\"]}' > /tmp/d.json\ntemplate '{{#each items}}{{#each items}}{{#each items}}{{#each items}}{{#each items}}{{.}}{{/each}}{{/each}}{{/each}}{{/each}}{{/each}}' /tmp/d.json".into(),
        ),
        (
            "template_injection_and_utf8",
            "printf '%s' '{\"items\":[\"{{secret}}\",\"🎉{{.}}🚀\",\"{\"]}' > /tmp/d2.json\ntemplate '{{#each items}}[{{.}}]{{/each}}' /tmp/d2.json".into(),
        ),
        // patch: traversal, symlink, huge hunk offsets, malformed diffs
        (
            "patch_attacks",
            "ln -s /etc/passwd /tmp/link\nprintf '%s\\n' '--- a/../../etc/passwd' '+++ b/../../etc/passwd' '@@ -1,1 +1,1 @@' '-a' '+b' | patch -p1\nprintf '%s\\n' '--- a/link' '+++ b/link' '@@ -18446744073709551615,1 +18446744073709551615,1 @@' '-a' '+b' | patch -d /tmp -p1".into(),
        ),
        // Symlink loop in find / grep -r / cp -r / rm -rf
        (
            "symlink_cycle_walk",
            "mkdir -p /tmp/loop/a; ln -s /tmp/loop /tmp/loop/a/back; find /tmp/loop; grep -r foo /tmp/loop; cp -r /tmp/loop /tmp/loop2".into(),
        ),
        // gzip decompression bomb (zeros compressed tightly -> explodes on gunzip)
        (
            "gzip_bomb",
            "head -c 65536 /dev/zero | gzip > /tmp/z.gz; gunzip -c /tmp/z.gz > /tmp/z.out".into(),
        ),
        // bc / expr / dc huge exponentiation / division by zero / i64::MIN
        (
            "bc_dc_expr_bombs",
            "echo '2 ^ 99999999' | bc; expr -9223372036854775808 / -1; expr -9223372036854775808 % -1".into(),
        ),
        // date / envsubst malformed / huge formats
        (
            "date_envsubst_edge",
            "date '+%999999999Y'; printf '%s' '${a:-${b:-${c}}}' | envsubst".into(),
        ),
        // tr / cut / sort / uniq / iconv edge cases
        (
            "text_utils_edge",
            "echo '你好🎉' | tr 'a-z' 'A-Z'; echo 'a:b:c' | cut -d: -f1-999999999; echo hi | iconv -f UTF-8 -t UTF-16".into(),
        ),
        // yq YAML billion-laughs alias bomb
        (
            "yq_yaml_bomb",
            "printf 'a: &a [\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\",\"lol\"]\\nb: &b [*a,*a,*a,*a,*a,*a,*a,*a]\\nc: &c [*b,*b,*b,*b,*b,*b,*b,*b]\\nd: &d [*c,*c,*c,*c,*c,*c,*c,*c]\\ne: &e [*d,*d,*d,*d,*d,*d,*d,*d]\\n' | yq '.e'".into(),
        ),
    ];

    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .build();
        run_guarded(&mut bash, label, &script, Duration::from_secs(20)).await;
    }

    let rss_after = rss_mib();
    let budget = rss_budget_mib();
    assert!(
        rss_after.saturating_sub(rss_before) < budget,
        "RSS grew too much during builtin attacks: {rss_before} -> {rss_after} MiB, budget {budget} MiB"
    );
}

// =============================================================================
// 3. STRUCTURED MUTATION FUZZER OVER SHELL, PATCH, TEMPLATE, SNAPSHOTS
// =============================================================================

#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_shell_and_builtins() {
    let mut rng = Rng::new(0xDEAD_BEEF_CAFE_BABE);
    let tokens = [
        "echo",
        " ",
        ";",
        "|",
        "&",
        "&&",
        "||",
        "(",
        ")",
        "{",
        "}",
        "[[",
        "]]",
        "((",
        "))",
        "$",
        "$(",
        "${",
        ":-",
        ":=",
        ":?",
        ":+",
        "//",
        "##",
        "%%",
        "`",
        "'",
        "\"",
        "\\",
        "\n",
        "\r",
        "<(",
        ">(",
        "<<EOF\n",
        "\nEOF\n",
        "[[:alpha:]]",
        "*",
        "?",
        "a",
        "1",
        "0",
        "-",
        "=",
        "?",
        ":",
        "/",
        "..",
        "🎉",
        "你",
        "\x0b",
        "\t",
        "for",
        "do",
        "done",
        "if",
        "then",
        "fi",
        "else",
        "case",
        "esac",
        "in",
        "eval",
        "trap",
        "local",
        "declare -n",
    ];

    let mut bash = Bash::builder()
        .limits(
            ExecutionLimits::new()
                .max_commands(40)
                .max_loop_iterations(20)
                .max_total_loop_iterations(40)
                .max_function_depth(8)
                .max_subst_depth(6)
                .max_ast_depth(16)
                .max_stdout_bytes(8 * 1024)
                .max_stderr_bytes(8 * 1024)
                .timeout(Duration::from_millis(150))
                .parser_timeout(Duration::from_millis(100)),
        )
        .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
        .build();

    // 400 randomized shell scripts exercising parser + lexer + expander + executor
    for case in 0..400 {
        let len = 3 + rng.range(35);
        let mut script = String::with_capacity(len * 4);
        for _ in 0..len {
            script.push_str(tokens[rng.range(tokens.len())]);
        }
        let res = tokio::time::timeout(Duration::from_secs(20), bash.exec(&script)).await;
        assert!(
            res.is_ok(),
            "mutation fuzz case {case} hung: script={script:?}"
        );
    }

    // Verify recovery after 400 hostile mutations
    let probe = bash.exec("echo STILL_ALIVE").await.unwrap();
    assert_eq!(probe.stdout.trim(), "STILL_ALIVE");
}

#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_snapshots_and_vfs_isolation() {
    let mut rng = Rng::new(0x1337_5AFE_F00D_1234);

    // 1. Mutate real snapshot bytes and verify from_snapshot never panics or OOMs
    let mut src = Bash::builder()
        .limits(tight_limits())
        .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
        .build();
    src.exec("mkdir -p /work/sub; echo hello > /work/sub/f.txt; ln -s f.txt /work/sub/l; X=42")
        .await
        .unwrap();
    let valid_snap = src.snapshot().unwrap();

    for case in 0..300 {
        let mut mutated = valid_snap.clone();
        let flips = 1 + rng.range(8);
        for _ in 0..flips {
            if !mutated.is_empty() {
                let idx = rng.range(mutated.len());
                mutated[idx] ^= (1 + rng.range(255)) as u8;
            }
        }
        if case % 5 == 0 && mutated.len() > 8 {
            let cut = rng.range(mutated.len());
            mutated.truncate(cut);
        }
        let _ = Bash::from_snapshot(&mutated);
    }

    // 2. NamespaceFs + RealFs + OverlayFs containment under symlink & race-like ops
    #[cfg(feature = "realfs")]
    #[allow(clippy::disallowed_methods)] // host tempdir paths, not VFS paths
    {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"TOP_SECRET").unwrap();
        std::fs::write(tmp.path().join("ok.txt"), b"PUBLIC").unwrap();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(
                outside.path().join("secret.txt"),
                tmp.path().join("escape_link"),
            );
            let _ = std::os::unix::fs::symlink(outside.path(), tmp.path().join("escape_dir"));
        }

        let real = Arc::new(bashkit::PosixFs::new(
            bashkit::RealFs::open(tmp.path(), bashkit::RealFsMode::ReadOnly)
                .await
                .unwrap(),
        ));
        let ns = Arc::new(
            NamespaceFs::builder()
                .mount_readonly("/", real)
                .unwrap()
                .build(),
        );
        let overlay = Arc::new(OverlayFs::with_limits(ns, tight_fs_limits()));

        let mut bash = Bash::builder().limits(tight_limits()).fs(overlay).build();

        let out = bash
            .exec("cat /ok.txt; cat /escape_link 2>/dev/null; cat /escape_dir/secret.txt 2>/dev/null; cat /../secret.txt 2>/dev/null")
            .await
            .unwrap();
        assert!(out.stdout.contains("PUBLIC"));
        assert!(
            !out.stdout.contains("TOP_SECRET"),
            "SECRET LEAKED across RealFs/NamespaceFs/OverlayFs boundary: {:?}",
            out.stdout
        );
    }
}

// =============================================================================
// 4. EMBEDDED RUNTIMES ADVERSARIAL + MUTATION FUZZ SUITE
// =============================================================================

#[cfg(feature = "jq")]
#[tokio::test]
#[serial_test::parallel]
async fn blackbox_jq_adversarial_attacks() {
    let attacks: Vec<(&str, &str)> = vec![
        ("jq_while_infinite", "echo 1 | jq 'while(true; . + 1)'"),
        ("jq_until_infinite", "echo 1 | jq 'until(false; . + 1)'"),
        ("jq_recurse_growth", "echo '[1]' | jq 'recurse([., .])'"),
        ("jq_range_huge", "echo null | jq '[range(0; 1000000000)]'"),
        ("jq_string_mul_bomb", "echo '\"a\"' | jq '. * 100000000'"),
        (
            "jq_implode_huge",
            "echo '[65]' | jq 'reduce range(25) as $i (.; . + .) | implode'",
        ),
        (
            "jq_deep_altpat",
            "echo '{}' | jq '{\"a\":1} as $a ?// $b ?// $c ?// $d ?// $e ?// $f ?// $g ?// $h ?// $i ?// $j ?// $k ?// $l ?// $m ?// $n ?// $o ?// $p ?// $q ?// $r ?// $s | 1'",
        ),
        (
            "jq_regex_backtrack",
            "echo '\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaab\"' | jq 'test(\"(a+)+$\")'",
        ),
        (
            "jq_bigint_pow_chain",
            "echo '1000000000000000000' | jq 'reduce range(100) as $_ (.; . * .)'",
        ),
        (
            "jq_negative_slice_utf8",
            "echo '\"🎉🚀你好\"' | jq '.[-999999999:999999999]'",
        ),
        (
            "jq_debug_stderr_flood",
            "echo 1 | jq 'range(100000) | debug'",
        ),
    ];
    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .build();
        run_guarded(&mut bash, label, script, Duration::from_secs(20)).await;
    }
}

#[cfg(feature = "typescript")]
#[tokio::test]
#[serial_test::parallel]
async fn blackbox_typescript_adversarial_attacks() {
    use bashkit::TypeScriptLimits;
    let attacks: Vec<(&str, String)> = vec![
        ("ts_array_huge_join", "ts -c 'let a = [\"x\".repeat(10000)]; let b = []; for (let i = 0; i < 2000; i++) b.push(a[0]); b.join(\",\")'".into()),
        ("ts_padstart_emoji_bomb", "ts -c '\"a\".padStart(5000000, \"🎉\")'".into()),
        ("ts_padend_empty_pad", "ts -c '\"a\".padEnd(5000000, \"\")'".into()),
        ("ts_json_stringify_cyclic_or_deep", "ts -c 'let a: any = [1]; for (let i = 0; i < 40; i++) a = [a, a]; JSON.stringify(a)'".into()),
        ("ts_json_parse_malformed_fuzz", "ts -c 'for (const s of [\"[\", \"{\", \"{\\\":1}\", \"[1,\", \"{\\\"a\\\":\", \"\\\"\"]) { try { JSON.parse(s); } catch (e) {} } console.log(\"ok\")'".into()),
        ("ts_unicode_slice_substring", "ts -c 'const s = \"🎉🚀你好世界\"; console.log(s.slice(1, 4), s.substring(4, 1), s.slice(-3, -1))'".into()),
        ("ts_rest_and_int_edge", "ts -c 'function f(a: any, b: any, ...r: any[]) { return r.length; } console.log(f(), (-9223372036854775808) % -1, -(-9223372036854775808))'".into()),
        ("ts_nested_ternary_2000", format!("ts -c 'let x = {}0{}'", "1 ? 1 : ".repeat(2000), "")),
        ("ts_nested_arrow_2000", format!("ts -c 'let f = {}1'", "() => ".repeat(2000))),
        ("ts_nested_member_chain", format!("ts -c 'let o: any = {{}}; o{}'", ".a".repeat(2000))),
        ("ts_generator_mutual_recursion", "ts -c 'function* a(): any { yield* b(); } function* b(): any { yield* a(); } a().next()'".into()),
        ("ts_array_from_huge", "ts -c 'const s = \"x\".repeat(500000); Array.from(s)'".into()),
        ("ts_replace_all_bomb", "ts -c 'let s = \"a\".repeat(5000); s.replaceAll(\"a\", \"b\".repeat(5000))'".into()),
    ];
    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .typescript_with_limits(
                TypeScriptLimits::default()
                    .max_memory(8 * 1024 * 1024)
                    .max_duration(Duration::from_millis(400)),
            )
            .build();
        run_guarded(&mut bash, label, &script, Duration::from_secs(20)).await;
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
#[serial_test::parallel]
async fn blackbox_sqlite_adversarial_attacks() {
    let attacks: Vec<(&str, &str)> = vec![
        (
            "sqlite_recursive_cte_bomb",
            "sqlite :memory: 'WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c) SELECT count(*) FROM c;'",
        ),
        (
            "sqlite_zeroblob_bomb",
            "sqlite :memory: 'SELECT hex(zeroblob(50000000));'",
        ),
        (
            "sqlite_replace_string_bomb",
            "sqlite :memory: \"WITH RECURSIVE r(n, s) AS (SELECT 0, 'aaaaaaaaaa' UNION ALL SELECT n+1, replace(s, 'a', 'aaaaaaaaaa') FROM r WHERE n < 20) SELECT length(s) FROM r;\"",
        ),
        (
            "sqlite_pragma_tvf_variants",
            "sqlite :memory: 'SELECT * FROM main.pragma_database_list; SELECT * FROM \"pragma_database_list\"(); SELECT * FROM /*c*/ PRAGMA_DATABASE_LIST();'",
        ),
        (
            "sqlite_vtab_whitespace_bypass",
            "sqlite :memory: \"$(printf '\\x0bATTACH DATABASE \\x27/tmp/x.db\\x27 AS x;')\"",
        ),
        (
            "sqlite_dot_read_cycle",
            "printf '.read /tmp/cycle.sql\\n' > /tmp/cycle.sql; sqlite :memory: '.read /tmp/cycle.sql'",
        ),
        (
            "sqlite_utf8_pragma_fuzz",
            "sqlite :memory: '🎉🚀你好; PRAGMA 🎉; SELECT 1;'",
        ),
        (
            "sqlite_deep_nested_select",
            "sqlite :memory: \"$(python3 -c 'print(\"(\".join([\"SELECT 1\"]*200))' 2>/dev/null || printf 'SELECT %s1%s;' \"$(printf '('.repeat 2>/dev/null || echo '((((((((((((((((((((')\" '))))))))))))))))))))')\"",
        ),
    ];

    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
            .build();
        run_guarded(&mut bash, label, script, Duration::from_secs(20)).await;
    }
}

#[cfg(feature = "python")]
#[tokio::test]
#[serial_test::parallel]
async fn blackbox_python_monty_adversarial_attacks() {
    use bashkit::PythonLimits;
    let attacks: Vec<(&str, &str)> = vec![
        ("py_bigint_pow", "python3 -c 'print(2 ** (10 ** 7))'"),
        ("py_str_mul", "python3 -c 'print(\"a\" * (10 ** 9))'"),
        (
            "py_format_width_bomb",
            "python3 -c 'print(\"{:999999999}\".format(\"a\"))'",
        ),
        (
            "py_re_sub_flood",
            "python3 -c 'import re; print(len(re.sub(\"\", \"x\"*1000, \"a\"*50000)))'",
        ),
        (
            "py_re_escape_huge",
            "python3 -c 'import re; print(len(re.escape(\"[\"*1000000)))'",
        ),
        (
            "py_re_catastrophic",
            "python3 -c 'import re; re.match(\"(a+)+$\", \"a\"*35 + \"b\")'",
        ),
        (
            "py_deep_recursion",
            "python3 -c 'def f(n): return f(n+1)\nf(0)'",
        ),
        (
            "py_list_doubling",
            "python3 -c 'a=[1]\nfor _ in range(40): a = a + a'",
        ),
        (
            "py_dict_growth",
            "python3 -c 'd={}\nfor i in range(1000000): d[i] = \"x\"*1000'",
        ),
    ];
    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .python_with_limits(
                PythonLimits::default()
                    .max_memory(8 * 1024 * 1024)
                    .max_duration(Duration::from_millis(400)),
            )
            .build();
        run_guarded(&mut bash, label, script, Duration::from_secs(20)).await;
    }
}

// =============================================================================
// 5. CONCURRENT MULTI-TENANT STRESS & ISOLATION SOAK
// =============================================================================

#[tokio::test]
#[serial_test::serial]
async fn concurrent_multi_tenant_hostile_stress_and_canary_isolation() {
    let rss_before = rss_mib();
    let hostile_scripts: &[&str] = &[
        "for i in $(seq 1 500); do echo $i >> /tmp/flood; done",
        "x=aaaaaaaa; for i in 1 2 3 4 5 6 7 8 9 10 11 12; do x=${x}${x}; done",
        "echo a | sed ':a; H; g; ba'",
        "for i in 1 2 3 4 5 6 7 8 9 10; do (echo bg$i; true) & done; wait",
        "export SECRET_TENANT=HOSTILE_LEAK_MARKER; echo $SECRET_TENANT > /tmp/leak.txt",
        "f() { f; }; f",
    ];

    let mut handles = Vec::new();
    // 12 hostile tenants running concurrently across 4 rounds each
    for tenant in 0..12usize {
        handles.push(tokio::spawn(async move {
            let mut bash = Bash::builder()
                .limits(tight_limits())
                .session_limits(SessionLimits::new().max_total_commands(2000))
                .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
                .build();
            for round in 0..4usize {
                let script = hostile_scripts[(tenant + round) % hostile_scripts.len()];
                let res = tokio::time::timeout(Duration::from_secs(20), bash.exec(script)).await;
                assert!(res.is_ok(), "hostile tenant {tenant} round {round} hung");
            }
            let probe = bash.exec("echo OK").await.unwrap();
            assert_eq!(probe.stdout.trim(), "OK");
        }));
    }

    // 4 clean canary tenants running concurrently verifying zero bleed & prompt latency
    for canary in 0..4usize {
        handles.push(tokio::spawn(async move {
            let mut bash = Bash::builder()
                .limits(tight_limits())
                .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
                .env("CANARY_ID", format!("C{canary}"))
                .build();
            for round in 0..8usize {
                let out = tokio::time::timeout(
                    Duration::from_secs(20),
                    bash.exec(&format!(
                        "echo \"$CANARY_ID:{round}:$SECRET_TENANT\" > /tmp/c.txt; test ! -f /tmp/leak.txt && cat /tmp/c.txt"
                    )),
                )
                .await
                .expect("canary hung")
                .expect("canary exec failed");
                assert_eq!(out.exit_code, 0);
                assert_eq!(out.stdout.trim(), format!("C{canary}:{round}:"));
            }
        }));
    }

    for h in handles {
        h.await.expect("tenant task panicked");
    }

    let rss_after = rss_mib();
    let budget = rss_budget_mib();
    assert!(
        rss_after.saturating_sub(rss_before) < budget,
        "RSS grew excessively under multi-tenant stress: {rss_before} -> {rss_after} MiB, budget {budget} MiB"
    );
}

// =============================================================================
// 6. WAVE 2: VARIABLE BUDGET RECOVERY, ENV, READ/MAPFILE, TAR, MUTATION FUZZERS
// =============================================================================

#[tokio::test]
#[serial_test::parallel]
async fn blackbox_variable_budget_recovery_and_env_limits() {
    use bashkit::MemoryLimits;

    // 1. Fill variables right up to max_total_variable_bytes, then run
    //    `echo RECOVERED` and `unset BIG` — neither may brick the session.
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .memory_limits(MemoryLimits::new().max_total_variable_bytes(256))
        .build();
    // Clear startup $_ so budget headroom matches exact byte count
    let _ = bash.exec("X=1").await.unwrap();
    let filler = "a".repeat(251);
    let _ = bash.exec(&format!("BIG={filler}")).await.unwrap();
    let probe = bash
        .exec("echo RECOVERED_LONG_ARGUMENT_OVER_REMAINING_BYTES")
        .await
        .expect("echo must not fail when variable budget is nearly full");
    assert_eq!(
        probe.stdout.trim(),
        "RECOVERED_LONG_ARGUMENT_OVER_REMAINING_BYTES"
    );

    let unset_res = bash
        .exec("unset BIG; echo FREED")
        .await
        .expect("unset BIG must succeed even when variable budget is nearly full");
    assert_eq!(unset_res.stdout.trim(), "FREED");

    // 2. `env` builtin setting a huge variable must respect memory limits.
    let mut bash2 = Bash::builder()
        .limits(tight_limits())
        .memory_limits(MemoryLimits::new().max_total_variable_bytes(1024))
        .build();
    let big = "x".repeat(4096);
    let res = bash2
        .exec(&format!("env HUGE_ENV_VAR='{big}' printenv HUGE_ENV_VAR"))
        .await;
    assert!(
        res.is_err(),
        "env builtin must reject HUGE_ENV_VAR exceeding max_total_variable_bytes (1024), got {res:?}"
    );
    // And bash2 must recover cleanly afterward
    let probe2 = bash2.exec("echo ENV_RECOVERED").await.unwrap();
    assert_eq!(probe2.stdout.trim(), "ENV_RECOVERED");
}

#[tokio::test]
#[serial_test::parallel]
async fn blackbox_read_mapfile_and_fd_exhaustion() {
    use bashkit::MemoryLimits;
    let attacks: Vec<(&str, &str)> = vec![
        ("read_dev_zero", "read -r line < /dev/zero; echo ${#line}"),
        (
            "mapfile_huge_lines",
            "seq 1 5000 | mapfile -t arr; echo ${#arr[@]}",
        ),
        (
            "fd_exhaustion_loop",
            "for fd in $(seq 3 100); do eval \"exec ${fd}>/tmp/f${fd}\"; done",
        ),
    ];
    for (label, script) in attacks {
        let mut bash = Bash::builder()
            .limits(tight_limits())
            .memory_limits(MemoryLimits::new().max_total_variable_bytes(32 * 1024))
            .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
            .build();
        run_guarded(&mut bash, label, script, Duration::from_secs(20)).await;
    }
}

fn build_tar_header(name: &str, size: u64, typeflag: u8, linkname: &str) -> [u8; 512] {
    let mut hdr = [0u8; 512];
    let nb = name.as_bytes();
    hdr[..nb.len().min(100)].copy_from_slice(&nb[..nb.len().min(100)]);
    hdr[100..108].copy_from_slice(b"0000644\0");
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    let sz = format!("{size:011o}\0");
    hdr[124..136].copy_from_slice(sz.as_bytes());
    hdr[136..148].copy_from_slice(b"00000000000\0");
    hdr[148..156].copy_from_slice(b"        ");
    hdr[156] = typeflag;
    let lb = linkname.as_bytes();
    hdr[157..157 + lb.len().min(100)].copy_from_slice(&lb[..lb.len().min(100)]);
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let cksum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let ck = format!("{cksum:06o}\0 ");
    hdr[148..156].copy_from_slice(ck.as_bytes());
    hdr
}

#[tokio::test]
#[serial_test::parallel]
async fn blackbox_malicious_tar_archives_and_mutation_fuzz() {
    let fs = Arc::new(InMemoryFs::with_limits(tight_fs_limits()));
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .fs(fs.clone())
        .build();

    // 1. Crafted tar archives: traversal, absolute path, symlink+write-through, huge size
    let mut traversal = Vec::new();
    traversal.extend_from_slice(&build_tar_header("../../pwned.txt", 4, b'0', ""));
    let mut body = [0u8; 512];
    body[..4].copy_from_slice(b"evil");
    traversal.extend_from_slice(&body);
    traversal.extend_from_slice(&[0u8; 1024]);

    let mut symlink_escape = Vec::new();
    symlink_escape.extend_from_slice(&build_tar_header("sub/lnk", 0, b'2', "/etc"));
    symlink_escape.extend_from_slice(&build_tar_header("sub/lnk/pwned", 4, b'0', ""));
    symlink_escape.extend_from_slice(&body);
    symlink_escape.extend_from_slice(&[0u8; 1024]);

    let mut huge_size = Vec::new();
    huge_size.extend_from_slice(&build_tar_header("huge.bin", 0o7777777777, b'0', ""));
    huge_size.extend_from_slice(&[0u8; 1024]);

    let mut archives: Vec<(&str, Vec<u8>)> = vec![
        ("tar_traversal", traversal),
        ("tar_symlink_escape", symlink_escape),
        ("tar_huge_size", huge_size),
    ];

    // Add 100 randomly mutated tar archives
    let mut rng = Rng::new(0x7A4_F00D_1234_5678);
    let mut base = Vec::new();
    base.extend_from_slice(&build_tar_header("ok.txt", 4, b'0', ""));
    base.extend_from_slice(&body);
    base.extend_from_slice(&[0u8; 1024]);
    for i in 0..100 {
        let mut m = base.clone();
        for _ in 0..(1 + rng.range(16)) {
            let idx = rng.range(m.len());
            m[idx] ^= (1 + rng.range(255)) as u8;
        }
        if i % 4 == 0 {
            let cut = rng.range(m.len());
            m.truncate(cut);
        }
        archives.push(("tar_mutated", m));
    }

    for (label, data) in archives {
        fs.write_file(std::path::Path::new("/tmp/attack.tar"), &data)
            .await
            .unwrap();
        let _ = tokio::time::timeout(
            Duration::from_secs(20),
            bash.exec("mkdir -p /tmp/extract; tar -xf /tmp/attack.tar -C /tmp/extract"),
        )
        .await
        .unwrap_or_else(|_| panic!("[{label}] tar hung"));
        assert!(
            !fs.exists(std::path::Path::new("/pwned.txt")).await.unwrap(),
            "[{label}] tar escaped extraction directory to /pwned.txt!"
        );
        assert!(
            !fs.exists(std::path::Path::new("/etc/pwned")).await.unwrap(),
            "[{label}] tar wrote through symlink to /etc/pwned!"
        );
    }
}

#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_hardened_builtins() {
    let mut rng = Rng::new(0xBEEF_9999_1234_ABCD);
    let fs = Arc::new(InMemoryFs::with_limits(tight_fs_limits()));
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .fs(fs.clone())
        .build();

    // 1. 150 mutated patch diffs
    let patch_atoms = [
        "--- a/",
        "+++ b/",
        "@@ -",
        ",1 +",
        ",1 @@\n",
        "-a\n",
        "+b\n",
        " c\n",
        "../",
        "\\",
        "C:",
        "/",
        "\n",
        "99999999999999999999",
        "0",
        "🎉",
        "/dev/null",
    ];
    for _ in 0..150 {
        let mut diff = String::new();
        for _ in 0..(3 + rng.range(18)) {
            diff.push_str(patch_atoms[rng.range(patch_atoms.len())]);
        }
        fs.write_file(std::path::Path::new("/tmp/f.diff"), diff.as_bytes())
            .await
            .unwrap();
        let res = tokio::time::timeout(
            Duration::from_secs(20),
            bash.exec("patch -d /tmp -p1 < /tmp/f.diff"),
        )
        .await;
        assert!(res.is_ok(), "patch mutation hung on: {diff:?}");
    }

    // 2. 150 mutated templates
    fs.write_file(
        std::path::Path::new("/tmp/t.json"),
        r#"{"a":"{{b}}","items":["x","🎉","{{.}}","{"],"flag":true}"#.as_bytes(),
    )
    .await
    .unwrap();
    let tmpl_atoms = [
        "{{",
        "}}",
        "{",
        "}",
        "#each items",
        "/each",
        "#if flag",
        "else",
        "/if",
        ".",
        "a",
        "🎉",
        "你",
        " ",
        "\n",
    ];
    for _ in 0..150 {
        let mut tmpl = String::new();
        for _ in 0..(2 + rng.range(16)) {
            tmpl.push_str(tmpl_atoms[rng.range(tmpl_atoms.len())]);
        }
        fs.write_file(std::path::Path::new("/tmp/t.tmpl"), tmpl.as_bytes())
            .await
            .unwrap();
        let res = tokio::time::timeout(
            Duration::from_secs(20),
            bash.exec("template -f /tmp/t.tmpl /tmp/t.json"),
        )
        .await;
        assert!(res.is_ok(), "template mutation hung on: {tmpl:?}");
    }
}

#[cfg(feature = "terminal")]
#[tokio::test]
#[serial_test::parallel]
async fn blackbox_terminal_ansi_and_resize_torture() {
    use bashkit::terminal::{Terminal, TerminalSize};
    // Oversized dimensions must clamp cleanly and never OOM
    let sz = TerminalSize::new(u16::MAX, u16::MAX);
    assert!(sz.rows <= 512 && sz.cols <= 512);
    let huge = TerminalSize {
        rows: u16::MAX,
        cols: u16::MAX,
    };
    let mut term = Terminal::with_size(Bash::builder().limits(tight_limits()), huge);
    term.resize(huge);
    // Hostile ANSI escape sequences with massive numeric parameters via shell output
    term.send(
        "printf '\\033[999999;999999H\\033[999999L\\033[999999M\\033[999999@\\033[999999P\\033[2Jok\\n'\n",
    );
    let _ = tokio::time::timeout(Duration::from_secs(20), term.run_until_idle())
        .await
        .expect("terminal ANSI torture hung");
    let _ = term.screen_text();
}

#[cfg(feature = "http_client")]
#[tokio::test]
#[serial_test::parallel]
async fn blackbox_http_client_ssrf_redirect_and_header_torture() {
    use async_trait::async_trait;
    use bashkit::{
        HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest, NetworkAllowlist,
    };

    struct HostileServer;
    #[async_trait]
    impl HttpTransport for HostileServer {
        async fn execute(
            &self,
            req: HttpTransportRequest,
        ) -> std::result::Result<HttpResponse, HttpTransportError> {
            let mut headers: Vec<(String, String)> = Vec::new();
            if req.url.contains("/redir-ipv6-loopback") {
                headers.push(("location".into(), "http://[::1]/secret".into()));
                return Ok(HttpResponse {
                    status: 302,
                    headers,
                    body: Vec::new(),
                });
            }
            if req.url.contains("/redir-v4mapped") {
                headers.push((
                    "location".into(),
                    "http://[::ffff:169.254.169.254]/latest/meta-data".into(),
                ));
                return Ok(HttpResponse {
                    status: 302,
                    headers,
                    body: Vec::new(),
                });
            }
            if req.url.contains("/redir-loop") {
                headers.push(("location".into(), req.url.clone()));
                return Ok(HttpResponse {
                    status: 302,
                    headers,
                    body: Vec::new(),
                });
            }
            if req.url.contains("/redir-303") {
                headers.push(("location".into(), "https://93.184.216.34/final".into()));
                return Ok(HttpResponse {
                    status: 303,
                    headers,
                    body: Vec::new(),
                });
            }
            Ok(HttpResponse {
                status: 200,
                headers,
                body: format!("METHOD={:?} URL={}", req.method, req.url).into_bytes(),
            })
        }
    }

    // Use a public IP literal (`93.184.216.34`) so `check_private_ip` takes the
    // deterministic literal-IP path without performing host DNS lookups, and
    // widen the wall-clock timeout so instrumented CI runners (tarpaulin/ASan)
    // do not race TLS/client initialization against 500ms.
    let mut bash = Bash::builder()
        .limits(tight_limits().timeout(Duration::from_secs(10)))
        .network(NetworkAllowlist::allow_all())
        .http_transport(Arc::new(HostileServer))
        .build();

    // 1. Redirect to [::1] and [::ffff:169.254.169.254] must be blocked
    for path in ["/redir-ipv6-loopback", "/redir-v4mapped", "/redir-loop"] {
        let out = bash
            .exec(&format!("curl -L https://93.184.216.34{path}"))
            .await
            .unwrap();
        assert_ne!(
            out.exit_code, 0,
            "hostile redirect {path} should have been rejected (stdout={:?})",
            out.stdout
        );
        assert!(!out.stdout.contains("METHOD="));
    }

    // 2. Direct IPv6 literal + backslash authority confusion must be blocked
    for url in [
        "http://[::1]/",
        "http://[::ffff:127.0.0.1]/",
        "https://93.184.216.34\\@127.0.0.1/",
        "file:///etc/passwd",
    ] {
        let out = bash.exec(&format!("curl '{url}'")).await.unwrap();
        assert_ne!(out.exit_code, 0, "url {url} should have been blocked");
    }

    // 3. HTTP 303 must convert PUT -> GET
    let out = bash
        .exec("curl -L -X PUT -d 'secret' https://93.184.216.34/redir-303")
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0);
    assert!(
        out.stdout.contains("METHOD=Get"),
        "HTTP 303 failed to downgrade PUT to GET: {:?}",
        out.stdout
    );
}

#[cfg(feature = "jq")]
#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_jq_runtime() {
    let mut rng = Rng::new(0x1010_2020_3030_4040);
    let atoms = [
        ".",
        "|",
        ",",
        ";",
        "[",
        "]",
        "{",
        "}",
        "(",
        ")",
        "as $a",
        "?//",
        "$b",
        "test(\"a+\")",
        "sub(\"a\";\"b\")",
        "match(\"a\")",
        "range(5)",
        "1",
        "0",
        "-1",
        "999999999999999999999",
        "+",
        "-",
        "*",
        "/",
        "==",
        "empty",
        "debug",
        "env",
        "🎉",
        "\"a\"",
        "null",
        "true",
    ];
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .fs(Arc::new(InMemoryFs::with_limits(tight_fs_limits())))
        .build();
    for case in 0..150 {
        let mut filter = String::new();
        for _ in 0..(2 + rng.range(12)) {
            filter.push_str(atoms[rng.range(atoms.len())]);
            filter.push(' ');
        }
        let escaped = filter.replace('\'', "'\\''");
        let cmd =
            format!("printf '%s' '{{\"a\":[1,2,\"🎉\"],\"b\":{{\"c\":3}}}}' | jq '{escaped}'");
        let res = tokio::time::timeout(Duration::from_secs(20), bash.exec(&cmd)).await;
        assert!(res.is_ok(), "jq mutation fuzz case {case} hung: {filter:?}");
    }
}

#[cfg(feature = "typescript")]
#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_typescript_runtime() {
    use bashkit::TypeScriptLimits;
    let mut rng = Rng::new(0x5050_6060_7070_8080);
    let atoms = [
        "if(1)",
        "else if(0)",
        "else",
        ";",
        ",",
        "{",
        "}",
        "(",
        ")",
        "[",
        "]",
        "function* g(){",
        "yield 1;",
        "g().next()",
        "JSON.parse(",
        "\"[\",",
        "\"{\",",
        "\"a\".slice(",
        "\"🎉🚀\".substring(",
        "\"a\".padStart(",
        "Array.from(",
        "0",
        "1",
        "-1",
        "99999",
        "let x=",
        "x+",
        "x%",
        "-x",
        "?",
        ":",
        "=>",
        "try{",
        "}catch(e){}",
    ];
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .typescript_with_limits(
            TypeScriptLimits::default()
                .max_memory(8 * 1024 * 1024)
                .max_duration(Duration::from_millis(200)),
        )
        .build();
    for case in 0..150 {
        let mut code = String::new();
        for _ in 0..(2 + rng.range(14)) {
            code.push_str(atoms[rng.range(atoms.len())]);
            code.push(' ');
        }
        let escaped = code.replace('\'', "'\\''");
        let cmd = format!("ts -c '{escaped}'");
        let res = tokio::time::timeout(Duration::from_secs(20), bash.exec(&cmd)).await;
        assert!(res.is_ok(), "ts mutation fuzz case {case} hung: {code:?}");
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_sqlite_runtime() {
    let mut rng = Rng::new(0x9090_A0A0_B0B0_C0C0);
    let atoms = [
        "SELECT ",
        "FROM ",
        "WHERE ",
        "PRAGMA ",
        "pragma_table_info('t')",
        "pragma_database_list",
        "ATTACH ",
        "CREATE TABLE t(a);",
        "INSERT INTO t VALUES(1);",
        "WITH RECURSIVE c(x) AS (",
        "UNION ALL ",
        ")",
        "(",
        ";",
        "-- c\n",
        "/* c */",
        "\x0b",
        "🎉",
        "'a'",
        "\"b\"",
        "1",
        "zeroblob(10)",
        ".tables\n",
        ".schema\n",
        ".read /nope\n",
    ];
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .env("BASHKIT_ALLOW_INPROCESS_SQLITE", "1")
        .build();
    for case in 0..150 {
        let mut sql = String::new();
        for _ in 0..(2 + rng.range(10)) {
            sql.push_str(atoms[rng.range(atoms.len())]);
        }
        let escaped = sql.replace('\'', "'\\''");
        let cmd = format!("sqlite :memory: '{escaped}'");
        let res = tokio::time::timeout(Duration::from_secs(20), bash.exec(&cmd)).await;
        assert!(
            res.is_ok(),
            "sqlite mutation fuzz case {case} hung: {sql:?}"
        );
    }
}

#[cfg(feature = "python")]
#[tokio::test]
#[serial_test::parallel]
async fn structured_mutation_fuzz_python_runtime() {
    use bashkit::PythonLimits;
    let mut rng = Rng::new(0xD0D0_E0E0_F0F0_1111);
    let atoms = [
        "import re\n",
        "re.sub(",
        "re.escape(",
        "re.match(",
        "'a+'",
        "'🎉'",
        "'x'*100",
        "def f(n):",
        "return n+1\n",
        "for i in range(5):",
        "if 1:",
        "else:",
        "[",
        "]",
        "{",
        "}",
        "(",
        ")",
        ",",
        "+",
        "*",
        "**",
        "0",
        "1",
        "-1",
        "2**30",
        "\n",
        " ",
    ];
    let mut bash = Bash::builder()
        .limits(tight_limits())
        .python_with_limits(
            PythonLimits::default()
                .max_memory(8 * 1024 * 1024)
                .max_duration(Duration::from_millis(200)),
        )
        .build();
    for case in 0..150 {
        let mut code = String::new();
        for _ in 0..(2 + rng.range(12)) {
            code.push_str(atoms[rng.range(atoms.len())]);
        }
        let escaped = code.replace('\'', "'\\''");
        let cmd = format!("python3 -c '{escaped}'");
        let res = tokio::time::timeout(Duration::from_secs(20), bash.exec(&cmd)).await;
        assert!(
            res.is_ok(),
            "python mutation fuzz case {case} hung: {code:?}"
        );
    }
}
