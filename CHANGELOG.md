# Changelog

## [Unreleased]

### Breaking Changes

- **`aws-lc-rs` is the default crypto backend for HTTPS**, in the CLI and the Python and Node packages too. `curl`, `wget` and other requests now offer post-quantum key exchange (X25519MLKEM768) first, so traffic recorded today stays closed if elliptic curves are broken later. The server has to support it too. Building `bashkit` with `http_client` now compiles `aws-lc-sys`, which takes longer than `ring` and on some targets needs CMake. When both backend features are on, `aws-lc-rs` is used; before, it was `ring`. To keep `ring`, turn the default features off: `bashkit = { default-features = false, features = ["http_client", "ring"] }` ([#3344](https://github.com/everruns/bashkit/pull/3344)).
- **The `markkit` command is now `mk`**, as in the standalone tool. Before: `markkit extract a.pdf --file`. After: `mk extract a.pdf --file`. Packages, features and functions are still called markkit. To keep the old name as well, register the command under both. With markkit 0.5, `--remove-pdf-headers` is `--remove-headers`, and speaker notes of presentations need `--slide-notes` ([#PRNUM](https://github.com/everruns/bashkit/pull/PRNUM)).
- **`bashkit_markkit::Markkit` and `bashkit_fetchkit::Fetchkit` are a `Command`**, no longer a `Builtin`. Before: `.builtin("markkit", Box::new(Markkit))`. After: `.command("mk", Markkit)` ([#3342](https://github.com/everruns/bashkit/pull/3342)).

- **`ScriptedTool` only in its own module**: the old names in the package roots are gone. Python: `from bashkit.scripted import ScriptedTool`. Node: `import { ScriptedTool } from "@everruns/bashkit/scripted"`, also for the types `ScriptedToolOptions` and `ToolCallback`. They have been deprecated since 0.19.0 ([#3361](https://github.com/everruns/bashkit/pull/3361)).
- **`bashkit-scripted-tool` without `ToolCallback` and `AsyncToolCallback`**: use `SyncToolExec` and `AsyncToolExec`, the same types ([#3361](https://github.com/everruns/bashkit/pull/3361)).
- **Cargo features `experimental_execution_plan` and `experimental_jq` are gone.** They were off by default, and no published package was built with them. Scripts and `jq` run as they do without them. Remove the feature from your `Cargo.toml` ([#3373](https://github.com/everruns/bashkit/pull/3373)).

- **On WASI and wasm, an `HttpTransport` has to resolve host names** with the new `HttpTransport::resolve`, so that bashkit can refuse private addresses. Without it, requests to host names are denied unless the allowlist has `block_private_ips(false)`. Native builds go on using the system's DNS ([#3379](https://github.com/everruns/bashkit/pull/3379)).
- **An invalid `username` is an error.** It must be one path segment: not empty, `.` or `..`, and without `/`, `\` and NUL. Python, Node, the browser package and the C API report it when the shell is made; a shell built in Rust refuses every script. `bashkit::validate_username` checks a name ([#3379](https://github.com/everruns/bashkit/pull/3379)).

### Added

- **`bashkit_wasi.wasm` on each release**, with a SHA-256 file: Bashkit for WASI runtimes such as wasmtime, from any language. It is the module that the Java binding runs, with its own [interface](crates/bashkit-wasi/README.md), version 1, and an example host in Python. Experimental ([#3383](https://github.com/everruns/bashkit/pull/3383)).
- **`mk` (markkit), `fetchkit` and `llm` in Python and Node.** Each is a package with a binary of its own, so `pip install "bashkit[markkit,llm]"` or `npm install @everruns/bashkit-markkit` downloads only the ones you pick. A shell has a command only if you pass it: `Bash(commands=[markkit()])`, `new Bash({ commands: [markkit()] })`. See [Optional commands](docs/optional-commands.md) ([#3342](https://github.com/everruns/bashkit/pull/3342)).
- **`ctx.http` for command callbacks in Python and Node.** It is the HTTP client of the shell, so requests keep to the `network` allowlist, credentials and limits. `ctx.fetch` in Node stays the global `fetch` ([#3342](https://github.com/everruns/bashkit/pull/3342)).
- **`mk` (markkit) and `fetchkit` in the CLI**, as opt-in features: `cargo install bashkit-cli --features markkit,fetchkit` ([#3353](https://github.com/everruns/bashkit/pull/3353)).
- **Commands from another native library** (`bashkit::interop::command`, feature `interop`): `export_command` and `import_command` pass a Rust `Command` between two binaries with their own copies of bashkit ([#3342](https://github.com/everruns/bashkit/pull/3342)).

### Changed

- **markkit 0.5.0**, with all its formats: email, legacy Word and PowerPoint, RTF, OpenDocument presentations and DocLang are new. It opens encrypted PDFs (`--pdf-password`), selects pages (`--pages`), splits text into chunks (`--chunks`) and turns equations into TeX ([#PRNUM](https://github.com/everruns/bashkit/pull/PRNUM)).
- **The [playground](https://bashkit.sh/playground/) runs bashkit 0.26.0** in a full terminal, with `vi` and `less`; it was still on 0.17.1. It has small tasks to solve, `mk` (markkit), `fetchkit`, and `llm` and `agent` commands that use your own OpenRouter key ([#3376](https://github.com/everruns/bashkit/pull/3376)).
- **`RealFs::new` is no longer deprecated.** It blocks, for callers that cannot await. In async code use `RealFs::open` ([#3361](https://github.com/everruns/bashkit/pull/3361)).
- **The agent skill on bashkit.sh** is packed from the repository at every site build. The published one was from July ([#3361](https://github.com/everruns/bashkit/pull/3361)).

### Fixed

- **Java: custom `HttpTransport`s get the private-IP check too.** A host name with a private address reached them before. Names are looked up with `HttpTransport.resolve`, which a transport can override ([#3379](https://github.com/everruns/bashkit/pull/3379)).
- **Node: `fromSnapshot` restores shells with `customBuiltins` or `commands`.** It failed with "missing builtins", and `Bash.fromSnapshot` ignored `commands` ([#3342](https://github.com/everruns/bashkit/pull/3342)).
- **Node: `BashTool.help()` lists the commands added with `commands` and `addCommand`.** ([#3342](https://github.com/everruns/bashkit/pull/3342))
- **Node: a request in a callback that is still open at the shell's timeout** ends the script with 124, as other timeouts do, and no longer with 1 at times ([#3342](https://github.com/everruns/bashkit/pull/3342)).
- **`printf '\x00'` prints the NUL byte.** ([#3342](https://github.com/everruns/bashkit/pull/3342))
- **`sys.stdout` / `sys.stderr` are writable in `python3`.** The embedded Monty interpreter now supports `sys.stdout.write()` and `sys.stderr.write()` (returning the character count, no added newline), along with `flush()`, `writable()`, `readable()`, `seekable()`, `isatty()` and `fileno()`. Previously any method on the standard streams raised `AttributeError: '_io.TextIOWrapper' object has no attribute 'write'`, so scripts that wrote through `sys.stdout` instead of `print()` failed.
- **`python3` output to stderr now reaches bash stderr.** `print(..., file=sys.stderr)` and `sys.stderr.write(...)` previously folded into the command's stdout. They are now collected per stream, so redirections such as `python3 … 2>/dev/null` behave as expected. Output the script wrote to stderr before an error precedes the traceback.

## [0.26.0] - 2026-12-30

### Highlights

- **MCP events as commands.** An `mcpfs` mount now shows the event types of an MCP server. `./subscribe` prints one JSON object per line while events happen, so `jq`, `grep`, `head`, `while read` and `timeout` work on it ([#3260](https://github.com/everruns/bashkit/pull/3260)).
- **Live pipelines.** `sed`, `awk`, `jq`, `cut`, `tee` and most other filters handle input as it arrives instead of waiting for all of it. A command in a terminal session shows its output while it runs ([#3260](https://github.com/everruns/bashkit/pull/3260), [#3269](https://github.com/everruns/bashkit/pull/3269)).
- **Stronger isolation and script analysis.** `Bash::analyze()` now sees commands that expansions, aliases, awk programs and command runners hid from it. Data in arguments no longer runs as a command, and nested scripts, expressions and jq programs can no longer overflow the stack and end the host process ([#3198](https://github.com/everruns/bashkit/pull/3198), [#3225](https://github.com/everruns/bashkit/pull/3225), [#3261](https://github.com/everruns/bashkit/pull/3261), [#3273](https://github.com/everruns/bashkit/pull/3273), [#3285](https://github.com/everruns/bashkit/pull/3285)).
- **Smaller packages.** `@everruns/bashkit` downloads the binary for one platform, about 20 MB instead of 99 MB on Linux x64. The browser package is also smaller ([#3286](https://github.com/everruns/bashkit/pull/3286), [#3274](https://github.com/everruns/bashkit/pull/3274), [#3277](https://github.com/everruns/bashkit/pull/3277)).
- **Large files in parts.** `cat`, `head`, `grep`, `wc`, checksums, `< file` and others read files on host mounts 64 KiB at a time, so memory use no longer depends on the file size. Custom filesystems can support this with `FileSystem::open_reader` ([#3313](https://github.com/everruns/bashkit/pull/3313)).

### Breaking Changes

- **`ShellState::functions` is now `HashMap<String, String>`**, from function name to source text. It held `FunctionDef` before. Snapshots saved since 0.1.20 still load; older ones that hold functions are refused ([#3282](https://github.com/everruns/bashkit/pull/3282), [#3219](https://github.com/everruns/bashkit/pull/3219)).
- **`GitClient::commit` takes one more argument**, the time of the commit (`chrono::DateTime<Utc>`) ([#3273](https://github.com/everruns/bashkit/pull/3273)).
- **`analyze()` reports more scripts as opaque**, for example a call that may miss the function it names, `${!ref@op}`, an unquoted `awk -v n=$n`, and globs among the arguments of a command runner. Quote values, and define functions at the top level before their first call. A redirect to a glob has no `path`; treat a missing path as unknown ([#3198](https://github.com/everruns/bashkit/pull/3198), [#3225](https://github.com/everruns/bashkit/pull/3225), [#3285](https://github.com/everruns/bashkit/pull/3285), [#3288](https://github.com/everruns/bashkit/pull/3288), [#3291](https://github.com/everruns/bashkit/pull/3291)).
- **A command inside a quoted key or list argument is refused.** Before: `unset 'm[$(cmd)]'`. After: `k=$(cmd); unset 'm[$k]'` ([#3198](https://github.com/everruns/bashkit/pull/3198)).
- **Limits and unreadable files are errors.** Array literals, word splitting, brace expansion, globbing, `sed` loops, regex backtracking, `xargs -a`, `bc FILE` and others no longer return a partial result with status 0. `expr`, `test` and `find` expressions nest at most 200 levels, and `command`, `builtin` and `exec` at most 16 ([#3206](https://github.com/everruns/bashkit/pull/3206), [#3244](https://github.com/everruns/bashkit/pull/3244), [#3273](https://github.com/everruns/bashkit/pull/3273), [#3279](https://github.com/everruns/bashkit/pull/3279)).
- **Input, output and shell state go where bash sends them.** Background jobs read the input of the loop around them, a script on stdin shares it with its commands, `exec > file` applies inside functions and subshells, and `&` in `${v//a/&}` stands for the match (`shopt -u patsub_replacement` restores the old reading) ([#3252](https://github.com/everruns/bashkit/pull/3252), [#3254](https://github.com/everruns/bashkit/pull/3254), [#3265](https://github.com/everruns/bashkit/pull/3265)).
- **File size limits on host mounts changed.** `max_file_size` now also applies to reads that need the whole file, so a value below 10 MB refuses files that were readable before. Commands that read in parts are bounded by `max_aggregate_input_bytes` instead, so `max_file_size` no longer keeps scripts from reading a large mounted file ([#3311](https://github.com/everruns/bashkit/pull/3311), [#3313](https://github.com/everruns/bashkit/pull/3313)).
- **HTTP clients held by custom Rust builtins expire with the execution**, as filesystem handles already did. Builtins registered as trusted keep session access ([#3241](https://github.com/everruns/bashkit/pull/3241)).
- **HTTPS works on Linux without system certificates.** Bashkit falls back to the Mozilla roots it was built with. A host that emptied its default certificate store to block HTTPS loses that block; the network allowlist still applies, and `SSL_CERT_FILE` and `SSL_CERT_DIR` are never replaced ([#3204](https://github.com/everruns/bashkit/pull/3204)).
- **Clocks and time zones come from the sandbox.** File times, `git commit` and `sqlite3` follow `fixed_epoch` and `epoch_offset`, and `ls -l`, `touch -t`, `uptime`, jq and CPython `python3` follow the script's `TZ` ([#3263](https://github.com/everruns/bashkit/pull/3263), [#3273](https://github.com/everruns/bashkit/pull/3273), [#3311](https://github.com/everruns/bashkit/pull/3311)).
- **The npm package needs its optional dependencies.** With `npm install --omit=optional`, or `node_modules` copied from another platform, the native binary is missing and the error names the package to install ([#3286](https://github.com/everruns/bashkit/pull/3286)).

### Contributors

Thank you to **[@tuschla](https://github.com/tuschla)** for 22 pull requests in this release: hardening of `analyze()`, arguments, `PS4`, arithmetic, jq and the parser, associative array keys, `ls` sorting, calendar arithmetic in `date -d`, and smaller time zone data.

### What's Changed

* feat(fs): read large files in parts ([#3313](https://github.com/everruns/bashkit/pull/3313)) by @chaliy
* ci: run the nightly AddressSanitizer job in parallel parts ([#3312](https://github.com/everruns/bashkit/pull/3312)) by @chaliy
* fix: early-stopping readers, async pipelines, mount read limits and TZ in python3 ([#3311](https://github.com/everruns/bashkit/pull/3311)) by @chaliy
* fix(glob): treat `[` as a file pattern only with its `]` ([#3309](https://github.com/everruns/bashkit/pull/3309)) by @chaliy
* fix(parser): know quotes and braces when looking for the end of a substitution ([#3307](https://github.com/everruns/bashkit/pull/3307)) by @chaliy
* fix(parser): find the end of a here-document's line with tokens ([#3303](https://github.com/everruns/bashkit/pull/3303)) by @tuschla
* fix(parser): end a command after the body of its here-document ([#3299](https://github.com/everruns/bashkit/pull/3299)) by @tuschla
* fix(interpreter): restore the script on stdin after `timeout` stops a child shell ([#3297](https://github.com/everruns/bashkit/pull/3297)) by @tuschla
* perf(builtins): search a long line only once ([#3298](https://github.com/everruns/bashkit/pull/3298)) by @tuschla
* fix(parser): read quotes and expansions in extglob groups as in other words ([#3301](https://github.com/everruns/bashkit/pull/3301)) by @chaliy
* fix(analysis): report an unfinished option instead of panicking ([#3300](https://github.com/everruns/bashkit/pull/3300)) by @chaliy
* test(analysis): draw whole programs, nightly with a new seed ([#3296](https://github.com/everruns/bashkit/pull/3296)) by @chaliy
* fix(security): see what a declaration still splits ([#3289](https://github.com/everruns/bashkit/pull/3289)) by @tuschla
* fix(analysis): follow what runners do to the words of a command ([#3292](https://github.com/everruns/bashkit/pull/3292)) by @tuschla
* fix(analysis): see calls that miss the function they name ([#3291](https://github.com/everruns/bashkit/pull/3291)) by @tuschla
* ci: run the slow jobs in parallel parts and fit the build caches in 10 GB ([#3293](https://github.com/everruns/bashkit/pull/3293)) by @chaliy
* fix(interpreter): follow bash for `${v@op}` on every kind of parameter ([#3288](https://github.com/everruns/bashkit/pull/3288)) by @chaliy
* docs(examples): link the narrated Linear agent video ([#3295](https://github.com/everruns/bashkit/pull/3295)) by @chaliy
* feat(examples): add an agent for Linear ([#3290](https://github.com/everruns/bashkit/pull/3290)) by @chaliy
* chore(deps): bump libc from 0.2.191 to 0.2.192 in the rust-dependencies group (with fixes) ([#3287](https://github.com/everruns/bashkit/pull/3287)) by @everruns-housekeeping[bot]
* feat(mcpfs): mount MCP events with a subscribe command ([#3260](https://github.com/everruns/bashkit/pull/3260)) by @chaliy
* feat(js): publish one npm package per platform ([#3286](https://github.com/everruns/bashkit/pull/3286)) by @chaliy
* fix(analysis): read awk programs with the parser of awk ([#3285](https://github.com/everruns/bashkit/pull/3285)) by @tuschla
* fix(security): assign nothing from the target of `${!t}` ([#3281](https://github.com/everruns/bashkit/pull/3281)) by @tuschla
* fix(security): count what the nesting limit of jq missed ([#3280](https://github.com/everruns/bashkit/pull/3280)) by @tuschla
* fix(security): do not overflow the stack on `command command …` and long `[[ ]]` ([#3279](https://github.com/everruns/bashkit/pull/3279)) by @tuschla
* refactor(examples): move the chat agent to the top-level examples ([#3278](https://github.com/everruns/bashkit/pull/3278)) by @chaliy
* fix(parser): keep quoted text literal next to a glob in every kind of word ([#3284](https://github.com/everruns/bashkit/pull/3284)) by @chaliy
* perf(snapshot): store shell functions as source text only ([#3282](https://github.com/everruns/bashkit/pull/3282)) by @chaliy
* fix(analysis): see aliases that the script turns on ([#3276](https://github.com/everruns/bashkit/pull/3276)) by @tuschla
* fix(parser): drop the backslash before a quoted comma in `v=…` ([#3275](https://github.com/everruns/bashkit/pull/3275)) by @tuschla
* perf(jq): keep the time zone database out of the browser package ([#3277](https://github.com/everruns/bashkit/pull/3277)) by @chaliy
* chore(ci): bump softprops/action-gh-release from 3.1.0 to 3.1.1 in the github-actions group across 1 directory ([#3272](https://github.com/everruns/bashkit/pull/3272)) by @app/dependabot
* feat(examples): add a chat agent in one bash loop with llm and mcpfs ([#3271](https://github.com/everruns/bashkit/pull/3271)) by @chaliy
* perf(size): shrink the browser package and native binaries without behaviour changes ([#3274](https://github.com/everruns/bashkit/pull/3274)) by @chaliy
* fix(security): guard whole classes of host leaks, hidden commands and aborts ([#3273](https://github.com/everruns/bashkit/pull/3273)) by @chaliy
* fix: live terminal output, expansion errors in every place, and ERR handlers ([#3269](https://github.com/everruns/bashkit/pull/3269)) by @chaliy
* feat(llm): add an opt-in llm command on Everruns drivers ([#3267](https://github.com/everruns/bashkit/pull/3267)) by @chaliy
* fix(security): give jq the time zone and the clock of the sandbox ([#3263](https://github.com/everruns/bashkit/pull/3263)) by @tuschla
* fix(security): analyze reads operands as they expand ([#3264](https://github.com/everruns/bashkit/pull/3264)) by @tuschla
* fix(analysis): see `PS4` set by `env` and by `dotenv` ([#3262](https://github.com/everruns/bashkit/pull/3262)) by @tuschla
* fix(security): one arithmetic budget for references inside references ([#3261](https://github.com/everruns/bashkit/pull/3261)) by @tuschla
* fix(interpreter): close the open gaps in quoting, child shells, descriptors and filters ([#3265](https://github.com/everruns/bashkit/pull/3265)) by @chaliy
* fix(interpreter): wait only for input a command reads, and report silent limits ([#3258](https://github.com/everruns/bashkit/pull/3258)) by @chaliy
* chore(deps): update markkit to 0.3.5 ([#3256](https://github.com/everruns/bashkit/pull/3256)) by @chaliy
* fix(interpreter): let collected pipelines use the whole live-byte limit ([#3255](https://github.com/everruns/bashkit/pull/3255)) by @chaliy
* fix(interpreter): send output to the descriptor of the command that writes it ([#3254](https://github.com/everruns/bashkit/pull/3254)) by @chaliy
* fix(interpreter): share shell state with jobs, stages and child shells ([#3252](https://github.com/everruns/bashkit/pull/3252)) by @chaliy
* chore(maintenance): deep maintenance pass ([#3248](https://github.com/everruns/bashkit/pull/3248)) by @chaliy
* fix(interpreter): expand nested text with the word expander ([#3247](https://github.com/everruns/bashkit/pull/3247)) by @chaliy
* chore(deps): bump the example-cargo group across 1 directory with 3 updates ([#3233](https://github.com/everruns/bashkit/pull/3233)) by @app/dependabot
* chore(deps): bump tokio from 1.54.2 to 1.55.0 in /experiments/mixed-execution-plan in the compiler-benchmark-dependencies group ([#3232](https://github.com/everruns/bashkit/pull/3232)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 7 updates ([#3239](https://github.com/everruns/bashkit/pull/3239)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 2 updates ([#3238](https://github.com/everruns/bashkit/pull/3238)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 5 updates ([#3236](https://github.com/everruns/bashkit/pull/3236)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 3 updates ([#3235](https://github.com/everruns/bashkit/pull/3235)) by @app/dependabot
* fix(builtins): fail loudly at limits and missing files, keep every character ([#3244](https://github.com/everruns/bashkit/pull/3244)) by @chaliy
* fix(security): serialize overlay quota checks and scope builtin HTTP access ([#3241](https://github.com/everruns/bashkit/pull/3241)) by @chaliy
* perf(date): read named time zones from jiff-tzdb instead of chrono-tz ([#3224](https://github.com/everruns/bashkit/pull/3224)) by @tuschla
* chore(wasm): raise the default size cap ([#3226](https://github.com/everruns/bashkit/pull/3226)) by @chaliy
* fix(date): count calendar months and years in -d ([#3223](https://github.com/everruns/bashkit/pull/3223)) by @tuschla
* feat(ls): sort by size and extension, and in reverse ([#3222](https://github.com/everruns/bashkit/pull/3222)) by @tuschla
* fix(analysis): see through brace and glob expansion, compgen -W and fc -s ([#3225](https://github.com/everruns/bashkit/pull/3225)) by @chaliy
* fix(security): run no command from expanded arguments, see indirect writes to PS4 ([#3198](https://github.com/everruns/bashkit/pull/3198)) by @tuschla
* fix(interpreter): expand associative array keys on read ([#3189](https://github.com/everruns/bashkit/pull/3189)) by @tuschla
* ci: search nightly for differences from bash, and fix what it found in process substitution ([#3218](https://github.com/everruns/bashkit/pull/3218)) by @chaliy
* fix: preserve shell input, validate snapshot restores and align builtins with Bash ([#3219](https://github.com/everruns/bashkit/pull/3219)) by @chaliy
* fix(interpreter): share stdin and ids across forked shells, make limits loud, arrays linear ([#3206](https://github.com/everruns/bashkit/pull/3206)) by @chaliy
* chore(wasm): raise the execution-plan size cap ([#3205](https://github.com/everruns/bashkit/pull/3205)) by @chaliy
* fix(network): fall back to bundled CA roots when the system has none ([#3204](https://github.com/everruns/bashkit/pull/3204)) by @chaliy
* ci(js): mount CA certificates in the npm release test container ([#3197](https://github.com/everruns/bashkit/pull/3197)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.25.0...v0.26.0

## [0.25.0] - 2026-12-23

### Highlights

- **RISC-V support.** `pip install bashkit` now installs a prebuilt native wheel on Linux riscv64 (glibc), built on [RISE](https://riseproject.dev/) RISC-V runners ([#3156](https://github.com/everruns/bashkit/pull/3156), by @luhenry).
- **Runs without a tokio runtime.** bashkit now runs on WASI and natively under any async executor. `BashBuilder::timer` plugs in the executor's own timer ([#3107](https://github.com/everruns/bashkit/pull/3107), [#3140](https://github.com/everruns/bashkit/pull/3140)).
- **Script analysis from inside the shell.** Builtins can call `BuiltinContext::analyze` to see which commands a script would dispatch in the live shell, including its current functions and aliases. The answer matches the host's own `Bash::analyze` ([#3153](https://github.com/everruns/bashkit/pull/3153)).
- **Compatibility checked live against bash.** New compatibility matrices compare bashkit with bash 5.2 and GNU coreutils in CI, over about 2,000 generated cases covering traps, operands, devices, output contexts and `set -u` ([#3160](https://github.com/everruns/bashkit/pull/3160), [#3176](https://github.com/everruns/bashkit/pull/3176)).
- **Much faster `while read`.** Reading is now linear in the input size: a loop over 40,000 lines went from about 4 s to 0.44 s, close to bash ([#3146](https://github.com/everruns/bashkit/pull/3146)).
- **Blood package (experimental).** Programs written in [Blood](https://github.com/anomalyco/blood) can embed bashkit through its C API ([#3195](https://github.com/everruns/bashkit/pull/3195)).

### Breaking Changes

- **`McpLimits` and `ExecutionLimits` have new public fields** (`tool_timeout`, `resource_timeout`; `max_seq_lines`, `max_seq_output_bytes`, `max_awk_output_bytes`). Rust code that builds them with a struct literal must set the fields or use `..Default::default()` ([#3193](https://github.com/everruns/bashkit/pull/3193), [#3194](https://github.com/everruns/bashkit/pull/3194)).
- **`SshConfig::timeout` covers connecting and authentication only.** To end a command that stays quiet, set the new `SshConfig::idle_timeout`. A command that ends without an exit status now exits 255 ([#3193](https://github.com/everruns/bashkit/pull/3193)).
- **Bundled builtins' I/O errors are failed commands.** They return status 1 instead of aborting `exec()`; limits and cancellation still abort. Commands also process the operands after a bad one, and `xargs` returns 123 or 124 when a command fails ([#3160](https://github.com/everruns/bashkit/pull/3160)).
- **Filters consume the stdin they inherit.** After `cat`, `wc`, `sort`, `grep` or similar reads a shared input, a later `read` finds it empty, as in bash ([#3146](https://github.com/everruns/bashkit/pull/3146)).
- **`set -u` stops on unset array elements and keys**, as in bash ([#3176](https://github.com/everruns/bashkit/pull/3176)).

### Contributors

Thank you to **[@avkonst](https://github.com/avkonst)** for running bashkit on WASI without tokio ([#3107](https://github.com/everruns/bashkit/pull/3107)), **[@andreaTP](https://github.com/andreaTP)** for hardening the Java binding ([#3121](https://github.com/everruns/bashkit/pull/3121)), and **[@luhenry](https://github.com/luhenry)** for the riscv64 wheel ([#3156](https://github.com/everruns/bashkit/pull/3156)).

### What's Changed

* feat(blood): add a Blood package over the C API ([#3195](https://github.com/everruns/bashkit/pull/3195)) by @chaliy
* fix(builtins): exact bc decimals, byte-safe line tools, host-set limits ([#3194](https://github.com/everruns/bashkit/pull/3194)) by @chaliy
* fix: remove hidden time limits that cut work before the exec deadline ([#3193](https://github.com/everruns/bashkit/pull/3193)) by @chaliy
* chore(deps): bump russh to 0.66.2 with the ssh family vet entries ([#3187](https://github.com/everruns/bashkit/pull/3187)) by @everruns-housekeeping[bot]
* chore(deps): bump tracing to 0.1.45 in the rust-dependencies group (with fixes) ([#3175](https://github.com/everruns/bashkit/pull/3175)) by @everruns-housekeeping[bot]
* ci(python): build riscv64 manylinux wheels on native ubuntu-24.04-riscv ([#3156](https://github.com/everruns/bashkit/pull/3156)) by @luhenry
* chore(deps): bump the site-npm group across 1 directory with 3 updates ([#3182](https://github.com/everruns/bashkit/pull/3182)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 7 updates ([#3181](https://github.com/everruns/bashkit/pull/3181)) by @app/dependabot
* chore(deps): bump the js-npm group across 1 directory with 5 updates ([#3180](https://github.com/everruns/bashkit/pull/3180)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group across 1 directory with 4 updates ([#3171](https://github.com/everruns/bashkit/pull/3171)) by @app/dependabot
* chore(deps): bump tracing from 0.1.44 to 0.1.45 in /crates/bashkit/fuzz in the fuzz-dependencies group across 1 directory ([#3167](https://github.com/everruns/bashkit/pull/3167)) by @app/dependabot
* fix(python): run every callback in its own copy of the captured Context ([#3185](https://github.com/everruns/bashkit/pull/3185)) by @chaliy
* ci: keep Coverage and Coreutils Drift green on main ([#3184](https://github.com/everruns/bashkit/pull/3184)) by @chaliy
* test: give slow tests and spec cases room under nightly ASan ([#3183](https://github.com/everruns/bashkit/pull/3183)) by @chaliy
* test(realfs): restore swap-race fixture before post-race checks ([#3178](https://github.com/everruns/bashkit/pull/3178)) by @chaliy
* fix: compatibility matrices, and the bug classes behind #3162-#3168 ([#3176](https://github.com/everruns/bashkit/pull/3176)) by @chaliy
* chore(deps): bump wit-bindgen from 0.64.0 to 0.64.1 in /examples/hyperlight in the example-cargo group across 1 directory ([#3166](https://github.com/everruns/bashkit/pull/3166)) by @app/dependabot
* chore(deps): bump tokio from 1.54.1 to 1.54.2 in /experiments/mixed-execution-plan in the compiler-benchmark-dependencies group ([#3165](https://github.com/everruns/bashkit/pull/3165)) by @app/dependabot
* fix: run subshell EXIT traps, keep going past bad operands, never cut endless devices short ([#3160](https://github.com/everruns/bashkit/pull/3160)) by @chaliy
* chore(ci): ignore branches in the fuzz Dependabot entry ([#3161](https://github.com/everruns/bashkit/pull/3161)) by @everruns-housekeeping[bot]
* chore(deps): bump the java group in crates/bashkit-java, holding junit on the 5.x line ([#3154](https://github.com/everruns/bashkit/pull/3154)) by @everruns-housekeeping[bot]
* feat(builtins): let a builtin analyze scripts against its live shell ([#3153](https://github.com/everruns/bashkit/pull/3153)) by @chaliy
* chore(deps): bump the fuzz-dependencies group with 5 updates, holding branches (with fixes) ([#3151](https://github.com/everruns/bashkit/pull/3151)) by @everruns-housekeeping[bot]
* chore(deps): bump the rust-dependencies group across 1 directory with 10 updates (with fixes) ([#3149](https://github.com/everruns/bashkit/pull/3149)) by @everruns-housekeeping[bot]
* fix(deps): bump pageant to 0.2.5 with its vet delta ([#3147](https://github.com/everruns/bashkit/pull/3147)) by @everruns-housekeeping[bot]
* chore(deps): bump the site-npm group across 1 directory with 4 updates ([#3138](https://github.com/everruns/bashkit/pull/3138)) by @app/dependabot
* chore(deps): bump taiki-e/install-action from 2.90.16 to 2.90.19 ([#3137](https://github.com/everruns/bashkit/pull/3137)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 6 updates ([#3135](https://github.com/everruns/bashkit/pull/3135)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group across 1 directory with 4 updates ([#3134](https://github.com/everruns/bashkit/pull/3134)) by @app/dependabot
* chore(deps): bump the js-npm group across 1 directory with 5 updates ([#3133](https://github.com/everruns/bashkit/pull/3133)) by @app/dependabot
* chore(deps): bump the example-cargo group across 4 directories with 3 updates ([#3113](https://github.com/everruns/bashkit/pull/3113)) by @app/dependabot
* fix(interpreter): give the shell's stdin one owner and stop cutting collected output ([#3146](https://github.com/everruns/bashkit/pull/3146)) by @chaliy
* fix(java): survive guest traps and callback failures ([#3121](https://github.com/everruns/bashkit/pull/3121)) by @andreaTP
* fix(time): fall back without a tokio runtime natively; let cancel stop blocking sleeps ([#3140](https://github.com/everruns/bashkit/pull/3140)) by @chaliy
* fix(wasm): run on WASI without a tokio runtime ([#3107](https://github.com/everruns/bashkit/pull/3107)) by @avkonst
* chore(knowledge): mark fixed Unicode threats and refresh public threat model ([#3139](https://github.com/everruns/bashkit/pull/3139)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.90.13 to 2.90.16 in the github-actions group ([#3119](https://github.com/everruns/bashkit/pull/3119)) by @app/dependabot

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.24.0...v0.25.0

## [0.24.0] - 2026-12-11

### Highlights

- **Security: `analyze()` no longer misses re-entered commands.** `Bash.analyze()` now lists every command a script can dispatch, or marks the script opaque. Before, `builtin eval`, `command eval`, `trap` actions, aliases, `${x@P}` and other wrapper or stored-code forms ran commands while analysis reported a transparent script, so hosts gating `execute()` on `analyze()` could approve them ([#3126](https://github.com/everruns/bashkit/pull/3126), advisory [GHSA-698f-f27r-vg26](https://github.com/everruns/bashkit/security/advisories/GHSA-698f-f27r-vg26)). Reported by Zachariah Mithani (AploSec).
- **New Java binding (experimental).** `crates/bashkit-java` compiles bashkit to `wasm32-wasip1` and translates it to JVM bytecode with [Endive](https://endive.run/), so it runs in pure Java 11+ with no JNI, native libraries or host processes. The Java API follows the Rust one: limits and execution profiles, command selection, network grants and credentials, hooks and snapshots, over an in-memory filesystem that enforces Bashkit's filesystem limits ([#3122](https://github.com/everruns/bashkit/pull/3122)). Built from source for now, not yet published to a Maven repository ([#3053](https://github.com/everruns/bashkit/pull/3053), by @andreaTP).
- **MCP servers as files.** The new off-by-default `mcpfs` feature mounts MCP servers as a read-only tree compatible with [openai/mcpfs](https://github.com/openai/mcpfs), so mcpfs scripts run unchanged. Requests go through the instance HTTP client, allowlist and credential injection, with `before_mcp_call` / `after_mcp_call` hooks, CLI flags and Python/Node options ([#3106](https://github.com/everruns/bashkit/pull/3106)).
- **Opt-in Python VFS imports.** `PythonLimits::vfs_imports` (Python `python_imports=`, Node `pythonImports`) lets embedded `python3` import local `.py` modules from the virtual filesystem with CPython search order and per-run caps. Off by default ([#3120](https://github.com/everruns/bashkit/pull/3120)).
- **Metered runtimes with any allocator.** `MeteredAllocator` now wraps any global allocator (`MeteredAllocator::<mimalloc::MiMalloc>::new(...)`), so embedders on mimalloc or jemalloc keep it and still get Monty `python3` and ZapCode `ts` with per-run memory limits. Existing `bashkit::MeteredAllocator` statics compile unchanged; `vm_meter::charge_current` / `refund_current` are public for embedders that already wrap their allocator ([#3125](https://github.com/everruns/bashkit/pull/3125)).
- **Lazy filesystems.** Rust `LazyFs` and Node `FileSystem.lazy({ readDir, readFile })` mount large or remote read-only trees and load listings and file bytes on demand ([#3099](https://github.com/everruns/bashkit/pull/3099)).
- **Failures stay visible.** `tee`, `rm -f`, `http` and project overlays now report failed operations instead of looking successful; `python -u` is accepted ([#3104](https://github.com/everruns/bashkit/pull/3104), [#3058](https://github.com/everruns/bashkit/pull/3058)). Dependency advisories patched: p521, serde_json, yanked serde ([#3110](https://github.com/everruns/bashkit/pull/3110), [#3092](https://github.com/everruns/bashkit/pull/3092), [#3127](https://github.com/everruns/bashkit/pull/3127)).

### Breaking Changes

- **`PythonLimits` has new public fields** (`vfs_imports` and the import caps). Rust code that builds `PythonLimits` with a struct literal must set them or use `..PythonLimits::default()` ([#3120](https://github.com/everruns/bashkit/pull/3120)).
- **`analyze()` reports more scripts as opaque.** Scripts that use wrappers (`builtin`, `command`, `env`, `xargs`, `find -exec`, ...), stored code (`trap`, aliases, prompt variables) or reparsed text now list the wrapped command or set `isOpaque` / `is_opaque()`. Hosts that auto-approve transparent scripts will see more of them routed to review ([#3126](https://github.com/everruns/bashkit/pull/3126)).
- **Failed operations exit nonzero.** `rm -f` on a read-only path, `tee` to a denied destination, and `http` without a configured client now return status 1 with a diagnostic ([#3104](https://github.com/everruns/bashkit/pull/3104)).

### Contributors

Thank you to **Zachariah Mithani ([AploSec](https://aplosec.com))** for responsibly reporting the `analyze()` re-entry bypass fixed in [#3126](https://github.com/everruns/bashkit/pull/3126). Thank you also to **[@andreaTP](https://github.com/andreaTP)** for the Java binding, its filesystem limits and advisory fixes ([#3053](https://github.com/everruns/bashkit/pull/3053), [#3122](https://github.com/everruns/bashkit/pull/3122), [#3110](https://github.com/everruns/bashkit/pull/3110), [#3052](https://github.com/everruns/bashkit/pull/3052)), and to **[@peteole](https://github.com/peteole)** (Ole Petersen), whose lazy filesystem implementation landed in [#3099](https://github.com/everruns/bashkit/pull/3099).

### What's Changed

* feat(vm_meter): let MeteredAllocator wrap any allocator ([#3125](https://github.com/everruns/bashkit/pull/3125)) by @chaliy
* feat(java): enforce filesystem limits on the guest's root ([#3122](https://github.com/everruns/bashkit/pull/3122)) by @andreaTP
* docs(java): say credentials scope by URL alone ([#3129](https://github.com/everruns/bashkit/pull/3129)) by @andreaTP
* fix(analysis): report every dispatched command or mark the script opaque ([#3126](https://github.com/everruns/bashkit/pull/3126)) by @chaliy
* fix(deps): move off yanked serde 1.0.229 ([#3127](https://github.com/everruns/bashkit/pull/3127)) by @chaliy
* fix(audit): suppress orjson advisories for docs-grep-agent example ([#3124](https://github.com/everruns/bashkit/pull/3124)) by @chaliy
* feat(python): opt-in VFS module imports for Monty python3 ([#3120](https://github.com/everruns/bashkit/pull/3120)) by @chaliy
* test(network): make credential injection tests independent of live DNS ([#3123](https://github.com/everruns/bashkit/pull/3123)) by @chaliy
* feat(java): add a Java binding running bashkit as JVM bytecode ([#3053](https://github.com/everruns/bashkit/pull/3053)) by @andreaTP
* fix(deps): patch p521 (RUSTSEC-2026-0662) and css-what advisories ([#3110](https://github.com/everruns/bashkit/pull/3110)) by @andreaTP
* feat(mcpfs): mount MCP servers as files, compatible with openai/mcpfs ([#3106](https://github.com/everruns/bashkit/pull/3106)) by @chaliy
* chore(knowledge): propose native mcpfs-compatible MCP mounts ([#3105](https://github.com/everruns/bashkit/pull/3105)) by @chaliy
* fix: report failed operations and preserve diagnostic recovery ([#3104](https://github.com/everruns/bashkit/pull/3104)) by @chaliy
* chore(maintenance): reconcile knowledge vs code, bump pin-project-lite, and retire RUSTSEC-2023-0071 ([#3098](https://github.com/everruns/bashkit/pull/3098)) by @chaliy
* feat: add a core lazy filesystem with a Node binding ([#3099](https://github.com/everruns/bashkit/pull/3099)) by @chaliy
* fix(interpreter): clippy needless_bool when failpoints is off ([#3052](https://github.com/everruns/bashkit/pull/3052)) by @andreaTP
* test(security): expand nightly Miri coverage for vm_meter and interop::fs unsafe primitives ([#3097](https://github.com/everruns/bashkit/pull/3097)) by @chaliy
* feat(fuzz): add patch, make, http-allowlist, terminal, and sqlite fuzz targets ([#3091](https://github.com/everruns/bashkit/pull/3091)) by @chaliy
* chore(deps): drop unconditional anyhow from bashkit core and deduplicate audit-db fetch ([#3090](https://github.com/everruns/bashkit/pull/3090)) by @chaliy
* test(fuzz): size the crash-replay timeout as a hang bound, not a budget ([#3096](https://github.com/everruns/bashkit/pull/3096)) by @chaliy
* chore(deps): bump fancy-regex to 0.21 and rustls to 0.23.48 with their vet deltas ([#3095](https://github.com/everruns/bashkit/pull/3095)) by @chaliy
* fix(coreutils): sync the uutils port to 91776f6fb and import IntErrorKind ([#3094](https://github.com/everruns/bashkit/pull/3094)) by @chaliy
* chore(deps): bump the site-npm group in /site with 3 updates ([#3084](https://github.com/everruns/bashkit/pull/3084)) by @app/dependabot
* chore(ci): bump the github-actions group with 3 updates ([#3087](https://github.com/everruns/bashkit/pull/3087)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 7 updates ([#3086](https://github.com/everruns/bashkit/pull/3086)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 3 updates ([#3085](https://github.com/everruns/bashkit/pull/3085)) by @app/dependabot
* chore(deps): bump wit-bindgen from 0.63.0 to 0.64.0 in /examples/hyperlight in the example-cargo group across 1 directory ([#3082](https://github.com/everruns/bashkit/pull/3082)) by @app/dependabot
* fix(awk): compare the inf/nan prefix over bytes, not str slices ([#3093](https://github.com/everruns/bashkit/pull/3093)) by @chaliy
* chore(deps): bump the js-npm group in /crates/bashkit-js with 2 updates ([#3081](https://github.com/everruns/bashkit/pull/3081)) by @app/dependabot
* fix(deps): bump serde_json to 1.0.157 for RUSTSEC-2026-0649/0650 and raise the execution-plan size ceiling ([#3092](https://github.com/everruns/bashkit/pull/3092)) by @everruns-housekeeping[bot]
* chore(scripts): fail fast with install hint when PyYAML is missing ([#3079](https://github.com/everruns/bashkit/pull/3079)) by @chaliy
* fix: clarify per-run VFS lifetime and accept python -u ([#3058](https://github.com/everruns/bashkit/pull/3058)) by @chaliy
* fix(release): resume partial crates.io publication ([#3080](https://github.com/everruns/bashkit/pull/3080)) by @chaliy
* chore: remove .deepsec/ scanner workspace and its CI/Dependabot exemptions ([#3076](https://github.com/everruns/bashkit/pull/3076)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.23.0...v0.24.0

## [0.23.0] - 2026-12-05

### Highlights

- **Security and sandbox hardening.** Strengthen the FFI, network, filesystem, parser, SQLite, TypeScript, Monty and CPython WASM boundaries. Pin patched Wasmtime 48.0.11 and clear the minimatch tooling advisory ([#3077](https://github.com/everruns/bashkit/pull/3077), [#3048](https://github.com/everruns/bashkit/pull/3048)).
- **Experimental JQ value boundary.** Own the optional native value and validation path while preserving the existing default ([#3018](https://github.com/everruns/bashkit/pull/3018)).
- **Correctness and maintenance.** Keep literal parser control bytes, compile Python host preludes separately, and refresh builtin compatibility and dependency policy ([#3022](https://github.com/everruns/bashkit/pull/3022), [#3024](https://github.com/everruns/bashkit/pull/3024)).

### What's Changed

* fix(security): patch Wasmtime and minimatch advisories ([#3077](https://github.com/everruns/bashkit/pull/3077)) by @chaliy
* test(realfs): size the FIFO pipeline deadline as a deadlock watchdog ([#3075](https://github.com/everruns/bashkit/pull/3075)) by @chaliy
* chore(deps): bump sha2 to 0.11.3 off a yanked release with its vet entry ([#3074](https://github.com/everruns/bashkit/pull/3074)) by @chaliy
* test: scale the adversarial suite's RSS budget to the build ([#3073](https://github.com/everruns/bashkit/pull/3073)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 2 updates ([#3071](https://github.com/everruns/bashkit/pull/3071)) by @app/dependabot
* chore(deps): bump oxlint from 1.95.0 to 1.96.0 in /crates/bashkit-js in the js-npm group ([#3070](https://github.com/everruns/bashkit/pull/3070)) by @app/dependabot
* chore(deps): bump sha2 from 0.11.2 to 0.11.3 in /crates/bashkit/fuzz in the fuzz-dependencies group ([#3069](https://github.com/everruns/bashkit/pull/3069)) by @app/dependabot
* fix(deps): move markkit builtin to 0.3.4 without email for RUSTSEC-2026-0628 ([#3068](https://github.com/everruns/bashkit/pull/3068)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 2 updates ([#3064](https://github.com/everruns/bashkit/pull/3064)) by @app/dependabot
* chore(deps): bump ava from 8.5.0 to 8.6.0 in /crates/bashkit-js in the js-npm group ([#3062](https://github.com/everruns/bashkit/pull/3062)) by @app/dependabot
* chore(ci): bump softprops/action-gh-release from 3.0.4 to 3.0.5 in the github-actions group ([#3065](https://github.com/everruns/bashkit/pull/3065)) by @app/dependabot
* chore(deps): bump wrangler from 4.169.0 to 4.169.1 in /site in the site-npm group ([#3063](https://github.com/everruns/bashkit/pull/3063)) by @app/dependabot
* test: isolate process-wide RSS assertions in the adversarial stress suite ([#3066](https://github.com/everruns/bashkit/pull/3066)) by @chaliy
* chore(deps): enforce multi-ecosystem 3-day release cooldowns and CI pinning checks ([#3061](https://github.com/everruns/bashkit/pull/3061)) by @chaliy
* chore: improve external contributor onboarding and decouple cloud agent setup ([#3059](https://github.com/everruns/bashkit/pull/3059)) by @chaliy
* fix(security): harden variable budget recovery, env limits, and add adversarial stress suite ([#3060](https://github.com/everruns/bashkit/pull/3060)) by @chaliy
* ci: read the Homebrew tap token from a tag-gated environment, not Doppler ([#3057](https://github.com/everruns/bashkit/pull/3057)) by @chaliy
* ci: run LLM examples via OpenRouter repo secret on one JS leg, recent models ([#3055](https://github.com/everruns/bashkit/pull/3055)) by @chaliy
* ci: drop Codecov upload ([#3056](https://github.com/everruns/bashkit/pull/3056)) by @chaliy
* ci: make the coreutils drift check secret-free, sync via just sync-coreutils ([#3054](https://github.com/everruns/bashkit/pull/3054)) by @chaliy
* fix(changelog): accept the documented Breaking Changes subsection ([#3051](https://github.com/everruns/bashkit/pull/3051)) by @andreaTP
* fix(testing): size tenant stress cap budgets for instrumented builds ([#3050](https://github.com/everruns/bashkit/pull/3050)) by @chaliy
* fix(security): harden stack recursion, pre-budget OOMs, snapshots, parser, template, terminal, and logging ([#3039](https://github.com/everruns/bashkit/pull/3039)) by @chaliy
* chore(deps): override tar to 8.0.2 for GHSA-25mm-r35j-6hgm ([#3049](https://github.com/everruns/bashkit/pull/3049)) by @chaliy
* fix(security): harden ZapCode TypeScript, JQ, SQLite, CPython WASM, and Monty runtimes ([#3048](https://github.com/everruns/bashkit/pull/3048)) by @chaliy
* fix(security): harden network URL/IPv6 checks, credentials, RealFs, patch, and NamespaceFs ([#3038](https://github.com/everruns/bashkit/pull/3038)) by @chaliy
* chore(deps): widen .deepsec minimatch override to cover transitive 11.0.3 ([#3047](https://github.com/everruns/bashkit/pull/3047)) by @chaliy
* fix(security): harden FFI boundaries, guard aliasing, job isolation, and mount policy ([#3037](https://github.com/everruns/bashkit/pull/3037)) by @chaliy
* chore(deps): bump ai from 7.0.183 to 7.0.184 in /examples in the examples-npm group ([#3045](https://github.com/everruns/bashkit/pull/3045)) by @app/dependabot
* chore(deps): bump wrangler from 4.168.0 to 4.169.0 in /site in the site-npm group ([#3044](https://github.com/everruns/bashkit/pull/3044)) by @app/dependabot
* chore(ci): bump EmbarkStudios/cargo-deny-action from 2.1.4 to 2.1.5 ([#3046](https://github.com/everruns/bashkit/pull/3046)) by @app/dependabot
* chore(deps): stop dependabot widening the markkit version cap ([#3042](https://github.com/everruns/bashkit/pull/3042)) by @chaliy
* ci(js): keep a Doppler outage from failing the JS matrix ([#3041](https://github.com/everruns/bashkit/pull/3041)) by @chaliy
* fix(deps): resolve the cross-spawn advisory in the .deepsec lockfile ([#3043](https://github.com/everruns/bashkit/pull/3043)) by @chaliy
* chore(deps): bump the rust-dependencies group with 8 updates (with fixes) ([#3035](https://github.com/everruns/bashkit/pull/3035)) by @everruns-housekeeping[bot]
* chore(deps): bump the site-npm group in /site with 3 updates ([#3031](https://github.com/everruns/bashkit/pull/3031)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 5 updates ([#3029](https://github.com/everruns/bashkit/pull/3029)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 5 updates ([#3032](https://github.com/everruns/bashkit/pull/3032)) by @app/dependabot
* chore(deps): bump langchain-core from 1.8.4 to 1.8.5 in /examples/docs-grep-agent in the docs-grep-agent-uv group ([#3030](https://github.com/everruns/bashkit/pull/3030)) by @app/dependabot
* chore(ci): bump the github-actions group with 2 updates ([#3033](https://github.com/everruns/bashkit/pull/3033)) by @app/dependabot
* chore(deps): bump the fuzz-dependencies group in /crates/bashkit/fuzz with 3 updates ([#3028](https://github.com/everruns/bashkit/pull/3028)) by @app/dependabot
* chore(deps): bump the example-cargo group across 1 directory with 3 updates ([#3027](https://github.com/everruns/bashkit/pull/3027)) by @app/dependabot
* test(path): pin realpath -s/-L/-P override precedence ([#3026](https://github.com/everruns/bashkit/pull/3026)) by @chaliy
* chore(builtins): sync uutils/coreutils argument surfaces and vendored modules ([#3025](https://github.com/everruns/bashkit/pull/3025)) by @chaliy
* fix(python): compile host preludes separately from user code ([#3024](https://github.com/everruns/bashkit/pull/3024)) by @chaliy
* fix(testing): make the fuzz CI guards satisfiable and fix the JS cancel-test race ([#3023](https://github.com/everruns/bashkit/pull/3023)) by @chaliy
* fix(parser): keep literal 0x1e/0x1f bytes as word data ([#3022](https://github.com/everruns/bashkit/pull/3022)) by @chaliy
* chore(ci): drop Deno canary test lanes ([#3021](https://github.com/everruns/bashkit/pull/3021)) by @chaliy
* feat(jq): own the experimental value boundary and native validation ([#3018](https://github.com/everruns/bashkit/pull/3018)) by @chaliy
* fix(js): tolerate held RealFs roots in Windows test cleanup ([#3020](https://github.com/everruns/bashkit/pull/3020)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.22.0...v0.23.0

## [0.22.0] - 2026-11-25

### Highlights

- **Security: sandbox hardening.** `RealFs` now resolves every host operation beneath a held root handle (`openat2` with `RESOLVE_BENEATH` on Linux), which closes a symlink-swap race that let a script on a writable mount reach host files outside the root (TM-ESC-035, [#3008](https://github.com/everruns/bashkit/pull/3008)). `jq` rejects values nested deeper than 100 levels (exit 5) instead of overflowing the stack ([#3017](https://github.com/everruns/bashkit/pull/3017), fixes [#3013](https://github.com/everruns/bashkit/issues/3013)). A batch of resource bounds lands with them: whole-file host reads, VFS read materialization, compound command output, recursive overlay deletion, tar extraction quotas, SQLite output and session retention, CPython guest buffers and TypeScript host callback arguments. Network rules block documentation IP prefixes and reject ambiguous encoding in path-scoped rules, outbound HTTP headers are validated, and custom SSH handlers require a strict host-key policy ([#2993](https://github.com/everruns/bashkit/pull/2993) to [#3007](https://github.com/everruns/bashkit/pull/3007)).
- **Session limits in the bindings, and safer `rm`.** Python and Node take `max_exec_calls` / `max_session_commands` (`maxExecCalls` / `maxSessionCommands`) to raise or lower the per-instance caps without switching profiles. `rm -r /` refuses like GNU `--preserve-root`. `analyze()` reports local files that `curl`, `wget` and `scp` would upload ([#2958](https://github.com/everruns/bashkit/pull/2958)).
- **Opt-in execution plans.** The new off-by-default `experimental_execution_plan` feature compiles functions and mixed loop/branch control flow into invocation-owned plans, falling back to the interpreter for anything else. Every test, fuzz, binding and oracle suite runs in both modes ([#2982](https://github.com/everruns/bashkit/pull/2982), [#2983](https://github.com/everruns/bashkit/pull/2983)).
- **Host-backed WASM shells.** The browser package keeps host UID/GID for ownership tests, parses bracket-named functions and propagates structured builtin output and status ([#2968](https://github.com/everruns/bashkit/pull/2968)). wasm64 targets are supported via `target_family = "wasm"` ([#2959](https://github.com/everruns/bashkit/pull/2959), by @madsmtm).
- **Less memory and fewer allocations.** `wc`, `jq`, `curl` and `wget` no longer amplify memory on large files, `jq` reuses compiled filters within an execution, and stream and builtin dispatch allocate less ([#2967](https://github.com/everruns/bashkit/pull/2967), [#2966](https://github.com/everruns/bashkit/pull/2966), [#2969](https://github.com/everruns/bashkit/pull/2969)).

### Breaking Changes

- **`Metadata` has `uid` and `gid` fields.** Rust filesystem backends that build `Metadata` with a struct literal must set them or use `..Metadata::default()`. JavaScript string callbacks are unaffected ([#2968](https://github.com/everruns/bashkit/pull/2968)).

### What's Changed

* fix(jq): bound generated value depth before traversal and cleanup ([#3017](https://github.com/everruns/bashkit/pull/3017)) by @chaliy
* fix(tomlq): slice inline comments on char boundaries ([#3016](https://github.com/everruns/bashkit/pull/3016)) by @chaliy
* fix(interpreter): report failglob refusals out of band ([#3015](https://github.com/everruns/bashkit/pull/3015)) by @chaliy
* fix(testing): attribute echoed banned shapes to the script ([#3014](https://github.com/everruns/bashkit/pull/3014)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 4 updates ([#3011](https://github.com/everruns/bashkit/pull/3011)) by @app/dependabot
* chore(deps): bump wrangler from 4.165.0 to 4.166.0 in /site in the site-npm group ([#3010](https://github.com/everruns/bashkit/pull/3010)) by @app/dependabot
* chore(deps): bump @langchain/core from 1.4.2 to 1.5.0 in /crates/bashkit-js in the js-npm group ([#3009](https://github.com/everruns/bashkit/pull/3009)) by @app/dependabot
* chore(ci): bump taiki-e/install-action from 2.90.6 to 2.90.8 in the github-actions group ([#3012](https://github.com/everruns/bashkit/pull/3012)) by @app/dependabot
* feat(interpreter): compile mixed control flow inside functions ([#2983](https://github.com/everruns/bashkit/pull/2983)) by @chaliy
* fix(realfs): resolve every host operation beneath the root handle ([#3008](https://github.com/everruns/bashkit/pull/3008)) by @chaliy
* fix(typescript): bound host callback arguments ([#3005](https://github.com/everruns/bashkit/pull/3005)) by @chaliy
* fix(sqlite): enforce stdout limits during rendering ([#3007](https://github.com/everruns/bashkit/pull/3007)) by @chaliy
* fix(cpython): enforce host limits before copying guest buffers ([#3006](https://github.com/everruns/bashkit/pull/3006)) by @chaliy
* fix(tar): enforce extraction quotas during preflight ([#3004](https://github.com/everruns/bashkit/pull/3004)) by @chaliy
* fix(runtime): bound VFS read materialization ([#3002](https://github.com/everruns/bashkit/pull/3002)) by @chaliy
* fix(ssh): reclaim session permits on cancellation ([#2999](https://github.com/everruns/bashkit/pull/2999)) by @chaliy
* fix(fs): bound recursive overlay deletion ([#3003](https://github.com/everruns/bashkit/pull/3003)) by @chaliy
* fix(ssh): require strict host-key policy for custom handlers ([#3000](https://github.com/everruns/bashkit/pull/3000)) by @chaliy
* fix(network): reject ambiguous encoding in path-scoped rules ([#3001](https://github.com/everruns/bashkit/pull/3001)) by @chaliy
* fix(network): block documentation IP prefixes ([#2998](https://github.com/everruns/bashkit/pull/2998)) by @chaliy
* fix(fs): reject empty operands and preserve host mount roots ([#2997](https://github.com/everruns/bashkit/pull/2997)) by @chaliy
* fix(sqlite): bound session engine retention ([#2995](https://github.com/everruns/bashkit/pull/2995)) by @chaliy
* fix: bound compound command output accumulation ([#2996](https://github.com/everruns/bashkit/pull/2996)) by @chaliy
* fix(realfs): bound whole-file host reads ([#2994](https://github.com/everruns/bashkit/pull/2994)) by @chaliy
* fix: validate outbound HTTP header syntax ([#2993](https://github.com/everruns/bashkit/pull/2993)) by @chaliy
* chore(deps): bump toml to 1.2.2 and refresh its publisher facts ([#2992](https://github.com/everruns/bashkit/pull/2992)) by @chaliy
* chore(deps): bump the rust-dependencies group and record its vet entries ([#2990](https://github.com/everruns/bashkit/pull/2990)) by @chaliy
* chore(deps): bump turso_core to 0.8.4 and record its vet audits ([#2988](https://github.com/everruns/bashkit/pull/2988)) by @chaliy
* fix(awk): split short options on char boundaries ([#2987](https://github.com/everruns/bashkit/pull/2987)) by @chaliy
* perf: reuse bounded conditional regex search state ([#2984](https://github.com/everruns/bashkit/pull/2984)) by @chaliy
* feat: add opt-in execution plans with full backend test coverage ([#2982](https://github.com/everruns/bashkit/pull/2982)) by @chaliy
* chore: sync uutils/coreutils argument surfaces and vendored modules ([#2981](https://github.com/everruns/bashkit/pull/2981)) by @chaliy
* chore(ci): bump the github-actions group with 3 updates ([#2978](https://github.com/everruns/bashkit/pull/2978)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 5 updates ([#2976](https://github.com/everruns/bashkit/pull/2976)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 4 updates ([#2975](https://github.com/everruns/bashkit/pull/2975)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 4 updates ([#2974](https://github.com/everruns/bashkit/pull/2974)) by @app/dependabot
* chore(deps): bump the fuzz-dependencies group in /crates/bashkit/fuzz with 4 updates ([#2973](https://github.com/everruns/bashkit/pull/2973)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 2 updates ([#2972](https://github.com/everruns/bashkit/pull/2972)) by @app/dependabot
* docs: regenerate TypeScript API reference ([#2977](https://github.com/everruns/bashkit/pull/2977)) by @chaliy
* fix(coreutils-port): emit constants the clap definition references ([#2971](https://github.com/everruns/bashkit/pull/2971)) by @chaliy
* perf: reduce stream and builtin dispatch allocations ([#2969](https://github.com/everruns/bashkit/pull/2969)) by @chaliy
* fix(jq): handle serde_json arbitrary_precision numbers ([#2965](https://github.com/everruns/bashkit/pull/2965)) by @chaliy
* perf: reduce large-file memory amplification ([#2967](https://github.com/everruns/bashkit/pull/2967)) by @chaliy
* fix(wasm)!: unblock host-backed shell compatibility ([#2968](https://github.com/everruns/bashkit/pull/2968)) by @chaliy
* perf(jq): reuse compiled filters within an execution ([#2966](https://github.com/everruns/bashkit/pull/2966)) by @chaliy
* perf(scripted-tool): share the registered tool catalog ([#2963](https://github.com/everruns/bashkit/pull/2963)) by @chaliy
* docs: name wasm64 in time_compat docs ([#2962](https://github.com/everruns/bashkit/pull/2962)) by @chaliy
* chore: add agent rules for merging and review comments ([#2961](https://github.com/everruns/bashkit/pull/2961)) by @chaliy
* chore(eval): re-run GPT-6 Luna and target GPT-6.2 Sol ([#2960](https://github.com/everruns/bashkit/pull/2960)) by @chaliy
* feat: support wasm64 targets via target_family = "wasm" ([#2959](https://github.com/everruns/bashkit/pull/2959)) by @madsmtm
* fix: session limits in bindings, rm preserve-root, analyze uploads ([#2958](https://github.com/everruns/bashkit/pull/2958)) by @chaliy
* fix(realpath): resolve symlinks anywhere in the path ([#2957](https://github.com/everruns/bashkit/pull/2957)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.21.1...v0.22.0

## [0.21.1] - 2026-11-19

### Highlights

- **Security: dependency advisories cleared.** Wasmtime moves from 48.0.8 to 49.0.6, which fixes the November Wasmtime advisories (RUSTSEC-2026-0566 to 0573). It is only built with the off-by-default `cpython` feature and only runs Bashkit's own CPython snapshot. The Monty forks no longer pull in `heapless` 0.7, which had nine unsoundness advisories (RUSTSEC-2026-0574 to 0582). The yanked `crypto-bigint` 0.7.6 in the SSH graph is replaced ([#2942](https://github.com/everruns/bashkit/pull/2942), [#2955](https://github.com/everruns/bashkit/pull/2955)).
- **Byte-exact text tools.** `iconv` writes real bytes and gains `-o`, `-c` and `//IGNORE`. `tee`, `split`, `cut` and `xxd -r` pass non-UTF-8 bytes through unchanged. `sort -o FILE FILE` now refuses to rewrite a non-UTF-8 input in place (exit 2) ([#2937](https://github.com/everruns/bashkit/pull/2937), [#2945](https://github.com/everruns/bashkit/pull/2945)).
- **iconv code pages.** windows-125x, iso-8859-x, koi8, macintosh and the CJK sets, through the new default-on `iconv_charsets` feature, which adds `encoding_rs` ([#2941](https://github.com/everruns/bashkit/pull/2941)).
- **TypeScript VM work is isolated from Tokio workers.** Native ZapCode runs no longer block shared async workers. Runs wait in a process-wide queue under a default concurrency limit, which hosts can change once with `configure_typescript_vm_concurrency` ([#2954](https://github.com/everruns/bashkit/pull/2954)).
- **Windows path fixes.** VFS paths stay slash-separated on Windows, which fixes `/dev/stderr` redirects and several path joins. The bashkit suites now run nightly on Windows ([#2936](https://github.com/everruns/bashkit/pull/2936), [#2938](https://github.com/everruns/bashkit/pull/2938)).

### What's Changed

* fix(ci): drop heapless from the graph, gate the byte-tools oracle off unix ([#2955](https://github.com/everruns/bashkit/pull/2955)) by @chaliy
* chore(deps): bump the rust-dependencies group across 1 directory with 3 updates ([#2949](https://github.com/everruns/bashkit/pull/2949)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 3 updates ([#2947](https://github.com/everruns/bashkit/pull/2947)) by @app/dependabot
* chore(deps): bump the site-npm group across 1 directory with 4 updates ([#2948](https://github.com/everruns/bashkit/pull/2948)) by @app/dependabot
* chore(ci): bump taiki-e/install-action from 2.90.3 to 2.90.5 in the github-actions group across 1 directory ([#2950](https://github.com/everruns/bashkit/pull/2950)) by @app/dependabot
* fix(typescript): isolate VM work from Tokio workers ([#2954](https://github.com/everruns/bashkit/pull/2954)) by @chaliy
* chore(docs): consolidate agent and maintenance guidance ([#2953](https://github.com/everruns/bashkit/pull/2953)) by @chaliy
* test(python): synchronize live tenant allocations ([#2952](https://github.com/everruns/bashkit/pull/2952)) by @chaliy
* fix(builtins): byte-exact tee, split, cut and xxd -r; sort -o refuses non-UTF-8 in place ([#2945](https://github.com/everruns/bashkit/pull/2945)) by @chaliy
* chore(maintenance): refresh scanner and reference docs ([#2943](https://github.com/everruns/bashkit/pull/2943)) by @chaliy
* test(compat): make GNU parity fixtures portable ([#2951](https://github.com/everruns/bashkit/pull/2951)) by @chaliy
* fix(vfs): run bashkit suites nightly on Windows and fix what they found ([#2938](https://github.com/everruns/bashkit/pull/2938)) by @chaliy
* fix(ci): require complete nightly and release checks ([#2939](https://github.com/everruns/bashkit/pull/2939)) by @chaliy
* chore(deps): refresh docs-search Python lockfile ([#2944](https://github.com/everruns/bashkit/pull/2944)) by @chaliy
* fix(deps): update Wasmtime and replace yanked crypto-bigint ([#2942](https://github.com/everruns/bashkit/pull/2942)) by @chaliy
* fix(site): restore Astro type checking ([#2940](https://github.com/everruns/bashkit/pull/2940)) by @chaliy
* feat(iconv): code pages via encoding_rs (iconv_charsets feature) ([#2941](https://github.com/everruns/bashkit/pull/2941)) by @chaliy
* fix(iconv): write real bytes, add -o, -c and //IGNORE ([#2937](https://github.com/everruns/bashkit/pull/2937)) by @chaliy
* fix(vfs): keep VFS paths slash-separated on Windows ([#2936](https://github.com/everruns/bashkit/pull/2936)) by @chaliy
* fix(ci): suppress unpatched picomatch ReDoS advisory in the npm scan ([#2934](https://github.com/everruns/bashkit/pull/2934)) by @chaliy
* chore(deps): bump the rust-dependencies group and record its vet audits ([#2931](https://github.com/everruns/bashkit/pull/2931)) by @chaliy
* chore(deps): bump the examples-npm group across 2 directories with 7 updates ([#2929](https://github.com/everruns/bashkit/pull/2929)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 3 updates ([#2926](https://github.com/everruns/bashkit/pull/2926)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 3 updates ([#2925](https://github.com/everruns/bashkit/pull/2925)) by @app/dependabot
* chore(ci): bump taiki-e/install-action from 2.90.2 to 2.90.3 in the github-actions group ([#2930](https://github.com/everruns/bashkit/pull/2930)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 3 updates ([#2927](https://github.com/everruns/bashkit/pull/2927)) by @app/dependabot
* chore(deps): bump the example-cargo group across 1 directory with 2 updates ([#2924](https://github.com/everruns/bashkit/pull/2924)) by @app/dependabot
* chore(deps): bump fancy-regex from 0.20.0 to 0.20.2 in /crates/bashkit/fuzz in the fuzz-dependencies group ([#2923](https://github.com/everruns/bashkit/pull/2923)) by @app/dependabot
* docs(apidocs): refresh TypeScript reference for builtin cancellation ([#2922](https://github.com/everruns/bashkit/pull/2922)) by @chaliy
* chore: sync uutils/coreutils argument surfaces and vendored modules ([#2921](https://github.com/everruns/bashkit/pull/2921)) by @chaliy
* chore: sync uutils/coreutils argument surfaces and vendored modules ([#2920](https://github.com/everruns/bashkit/pull/2920)) by @chaliy
* chore: sync uutils/coreutils argument surfaces and vendored modules ([#2918](https://github.com/everruns/bashkit/pull/2918)) by @chaliy
* chore(rust): adopt 1.100 and guard 1.96 consumers ([#2919](https://github.com/everruns/bashkit/pull/2919)) by @chaliy
* fix(builtins): keep printf %q bash-faithful across uutils' always_quote ([#2917](https://github.com/everruns/bashkit/pull/2917)) by @chaliy
* fix: get CI green again - rustix RUSTSEC-2026-0486 and the ts spin tenant ([#2916](https://github.com/everruns/bashkit/pull/2916)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 4 updates ([#2912](https://github.com/everruns/bashkit/pull/2912)) by @app/dependabot
* chore(deps): bump the js-npm group across 1 directory with 2 updates ([#2911](https://github.com/everruns/bashkit/pull/2911)) by @app/dependabot

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.21.0...v0.21.1

## [0.21.0] - 2026-11-10

### Highlights

- **Embedded Python on Monty 1.5, with real per-tenant memory limits.** The headline of this release. `python3` now runs on our own Monty forks (`bashkit-monty`, `bashkit-monty-types`, published to crates.io), upgraded from Monty 0.0.19 to 1.4 and re-synced to upstream 1.5.0. Each Python run is charged exactly for its own allocations through `bashkit::MeteredAllocator`, so one tenant can no longer exhaust another's budget or abort the shared process; the time limit now bounds wall-clock time across host calls; and the forks are covered by multi-tenant stress tests, nightly ASan and soak runs, a fuzz target, a Monty-vs-CPython differential fuzzer, a drift check that allows changes only at marked fork edits, and a daily upstream advisory watch ([#2842](https://github.com/everruns/bashkit/pull/2842), [#2855](https://github.com/everruns/bashkit/pull/2855), [#2853](https://github.com/everruns/bashkit/pull/2853), [#2874](https://github.com/everruns/bashkit/pull/2874), [#2875](https://github.com/everruns/bashkit/pull/2875), [#2861](https://github.com/everruns/bashkit/pull/2861), [#2872](https://github.com/everruns/bashkit/pull/2872), [#2887](https://github.com/everruns/bashkit/pull/2887)). **Breaking:** embedders using the `python` feature must install `bashkit::MeteredAllocator` as the global allocator, or `python3` refuses to run.
- **TypeScript resource limits enforced.** ZapCode never read `max_memory`, so doubling a string or array, or joining one shared string many times, aborted the whole process with every tenant. Each `ts` run now has its own heap meter checked at every instruction, output-amplifying builtins size their result first, and `max_duration` bounds wall-clock time across host calls. ZapCode is vendored in-tree on every target, and `padStart`/`padEnd` are capped ([#2909](https://github.com/everruns/bashkit/pull/2909), [#2910](https://github.com/everruns/bashkit/pull/2910)). **Breaking:** the same `MeteredAllocator` requirement now applies to the `typescript` feature.
- **Security audit fixes.** Bounded eval/compgen/path-script recursion with on-demand stack growth, setuid bits dropped on real mounts, caller Host headers dropped before credential injection, `json.dumps` indent preflight, markkit/fetchkit honoring the exec deadline, and fetchkit 0.7.2 for linear readable extraction ([#2867](https://github.com/everruns/bashkit/pull/2867), [#2871](https://github.com/everruns/bashkit/pull/2871), [#2869](https://github.com/everruns/bashkit/pull/2869), [#2868](https://github.com/everruns/bashkit/pull/2868), [#2870](https://github.com/everruns/bashkit/pull/2870), [#2914](https://github.com/everruns/bashkit/pull/2914)).
- **Execution-scoped cancellation for custom builtins** in the language bindings ([#2893](https://github.com/everruns/bashkit/pull/2893), [#2905](https://github.com/everruns/bashkit/pull/2905)).
- **Embedded runtimes are friendlier to agents.** The ~95-call cap on `python3`/`ts` per session is gone, time limits exit 124, deep nesting fails cleanly, and `timeout_seconds` raises the runtime time limit in the Python package ([#2832](https://github.com/everruns/bashkit/pull/2832), [#2833](https://github.com/everruns/bashkit/pull/2833), [#2835](https://github.com/everruns/bashkit/pull/2835), [#2873](https://github.com/everruns/bashkit/pull/2873)).

### What's Changed

* fix(deps): pick up fetchkit 0.7.2 linear readable extraction ([#2914](https://github.com/everruns/bashkit/pull/2914)) by @chaliy
* fix(ts): enforce max_memory and wall-clock limit for TypeScript ([#2910](https://github.com/everruns/bashkit/pull/2910)) by @chaliy
* fix(typescript): vendor ZapCode on every target and cap padStart/padEnd ([#2909](https://github.com/everruns/bashkit/pull/2909)) by @chaliy
* fix(examples): read pydantic-ai run result from .output ([#2908](https://github.com/everruns/bashkit/pull/2908)) by @chaliy
* docs(readme): move homepage link into badge row ([#2907](https://github.com/everruns/bashkit/pull/2907)) by @chaliy
* docs: describe bashkit as part of the Everruns community ecosystem ([#2906](https://github.com/everruns/bashkit/pull/2906)) by @chaliy
* fix(bindings): abort the builtin signal when the native deadline wins ([#2905](https://github.com/everruns/bashkit/pull/2905)) by @chaliy
* chore(deps): bump flate2 to 1.1.11 with the vet exemption it needs ([#2904](https://github.com/everruns/bashkit/pull/2904)) by @chaliy
* chore(deps): bump flate2 from 1.1.10 to 1.1.11 in /crates/bashkit/fuzz in the fuzz-dependencies group ([#2897](https://github.com/everruns/bashkit/pull/2897)) by @app/dependabot
* chore(deps): bump @langchain/core from 1.3.4 to 1.3.5 in /crates/bashkit-js in the js-npm group ([#2898](https://github.com/everruns/bashkit/pull/2898)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 3 updates ([#2899](https://github.com/everruns/bashkit/pull/2899)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 3 updates ([#2900](https://github.com/everruns/bashkit/pull/2900)) by @app/dependabot
* chore(ci): bump taiki-e/install-action from 2.90.1 to 2.90.2 in the github-actions group ([#2901](https://github.com/everruns/bashkit/pull/2901)) by @app/dependabot
* chore(ci): move Monty release-drift check to maintenance, keep advisories daily ([#2894](https://github.com/everruns/bashkit/pull/2894)) by @chaliy
* fix(test): stop comparing an implementation-defined cp leftover to the host ([#2903](https://github.com/everruns/bashkit/pull/2903)) by @chaliy
* feat(bindings): execution-scoped cancellation for custom builtins ([#2893](https://github.com/everruns/bashkit/pull/2893)) by @chaliy
* fix(builtins): port uutils' thiserror messages and shared clap args ([#2895](https://github.com/everruns/bashkit/pull/2895)) by @chaliy
* chore(deps): bump the examples-npm group across 2 directories ([#2890](https://github.com/everruns/bashkit/pull/2890)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent ([#2889](https://github.com/everruns/bashkit/pull/2889)) by @app/dependabot
* chore(deps): bump wrangler from 4.157.0 to 4.158.0 in /site ([#2888](https://github.com/everruns/bashkit/pull/2888)) by @app/dependabot
* chore(ci): bump softprops/action-gh-release from 3.0.3 to 3.0.4 ([#2891](https://github.com/everruns/bashkit/pull/2891)) by @app/dependabot
* ci(workflows): retry the Doppler CLI install once ([#2892](https://github.com/everruns/bashkit/pull/2892)) by @chaliy
* chore(deps): re-sync the Monty forks to upstream 1.5.0 ([#2887](https://github.com/everruns/bashkit/pull/2887)) by @chaliy
* chore(deps): bump russh to 0.65.1 and signal-hook to 0.4.6 ([#2886](https://github.com/everruns/bashkit/pull/2886)) by @chaliy
* chore(deps): bump toml and toml_writer, refreshing their publisher facts ([#2884](https://github.com/everruns/bashkit/pull/2884)) by @chaliy
* chore(deps): bump wrangler from 4.156.2 to 4.157.0 in /site ([#2877](https://github.com/everruns/bashkit/pull/2877)) by @app/dependabot
* chore(ci): bump taiki-e/install-action to v2.90.1 ([#2882](https://github.com/everruns/bashkit/pull/2882)) by @app/dependabot
* fix(test): make the python regex DoS wall-clock bounds hang detectors, not budgets ([#2883](https://github.com/everruns/bashkit/pull/2883)) by @chaliy
* chore(deps): unify pyo3 on 0.30 with compatible companions ([#2863](https://github.com/everruns/bashkit/pull/2863)) by @chaliy
* chore(deps): bump the js-npm group in /crates/bashkit-js with 4 updates ([#2878](https://github.com/everruns/bashkit/pull/2878)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 3 updates ([#2879](https://github.com/everruns/bashkit/pull/2879)) by @app/dependabot
* fix(ci): migrate nightly jobs to the new dtolnay/rust-toolchain schema ([#2850](https://github.com/everruns/bashkit/pull/2850)) by @chaliy
* fix(deps): let a Monty fork dependency move ahead of upstream when marked ([#2876](https://github.com/everruns/bashkit/pull/2876)) by @chaliy
* test(python): differential fuzz Monty against CPython ([#2875](https://github.com/everruns/bashkit/pull/2875)) by @chaliy
* fix(python): let timeout_seconds raise the embedded runtime time limit ([#2873](https://github.com/everruns/bashkit/pull/2873)) by @chaliy
* ci(python): sanitize Monty under ASan and soak tenant stress nightly ([#2874](https://github.com/everruns/bashkit/pull/2874)) by @chaliy
* ci(python): watch upstream Monty releases and advisories ([#2872](https://github.com/everruns/bashkit/pull/2872)) by @chaliy
* fix(builtins): markkit/fetchkit respect the exec deadline off the async worker ([#2870](https://github.com/everruns/bashkit/pull/2870)) by @chaliy
* fix(python): preflight json.dumps indent and separators ([#2868](https://github.com/everruns/bashkit/pull/2868)) by @chaliy
* fix(interpreter): bound eval/compgen/path-script recursion and grow stack on demand ([#2867](https://github.com/everruns/bashkit/pull/2867)) by @chaliy
* fix(realfs): drop setuid bits on host files, keep FsLimits on root mounts ([#2871](https://github.com/everruns/bashkit/pull/2871)) by @chaliy
* fix(network): drop caller Host headers and refuse encoded slashes in path rules ([#2869](https://github.com/everruns/bashkit/pull/2869)) by @chaliy
* fix(python): mark the Monty fork edits that turned main red ([#2865](https://github.com/everruns/bashkit/pull/2865)) by @chaliy
* chore(python): CI check that the Monty forks drift only at marked edits ([#2861](https://github.com/everruns/bashkit/pull/2861)) by @chaliy
* fix(python): stop shared-graph repr/compare outliving the time limit ([#2857](https://github.com/everruns/bashkit/pull/2857)) by @chaliy
* test(rg): warm up rg before measuring its bounded-memory walk ([#2862](https://github.com/everruns/bashkit/pull/2862)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 2 updates ([#2859](https://github.com/everruns/bashkit/pull/2859)) by @app/dependabot
* fix(python): multi-tenant stress for Monty python3; bound wall-clock time across host calls ([#2855](https://github.com/everruns/bashkit/pull/2855)) by @chaliy
* fix(rg): search each file as it is read instead of holding every file's text ([#2856](https://github.com/everruns/bashkit/pull/2856)) by @chaliy
* fix(deps): drop the versioning-strategy cargo rejects; commit fixture lockfiles ([#2854](https://github.com/everruns/bashkit/pull/2854)) by @chaliy
* test(python): fuzz the forked Monty python3 nightly ([#2853](https://github.com/everruns/bashkit/pull/2853)) by @chaliy
* fix(deps): make the weekly Dependabot cargo jobs runnable again ([#2852](https://github.com/everruns/bashkit/pull/2852)) by @chaliy
* chore(knowledge): list monty fork crates in trusted publishing check ([#2849](https://github.com/everruns/bashkit/pull/2849)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 3 updates ([#2846](https://github.com/everruns/bashkit/pull/2846)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 2 updates ([#2845](https://github.com/everruns/bashkit/pull/2845)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 2 updates ([#2844](https://github.com/everruns/bashkit/pull/2844)) by @app/dependabot
* chore(deps): bump @langchain/core from 1.3.2 to 1.3.3 in /crates/bashkit-js in the js-npm group ([#2843](https://github.com/everruns/bashkit/pull/2843)) by @app/dependabot
* feat(python): upgrade embedded Monty to 1.4.0 with per-VM memory metering ([#2842](https://github.com/everruns/bashkit/pull/2842)) by @chaliy
* fix(fs): follow final link under linked dirs; slash keys for implicit parents ([#2841](https://github.com/everruns/bashkit/pull/2841)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.88.1 to 2.89.1 in the github-actions group ([#2840](https://github.com/everruns/bashkit/pull/2840)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 4 updates ([#2839](https://github.com/everruns/bashkit/pull/2839)) by @app/dependabot
* chore(deps): bump langgraph from 1.2.18 to 1.2.19 in /examples/docs-grep-agent in the docs-grep-agent-uv group ([#2838](https://github.com/everruns/bashkit/pull/2838)) by @app/dependabot
* chore(deps): bump wrangler from 4.156.0 to 4.156.1 in /site in the site-npm group ([#2837](https://github.com/everruns/bashkit/pull/2837)) by @app/dependabot
* chore(deps): bump ava from 8.2.0 to 8.3.0 in /crates/bashkit-js in the js-npm group ([#2836](https://github.com/everruns/bashkit/pull/2836)) by @app/dependabot
* fix(typescript): lift the per-call budget cap, exit 124 on timeout, guard deep nesting ([#2835](https://github.com/everruns/bashkit/pull/2835)) by @chaliy
* fix(python): re gate follow-ups: budget before parse, parser pinned with Monty ([#2834](https://github.com/everruns/bashkit/pull/2834)) by @chaliy
* fix(python): accurate LLM hint and exit 124 on Monty time limit ([#2833](https://github.com/everruns/bashkit/pull/2833)) by @chaliy
* fix(python): lift the ~95-call cap and stop echoing the final value ([#2832](https://github.com/everruns/bashkit/pull/2832)) by @chaliy
* fix(python): find blocked imports by parsing, not by line prefix ([#2831](https://github.com/everruns/bashkit/pull/2831)) by @chaliy
* docs: add "How can I support this project?" section to README ([#2828](https://github.com/everruns/bashkit/pull/2828)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.20.3...v0.21.0

## [0.20.3] - 2026-11-04

### Highlights

- **`markkit` and `fetchkit` builtins.** Opt-in `markkit` and `fetchkit` features register both tools with the same CLI as the standalone binaries. Files come from the VFS and every HTTP hop goes through the sandbox HTTP client; host-only flags fail closed ([#2803](https://github.com/everruns/bashkit/pull/2803)). Bumped to markkit 0.3.1 and fetchkit 0.7.1 for RUSTSEC-2026-0436 ([#2823](https://github.com/everruns/bashkit/pull/2823)).
- **Fewer round trips on remote filesystems.** Tree walkers (`rg`, `find`, `du`, `grep -r`, `tar`, `cp -r`, `ls -R`, `tree`) use a bounded bulk walk hook, trust `read_dir` metadata and stay within memory and entry budgets on remote backends ([#2816](https://github.com/everruns/bashkit/pull/2816), [#2819](https://github.com/everruns/bashkit/pull/2819), [#2820](https://github.com/everruns/bashkit/pull/2820), [#2821](https://github.com/everruns/bashkit/pull/2821)).
- **Execution output to a VFS file.** `Execution::output_file` writes combined output into a capped VFS file; Python `execute`/`execute_sync` accept `output_file`, and the Deep Agents backend offloads large output natively ([#2818](https://github.com/everruns/bashkit/pull/2818)).
- **Deep Agents backend improvements.** Per-call timeouts (`ExecOptions::timeout`, Python `timeout_seconds`) that can only tighten the configured limit, base64 binary reads, and structured file-operation error codes, plus a new integration guide ([#2817](https://github.com/everruns/bashkit/pull/2817), [#2824](https://github.com/everruns/bashkit/pull/2824)).
- **Python exit crash fixed.** A timed-out async callback no longer races interpreter finalization and aborts the process on CPython < 3.13 ([#2802](https://github.com/everruns/bashkit/pull/2802)).
- **crates.io trusted publishing.** Rust crates publish through GitHub OIDC instead of a stored token ([#2801](https://github.com/everruns/bashkit/pull/2801)).

### What's Changed

* chore(deps): bump russh to 0.65.0 and the napi group, with vet audits ([#2826](https://github.com/everruns/bashkit/pull/2826)) by @chaliy
* docs(python): add Deep Agents integration guide ([#2824](https://github.com/everruns/bashkit/pull/2824)) by @chaliy
* fix(deps): bump markkit to 0.3.1 and fetchkit to 0.7.1 for RUSTSEC-2026-0436 ([#2823](https://github.com/everruns/bashkit/pull/2823)) by @chaliy
* fix(fs): walk directories in path order so prefetch matches consumers ([#2821](https://github.com/everruns/bashkit/pull/2821)) by @chaliy
* test(fs): large-tree stress tests; stream rg's walk, cap ls at the stdout limit ([#2820](https://github.com/everruns/bashkit/pull/2820)) by @chaliy
* fix(builtins): list ls -R and tree through bounded bulk walk batches ([#2819](https://github.com/everruns/bashkit/pull/2819)) by @chaliy
* fix(fs): cut round trips and bound memory for tree walkers on remote backends ([#2816](https://github.com/everruns/bashkit/pull/2816)) by @chaliy
* feat: tee execution output to a VFS file; native capture offload for Deep Agents ([#2818](https://github.com/everruns/bashkit/pull/2818)) by @chaliy
* feat(python): per-call timeout and multimodal reads for the Deep Agents backend ([#2817](https://github.com/everruns/bashkit/pull/2817)) by @chaliy
* feat(builtins): add markkit and fetchkit builtins with the upstream CLI ([#2803](https://github.com/everruns/bashkit/pull/2803)) by @chaliy
* chore(deps): bump the examples-npm group across 1 directory with 6 updates ([#2812](https://github.com/everruns/bashkit/pull/2812)) by @app/dependabot
* chore(ci): bump the github-actions group with 2 updates ([#2811](https://github.com/everruns/bashkit/pull/2811)) by @app/dependabot
* chore(deps): bump fancy-regex to 0.20.0 across all three lockfiles ([#2813](https://github.com/everruns/bashkit/pull/2813)) by @chaliy
* chore(deps): bump the js-npm group in /crates/bashkit-js with 5 updates ([#2809](https://github.com/everruns/bashkit/pull/2809)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 4 updates ([#2808](https://github.com/everruns/bashkit/pull/2808)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 3 updates ([#2807](https://github.com/everruns/bashkit/pull/2807)) by @app/dependabot
* chore(builtins): sync uutils/coreutils argument surfaces and vendored modules ([#2805](https://github.com/everruns/bashkit/pull/2805)) by @chaliy
* ci: pin nightly jobs to nightly-2026-10-30 ([#2804](https://github.com/everruns/bashkit/pull/2804)) by @chaliy
* fix(python): drain abandoned callback dispatch before interpreter exit ([#2802](https://github.com/everruns/bashkit/pull/2802)) by @chaliy
* ci(release): use crates.io trusted publishing ([#2801](https://github.com/everruns/bashkit/pull/2801)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.20.2...v0.20.3

## [0.20.2] - 2026-10-30

### Highlights

- **Patched CPython sandbox engine.** Wasmtime 48.0.8 addresses RUSTSEC-2026-0422, RUSTSEC-2026-0423 and RUSTSEC-2026-0424; the embedded CPython artifact is rebuilt with the same exact engine version ([#2798](https://github.com/everruns/bashkit/pull/2798)).
- **Signed Windows Python wheels.** Windows native modules receive Authenticode signatures and timestamps, verified before the final wheel is tested and published ([#2799](https://github.com/everruns/bashkit/pull/2799)).
- **Binary-safe HTTP output.** curl downloads and curl/wget stdout preserve bytes through redirections and pipelines, including compressed responses ([#2778](https://github.com/everruns/bashkit/pull/2778)).
- **Correct directory-content copies.** `cp -r source/. destination` copies contents into an existing destination without adding a source-directory layer ([#2796](https://github.com/everruns/bashkit/pull/2796)).

### What's Changed

* chore(python): sign Windows release wheels with Authenticode ([#2799](https://github.com/everruns/bashkit/pull/2799)) by @chaliy
* Fix Wasmtime security advisories ([#2798](https://github.com/everruns/bashkit/pull/2798)) by @chaliy
* fix(testing): render the diagnostic slot in the fuzz echo gate ([#2797](https://github.com/everruns/bashkit/pull/2797)) by @chaliy
* fix(cp): preserve directory-dot contents operands ([#2796](https://github.com/everruns/bashkit/pull/2796)) by @chaliy
* ci(npm): re-publish an existing release tag via a tag input ([#2794](https://github.com/everruns/bashkit/pull/2794)) by @chaliy
* fix(deps): clear the seroval script-injection advisories in the site lockfile ([#2795](https://github.com/everruns/bashkit/pull/2795)) by @chaliy
* chore(python): document Smart App Control workaround and reproduction ([#2793](https://github.com/everruns/bashkit/pull/2793)) by @chaliy
* chore(deps): bump the rust-dependencies group and record its vet audits ([#2792](https://github.com/everruns/bashkit/pull/2792)) by @chaliy
* ci(npm): publish via npm trusted publishing (GitHub OIDC) ([#2791](https://github.com/everruns/bashkit/pull/2791)) by @chaliy
* chore(deps): bump vt100 to 0.18 and migrate the NonZero screen API ([#2789](https://github.com/everruns/bashkit/pull/2789)) by @chaliy
* fix(ci): retry the Rosetta cross build through toolchain segfaults ([#2788](https://github.com/everruns/bashkit/pull/2788)) by @chaliy
* chore(ci): bump the github-actions group across 1 directory with 4 updates ([#2787](https://github.com/everruns/bashkit/pull/2787)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 7 updates ([#2785](https://github.com/everruns/bashkit/pull/2785)) by @app/dependabot
* fix(js): size the host-callback timeout for the slowest shipped lane ([#2780](https://github.com/everruns/bashkit/pull/2780)) by @chaliy
* chore(deps): bump the fuzz-dependencies group in /crates/bashkit/fuzz with 3 updates ([#2784](https://github.com/everruns/bashkit/pull/2784)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 4 updates ([#2783](https://github.com/everruns/bashkit/pull/2783)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 2 updates ([#2782](https://github.com/everruns/bashkit/pull/2782)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 4 updates ([#2781](https://github.com/everruns/bashkit/pull/2781)) by @app/dependabot
* chore(builtins): sync uutils/coreutils argument surfaces and vendored modules ([#2779](https://github.com/everruns/bashkit/pull/2779)) by @chaliy
* fix(http): preserve binary download and stream output ([#2778](https://github.com/everruns/bashkit/pull/2778)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.20.1...v0.20.2

## [0.20.1] - 2026-10-25

### Highlights

- **Windows CPython builds.** The embedded CPython module uses a plain static slice on Windows and caches a 64 KiB-aligned copy at runtime, avoiding the Rust compiler trap when generating Windows COFF objects. Python and the hosted integration catalog remain available ([#2777](https://github.com/everruns/bashkit/pull/2777)).
- **Complete npm runtime files.** The npm publish artifact includes `runtime-functions.js` and its declarations so importing the package succeeds ([#2776](https://github.com/everruns/bashkit/pull/2776)).

### What's Changed

- fix(cpython): avoid unsupported over-aligned statics on Windows (EVE-1311).
- fix(release): ship runtime-functions.js in the npm publish artifact ([#2776](https://github.com/everruns/bashkit/pull/2776)).

## [0.20.0] - 2026-10-25

### Highlights

- **Live command I/O and async output sinks.** Rust, Python, JavaScript, C and browser WASM consumers can stream command input/output while preserving shell routing and execution budgets ([#2741](https://github.com/everruns/bashkit/pull/2741), [#2749](https://github.com/everruns/bashkit/pull/2749)).
- **Host functions for embedded runtimes.** Python and TypeScript scripts can call application-provided functions across native and browser bindings ([#2739](https://github.com/everruns/bashkit/pull/2739), [#2740](https://github.com/everruns/bashkit/pull/2740), [#2742](https://github.com/everruns/bashkit/pull/2742), [#2743](https://github.com/everruns/bashkit/pull/2743)).
- **Security updates across runtime graphs.** Wasmtime 48.0.7, patched TLS validation/root bundles, Tokio 1.53.3 in the standalone Hyperlight guest, constant-time crypto fixes and supported Node security patches are included in the release source/build recipes. Unsoundness findings now fail every Cargo lockfile audit ([#2767](https://github.com/everruns/bashkit/pull/2767), [#2768](https://github.com/everruns/bashkit/pull/2768), [#2772](https://github.com/everruns/bashkit/pull/2772), [#2773](https://github.com/everruns/bashkit/pull/2773), [#2774](https://github.com/everruns/bashkit/pull/2774)).
- **Optional runtime warm-up.** Embedders can initialize feature-enabled runtimes before serving requests with `warm_up()` ([#2750](https://github.com/everruns/bashkit/pull/2750)).

**Breaking Rust API change:** the static-analysis enum `analysis::CommandContext` is now `analysis::CommandPlacement`. Before: `use bashkit::analysis::CommandContext;` and `CommandContext::Direct`. After: `use bashkit::analysis::CommandPlacement;` and `CommandPlacement::Direct`. Update annotations for `AnalyzedCommand.context` accordingly. The root `bashkit::CommandContext` now describes a live host-command invocation; it is not the analysis enum. Serialized `context` field names and values remain unchanged. See the [streaming guide](https://github.com/everruns/bashkit/blob/v0.20.0/docs/streaming.md) ([#2741](https://github.com/everruns/bashkit/pull/2741)).

**Remaining dependency caveats:** optional SSH still uses RSA affected by Marvin (RUSTSEC-2023-0071); upstream has no published fix. Prefer Ed25519 to avoid RSA private-key operations. `atomic-polyfill` remains an unmaintained transitive dependency. Node is supplied by the embedding application: Node 18/20 compatibility does not imply security support; use a patched supported runtime. Downstream Rust applications should refresh their own lockfiles and rebuild. This release does not claim every dependency is vulnerability-free ([#2774](https://github.com/everruns/bashkit/pull/2774)).

### What's Changed

* fix(release): recover publication from immutable tags by @chaliy
* fix(builtins): track uucore quoting-style rename in printf shim ([#2738](https://github.com/everruns/bashkit/pull/2738)) by @chaliy
* feat(python): expose embedded runtime host functions to agent tools ([#2739](https://github.com/everruns/bashkit/pull/2739)) by @chaliy
* feat(js): add Python and TypeScript runtime host functions ([#2740](https://github.com/everruns/bashkit/pull/2740)) by @chaliy
* feat(capi): add Python and TypeScript runtime host functions ([#2742](https://github.com/everruns/bashkit/pull/2742)) by @chaliy
* feat(streaming): add live command I/O and async output sinks ([#2741](https://github.com/everruns/bashkit/pull/2741)) by @chaliy
* fix(capi): export runtime callbacks in Windows import libraries ([#2744](https://github.com/everruns/bashkit/pull/2744)) by @chaliy
* feat(wasm): add Python and TypeScript runtime host functions ([#2743](https://github.com/everruns/bashkit/pull/2743)) by @chaliy
* fix(ci): open a new coreutils drift PR when the previous one was closed ([#2745](https://github.com/everruns/bashkit/pull/2745)) by @chaliy
* chore(builtins): sync uutils/coreutils argument surfaces and vendored modules ([#2746](https://github.com/everruns/bashkit/pull/2746)) by @chaliy
* fix(testing): attribute fuzz canary echoes to the script that caused them ([#2747](https://github.com/everruns/bashkit/pull/2747)) by @chaliy
* fix(testing): keep killed CLI children out of tarpaulin's coverage merge ([#2748](https://github.com/everruns/bashkit/pull/2748)) by @chaliy
* fix(streaming): enforce budgets and preserve routed byte output ([#2749](https://github.com/everruns/bashkit/pull/2749)) by @chaliy
* feat(bashkit): add feature-gated warm_up() entry point ([#2750](https://github.com/everruns/bashkit/pull/2750)) by @chaliy
* fix(builtins): read od's generated args under either clap value type ([#2754](https://github.com/everruns/bashkit/pull/2754)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.87.28 to 2.87.29 in the github-actions group ([#2756](https://github.com/everruns/bashkit/pull/2756)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 3 updates ([#2751](https://github.com/everruns/bashkit/pull/2751)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 4 updates ([#2757](https://github.com/everruns/bashkit/pull/2757)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 4 updates ([#2752](https://github.com/everruns/bashkit/pull/2752)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 6 updates ([#2753](https://github.com/everruns/bashkit/pull/2753)) by @app/dependabot
* chore(deps): bump the fuzz-dependencies group in /crates/bashkit/fuzz with 2 updates ([#2755](https://github.com/everruns/bashkit/pull/2755)) by @app/dependabot
* chore(builtins): sync uutils/coreutils argument surfaces and vendored modules ([#2759](https://github.com/everruns/bashkit/pull/2759)) by @chaliy
* fix(ci): open coreutils drift PRs with a token permitted to create them ([#2760](https://github.com/everruns/bashkit/pull/2760)) by @chaliy
* chore(deps): land the safe rust-dependencies bumps and hold oxc at 0.117.x ([#2761](https://github.com/everruns/bashkit/pull/2761)) by @chaliy
* chore(deps): bump wrangler from 4.151.0 to 4.151.1 in /site in the site-npm group ([#2762](https://github.com/everruns/bashkit/pull/2762)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 2 updates ([#2763](https://github.com/everruns/bashkit/pull/2763)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 4 updates ([#2764](https://github.com/everruns/bashkit/pull/2764)) by @app/dependabot
* fix(deps): bump wasmtime to 48.0.7 for RUSTSEC-2026-0379 and -0378 ([#2767](https://github.com/everruns/bashkit/pull/2767)) by @chaliy
* fix(ci): unbreak main after the ubuntu-26.04 roll and the October advisories ([#2768](https://github.com/everruns/bashkit/pull/2768)) by @chaliy
* chore(deps): bump rustyline from 18.0.1 to 19.0.0 ([#2765](https://github.com/everruns/bashkit/pull/2765)) by @app/dependabot
* fix(builtins): read shuf's input range under either generated value type ([#2770](https://github.com/everruns/bashkit/pull/2770)) by @chaliy
* chore(builtins): sync uutils/coreutils argument surfaces and vendored modules ([#2771](https://github.com/everruns/bashkit/pull/2771)) by @chaliy
* fix(deps): clear the 2026-10-23 constant-time and npm advisories ([#2773](https://github.com/everruns/bashkit/pull/2773)) by @chaliy
* fix(ci): pin supported Node security patch versions ([#2772](https://github.com/everruns/bashkit/pull/2772)) by @chaliy
* fix(security): complete standalone runtime audits ([#2774](https://github.com/everruns/bashkit/pull/2774)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.19.0...v0.20.0

## [0.19.0] - 2026-10-15

### Highlights

- **Interactive terminals for applications and agents.** In-process terminals provide screen text, scrollback, input, interrupts, and editor/pager commands; Rust, Python, and JavaScript bindings expose the terminal alongside `TerminalTool` ([#2509](https://github.com/everruns/bashkit/pull/2509), [#2518](https://github.com/everruns/bashkit/pull/2518), [#2521](https://github.com/everruns/bashkit/pull/2521), [#2523](https://github.com/everruns/bashkit/pull/2523)).
- **Real CPython in the sandbox.** The opt-in `cpython` feature runs CPython 3.14 as `python3` through WebAssembly, with VFS access and HTTP routed through Bashkit's egress boundary. The existing lightweight Python runtime remains available ([#2515](https://github.com/everruns/bashkit/pull/2515), [#2568](https://github.com/everruns/bashkit/pull/2568)).
- **Broader shell and utility compatibility.** Concurrent pipelines and background jobs, a default root filesystem, symlink traversal, additional everyday commands, and GNU-oriented awk/coreutils behavior expand the scripts Bashkit can run ([#2524](https://github.com/everruns/bashkit/pull/2524), [#2525](https://github.com/everruns/bashkit/pull/2525), [#2526](https://github.com/everruns/bashkit/pull/2526), [#2527](https://github.com/everruns/bashkit/pull/2527), [#2541](https://github.com/everruns/bashkit/pull/2541), [#2583](https://github.com/everruns/bashkit/pull/2583)).
- **Resource and dependency hardening.** Expanded allocation, recursion, input, and output accounting makes resource refusals explicit across the interpreter and builtins; dependency updates address published advisories ([#2452](https://github.com/everruns/bashkit/pull/2452), [#2468](https://github.com/everruns/bashkit/pull/2468), [#2725](https://github.com/everruns/bashkit/pull/2725), [#2733](https://github.com/everruns/bashkit/pull/2733), [#2734](https://github.com/everruns/bashkit/pull/2734), [#2696](https://github.com/everruns/bashkit/pull/2696)).
- **Breaking change: ScriptedTool moves to its own package.** Rust callers replace `bashkit`'s `scripted_tool` feature and imports with `bashkit-scripted-tool = "0.19"` / `bashkit_scripted_tool`; replace `builder.tool_registry(registry)` with `registry.install(builder)`. Python imports move from `bashkit` to `bashkit.scripted`; JavaScript imports move from `@everruns/bashkit` to `@everruns/bashkit/scripted`. See the [migration guide](https://github.com/everruns/bashkit/blob/v0.19.0/docs/migrating-scripted-tool.md) ([#2519](https://github.com/everruns/bashkit/pull/2519), [#2520](https://github.com/everruns/bashkit/pull/2520)).

### What's Changed

* fix(hextools): report a missing operand the way real od does ([#2438](https://github.com/everruns/bashkit/pull/2438)) by @chaliy
* fix(parser): keep `}` inside a word unless it stands alone ([#2439](https://github.com/everruns/bashkit/pull/2439)) by @chaliy
* fix(builtins): report unreadable operands with the real errno text ([#2440](https://github.com/everruns/bashkit/pull/2440)) by @chaliy
* fix(grep): send read diagnostics to stderr and exit 2 ([#2441](https://github.com/everruns/bashkit/pull/2441)) by @chaliy
* fix(grep): align with GNU grep and gate the spec suite against it ([#2442](https://github.com/everruns/bashkit/pull/2442)) by @chaliy
* fix(interpreter): terminate command-resolution diagnostics with a newline ([#2443](https://github.com/everruns/bashkit/pull/2443)) by @chaliy
* fix(head,tail): support GNU count forms (negative, suffixes, tail -c) ([#2449](https://github.com/everruns/bashkit/pull/2449)) by @chaliy
* fix(interpreter): read file for $(<file) and run redirect-only commands ([#2450](https://github.com/everruns/bashkit/pull/2450)) by @chaliy
* fix(awk): treat multi-char FS and split() separators as regexes ([#2451](https://github.com/everruns/bashkit/pull/2451)) by @chaliy
* fix(builtins): report resource caps instead of truncating silently ([#2452](https://github.com/everruns/bashkit/pull/2452)) by @chaliy
* fix(awk): cap string, field and variable memory growth ([#2453](https://github.com/everruns/bashkit/pull/2453)) by @chaliy
* fix(jq): meter live values so growth stops at a limit ([#2454](https://github.com/everruns/bashkit/pull/2454)) by @chaliy
* fix(awk): make expression format errors fatal ([#2458](https://github.com/everruns/bashkit/pull/2458)) by @chaliy
* fix(limits): bound shell recursion by host stack safety ([#2464](https://github.com/everruns/bashkit/pull/2464)) by @chaliy
* fix(limits): fail execution on rejected scalar assignment ([#2466](https://github.com/everruns/bashkit/pull/2466)) by @chaliy
* fix(release): drop unsupported forwarded CLI features ([#2461](https://github.com/everruns/bashkit/pull/2461)) by @chaliy
* fix(wasm): bound blocking sleep by execution timeout ([#2460](https://github.com/everruns/bashkit/pull/2460)) by @chaliy
* fix(python): bound Deep Agents VFS searches ([#2457](https://github.com/everruns/bashkit/pull/2457)) by @chaliy
* fix(sed): bound output growth during execution ([#2455](https://github.com/everruns/bashkit/pull/2455)) by @chaliy
* fix(limits): meter array contents against the variable byte budget ([#2468](https://github.com/everruns/bashkit/pull/2468)) by @chaliy
* fix(jq): bound recursive filter execution ([#2467](https://github.com/everruns/bashkit/pull/2467)) by @chaliy
* fix(interpreter): meter resource usage for `$(<file)` command substitutions ([#2469](https://github.com/everruns/bashkit/pull/2469)) by @chaliy
* test(jq): pin cap-test timeouts so sanitizer builds cannot race the deadline ([#2470](https://github.com/everruns/bashkit/pull/2470)) by @chaliy
* chore(deps): resync auxiliary workspace lockfiles with the workspace ([#2471](https://github.com/everruns/bashkit/pull/2471)) by @chaliy
* chore(deps): bump the site-npm group in /site with 3 updates ([#2472](https://github.com/everruns/bashkit/pull/2472)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 6 updates ([#2473](https://github.com/everruns/bashkit/pull/2473)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 4 updates ([#2474](https://github.com/everruns/bashkit/pull/2474)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 6 updates ([#2475](https://github.com/everruns/bashkit/pull/2475)) by @app/dependabot
* chore(ci): bump the github-actions group with 2 updates ([#2478](https://github.com/everruns/bashkit/pull/2478)) by @app/dependabot
* fix(deps): patch wasmtime for RUSTSEC-2026-0315 and RUSTSEC-2026-0316 ([#2486](https://github.com/everruns/bashkit/pull/2486)) by @chaliy
* fix(awk): meter reopened getline inputs ([#2479](https://github.com/everruns/bashkit/pull/2479)) by @chaliy
* fix(headtail): avoid line offset allocation ([#2480](https://github.com/everruns/bashkit/pull/2480)) by @chaliy
* fix(scripted-tool): sanitize custom builtin errors ([#2481](https://github.com/everruns/bashkit/pull/2481)) by @chaliy
* fix(changelog): parse asterisk bullets for stale PRs ([#2482](https://github.com/everruns/bashkit/pull/2482)) by @chaliy
* fix(realfs): protect Windows home mounts ([#2484](https://github.com/everruns/bashkit/pull/2484)) by @chaliy
* fix(python): reject read-only self mounts ([#2483](https://github.com/everruns/bashkit/pull/2483)) by @chaliy
* fix(grep): skip operands for quiet zero match limit ([#2485](https://github.com/everruns/bashkit/pull/2485)) by @chaliy
* chore(deps): bump turso_core from 0.8.0-pre.11 to 0.8.0-pre.13 ([#2477](https://github.com/everruns/bashkit/pull/2477)) by @app/dependabot
* chore(deps): bump the rust-dependencies group with 7 updates ([#2476](https://github.com/everruns/bashkit/pull/2476)) by @app/dependabot
* fix(grep): apply -m per file, as GNU does ([#2487](https://github.com/everruns/bashkit/pull/2487)) by @chaliy
* fix(deps): clear seven dependency advisories across npm and PyPI lockfiles ([#2488](https://github.com/everruns/bashkit/pull/2488)) by @chaliy
* fix(ci): scan npm and PyPI advisories beside cargo ([#2489](https://github.com/everruns/bashkit/pull/2489)) by @chaliy
* fix(deps): cover the python random-fs workspace in dependabot ([#2490](https://github.com/everruns/bashkit/pull/2490)) by @chaliy
* fix(deps): clear the three advisory clusters that turned nightly red ([#2498](https://github.com/everruns/bashkit/pull/2498)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.87.20 to 2.87.22 in the github-actions group ([#2497](https://github.com/everruns/bashkit/pull/2497)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 2 updates ([#2491](https://github.com/everruns/bashkit/pull/2491)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 4 updates ([#2494](https://github.com/everruns/bashkit/pull/2494)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 3 updates ([#2492](https://github.com/everruns/bashkit/pull/2492)) by @app/dependabot
* chore(deps): bump langchain from 1.4.2 to 1.4.3 in /examples/docs-grep-agent in the docs-grep-agent-uv group ([#2493](https://github.com/everruns/bashkit/pull/2493)) by @app/dependabot
* chore(deps): bump bigdecimal from 0.4.10 to 0.4.11 in the rust-dependencies group ([#2495](https://github.com/everruns/bashkit/pull/2495)) by @app/dependabot
* chore(deps): bump turso_core from 0.8.0-pre.14 to 0.8.0 ([#2496](https://github.com/everruns/bashkit/pull/2496)) by @app/dependabot
* fix(deps): unbreak nightly ASan, and clear the http-cache-semantics advisory ([#2499](https://github.com/everruns/bashkit/pull/2499)) by @chaliy
* chore(deps): bump @langchain/core from 1.2.13 to 1.2.14 in /crates/bashkit-js in the js-npm group ([#2500](https://github.com/everruns/bashkit/pull/2500)) by @app/dependabot
* chore(deps): bump wrangler from 4.143.0 to 4.145.0 in /site in the site-npm group ([#2501](https://github.com/everruns/bashkit/pull/2501)) by @app/dependabot
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 2 updates ([#2502](https://github.com/everruns/bashkit/pull/2502)) by @app/dependabot
* chore(deps): bump the examples-npm group across 1 directory with 5 updates ([#2503](https://github.com/everruns/bashkit/pull/2503)) by @app/dependabot
* fix(deps): clear the two advisories that turned the nightly scan red ([#2508](https://github.com/everruns/bashkit/pull/2508)) by @chaliy
* chore(deps): bump the js-npm group in /crates/bashkit-js with 2 updates ([#2506](https://github.com/everruns/bashkit/pull/2506)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 2 updates ([#2507](https://github.com/everruns/bashkit/pull/2507)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 4 updates ([#2505](https://github.com/everruns/bashkit/pull/2505)) by @app/dependabot
* fix(interpreter): field-split the command word so "$@" runs as a command ([#2510](https://github.com/everruns/bashkit/pull/2510)) by @chaliy
* fix(redirect): route /dev/stdout, /dev/stderr, /dev/fd/N to descriptors ([#2512](https://github.com/everruns/bashkit/pull/2512)) by @chaliy
* fix(parser): run commands before a later syntax error; quote/heredoc-aware $( ) end ([#2513](https://github.com/everruns/bashkit/pull/2513)) by @chaliy
* feat(terminal): in-process terminal with vi, less and more ([#2509](https://github.com/everruns/bashkit/pull/2509)) by @chaliy
* refactor(core): add public extension points for out-of-core tool layers ([#2511](https://github.com/everruns/bashkit/pull/2511)) by @chaliy
* feat(terminal): scrollback, command transcript and activity status ([#2517](https://github.com/everruns/bashkit/pull/2517)) by @chaliy
* feat(terminal): TerminalTool for LLM agents ([#2518](https://github.com/everruns/bashkit/pull/2518)) by @chaliy
* refactor(scripted-tool)!: move ToolDef layer into bashkit-scripted-tool crate ([#2519](https://github.com/everruns/bashkit/pull/2519)) by @chaliy
* refactor(bindings)!: move ScriptedTool to bashkit.scripted and @everruns/bashkit/scripted ([#2520](https://github.com/everruns/bashkit/pull/2520)) by @chaliy
* feat(python): bashkit.Terminal interactive terminal binding ([#2521](https://github.com/everruns/bashkit/pull/2521)) by @chaliy
* feat(js): expose in-process Terminal in the NAPI package ([#2523](https://github.com/everruns/bashkit/pull/2523)) by @chaliy
* fix: shell fidelity gaps ($arr, PATH, git init -q, extglob globs, printf %()T, /dev/stdin operands) ([#2514](https://github.com/everruns/bashkit/pull/2514)) by @chaliy
* feat(cpython): real CPython 3.14 as python3 in a WebAssembly sandbox ([#2515](https://github.com/everruns/bashkit/pull/2515)) by @chaliy
* feat(site): bashkit.sh /playground with an xterm.js terminal ([#2516](https://github.com/everruns/bashkit/pull/2516)) by @chaliy
* feat(builtins): GNU coreutils gaps (sha*sum, dd, env, find engine, ...) ([#2524](https://github.com/everruns/bashkit/pull/2524)) by @chaliy
* perf(cpython): immortal snapshot objects and C-side environ refresh ([#2534](https://github.com/everruns/bashkit/pull/2534)) by @chaliy
* feat(fs): default root filesystem (/etc, /proc, /usr/bin) ([#2525](https://github.com/everruns/bashkit/pull/2525)) by @chaliy
* perf(cpython): ship stdlib as bytecode, drop modules unusable in the guest ([#2535](https://github.com/everruns/bashkit/pull/2535)) by @chaliy
* feat(fs): follow symlinks inside the VFS ([#2526](https://github.com/everruns/bashkit/pull/2526)) by @chaliy
* feat(interpreter): run background jobs concurrently ([#2527](https://github.com/everruns/bashkit/pull/2527)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.87.22 to 2.87.24 in the github-actions group ([#2532](https://github.com/everruns/bashkit/pull/2532)) by @app/dependabot
* chore(deps): bump the site-npm group across 1 directory with 2 updates ([#2530](https://github.com/everruns/bashkit/pull/2530)) by @app/dependabot
* chore(deps): bump @langchain/langgraph from 1.4.18 to 1.4.19 in /examples in the examples-npm group across 1 directory ([#2529](https://github.com/everruns/bashkit/pull/2529)) by @app/dependabot
* feat(builtins): $SRANDOM, uuidgen, openssl rand ([#2533](https://github.com/everruns/bashkit/pull/2533)) by @chaliy
* chore(deps): bump the fuzz-dependencies group in /crates/bashkit/fuzz with 6 updates ([#2531](https://github.com/everruns/bashkit/pull/2531)) by @app/dependabot
* chore(deps): bump the rust-dependencies group across 1 directory with 6 updates ([#2522](https://github.com/everruns/bashkit/pull/2522)) by @app/dependabot
* feat(terminal): real Ctrl-C, wait_for regex, screen diff ([#2537](https://github.com/everruns/bashkit/pull/2537)) by @chaliy
* feat(site): Python startup on /benches, record CPython benches ([#2536](https://github.com/everruns/bashkit/pull/2536)) by @chaliy
* chore(deps): bump turso_core from 0.8.1 to 0.8.2-pre.2 ([#2528](https://github.com/everruns/bashkit/pull/2528)) by @app/dependabot
* feat(terminal): git commit without -m opens $EDITOR ([#2539](https://github.com/everruns/bashkit/pull/2539)) by @chaliy
* perf(cpython): lazy random seeding ([#2540](https://github.com/everruns/bashkit/pull/2540)) by @chaliy
* feat(terminal): read and select wait for typed input ([#2542](https://github.com/everruns/bashkit/pull/2542)) by @chaliy
* feat(cpython): opt-in native code (cpython-native) ([#2544](https://github.com/everruns/bashkit/pull/2544)) by @chaliy
* fix(interpreter): run pipeline stages as subshells ([#2538](https://github.com/everruns/bashkit/pull/2538)) by @chaliy
* feat(terminal): man builtin and live watch ([#2545](https://github.com/everruns/bashkit/pull/2545)) by @chaliy
* feat(interpreter): stream pipeline stages concurrently with SIGPIPE ([#2541](https://github.com/everruns/bashkit/pull/2541)) by @chaliy
* feat(terminal): nano editor builtin ([#2547](https://github.com/everruns/bashkit/pull/2547)) by @chaliy
* feat(terminal): multiple terminal sessions in TerminalTool ([#2548](https://github.com/everruns/bashkit/pull/2548)) by @chaliy
* feat(interpreter): real $SECONDS and /proc/sys/kernel/random/uuid ([#2543](https://github.com/everruns/bashkit/pull/2543)) by @chaliy
* fix(parser): backslash escapes after a quoted segment ([#2550](https://github.com/everruns/bashkit/pull/2550)) by @chaliy
* feat(builtins): add 21 missing everyday commands, fix N>file redirects ([#2546](https://github.com/everruns/bashkit/pull/2546)) by @chaliy
* fix(awk): newline continuation after control headers, regex operands ([#2554](https://github.com/everruns/bashkit/pull/2554)) by @chaliy
* fix(interpreter): bound nested bash/sh child shells ([#2549](https://github.com/everruns/bashkit/pull/2549)) by @chaliy
* feat(builtins): make, a GNU make subset run in the sandbox shell ([#2551](https://github.com/everruns/bashkit/pull/2551)) by @chaliy
* fix(builtins): option gaps from gap telemetry (tar, gzip -c, grep -I/-r paths, join -o, xargs -r) ([#2555](https://github.com/everruns/bashkit/pull/2555)) by @chaliy
* fix(parser): literal # mid-word and bash-style [[ =~ ]] regex operand ([#2553](https://github.com/everruns/bashkit/pull/2553)) by @chaliy
* feat(eval): gap telemetry from replayed agent sessions ([#2552](https://github.com/everruns/bashkit/pull/2552)) by @chaliy
* fix(parser): quotes and patterns inside ${...} operands ([#2556](https://github.com/everruns/bashkit/pull/2556)) by @chaliy
* fix(builtins): set -n stops execution, find -ls, tar strips leading / ([#2557](https://github.com/everruns/bashkit/pull/2557)) by @chaliy
* fix(arith): assign to array elements in ((...)), let and $((...)) ([#2558](https://github.com/everruns/bashkit/pull/2558)) by @chaliy
* fix(tar,ls): tar -P/-T/--, ls quoting styles (-b, -N, -Q, --quoting-style) ([#2559](https://github.com/everruns/bashkit/pull/2559)) by @chaliy
* feat(awk): run gawk, mawk and nawk as the awk builtin ([#2561](https://github.com/everruns/bashkit/pull/2561)) by @chaliy
* fix(builtins): usage errors fail the command, not the script ([#2560](https://github.com/everruns/bashkit/pull/2560)) by @chaliy
* fix(lexer): keep $'\x1e' and $'\x1f' bytes as data ([#2562](https://github.com/everruns/bashkit/pull/2562)) by @chaliy
* fix(parser): keep backslash-escaped $ literal in unquoted words ([#2563](https://github.com/everruns/bashkit/pull/2563)) by @chaliy
* fix(parser): keep quoted and escaped glob characters literal ([#2564](https://github.com/everruns/bashkit/pull/2564)) by @chaliy
* feat(cpython): HTTP from Python through bashkit egress ([#2568](https://github.com/everruns/bashkit/pull/2568)) by @chaliy
* fix(expansion): match ?, multi-star and lone * in ${x#pat} and ${x%pat} ([#2565](https://github.com/everruns/bashkit/pull/2565)) by @chaliy
* feat(cpython): own requests and httpx modules over the HTTP bridge ([#2572](https://github.com/everruns/bashkit/pull/2572)) by @chaliy
* feat(builtins): sudo and busybox run their command ([#2567](https://github.com/everruns/bashkit/pull/2567)) by @chaliy
* feat(cpython): xz snapshot, preload urllib.request and parsers, fix doctest ([#2573](https://github.com/everruns/bashkit/pull/2573)) by @chaliy
* feat(builtins): add pr ([#2571](https://github.com/everruns/bashkit/pull/2571)) by @chaliy
* fix(jq): keep object keys in input order ([#2577](https://github.com/everruns/bashkit/pull/2577)) by @chaliy
* fix(parser): case inside $( ) and [[ == [[:class:]] ]] patterns ([#2578](https://github.com/everruns/bashkit/pull/2578)) by @chaliy
* fix(interpreter): brace expansion before other expansions ([#2579](https://github.com/everruns/bashkit/pull/2579)) by @chaliy
* fix(expansion): pattern, case and transform operators on array elements ([#2576](https://github.com/everruns/bashkit/pull/2576)) by @chaliy
* feat(builtins): add fmt on the vendored uutils engine ([#2569](https://github.com/everruns/bashkit/pull/2569)) by @chaliy
* feat(interpreter): stream yes and seq into pipelines with SIGPIPE ([#2566](https://github.com/everruns/bashkit/pull/2566)) by @chaliy
* feat(rootfs): add /proc/self, /proc/1, /proc/uptime and /proc/mounts ([#2570](https://github.com/everruns/bashkit/pull/2570)) by @chaliy
* fix(builtins): shift status, ~+/~- tilde prefixes, shopt -o ([#2580](https://github.com/everruns/bashkit/pull/2580)) by @chaliy
* fix(parser): heredoc backslash escapes; read without -r ([#2581](https://github.com/everruns/bashkit/pull/2581)) by @chaliy
* feat(interpreter): stream cat through pipelines ([#2584](https://github.com/everruns/bashkit/pull/2584)) by @chaliy
* feat(cpython): drop low-use stdlib modules for agent scripts ([#2582](https://github.com/everruns/bashkit/pull/2582)) by @chaliy
* fix(network): classify NAT64/6to4 by embedded IPv4 and block reserved ranges ([#2574](https://github.com/everruns/bashkit/pull/2574)) by @chaliy
* test(spec): import 1,044 bash-verified cases from the BashBox test suite ([#2575](https://github.com/everruns/bashkit/pull/2575)) by @chaliy
* fix(interpreter): special params $0, $-, BASH_SUBSHELL, positional slices ([#2586](https://github.com/everruns/bashkit/pull/2586)) by @chaliy
* feat(awk): rewrite awk to match gawk 5.2 ([#2583](https://github.com/everruns/bashkit/pull/2583)) by @chaliy
* feat(builtins): stream grep and tr through pipelines ([#2587](https://github.com/everruns/bashkit/pull/2587)) by @chaliy
* fix(interpreter): set -e ignored contexts reach functions, subshells, $( ) ([#2590](https://github.com/everruns/bashkit/pull/2590)) by @chaliy
* fix(awk): visit for-in keys in gawk's storage order ([#2588](https://github.com/everruns/bashkit/pull/2588)) by @chaliy
* fix(parser): redirect and heredoc combos; function redirects stop streaming ([#2589](https://github.com/everruns/bashkit/pull/2589)) by @chaliy
* fix(builtins): getopts honors local OPTIND/OPTARG ([#2591](https://github.com/everruns/bashkit/pull/2591)) by @chaliy
* fix(jq): follow jq's input stream, per-file names and per-input errors ([#2592](https://github.com/everruns/bashkit/pull/2592)) by @chaliy
* fix(interpreter): exec >file redirects the shell's own output ([#2593](https://github.com/everruns/bashkit/pull/2593)) by @chaliy
* fix(jq): print numbers and value errors like jq ([#2595](https://github.com/everruns/bashkit/pull/2595)) by @chaliy
* fix(interpreter): expand array literals like command words ([#2594](https://github.com/everruns/bashkit/pull/2594)) by @chaliy
* fix(sed): GNU character escapes, -z joins, unreadable inputs and per-line loop budget ([#2600](https://github.com/everruns/bashkit/pull/2600)) by @chaliy
* fix(cli): exit 2 on syntax errors like bash ([#2598](https://github.com/everruns/bashkit/pull/2598)) by @chaliy
* fix(interpreter): eval syntax errors exit 2 with bash's line prefix ([#2596](https://github.com/everruns/bashkit/pull/2596)) by @chaliy
* fix(jq): null-path assignment, array growth, join, scan groups, from_entries and tostream like jq ([#2602](https://github.com/everruns/bashkit/pull/2602)) by @chaliy
* fix(interpreter): toggle case, prefix-name splitting, mapfile options ([#2601](https://github.com/everruns/bashkit/pull/2601)) by @chaliy
* feat(jq): halt/debug inside the command, -a/--raw-output0/--seq/--stream, $__loc__, ?// and date/base64 fixes ([#2606](https://github.com/everruns/bashkit/pull/2606)) by @chaliy
* fix(parser): [[ a < b ]] compares strings, not a redirection ([#2603](https://github.com/everruns/bashkit/pull/2603)) by @chaliy
* fix(builtins): GNU parity for sort, xargs, nl, fold, od, du and 20 more coreutils (166 BashBox cases) ([#2585](https://github.com/everruns/bashkit/pull/2585)) by @chaliy
* feat(parser): print function bodies like bash and close BashBox parser gaps (45 cases) ([#2599](https://github.com/everruns/bashkit/pull/2599)) by @chaliy
* fix(grep): match GNU grep 3.11 output, options and POSIX regex dialects ([#2609](https://github.com/everruns/bashkit/pull/2609)) by @chaliy
* fix(interpreter): arithmetic errors report and fail instead of giving 0 ([#2604](https://github.com/everruns/bashkit/pull/2604)) by @chaliy
* fix(parser): accept {arr[i]} as an fd-variable redirect ([#2605](https://github.com/everruns/bashkit/pull/2605)) by @chaliy
* test: Debian-oracle scoreboard in CI with per-tool floors (+ sed -f regression it caught) ([#2614](https://github.com/everruns/bashkit/pull/2614)) by @chaliy
* fix(declare): bash declaration engine, locals, attributes and set options (105 BashBox cases) ([#2597](https://github.com/everruns/bashkit/pull/2597)) by @chaliy
* test(spec): unset scope cases from the bash oracle ([#2607](https://github.com/everruns/bashkit/pull/2607)) by @chaliy
* test: bash-parity oracle scoreboard with recorded real-bash output ([#2618](https://github.com/everruns/bashkit/pull/2618)) by @chaliy
* fix(parser): {arr[i]} is an fd variable in every redirect position ([#2617](https://github.com/everruns/bashkit/pull/2617)) by @chaliy
* fix(builtins): return, unset -v and read reject bad arguments ([#2613](https://github.com/everruns/bashkit/pull/2613)) by @chaliy
* fix(interpreter): exec N>&- closes the descriptor for real ([#2610](https://github.com/everruns/bashkit/pull/2610)) by @chaliy
* fix(grep): bound recursive searches and skip directory cycles ([#2619](https://github.com/everruns/bashkit/pull/2619)) by @chaliy
* fix(jq): bound stream event traversal and allocation ([#2621](https://github.com/everruns/bashkit/pull/2621)) by @chaliy
* feat(interpreter): deliver signals the shell sends itself ([#2608](https://github.com/everruns/bashkit/pull/2608)) by @chaliy
* test(cpython): bashkit snapshot round-trips python3 output ([#2623](https://github.com/everruns/bashkit/pull/2623)) by @chaliy
* fix(interpreter): named file descriptors ({var}>file) and <> like bash ([#2624](https://github.com/everruns/bashkit/pull/2624)) by @chaliy
* fix(interpreter): redirection errors read like bash ([#2611](https://github.com/everruns/bashkit/pull/2611)) by @chaliy
* fix(od): bound row widths and budget output growth ([#2620](https://github.com/everruns/bashkit/pull/2620)) by @chaliy
* fix(builtins): xargs and empty pipes give stdin at EOF; printf %q keeps UTF-8 text ([#2628](https://github.com/everruns/bashkit/pull/2628)) by @chaliy
* fix(builtins): test and [ reject the operands bash rejects ([#2612](https://github.com/everruns/bashkit/pull/2612)) by @chaliy
* test(bash-oracle): drop cases that measure the host, not bash ([#2625](https://github.com/everruns/bashkit/pull/2625)) by @chaliy
* fix(interpreter): ${v@a} prints every attribute letter ([#2626](https://github.com/everruns/bashkit/pull/2626)) by @chaliy
* fix(interpreter): loop/return scoping, trap listings, [[ ]] operands and builtin parity from the BashBox corpus ([#2629](https://github.com/everruns/bashkit/pull/2629)) by @chaliy
* fix(interpreter): ${#v} counts bytes under the C locale ([#2627](https://github.com/everruns/bashkit/pull/2627)) by @chaliy
* fix(interpreter): exec inside a subshell redirects the subshell ([#2615](https://github.com/everruns/bashkit/pull/2615)) by @chaliy
* feat(interpreter): child shells count SHLVL like bash ([#2622](https://github.com/everruns/bashkit/pull/2622)) by @chaliy
* fix(interpreter): ERR/RETURN trap scoping and N>&word redirects like bash ([#2631](https://github.com/everruns/bashkit/pull/2631)) by @chaliy
* fix(interpreter): extglob, nocasematch, globstar, substrings and $'...' quoting like bash ([#2632](https://github.com/everruns/bashkit/pull/2632)) by @chaliy
* fix(interpreter): diagnostics carry bash's "$0: line N:" prefix ([#2630](https://github.com/everruns/bashkit/pull/2630)) by @chaliy
* fix(builtins): printf -v, readonly assignment, quoted $@ fields and */ globs like bash ([#2633](https://github.com/everruns/bashkit/pull/2633)) by @chaliy
* fix(interpreter): route builtin, command-not-found and $(...) stderr like bash ([#2634](https://github.com/everruns/bashkit/pull/2634)) by @chaliy
* fix(interpreter): match bash stderr for set -x, syntax errors and TIMEFORMAT ([#2635](https://github.com/everruns/bashkit/pull/2635)) by @chaliy
* fix(interpreter): model bash fork suppression for $SHLVL ([#2636](https://github.com/everruns/bashkit/pull/2636)) by @chaliy
* fix(jq): make join linear in the number of elements ([#2637](https://github.com/everruns/bashkit/pull/2637)) by @chaliy
* fix(interpreter): run coprocesses concurrently over in-process pipes ([#2638](https://github.com/everruns/bashkit/pull/2638)) by @chaliy
* fix(interpreter): process substitution expands to /dev/fd/63 ([#2639](https://github.com/everruns/bashkit/pull/2639)) by @chaliy
* test(oils-spec): measure upstream Oils spec pass rate against real bash ([#2640](https://github.com/everruns/bashkit/pull/2640)) by @chaliy
* fix(interpreter): close Oils word-split, globignore, dbracket, cd and alias gaps ([#2641](https://github.com/everruns/bashkit/pull/2641)) by @chaliy
* feat(eval): repo-shaped workflow tasks with CI-checked reference solutions ([#2642](https://github.com/everruns/bashkit/pull/2642)) by @chaliy
* fix(interpreter): close Oils tilde, patsub, brace, loop and paren-ambiguity gaps ([#2643](https://github.com/everruns/bashkit/pull/2643)) by @chaliy
* fix(interpreter): close Oils type/hash, redirect, here-doc, shell-option and special-variable gaps ([#2644](https://github.com/everruns/bashkit/pull/2644)) by @chaliy
* fix(interpreter): close Oils debug-stack, temp-env, NUL, regex and builtin gaps ([#2645](https://github.com/everruns/bashkit/pull/2645)) by @chaliy
* fix(interpreter): fatal expansion errors, quoted empty words, line shifts and ENOTDIR like bash ([#2646](https://github.com/everruns/bashkit/pull/2646)) by @chaliy
* fix(interpreter): arrays, indirect expansion and DEBUG traps like bash ([#2647](https://github.com/everruns/bashkit/pull/2647)) by @chaliy
* feat(interpreter): history, fc, completion, bind, prompts and bash -i like bash ([#2648](https://github.com/everruns/bashkit/pull/2648)) by @chaliy
* test(interpreter): streaming regression for exec 2>&1 routing per list element ([#2649](https://github.com/everruns/bashkit/pull/2649)) by @chaliy
* fix(interpreter): close Oils long-tail spec gaps ([#2650](https://github.com/everruns/bashkit/pull/2650)) by @chaliy
* fix(parser): expand aliases per line and close final Oils spec gaps ([#2652](https://github.com/everruns/bashkit/pull/2652)) by @chaliy
* fix(hash): budget retained command paths ([#2651](https://github.com/everruns/bashkit/pull/2651)) by @chaliy
* fix(cd): bound CDPATH memory and traversal work ([#2654](https://github.com/everruns/bashkit/pull/2654)) by @chaliy
* fix: close remaining BashBox corpus gaps ([#2657](https://github.com/everruns/bashkit/pull/2657)) by @chaliy
* fix(interpreter): budget function definition metadata ([#2655](https://github.com/everruns/bashkit/pull/2655)) by @chaliy
* feat(eval): refresh LLM evals on 2026-10 lineup, add bashkit_hard eval, wire results into site ([#2658](https://github.com/everruns/bashkit/pull/2658)) by @chaliy
* fix(sed): fall back to direct write when hidden temp file is refused ([#2659](https://github.com/everruns/bashkit/pull/2659)) by @chaliy
* fix(jq): ignore unread invalid stdin under -n ([#2660](https://github.com/everruns/bashkit/pull/2660)) by @chaliy
* feat(eval): one tagged 88-task dataset with runtime tasks, plus bashkit_generate eval ([#2664](https://github.com/everruns/bashkit/pull/2664)) by @chaliy
* fix(interpreter): bound script text echoed into arithmetic diagnostics ([#2665](https://github.com/everruns/bashkit/pull/2665)) by @chaliy
* test(cpython): budget the crash-containment case for its real cost ([#2666](https://github.com/everruns/bashkit/pull/2666)) by @chaliy
* test(fuzz): skip arithmetic inputs the diagnostic would echo back ([#2667](https://github.com/everruns/bashkit/pull/2667)) by @chaliy
* fix(date): accept HH:MM date-times and zone suffixes in -d ([#2662](https://github.com/everruns/bashkit/pull/2662)) by @xmakro
* fix(date): read weekday names in -d instead of returning now ([#2663](https://github.com/everruns/bashkit/pull/2663)) by @xmakro
* fix(arithmetic): bound nested dollar expansion ([#2668](https://github.com/everruns/bashkit/pull/2668)) by @chaliy
* test(security): lock in bounded rejection of bare-negation conditional print ([#2669](https://github.com/everruns/bashkit/pull/2669)) by @chaliy
* fix(interpreter): budget pending array expansions ([#2670](https://github.com/everruns/bashkit/pull/2670)) by @chaliy
* fix(interpreter): bound recursive prompt expansion ([#2671](https://github.com/everruns/bashkit/pull/2671)) by @chaliy
* fix(parser): read a backquoted substitution after a quoted segment ([#2661](https://github.com/everruns/bashkit/pull/2661)) by @xmakro
* fix(indirect): truncate array target at first ] to stop operand recursion ([#2673](https://github.com/everruns/bashkit/pull/2673)) by @chaliy
* fix(indirect): preserve nested subscripts with a complete-reference boundary ([#2674](https://github.com/everruns/bashkit/pull/2674)) by @chaliy
* test(indirect): enforce real bounds in the hostile-cycle harness ([#2676](https://github.com/everruns/bashkit/pull/2676)) by @chaliy
* fix(parser): bound syntax diagnostic construction ([#2675](https://github.com/everruns/bashkit/pull/2675)) by @chaliy
* fix(tests): route argv regression through bounded CLI harness ([#2677](https://github.com/everruns/bashkit/pull/2677)) by @chaliy
* fix(interp): charge tilde expansion to the execution budget ([#2672](https://github.com/everruns/bashkit/pull/2672)) by @chaliy
* test(parser): assert full bounds contract in multiline-ARG0 regression ([#2680](https://github.com/everruns/bashkit/pull/2680)) by @chaliy
* fix(interpreter): bound re-entrant signal-trap delivery depth ([#2679](https://github.com/everruns/bashkit/pull/2679)) by @chaliy
* fix(tests): fail-closed bounded probe launcher with honest lifecycle ([#2681](https://github.com/everruns/bashkit/pull/2681)) by @chaliy
* test(harness): fail-closed lifecycle for bounded probe runner ([#2682](https://github.com/everruns/bashkit/pull/2682)) by @chaliy
* fix(interpreter): bound diagnostic prefix amplification ([#2653](https://github.com/everruns/bashkit/pull/2653)) by @chaliy
* test(harness): bounded join gate, reap seam, launcher-bound selftests ([#2683](https://github.com/everruns/bashkit/pull/2683)) by @chaliy
* test(harness): join completion gate, fault seams, launcher-bound selftests ([#2684](https://github.com/everruns/bashkit/pull/2684)) by @chaliy
* test(harness): parent cleanup, join gate, fault seams ([#2685](https://github.com/everruns/bashkit/pull/2685)) by @chaliy
* test(harness): same-handle gate proof, live fault fixtures, launcher receipts ([#2686](https://github.com/everruns/bashkit/pull/2686)) by @chaliy
* test(harness): single descendant cleanup, strict absence proof ([#2687](https://github.com/everruns/bashkit/pull/2687)) by @chaliy
* fix(security): bound tar lists and nested substitution parsing ([#2678](https://github.com/everruns/bashkit/pull/2678)) by @chaliy
* docs: state dedicated trap-nesting cap alongside shared ceiling ([#2690](https://github.com/everruns/bashkit/pull/2690)) by @chaliy
* fix(tests): resolve the spawned CLI binary without guessing cargo layout ([#2691](https://github.com/everruns/bashkit/pull/2691)) by @chaliy
* fix(arithmetic): budget expanded array keys before allocation ([#2689](https://github.com/everruns/bashkit/pull/2689)) by @chaliy
* fix(awk): bound field operand recursion ([#2693](https://github.com/everruns/bashkit/pull/2693)) by @chaliy
* fix(fmt): budget amplified output before allocation ([#2692](https://github.com/everruns/bashkit/pull/2692)) by @chaliy
* fix(pr): bound pagination allocations before growth ([#2694](https://github.com/everruns/bashkit/pull/2694)) by @chaliy
* test: add test for parameter expansion with command substitution ${VAR:-$(cmd)} ([#2695](https://github.com/everruns/bashkit/pull/2695)) by @chaliy
* test(harness): reaped receipt, readiness-gated faults, ownership proofs ([#2688](https://github.com/everruns/bashkit/pull/2688)) by @chaliy
* fix(jq): bound object-key/index error previews with capped rendering ([#2697](https://github.com/everruns/bashkit/pull/2697)) by @chaliy
* fix(sed): budget pattern/hold growth against live-intermediate limit ([#2698](https://github.com/everruns/bashkit/pull/2698)) by @chaliy
* fix(jq): abort error-preview traversal at budget instead of walking hostile values ([#2699](https://github.com/everruns/bashkit/pull/2699)) by @chaliy
* test(jq): fail-closed bounded fixture for error-preview regressions ([#2700](https://github.com/everruns/bashkit/pull/2700)) by @chaliy
* fix(tests): cap bounded-child RSS instead of address space ([#2701](https://github.com/everruns/bashkit/pull/2701)) by @chaliy
* chore(eval): add GPT-6.1 Sol and GPT-6 Luna to the 88-task and generate results ([#2703](https://github.com/everruns/bashkit/pull/2703)) by @chaliy
* fix(deps): replace archived YAML parser with maintained fork ([#2704](https://github.com/everruns/bashkit/pull/2704)) by @chaliy
* fix(join): budget generated output and synchronous work ([#2713](https://github.com/everruns/bashkit/pull/2713)) by @chaliy
* fix(dd): admit padded buffers before allocation ([#2714](https://github.com/everruns/bashkit/pull/2714)) by @chaliy
* chore(deps): bump the docs-grep-agent-uv group in /examples/docs-grep-agent with 4 updates ([#2712](https://github.com/everruns/bashkit/pull/2712)) by @app/dependabot
* chore(deps): bump the js-npm group in /crates/bashkit-js with 5 updates ([#2709](https://github.com/everruns/bashkit/pull/2709)) by @app/dependabot
* chore(deps): bump the examples-npm group across 2 directories with 6 updates ([#2710](https://github.com/everruns/bashkit/pull/2710)) by @app/dependabot
* chore(deps): bump the site-npm group in /site with 4 updates ([#2711](https://github.com/everruns/bashkit/pull/2711)) by @app/dependabot
* chore(ci): bump the github-actions group with 5 updates ([#2705](https://github.com/everruns/bashkit/pull/2705)) by @app/dependabot
* fix(ci): unbreak main and nightly, and close the dependabot wasmtime gap ([#2715](https://github.com/everruns/bashkit/pull/2715)) by @chaliy
* chore(deps): bump turso_core from 0.8.2 to 0.8.3 ([#2717](https://github.com/everruns/bashkit/pull/2717)) by @chaliy
* fix(ci): pin cargo-geiger where the action actually reads the version ([#2719](https://github.com/everruns/bashkit/pull/2719)) by @chaliy
* chore(deps): bump the rust-dependencies group with 6 updates ([#2720](https://github.com/everruns/bashkit/pull/2720)) by @chaliy
* chore(deps): bump prettier from 3.9.9 to 3.9.10 in /crates/bashkit-js in the js-npm group ([#2716](https://github.com/everruns/bashkit/pull/2716)) by @app/dependabot
* chore(deps): bump zeroize from 1.9.0 to 1.9.1 in /crates/bashkit/fuzz in the fuzz-dependencies group ([#2718](https://github.com/everruns/bashkit/pull/2718)) by @app/dependabot
* fix(make): admit substitution before allocation ([#2721](https://github.com/everruns/bashkit/pull/2721)) by @chaliy
* fix(interpreter): admit concurrent pipeline forks ([#2722](https://github.com/everruns/bashkit/pull/2722)) by @chaliy
* fix(fs): admit standard-stream capture before growth ([#2723](https://github.com/everruns/bashkit/pull/2723)) by @chaliy
* feat(python): enable Python and TypeScript in BashTool ([#2724](https://github.com/everruns/bashkit/pull/2724)) by @chaliy
* fix(deps): clear the 2026-10-14 wasmtime and rustls advisories ([#2725](https://github.com/everruns/bashkit/pull/2725)) by @chaliy
* chore(deps): bump zod from 4.6.5 to 4.6.6 in /crates/bashkit-js in the js-npm group ([#2726](https://github.com/everruns/bashkit/pull/2726)) by @app/dependabot
* chore(deps): bump zod from 4.6.5 to 4.6.6 in /examples in the examples-npm group across 1 directory ([#2728](https://github.com/everruns/bashkit/pull/2728)) by @app/dependabot
* chore(deps): bump serde_json from 1.0.151 to 1.0.154 in /crates/bashkit/fuzz in the fuzz-dependencies group ([#2727](https://github.com/everruns/bashkit/pull/2727)) by @app/dependabot
* chore(ci): bump taiki-e/install-action from 2.87.27 to 2.87.28 in the github-actions group ([#2730](https://github.com/everruns/bashkit/pull/2730)) by @app/dependabot
* chore(deps): bump the rust-dependencies group, with the audits it needs ([#2731](https://github.com/everruns/bashkit/pull/2731)) by @chaliy
* perf(wasm): reduce browser transfer size and verify package identity ([#2732](https://github.com/everruns/bashkit/pull/2732)) by @chaliy
* fix(arrays): release mapfile budgets and surface refusals ([#2733](https://github.com/everruns/bashkit/pull/2733)) by @chaliy
* fix(parser): unify indirect subscript consumption ([#2734](https://github.com/everruns/bashkit/pull/2734)) by @chaliy
* fix(interpreter): charge input budget for numbered input redirects ([#2696](https://github.com/everruns/bashkit/pull/2696)) by @chaliy

* fix(python): synchronize public package version with native and distribution metadata ([#2735](https://github.com/everruns/bashkit/pull/2735)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.18.2...v0.19.0

## [0.18.2] - 2026-09-22

### Highlights

- **`sed` is GNU-aligned.** The stream editor was rewritten after a differential audit against GNU sed 4.9 found 46 mismatches. It adds the missing commands (`y = l n N P D T z F r R w W`), GNU range-address semantics, `\U \L \u \l \E` case conversion, a real getopt (`-s`, `-z`, `-f`, `-l`, attached `-i.bak`), and it preserves a missing final newline. `-i` now writes atomically ([#2436](https://github.com/everruns/bashkit/pull/2436)).
- **Windows path fix.** VFS paths use forward slashes on every host ([#2435](https://github.com/everruns/bashkit/pull/2435)).
- **Release pipeline hardening.** npm publish verification now outlasts the registry cache ([#2426](https://github.com/everruns/bashkit/pull/2426)), and untrusted workflow code no longer receives the checkout token ([#2420](https://github.com/everruns/bashkit/pull/2420)).

### What's Changed

* fix(sed): GNU-align the stream editor and add the missing commands in [#2436](https://github.com/everruns/bashkit/pull/2436)
* chore(deps): bump the rust-dependencies group with 5 updates in [#2431](https://github.com/everruns/bashkit/pull/2431)
* chore(deps): bump the site-npm group in /site with 3 updates in [#2428](https://github.com/everruns/bashkit/pull/2428)
* chore(deps): bump langchain from 1.4.0 to 1.4.1 in /examples/docs-grep-agent in the docs-grep-agent-uv group in [#2430](https://github.com/everruns/bashkit/pull/2430)
* chore(deps): bump the examples-npm group across 1 directory with 4 updates in [#2432](https://github.com/everruns/bashkit/pull/2432)
* chore(deps): bump the js-npm group in /crates/bashkit-js with 5 updates in [#2429](https://github.com/everruns/bashkit/pull/2429)
* chore(deps): bump clap from 4.6.6 to 4.6.7 in /examples/hyperlight in the example-cargo group across 1 directory in [#2434](https://github.com/everruns/bashkit/pull/2434)
* chore(ci): bump the github-actions group with 2 updates in [#2433](https://github.com/everruns/bashkit/pull/2433)
* fix(fs): build VFS paths with forward slashes on every host in [#2435](https://github.com/everruns/bashkit/pull/2435)
* fix(ci): let npm publish verification outlast the registry cache in [#2426](https://github.com/everruns/bashkit/pull/2426)
* docs(readme): point computerwelt link to curiosity-ai org in [#2424](https://github.com/everruns/bashkit/pull/2424)
* test(bench): retry the stub-shell exec past ETXTBSY in [#2423](https://github.com/everruns/bashkit/pull/2423)
* test(ci): scope the broad-token probe to the injected token in [#2422](https://github.com/everruns/bashkit/pull/2422)
* fix(ci): un-quarantine the bun canary job in [#2421](https://github.com/everruns/bashkit/pull/2421)
* fix(ci): stop handing the checkout token to untrusted workflow code in [#2420](https://github.com/everruns/bashkit/pull/2420)

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.18.1...v0.18.2

## [0.18.1] - 2026-09-17

### Highlights

- **ScriptedTool builtins can now use clap.** `ScriptedToolBuilder::builtin(...)` registers a raw-argv builtin alongside `ToolDef` tools, so commands needing positionals, short flags, `--`, or parse-time required-argument checking work inside a `ScriptedTool` ([#2408](https://github.com/everruns/bashkit/pull/2408)).
- **Closed schemas reject unknown flags.** With `"additionalProperties": false`, an unrecognised flag is now an error naming the valid flags instead of a silently-dropped property, and clap output is stripped of ANSI codes ([#2408](https://github.com/everruns/bashkit/pull/2408)).

### What's Changed

* chore(deps): bump actions/download-artifact from 6 to 7 in [#2414](https://github.com/everruns/bashkit/pull/2414)
* chore(deps): bump actions/upload-artifact from 5 to 6 in [#2413](https://github.com/everruns/bashkit/pull/2413)
* chore(deps): bump pypa/gh-action-pypi-publish from 1.12.1 to 1.13.0 in [#2412](https://github.com/everruns/bashkit/pull/2412)
* chore(deps): bump actions/checkout from 5 to 6 in [#2411](https://github.com/everruns/bashkit/pull/2411)
* chore(deps): bump actions/setup-node from 5 to 6 in [#2410](https://github.com/everruns/bashkit/pull/2410)
* chore(deps): bump actions/setup-python from 5 to 6 in [#2409](https://github.com/everruns/bashkit/pull/2409)
* feat(scripted_tool): let ScriptedTool builtins use clap in [#2408](https://github.com/everruns/bashkit/pull/2408)
* chore(deps): bump github/codeql-action from 3 to 4 in [#2406](https://github.com/everruns/bashkit/pull/2406)
* chore(deps): bump pypa/cibuildwheel from 3.1 to 3.2 in [#2405](https://github.com/everruns/bashkit/pull/2405)
* chore(deps): bump actions/cache from 4 to 5 in [#2404](https://github.com/everruns/bashkit/pull/2404)
* chore(deps): bump ast-grep from 0.40.1 to 0.41.0 in [#2403](https://github.com/everruns/bashkit/pull/2403)
* chore(deps): bump the npm_and_yarn group with 2 updates in [#2402](https://github.com/everruns/bashkit/pull/2402)
* chore(deps): bump actions/stale from 9 to 10 in [#2401](https://github.com/everruns/bashkit/pull/2401)
* fix(docs-grep-agent): reject zero-context matches with a helpful error in [#2400](https://github.com/everruns/bashkit/pull/2400)
* fix(capi): make trybuild a dev-dependency with idiomatic assertions in [#2399](https://github.com/everruns/bashkit/pull/2399)
* chore(deps): bump astral-sh/setup-uv from 6 to 7 in [#2398](https://github.com/everruns/bashkit/pull/2398)
* chore(deps): bump crate-ci/typos from 1.35 to 1.36 in [#2397](https://github.com/everruns/bashkit/pull/2397)
* docs(eval): record variadic builtins limitation L30 in [#2395](https://github.com/everruns/bashkit/pull/2395)

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.18.0...v0.18.1

## [0.18.0] - 2026-09-10

### Highlights

- **Security hardening.** The Rust update takes `russh` 0.63.1 security fixes
  ([#2365](https://github.com/everruns/bashkit/pull/2365)), `sqlite` budgets account
  for work performed inside a single engine step (TM-SQL-014)
  ([#2369](https://github.com/everruns/bashkit/pull/2369)), the host-environment hole
  in builtins is closed
  ([#2385](https://github.com/everruns/bashkit/pull/2385)), and `tabled` 0.22 retires
  RUSTSEC-2026-0173
  ([#2379](https://github.com/everruns/bashkit/pull/2379)).
- **C ABI improvements.** The C ABI exposes host-directory mounts, bringing native
  embeddings to parity with other host bindings
  ([#2371](https://github.com/everruns/bashkit/pull/2371)).

### What's Changed

* fix(host-call): enforce the execution deadline while parked by @chaliy in #2349
* chore(ci): bump taiki-e/install-action from 2.86.3 to 2.86.5 in the github-actions group by @app/dependabot in #2354
* chore(deps): bump @langchain/core from 1.2.8 to 1.2.9 in /crates/bashkit-js in the js-npm group by @app/dependabot in #2350
* chore(deps): bump the site-npm group in /site with 3 updates by @app/dependabot in #2352
* chore(deps): bump the examples-npm group across 2 directories with 6 updates by @app/dependabot in #2353
* chore(deps): bump wasmtime from 47.0.4 to 48.0.0 in /examples/hyperlight/host in the example-cargo group across 1 directory by @app/dependabot in #2355
* chore(deps): bump turso_core from 0.8.0-pre.4 to 0.8.0-pre.7 by @chaliy in #2356
* chore(deps): move chacha20 off yanked 0.10.1 by @chaliy in #2357
* chore(security): record why the rsa advisory suppression stops matching by @app/claude in #2358
* chore(deps): bump the js-npm group in /crates/bashkit-js with 2 updates by @app/dependabot in #2359
* chore(deps): bump the site-npm group in /site with 3 updates by @app/dependabot in #2361
* chore(deps): bump the examples-npm group across 1 directory with 4 updates by @app/dependabot in #2362
* chore(ci): bump taiki-e/install-action from 2.86.5 to 2.87.0 in the github-actions group by @app/dependabot in #2363
* chore(deps): bump the example-cargo group across 2 directories with 3 updates by @app/dependabot in #2364
* fix(deps): bump rust-dependencies group, taking russh 0.63.1 security fixes by @chaliy in #2365
* fix(bindings): canonicalize runtime mount replay keys by @chaliy in #2366
* fix(sqlite): count work performed inside a single engine step (TM-SQL-014) by @chaliy in #2369
* fix(docs): render inline SVG diagrams correctly by @chaliy in #2368
* chore(bench): add vm-linux-x86_64 benchmark run 2026-09-02 by @chaliy in #2370
* feat(capi): expose host-directory mounts over the C ABI by @tersePrompts in #2371
* chore(maintenance): refresh dependencies and resolve security findings by @chaliy in #2378
* chore(deps): upgrade tabled to 0.22 and retire RUSTSEC-2026-0173 by @chaliy in #2379
* chore(ci): bump the github-actions group with 2 updates by @app/dependabot in #2383
* chore(deps): bump the example-cargo group across 1 directory with 3 updates by @app/dependabot in #2384
* chore(deps): bump the examples-npm group across 1 directory with 3 updates by @app/dependabot in #2382
* fix(builtins): sync uutils coreutils drift and close host-env hole by @chaliy in #2385
* chore(deps): stop dependabot reopening the unbuildable get-size2 bump by @chaliy in #2386
* docs(readme): add Java and Elixir community bindings by @chaliy in #2390
* fix(fs): set RealFs mtime with FILE_WRITE_ATTRIBUTES on Windows by @chaliy in #2391
* fix(awk): stop number lexer swallowing following +/- operators by @chaliy in #2392
* feat(bindings): add read-only filesystem mounts by @chaliy in #2393

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.17.1...v0.18.0

## [0.17.1] - 2026-08-22

### Highlights

- **The native npm package ships again.** `@everruns/bashkit` stalled at 0.16.0
  during the v0.17.0 release because the publish workflow tested Node 20 in
  ways CI no longer did; the release path and CI now agree, and a check fails
  when they drift apart again.

### Fixed

- The npm native package publishes again: `publish-js.yml` no longer runs the
  ava suites on Node 20, which ava 8 dropped support for. Node 20 keeps running
  the runtime-compat suite against the shipped binding, matching how `js.yml`
  already split them; that suite runs under `bash` so the Windows runner
  expands its glob, which Node 20 cannot do itself.
- The JS runtime-compat `mount and unmount` test mounts a real temporary
  directory instead of a hardcoded `/tmp`, so it passes on the Windows runners
  the release workflow tests on.

### Added

- `just check-workflow-parity` fails when a release workflow tests a runtime
  version CI does not, when a shared test suite is gated to more versions at
  release time than in CI, or when `dtolnay/rust-toolchain` pins disagree
  across workflows. This class of drift is otherwise invisible until a tag
  exists and part of the release has already published.

### Performance

- Ported coreutils builtins reuse pre-built clap `Command` definitions instead
  of rebuilding them per invocation
  ([#2347](https://github.com/everruns/bashkit/pull/2347)).

### What's Changed

* perf(builtins): cache pre-built clap Commands for ported coreutils builtins ([#2347](https://github.com/everruns/bashkit/pull/2347)) by @chaliy
* fix(test): mount a real temp dir in the JS runtime-compat suite ([#2346](https://github.com/everruns/bashkit/pull/2346)) by @chaliy
* fix(release): run the Node 20 compat suite under bash on Windows ([#2345](https://github.com/everruns/bashkit/pull/2345)) by @chaliy
* fix(release): unblock the npm native publish and catch release/CI matrix drift ([#2344](https://github.com/everruns/bashkit/pull/2344)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.17.0...v0.17.1

## [0.17.0] - 2026-08-22

### Highlights

- **Bashkit runs as a plain wasm component, with no JS engine and no WASI.**
  A component-model guest exposes shell execution over WIT, so hosts such as
  Hyperlight micro-VMs can embed the interpreter without shipping a JavaScript
  runtime or a WASI implementation, and `bashkit` now builds cleanly for WASI
  targets under CI coverage
  ([#2311](https://github.com/everruns/bashkit/pull/2311),
  [#2310](https://github.com/everruns/bashkit/pull/2310)).
- **Untrusted input costs bounded work everywhere it is parsed.** Script
  analysis, zip archive buffers, pipeline stderr aggregation, real-filesystem
  appends, snapshot chunk expansion, C ABI script intake, and CLI host stdin
  reads now charge or cap resources before allocating or blocking
  ([#2333](https://github.com/everruns/bashkit/pull/2333),
  [#2330](https://github.com/everruns/bashkit/pull/2330),
  [#2326](https://github.com/everruns/bashkit/pull/2326),
  [#2327](https://github.com/everruns/bashkit/pull/2327),
  [#2282](https://github.com/everruns/bashkit/pull/2282),
  [#2334](https://github.com/everruns/bashkit/pull/2334),
  [#2335](https://github.com/everruns/bashkit/pull/2335)).
- **Sandbox escapes closed at the host boundary.** The host bridge no longer
  interpolates into a shell, `HostMounts` normalizes VFS paths before mapping,
  backend symlink reads are refused, YAML aliases are rejected before parsing,
  and arithmetic command substitutions are flagged by static analysis
  ([#2337](https://github.com/everruns/bashkit/pull/2337),
  [#2281](https://github.com/everruns/bashkit/pull/2281),
  [#2279](https://github.com/everruns/bashkit/pull/2279),
  [#2280](https://github.com/everruns/bashkit/pull/2280),
  [#2283](https://github.com/everruns/bashkit/pull/2283)).
- **The always-on dependency graph is 21 crates smaller and the browser wasm
  bundle 911 KB lighter.** Timezone data moved behind a default-on `tzdata`
  feature, the ICU4X stack pulled in by `url` is gone, and `date` fails loudly
  instead of silently formatting a named zone as UTC when `tzdata` is off
  ([#2321](https://github.com/everruns/bashkit/pull/2321)).
- **Every cargo lockfile in the tree is audited, clearing 16 wasmtime
  advisories plus the fuzz lockfile gap** and the outstanding npm advisories in
  the example and site lockfiles
  ([#2340](https://github.com/everruns/bashkit/pull/2340),
  [#2293](https://github.com/everruns/bashkit/pull/2293),
  [#2285](https://github.com/everruns/bashkit/pull/2285),
  [#2284](https://github.com/everruns/bashkit/pull/2284)).

### Breaking Changes

- **`http_client` no longer implies a rustls crypto backend.** Pick `ring`
  (previous behavior, enabled by default) or `aws-lc-rs` for a FIPS-capable
  backend. Enabling `http_client` with neither is a compile error. Only
  consumers building with `--no-default-features` need to act.

  Before:

  ```toml
  bashkit = { default-features = false, features = ["http_client"] }
  ```

  After:

  ```toml
  bashkit = { default-features = false, features = ["http_client", "ring"] }
  ```

- **Timezone data is behind the `tzdata` feature.** It is on by default, so
  default builds are unchanged. Builds with `--no-default-features` that use
  `TZ=<named zone>` must add `tzdata`; without it `date` reports that it cannot
  honour the zone and exits 1 rather than returning a plausible-looking UTC
  time.

- **Non-ASCII domain names are rejected rather than normalized.** Pinning
  `idna_adapter` drops UTS 46 normalization, which removes the homograph and
  punycode-confusion class from allowlist matching. Hosts that relied on
  internationalized domain names in HTTP allowlists must supply their punycode
  form.

### What's Changed

* chore(deps): bump wit-bindgen from 0.51.0 to 0.60.0 in /examples/hyperlight in the example-cargo group across 1 directory ([#2342](https://github.com/everruns/bashkit/pull/2342)) by @dependabot
* chore(deps): bump the examples-npm group across 1 directory with 2 updates ([#2341](https://github.com/everruns/bashkit/pull/2341)) by @dependabot
* fix(deps): clear 16 wasmtime advisories and audit every cargo lockfile ([#2340](https://github.com/everruns/bashkit/pull/2340)) by @chaliy
* chore(deps): bump ava to 8.0.1 and oxlint to 1.79.0 in bashkit-js ([#2339](https://github.com/everruns/bashkit/pull/2339)) by @chaliy
* fix(justfile): invoke bashkit-cli the way the CLI parses args ([#2338](https://github.com/everruns/bashkit/pull/2338)) by @chaliy
* fix(security): prevent host bridge shell injection ([#2337](https://github.com/everruns/bashkit/pull/2337)) by @chaliy
* fix(docs): keep dependency scan line-local ([#2336](https://github.com/everruns/bashkit/pull/2336)) by @chaliy
* fix(cli): bound host stdin reads by execution timeout ([#2335](https://github.com/everruns/bashkit/pull/2335)) by @chaliy
* fix(c-api): reject oversized scripts before UTF-8 validation ([#2334](https://github.com/everruns/bashkit/pull/2334)) by @chaliy
* fix(analysis): bound command validation work to prevent CPU amplification ([#2333](https://github.com/everruns/bashkit/pull/2333)) by @chaliy
* fix(tools): enforce referenced input schemas ([#2332](https://github.com/everruns/bashkit/pull/2332)) by @chaliy
* fix(streams): consume binary lines by byte offset ([#2331](https://github.com/everruns/bashkit/pull/2331)) by @chaliy
* fix(zip): budget archive buffers before allocation ([#2330](https://github.com/everruns/bashkit/pull/2330)) by @chaliy
* fix(interpreter): contain CommandResolver panics ([#2328](https://github.com/everruns/bashkit/pull/2328)) by @chaliy
* fix(realfs): bound append memory usage by streaming into staging ([#2327](https://github.com/everruns/bashkit/pull/2327)) by @chaliy
* fix(interpreter): bound pipeline stderr aggregation ([#2326](https://github.com/everruns/bashkit/pull/2326)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.86.1 to 2.86.3 in the github-actions group ([#2325](https://github.com/everruns/bashkit/pull/2325)) by @dependabot
* chore(deps): bump ai from 7.0.66 to 7.0.67 in /examples in the examples-npm group across 1 directory ([#2324](https://github.com/everruns/bashkit/pull/2324)) by @dependabot
* chore(deps): bump the site-npm group in /site with 3 updates ([#2323](https://github.com/everruns/bashkit/pull/2323)) by @dependabot
* chore(deps): trim always-on dependency graph, gate chrono-tz behind tzdata ([#2321](https://github.com/everruns/bashkit/pull/2321)) by @chaliy
* fix(testing): match shell echoes the shell actually produces ([#2320](https://github.com/everruns/bashkit/pull/2320)) by @chaliy
* fix(redirect): report redirection failures with bash's strerror wording ([#2319](https://github.com/everruns/bashkit/pull/2319)) by @chaliy
* fix(deps): pin a pnpm release cooldown so dependabot npm runs stop failing ([#2318](https://github.com/everruns/bashkit/pull/2318)) by @chaliy
* feat(http): make the rustls crypto backend a feature ([#2317](https://github.com/everruns/bashkit/pull/2317)) by @chaliy
* fix(examples): pin vite exactly and run the browser example's tests in CI ([#2316](https://github.com/everruns/bashkit/pull/2316)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.85.13 to 2.86.1 ([#2315](https://github.com/everruns/bashkit/pull/2315)) by @dependabot
* fix(ci): install a pinned wasm-opt instead of apt, and bound the wasm jobs ([#2314](https://github.com/everruns/bashkit/pull/2314)) by @chaliy
* chore(deps): bump vite from 6.4.3 to 8.2.1 in /examples/browser ([#2313](https://github.com/everruns/bashkit/pull/2313)) by @dependabot
* chore(deps): add dependabot version updates for the five npm lockfiles ([#2312](https://github.com/everruns/bashkit/pull/2312)) by @chaliy
* feat(wasm): run bashkit as a wasm component with no JS and no WASI ([#2311](https://github.com/everruns/bashkit/pull/2311)) by @chaliy
* fix(builtins): compile bashkit for WASI targets + CI check for wasm32-wasip2 ([#2310](https://github.com/everruns/bashkit/pull/2310)) by @chaliy
* feat(coreutils-port): resolve uucore Fluent messages at port time ([#2309](https://github.com/everruns/bashkit/pull/2309)) by @chaliy
* chore(deps): update dependencies ([#2308](https://github.com/everruns/bashkit/pull/2308)) by @chaliy
* chore(ci): bump the github-actions group with 2 updates ([#2307](https://github.com/everruns/bashkit/pull/2307)) by @dependabot
* fix(sqlite): handle turso StepResult::Sleep and bump to 0.8.0-pre.4 ([#2306](https://github.com/everruns/bashkit/pull/2306)) by @chaliy
* chore(deps): bump russh to 0.62.6 ([#2305](https://github.com/everruns/bashkit/pull/2305)) by @chaliy
* docs: remove em-dashes and AI-tell wording from markdown prose ([#2304](https://github.com/everruns/bashkit/pull/2304)) by @chaliy
* chore(ci): bump the github-actions group with 2 updates ([#2303](https://github.com/everruns/bashkit/pull/2303)) by @dependabot
* chore(deps): hold monty at 0.0.19 — 0.0.21 silently disables max_memory ([#2300](https://github.com/everruns/bashkit/pull/2300)) by @chaliy
* chore(deps): bump the rust-dependencies group with 5 updates ([#2299](https://github.com/everruns/bashkit/pull/2299)) by @chaliy
* chore(ci): bump taiki-e/install-action from 2.85.10 to 2.85.11 in the github-actions group ([#2295](https://github.com/everruns/bashkit/pull/2295)) by @dependabot
* fix(security): clear fuzz lockfile advisories and close the audit gap ([#2293](https://github.com/everruns/bashkit/pull/2293)) by @chaliy
* feat(bindings): host env and mounts applied after construction survive reset ([#2292](https://github.com/everruns/bashkit/pull/2292)) by @chaliy
* docs(security): record RUSTSEC-2023-0071 as TM-CRY-002; bump futures-util ([#2290](https://github.com/everruns/bashkit/pull/2290)) by @chaliy
* chore(deps): bump turso_core from 0.8.0-pre.2 to 0.8.0-pre.3 ([#2289](https://github.com/everruns/bashkit/pull/2289)) by @dependabot
* chore(deps): bump the rust-dependencies group with 6 updates ([#2288](https://github.com/everruns/bashkit/pull/2288)) by @dependabot
* chore(ci): bump the github-actions group with 4 updates ([#2287](https://github.com/everruns/bashkit/pull/2287)) by @dependabot
* fix(deps): bump spin to 0.9.9 to clear yanked-crate warning ([#2286](https://github.com/everruns/bashkit/pull/2286)) by @chaliy
* fix(deps): patch nanoid and brace-expansion advisories ([#2285](https://github.com/everruns/bashkit/pull/2285)) by @chaliy
* fix(deps): bump js-yaml override to ^4.3.1 for CVE-2026-59870 ([#2284](https://github.com/everruns/bashkit/pull/2284)) by @chaliy
* fix(analysis): flag arithmetic command substitutions ([#2283](https://github.com/everruns/bashkit/pull/2283)) by @chaliy
* fix(snapshot): enforce fs limits before expanding v2 snapshot chunks ([#2282](https://github.com/everruns/bashkit/pull/2282)) by @chaliy
* fix(fs): normalize VFS paths in HostMounts to prevent host traversal ([#2281](https://github.com/everruns/bashkit/pull/2281)) by @chaliy
* fix(yq): reject YAML aliases before parsing ([#2280](https://github.com/everruns/bashkit/pull/2280)) by @chaliy
* fix(fs): reject backend symlink reads ([#2279](https://github.com/everruns/bashkit/pull/2279)) by @chaliy
* fix(printf): sync uutils 0.10 formatting ([#2278](https://github.com/everruns/bashkit/pull/2278)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.16.0...v0.17.0

## [0.16.0] - 2026-08-06

### Highlights

- **Browser WASM can run directly against host-owned storage.** The browser
  bindings now accept asynchronous filesystem adapters for Durable Objects,
  IndexedDB, OPFS, and similar stores, and add analysis, cancellation,
  streaming, snapshots, and binary VFS APIs to reach native-binding parity
  ([#2275](https://github.com/everruns/bashkit/pull/2275),
  [#2255](https://github.com/everruns/bashkit/pull/2255)).
- **Execution boundaries are typed, shared, and revocable.** New execution
  profiles configure coherent limits across runtimes, one request budget
  follows work across subsystem boundaries, and host capabilities stop working
  when their execution ends. Hosts can also suspend a live shell for a
  process-local callback and resume it with byte-exact input and output
  ([#2254](https://github.com/everruns/bashkit/pull/2254),
  [#2253](https://github.com/everruns/bashkit/pull/2253),
  [#2264](https://github.com/everruns/bashkit/pull/2264),
  [#2256](https://github.com/everruns/bashkit/pull/2256)).
- **Shell streams preserve arbitrary bytes end to end.** Pipelines, redirects,
  command results, callbacks, custom builtins, and Rust, C, Python, Node, and
  browser bindings retain NUL, invalid UTF-8, and high bytes without lossy text
  conversion ([#2252](https://github.com/everruns/bashkit/pull/2252)).
- **`yq` replaces the narrow `yaml` helper.** The jq-backed builtin handles
  YAML and JSON files, streams, selection, mapping, assignment, format
  conversion, and atomic in-place updates under shared resource limits
  ([#2266](https://github.com/everruns/bashkit/pull/2266),
  [#2269](https://github.com/everruns/bashkit/pull/2269)).
- **More common shell workflows run inside the sandbox.** GNU-compatible
  bzip2 archives and standalone compression commands interoperate with system
  tools, while `time` reports truthful elapsed time, status, and Bashkit-owned
  work counters without fabricating host CPU or memory data
  ([#2265](https://github.com/everruns/bashkit/pull/2265),
  [#2263](https://github.com/everruns/bashkit/pull/2263)).

### Breaking Changes

- **Rust stream fields are now byte-native.** Public fields that previously
  used `String` now use `StreamData`; callers constructing results or options
  should pass bytes through `StreamData` and convert to text explicitly at
  their application boundary. Language bindings retain their text views and
  add raw-byte stdout/stderr fields.
- **Execution-scoped host access expires with the request.** Extension and
  callback consumers must use `ExecutionCapability::try_with` or `run`, and
  handle revocation-aware `ToolArgs` context getters. Hosts that deliberately
  need session-lived raw VFS access must register through
  `BuiltinRegistry::insert_trusted`.
- **The nonstandard `yaml` builtin is removed.** Enable the existing `jq`
  feature and invoke `yq` with jq-style filters. YAML is converted through a
  JSON value model, so comments, styles, anchors, and source key order are not
  preserved; unsupported tags and non-string keys fail closed.

### What's Changed

* feat(wasm): host-backed filesystem for the wasm bindings ([#2275](https://github.com/everruns/bashkit/pull/2275)) by @chaliy
* chore(ship): prompt for PR evidence in the ship skill ([#2274](https://github.com/everruns/bashkit/pull/2274)) by @chaliy
* docs: keep dependency examples current ([#2271](https://github.com/everruns/bashkit/pull/2271)) by @chaliy
* chore(ship): require public docs for user-facing features ([#2270](https://github.com/everruns/bashkit/pull/2270)) by @chaliy
* fix(yq): reject lossy numbers and harden coverage ([#2269](https://github.com/everruns/bashkit/pull/2269)) by @chaliy
* docs(fs): clarify adapter atomicity contract ([#2268](https://github.com/everruns/bashkit/pull/2268)) by @chaliy
* feat(yq): add jq-backed YAML processor ([#2266](https://github.com/everruns/bashkit/pull/2266)) by @chaliy
* feat(archives): add bzip2 interoperability ([#2265](https://github.com/everruns/bashkit/pull/2265)) by @chaliy
* fix(security): revoke execution-scoped host capabilities ([#2264](https://github.com/everruns/bashkit/pull/2264)) by @chaliy
* feat(shell): add truthful time reporting ([#2263](https://github.com/everruns/bashkit/pull/2263)) by @chaliy
* fix(fs): certify filesystem security invariants ([#2262](https://github.com/everruns/bashkit/pull/2262)) by @chaliy
* fix(jq): accept literal controls in input strings ([#2261](https://github.com/everruns/bashkit/pull/2261)) by @chaliy
* fix(security): close request execution boundaries ([#2260](https://github.com/everruns/bashkit/pull/2260)) by @chaliy
* fix(date): sandbox timezone handling ([#2259](https://github.com/everruns/bashkit/pull/2259)) by @chaliy
* feat(security): charge buffer growth before allocation ([#2258](https://github.com/everruns/bashkit/pull/2258)) by @chaliy
* fix(fs): harden Windows path containment ([#2257](https://github.com/everruns/bashkit/pull/2257)) by @chaliy
* feat(execution): add process-local host-call suspension ([#2256](https://github.com/everruns/bashkit/pull/2256)) by @chaliy
* feat(wasm): add browser binding parity ([#2255](https://github.com/everruns/bashkit/pull/2255)) by @chaliy
* feat(config): add typed execution profiles ([#2254](https://github.com/everruns/bashkit/pull/2254)) by @chaliy
* feat(security): share execution budget across request ([#2253](https://github.com/everruns/bashkit/pull/2253)) by @chaliy
* feat(streams): preserve byte-native shell transport ([#2252](https://github.com/everruns/bashkit/pull/2252)) by @chaliy
* perf(regex): cache runtime regex compilation ([#2251](https://github.com/everruns/bashkit/pull/2251)) by @chaliy
* fix(compat): add competitor regression lane ([#2250](https://github.com/everruns/bashkit/pull/2250)) by @chaliy
* test(adoption): cover the agent-bash-tool embedding shape, on Windows too ([#2249](https://github.com/everruns/bashkit/pull/2249)) by @chaliy
* feat(fs): publish host mount table for VFS-to-host path mapping ([#2248](https://github.com/everruns/bashkit/pull/2248)) by @chaliy
* feat(builtins): add CommandResolver for last-chance name resolution ([#2247](https://github.com/everruns/bashkit/pull/2247)) by @chaliy
* test(api): centralize capability parity contract ([#2246](https://github.com/everruns/bashkit/pull/2246)) by @chaliy
* feat(analysis): publish command-wrapper list for permission gating ([#2245](https://github.com/everruns/bashkit/pull/2245)) by @chaliy
* feat(curl): support ordered data options ([#2242](https://github.com/everruns/bashkit/pull/2242)) by @chaliy
* docs(readme): fix agent friendly badge link ([#2241](https://github.com/everruns/bashkit/pull/2241)) by @chaliy
* fix(release): initialize MSVC for C API builds ([#2240](https://github.com/everruns/bashkit/pull/2240)) by @chaliy
* chore(deps): bump the rust-dependencies group across 1 directory with 7 updates ([#2237](https://github.com/everruns/bashkit/pull/2237)) by @dependabot
* chore(ci): bump taiki-e/install-action from 2.85.2 to 2.85.5 in the github-actions group ([#2230](https://github.com/everruns/bashkit/pull/2230)) by @dependabot

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.15.0...v0.16.0

## [0.15.0] - 2026-08-03

### Highlights

- **Snapshots become a content-addressed history rather than a single blob.**
  `commit`/`checkout` store a session as deduplicated objects, so a fork or an
  incremental save costs only what changed. Adds `SnapshotGraph` for ancestry,
  diffs, reachability, and lazy fetch planning, plus a `CheckoutPolicy`
  capability gate that refuses to restore a session into an environment missing
  builtins or features it needs. Available from Rust, Python, and JavaScript
  ([#2223](https://github.com/everruns/bashkit/pull/2223)).
- **Bashkit now ships a native C API.** Five platform archives expose a
  versioned `libbashkit` ABI with opaque handles, binary-safe VFS access,
  explicit ownership, runnable C examples, and SHA-256 checksums
  ([#2238](https://github.com/everruns/bashkit/pull/2238)).
- **One-shot CLI execution now behaves like a real shell invocation.** Script
  arguments populate `$0` and positional parameters, piped stdin reaches the
  script, and stdout/stderr stream before completion or resource-limit failure
  ([#2234](https://github.com/everruns/bashkit/pull/2234)).
- **Path expansion and malformed substitutions are safer and more compatible.**
  Globs expand every path component, while invalid `$(...)` syntax now fails
  closed instead of inventing a command name for permission analysis
  ([#2232](https://github.com/everruns/bashkit/pull/2232),
  [#2231](https://github.com/everruns/bashkit/pull/2231)).
- **Arithmetic side effects no longer panic at 64-bit integer boundaries.**
  Compound assignment and prefix/postfix increment and decrement now wrap with
  Bash-compatible integer semantics in both evaluator paths.
- **Static analysis rejects malformed literal boundaries.** Source bytes
  reserved as internal lexer/expansion sentinels and unterminated quote segments
  now fail analysis instead of being normalized into a command name that was
  not present in the script. Analysis also rejects malformed heredoc
  reinjection that inserts command-name characters. Script execution retains
  its existing control-byte behavior.

### Breaking Changes

- **`Bash::snapshot()` now writes the v2 content-addressed container.** Existing
  snapshots still restore, but snapshots written by 0.15.0 require Bashkit
  0.14.5 or newer. Upgrade rollback targets to 0.14.5 before producing v2
  snapshots; re-snapshot before rolling back further. Future readers get the
  typed `SnapshotTooNew { required, supported }` error when an upgrade is
  required.
- **Snapshot restore now checks runtime capabilities.** `restore_snapshot`
  defaults to `CheckoutPolicy::Superset`; a runtime missing a builtin, feature,
  or filesystem capability recorded by the snapshot rejects it. Use
  `restore_snapshot_with_policy(..., CheckoutPolicy::Force)` only when the host
  deliberately accepts that mismatch. Removing or renaming a builtin can make
  older snapshots fail this check.
- **Two typed snapshot errors were added to the exhaustive `bashkit::Error`
  enum.** Rust callers that exhaustively match `Error` must handle
  `SnapshotTooNew` and `SnapshotCapabilityMismatch`.

### What's Changed

* feat(c-api): add native C ABI ([#2238](https://github.com/everruns/bashkit/pull/2238)) by @chaliy
* fix(deps): resolve Dependabot vulnerabilities ([#2235](https://github.com/everruns/bashkit/pull/2235)) by @chaliy
* feat(cli): script arguments, stdin forwarding, and streaming output for one-shot mode ([#2234](https://github.com/everruns/bashkit/pull/2234)) by @chaliy
* fix(glob): expand every path component, not just the trailing one ([#2232](https://github.com/everruns/bashkit/pull/2232)) by @chaliy
* fix(parser): reject a malformed $(...) instead of splicing its literals ([#2231](https://github.com/everruns/bashkit/pull/2231)) by @chaliy
* feat(snapshot): write v2 and expose the history API ([#2223](https://github.com/everruns/bashkit/pull/2223)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.14.5...v0.15.0

## [0.14.5] - 2026-08-01

### Highlights

- **Snapshots can now be read in a format bashkit does not yet write.** The
  next release stores sessions as a content-addressed object graph, which is a
  new on-disk format. This release teaches the reader that format and changes
  nothing else, so a deployment can take it first and still be able to read
  what the next release writes
  ([#2226](https://github.com/everruns/bashkit/pull/2226)).
- **Scripts can be inspected before they run.** `analyze()` — in Rust, Node,
  and Python — returns a static report of the commands, arguments, redirect
  targets, and function definitions a script refers to, for host permission
  prompts and audit logging. It is advisory by design: dynamic dispatch,
  `eval`/`source`, nested shells, and truncated walks surface as unknown via
  `is_opaque`, with the `before_tool` hook remaining the enforcement backstop
  ([#2222](https://github.com/everruns/bashkit/pull/2222)).

### Upgrading

- Both additions are backward compatible. `snapshot()` still writes the same
  bytes, every existing snapshot restores exactly as before, and `analyze()` is
  purely additive.
- **Take this release before the one that writes the new format.** Versions
  older than this one fail on the new format with `expected value at line 1
  column 1` — a JSON parse error naming neither the version nor the format —
  so they are not usable rollback targets. This release is.
- From the new format onward this cannot recur: the container header records a
  `min_reader` version, so a reader too old for a snapshot says so and points at
  the upgrade instead of reporting corruption.

### What's Changed

* feat(snapshot): read the v2 container without writing it ([#2226](https://github.com/everruns/bashkit/pull/2226)) by @chaliy
* fix(ci): unblock main — guard third-party LLM steps and refresh retired model id ([#2225](https://github.com/everruns/bashkit/pull/2225)) by @chaliy
* chore(knowledge): repair dangling cross-links and enforce OKF trust metadata ([#2224](https://github.com/everruns/bashkit/pull/2224)) by @chaliy
* feat(analysis): add analyze() for pre-execution script introspection ([#2222](https://github.com/everruns/bashkit/pull/2222)) by @chaliy
* fix(docs): repoint broken cross-tree markdown links and guard them in CI ([#2220](https://github.com/everruns/bashkit/pull/2220)) by @chaliy
* chore(deps): bump turso_core from 0.8.0-pre.1 to 0.8.0-pre.2 ([#2218](https://github.com/everruns/bashkit/pull/2218)) by @dependabot
* chore(deps): bump the rust-dependencies group with 3 updates ([#2217](https://github.com/everruns/bashkit/pull/2217)) by @dependabot
* chore(ci): bump taiki-e/install-action from 2.85.0 to 2.85.2 in the github-actions group ([#2216](https://github.com/everruns/bashkit/pull/2216)) by @dependabot

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.14.4...v0.14.5

## [0.14.4] - 2026-07-27

### Highlights

- **Python wheels now use CPython's stable ABI.** One `cp39-abi3` wheel per
  platform supports every Python version from 3.9 onward, reducing native
  release artifacts from 42 wheels (~500 MiB) to 7 (~85 MiB). This prevents
  the partial PyPI publications that left 0.14.2 unavailable on Python
  3.12–3.14 ([#2190](https://github.com/everruns/bashkit/pull/2190)).
- **Browser files can persist across sessions.** The browser example stores
  its virtual filesystem in browser storage, tolerates environments where
  storage access is blocked, and rejects timeout guarantees that the
  single-threaded WebAssembly runtime cannot enforce
  ([#2192](https://github.com/everruns/bashkit/pull/2192),
  [#2211](https://github.com/everruns/bashkit/pull/2211),
  [#2213](https://github.com/everruns/bashkit/pull/2213)).
- **Async filesystem operations no longer block current-thread runtimes.**
  RealFs path resolution and metadata operations now use asynchronous host
  filesystem I/O. Async embedders should use `RealFs::open`; the blocking
  `RealFs::new` constructor is deprecated
  ([#2205](https://github.com/everruns/bashkit/pull/2205)).

### What's Changed

* chore(deps): bump postcss to 8.5.23 to close path-traversal advisory ([#2215](https://github.com/everruns/bashkit/pull/2215)) by @chaliy
* fix(examples): pin browser npm dependencies ([#2214](https://github.com/everruns/bashkit/pull/2214)) by @chaliy
* fix(wasm): tolerate blocked browser storage ([#2213](https://github.com/everruns/bashkit/pull/2213)) by @chaliy
* fix(release): remove invalid web workflow dispatch ([#2212](https://github.com/everruns/bashkit/pull/2212)) by @chaliy
* fix(wasm): reject unenforceable timeouts ([#2211](https://github.com/everruns/bashkit/pull/2211)) by @chaliy
* fix(python): stop teardown test flaking on unrelated thread reaps ([#2210](https://github.com/everruns/bashkit/pull/2210)) by @chaliy
* chore(knowledge): group concepts into domain subfolders ([#2209](https://github.com/everruns/bashkit/pull/2209)) by @chaliy
* chore(knowledge): make the knowledge bundle actually OKF v0.2 conformant ([#2206](https://github.com/everruns/bashkit/pull/2206)) by @chaliy
* fix(realfs): avoid blocking async runtimes ([#2205](https://github.com/everruns/bashkit/pull/2205)) by @chaliy
* chore(deps): bump the rust-dependencies group across 1 directory with 7 updates ([#2204](https://github.com/everruns/bashkit/pull/2204)) by @dependabot
* chore(ci): bump the github-actions group across 1 directory with 3 updates ([#2203](https://github.com/everruns/bashkit/pull/2203)) by @dependabot
* chore(knowledge): migrate specs to OKF ([#2202](https://github.com/everruns/bashkit/pull/2202)) by @chaliy
* chore(deps): move monty to crates.io 0.0.19 ([#2201](https://github.com/everruns/bashkit/pull/2201)) by @chaliy
* chore(deps): upgrade embedded runtimes ([#2200](https://github.com/everruns/bashkit/pull/2200)) by @chaliy
* test(fuzz): constrain arithmetic expressions ([#2199](https://github.com/everruns/bashkit/pull/2199)) by @chaliy
* fix(fs): block namespace node copy destinations ([#2198](https://github.com/everruns/bashkit/pull/2198)) by @chaliy
* fix(wasm): reject async custom builtins before executeSync invocation ([#2197](https://github.com/everruns/bashkit/pull/2197)) by @chaliy
* fix(deps): resolve npm security advisories ([#2195](https://github.com/everruns/bashkit/pull/2195)) by @chaliy
* chore(deps): bump the rust-dependencies group with 14 updates ([#2194](https://github.com/everruns/bashkit/pull/2194)) by @dependabot
* chore(ci): bump the github-actions group with 2 updates ([#2193](https://github.com/everruns/bashkit/pull/2193)) by @dependabot
* feat(wasm): persist browser example files ([#2192](https://github.com/everruns/bashkit/pull/2192)) by @chaliy
* docs: per-target Get started flow + linkable heading anchors ([#2191](https://github.com/everruns/bashkit/pull/2191)) by @chaliy
* chore(python): build abi3 wheels to cut PyPI storage ~6x ([#2190](https://github.com/everruns/bashkit/pull/2190)) by @chaliy
* Revert "build(python): ship abi3 stable-ABI wheels (#2187)" ([#2189](https://github.com/everruns/bashkit/pull/2189)) by @chaliy
* docs: add Targets & bindings page with a live in-browser bash terminal ([#2188](https://github.com/everruns/bashkit/pull/2188)) by @chaliy
* build(python): ship abi3 stable-ABI wheels ([#2187](https://github.com/everruns/bashkit/pull/2187)) by @chaliy
* docs(examples): refresh browser screenshot for the bashkit-wasm rename ([#2186](https://github.com/everruns/bashkit/pull/2186)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.14.3...v0.14.4

## [0.14.3] - 2026-07-18

### Highlights

- **Unknown options are now rejected like real Bash + coreutils.** Invoking the
  shell with an unrecognized option (`bash --verison`) and passing an unknown
  option to 26 builtins (`wc -Q`, `sort -Z`, …) previously ignored the option
  silently and continued as if it were absent. Both now print the real
  Bash/GNU-coreutils diagnostic and exit non-zero (coreutils exit codes
  preserved), so a mistyped flag in an agent-generated script surfaces instead
  of hiding ([#2182](https://github.com/everruns/bashkit/pull/2182),
  [#2184](https://github.com/everruns/bashkit/pull/2184)).
- **Browser/WebAssembly npm package renamed** `@everruns/bashkit-web` →
  **`@everruns/bashkit-wasm`**, matching the Rust crate and reflecting that the
  build runs in any JavaScript runtime (browsers, edge/serverless workers,
  Node/Deno/Bun), not just browsers
  ([#2183](https://github.com/everruns/bashkit/pull/2183)).

### What's Changed

* fix(builtins): reject unknown options like real coreutils ([#2184](https://github.com/everruns/bashkit/pull/2184)) by @chaliy
* chore(wasm): rename npm package to @everruns/bashkit-wasm ([#2183](https://github.com/everruns/bashkit/pull/2183)) by @chaliy
* fix(interpreter): reject unknown bash/sh invocation options like real Bash ([#2182](https://github.com/everruns/bashkit/pull/2182)) by @chaliy
* docs: polish the browser example showcase ([#2181](https://github.com/everruns/bashkit/pull/2181)) by @chaliy
* chore(examples): rebuild browser example on @everruns/bashkit-web ([#2180](https://github.com/everruns/bashkit/pull/2180)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.14.2...v0.14.3

## [0.14.2] - 2026-07-18

### Fixed

- **Browser wasm crashes on core shell features** — subshells (`bash -c`,
  `sh -c`, `bash script.sh`, pipe-into-`bash`), `sleep`, `timeout`,
  background jobs (`cmd &` / `wait`), and `awk` file redirects
  (`print > "f"` / `getline < "f"`) hard-panicked on the single-threaded
  `@everruns/bashkit-web` build, poisoning the whole module. These paths now
  run inline on wasm instead of assuming a multi-threaded tokio runtime with a
  timer driver; native behavior is unchanged
  ([#2178](https://github.com/everruns/bashkit/pull/2178)).

### What's Changed

* fix(wasm): make bashkit run on single-threaded browser wasm ([#2178](https://github.com/everruns/bashkit/pull/2178)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.14.1...v0.14.2

## [0.14.1] - 2026-07-17

### Fixed

- **Browser package publishing** — enable the stable WebAssembly bulk-memory
  and nontrapping float-to-int features during Binaryen optimization, and run
  that optimized path in pull-request CI. This fixes publication of the new
  `@everruns/bashkit-web` package after the v0.14.0 release build failed.

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.14.0...v0.14.1

## [0.14.0] - 2026-07-17

### Highlights

- **Browser-native `@everruns/bashkit-web` package** — a slim,
  single-threaded WebAssembly build runs Bashkit directly in browsers without
  `SharedArrayBuffer` or COOP/COEP headers, with async custom builtins and live
  VFS access ([#2175](https://github.com/everruns/bashkit/pull/2175)).
- **Generic filesystem namespaces** — mount independent filesystems under
  virtual path prefixes, with longest-prefix routing, rebasing, and sandboxed
  namespace examples ([#2174](https://github.com/everruns/bashkit/pull/2174)).
- **VFS and glob hardening** — directory limits now apply to `add_dir`, and
  glob backtracking correctly restores bracket-match cache state
  ([#2168](https://github.com/everruns/bashkit/pull/2168),
  [#2167](https://github.com/everruns/bashkit/pull/2167)).

### What's Changed

* feat(wasm): slim single-threaded browser package (@everruns/bashkit-web) ([#2175](https://github.com/everruns/bashkit/pull/2175)) by @chaliy
* feat(fs): add generic filesystem namespaces ([#2174](https://github.com/everruns/bashkit/pull/2174)) by @chaliy
* feat(site): add Google Analytics tag ([#2173](https://github.com/everruns/bashkit/pull/2173)) by @chaliy
* fix(ci): install prebuilt cargo-audit to unblock Audit job ([#2171](https://github.com/everruns/bashkit/pull/2171)) by @chaliy
* test(fuzzer): avoid host env dependent assertion ([#2170](https://github.com/everruns/bashkit/pull/2170)) by @chaliy
* fix(ci): add cargo-tarpaulin tool input to coverage workflow ([#2169](https://github.com/everruns/bashkit/pull/2169)) by @chaliy
* fix(vfs): enforce add_dir directory limits ([#2168](https://github.com/everruns/bashkit/pull/2168)) by @chaliy
* fix(glob): restore bracket cache on '*' backtrack ([#2167](https://github.com/everruns/bashkit/pull/2167)) by @chaliy
* chore(deps): bump turso_core from 0.6.1 to 0.7.0 ([#2166](https://github.com/everruns/bashkit/pull/2166)) by @dependabot
* chore(ci): bump the github-actions group with 3 updates ([#2165](https://github.com/everruns/bashkit/pull/2165)) by @dependabot
* chore(deps): bump rustls from 0.23.41 to 0.23.42 ([#2164](https://github.com/everruns/bashkit/pull/2164)) by @dependabot
* ci(apidocs-drift): build index.cjs so typedoc can resolve wrapper imports ([#2163](https://github.com/everruns/bashkit/pull/2163)) by @chaliy
* chore(deps): bump the rust-dependencies group with 5 updates ([#2162](https://github.com/everruns/bashkit/pull/2162)) by @dependabot
* chore: sync uutils/coreutils argument surfaces and integrate new i18n-decimal gate ([#2161](https://github.com/everruns/bashkit/pull/2161)) by @chaliy
* chore(ci): bump the github-actions group with 3 updates ([#2160](https://github.com/everruns/bashkit/pull/2160)) by @dependabot
* ci: repair scheduled drift guards ([#2159](https://github.com/everruns/bashkit/pull/2159)) by @chaliy
* docs(threat-model): sync public doc with spec ledger and drift guard ([#2158](https://github.com/everruns/bashkit/pull/2158)) by @chaliy
* chore: pre-release maintenance pass ([#2156](https://github.com/everruns/bashkit/pull/2156)) by @chaliy
* chore(js): upgrade bashkit-js to TypeScript 7 ([#2154](https://github.com/everruns/bashkit/pull/2154)) by @chaliy
* chore: standardize PR descriptions on functional change and before/after proof ([#2153](https://github.com/everruns/bashkit/pull/2153)) by @chaliy
* fix(site): lengthen crawler meta descriptions ([#2152](https://github.com/everruns/bashkit/pull/2152)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.13.0...v0.14.0

## [0.13.0] - 2026-07-07

### Highlights

- **Pluggable `HttpTransport` for curl/wget** — embedding hosts can direct all
  sandbox HTTP through their own boundary (egress gateway, proxy, audit layer)
  by injecting a transport via `BashBuilder::http_transport`. bashkit keeps
  enforcing policy (allowlist, SSRF precheck, hooks, credential injection,
  bot-auth signing, response caps) before every dispatch; the transport
  receives the merged signed headers, timeouts, the SSRF precheck's pinned
  addresses, and the response size cap, and returns typed errors
  (`Denied`/`Timeout`/`TooLarge`/`Transport`) that map onto curl exit codes
  (7/28/63/1). Mirrors fetchkit's transport injection so one host egress
  implementation can back both libraries. See `knowledge/security/http-transport.md`
  ([#2147](https://github.com/everruns/bashkit/pull/2147)).
- **`xargs -P` parallel execution** — `-P/--max-procs` runs command batches
  concurrently, with `--process-slot-var` exposing the slot index to each child
  ([#2126](https://github.com/everruns/bashkit/pull/2126)).
- **`ls -d/--directory`** — list directories themselves instead of their
  contents ([#2134](https://github.com/everruns/bashkit/pull/2134)).
- **`bashkit-eval` reimplemented on the mira framework** — the LLM eval harness
  now runs on mira ([#2129](https://github.com/everruns/bashkit/pull/2129)).
- **Linear-time glob `*` matching (TM-DOS-031)** — replaces the pathological
  backtracking that allowed exponential blowup on adversarial patterns
  ([#2142](https://github.com/everruns/bashkit/pull/2142)).

### Breaking Changes

- **`HttpHandler` removed.** `BashBuilder::http_handler` and
  `HttpClient::set_handler` are replaced by `BashBuilder::http_transport` /
  `HttpClient::set_transport` (no compatibility shim, per repo policy).
  Migration: implement `HttpTransport` — wrap the old
  `(method, url, body, headers)` logic in `execute(HttpTransportRequest)`
  and return `HttpTransportError` variants instead of `String`.
  - Before: `.http_handler(Box::new(MyHandler))`
  - After: `.http_transport(Arc::new(MyTransport))`

### What's Changed

* fix(test): exclude host-dependent vars from differential fuzzer ([#2150](https://github.com/everruns/bashkit/pull/2150)) by @chaliy
* fix(eval): bound transcript VFS snapshots ([#2149](https://github.com/everruns/bashkit/pull/2149)) by @chaliy
* feat(network): pluggable HttpTransport for host-routed HTTP egress ([#2147](https://github.com/everruns/bashkit/pull/2147)) by @chaliy
* chore(ci): bump the github-actions group with 3 updates ([#2146](https://github.com/everruns/bashkit/pull/2146)) by @dependabot
* chore(deps): bump the rust-dependencies group with 5 updates ([#2145](https://github.com/everruns/bashkit/pull/2145)) by @dependabot
* fix(ls): render actual UTC calendar dates in long format ([#2144](https://github.com/everruns/bashkit/pull/2144)) by @a0preetham
* fix(security): update fuzz cmov lockfile ([#2143](https://github.com/everruns/bashkit/pull/2143)) by @chaliy
* fix(glob): linear-time * matching to stop exponential blowup (TM-DOS-031) ([#2142](https://github.com/everruns/bashkit/pull/2142)) by @chaliy
* fix(wasm): route clock reads through web-time so bashkit runs on wasm32-unknown-unknown ([#2140](https://github.com/everruns/bashkit/pull/2140)) by @a0preetham
* chore(deps): bump the rust-dependencies group with 6 updates ([#2138](https://github.com/everruns/bashkit/pull/2138)) by @dependabot
* chore(ci): bump the github-actions group with 4 updates ([#2137](https://github.com/everruns/bashkit/pull/2137)) by @dependabot
* fix(deps): bump langgraph-checkpoint to 4.1.1 (GHSA-fjqc-hq36-qh5p) ([#2136](https://github.com/everruns/bashkit/pull/2136)) by @chaliy
* fix(vfs): provision user home directory so $HOME is writable ([#2135](https://github.com/everruns/bashkit/pull/2135)) by @chaliy
* feat(ls): support -d/--directory to list directories themselves ([#2134](https://github.com/everruns/bashkit/pull/2134)) by @chaliy
* chore(security): drop stale pyo3 ignore from audit.toml + bump site ws/yaml ([#2131](https://github.com/everruns/bashkit/pull/2131)) by @chaliy
* fix(deps): remove stale pyo3 advisory ignores ([#2130](https://github.com/everruns/bashkit/pull/2130)) by @chaliy
* feat(eval): reimplement bashkit-eval on the mira framework ([#2129](https://github.com/everruns/bashkit/pull/2129)) by @chaliy
* feat(xargs): support -P/--max-procs and --process-slot-var ([#2126](https://github.com/everruns/bashkit/pull/2126)) by @chaliy
* fix(js): bump js-yaml to >=4.2.0 (GHSA-h67p-54hq-rp68) ([#2124](https://github.com/everruns/bashkit/pull/2124)) by @chaliy
* fix(parser): treat do/done as words inside for/select in-list ([#2123](https://github.com/everruns/bashkit/pull/2123)) by @chaliy
* fix(deps): bump pyo3 to 0.29 to resolve two security advisories ([#2122](https://github.com/everruns/bashkit/pull/2122)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.12.0...v0.13.0

## [0.12.0] - 2026-06-23

### Highlights

- **`ExecOptions` request struct + `exec_with_options` entry point** — a single,
  extensible request object for configuring a run, replacing ad-hoc parameter
  threading at the library boundary
  ([#2093](https://github.com/everruns/bashkit/pull/2093)).
- **`BashToolBuilder::configure` for full `BashBuilder` access** — LLM-tool
  callers can now reach the complete builder surface when wiring up a tool
  ([#2104](https://github.com/everruns/bashkit/pull/2104)).
- **Self-hosted Python + TypeScript API references at `/api`** — the binding API
  docs are now built and hosted from the repo, with new public guides and a
  reorganized docs navigation
  ([#2109](https://github.com/everruns/bashkit/pull/2109),
  [#2111](https://github.com/everruns/bashkit/pull/2111)).
- **`agents`-friendly site surfaces** — `llms.txt` agent entry points, linked
  skill sources, and cross-linked Markdown surfaces make the site easier for
  agents to consume ([#2099](https://github.com/everruns/bashkit/pull/2099),
  [#2106](https://github.com/everruns/bashkit/pull/2106)).
- **Interpreter correctness & security sweep** — typed-state refactors of the
  directory stack, `$!`, and `getopts` cursors, plus a batch of parser/expansion
  fixes and several dependency security-advisory patches.

### Breaking Changes

- **`PythonLimits` / `TypeScriptLimits` fields moved under a shared `common: RuntimeLimits`.**
  The two embedded-VM limit types now share a `RuntimeLimits` core (duration,
  memory, allocations, call depth)
  ([#2095](https://github.com/everruns/bashkit/pull/2095)). The fluent builder
  API is unchanged, but code that read the `pub max_*` fields directly must now
  go through `.common`. SQLite is unaffected.
  - Before: `let mem = limits.max_memory;`
  - After: `let mem = limits.common.max_memory;`

### What's Changed

* test(parallel): verify 1000-session fan-out and extend scaling bench ([#2120](https://github.com/everruns/bashkit/pull/2120)) by @chaliy
* chore(site): upgrade to Astro 7 ([#2119](https://github.com/everruns/bashkit/pull/2119)) by @chaliy
* chore(ci): bump the github-actions group with 5 updates ([#2118](https://github.com/everruns/bashkit/pull/2118)) by @dependabot
* chore(deps): bump the rust-dependencies group with 4 updates ([#2117](https://github.com/everruns/bashkit/pull/2117)) by @dependabot
* fix(read): preserve implicit REPLY whitespace ([#2116](https://github.com/everruns/bashkit/pull/2116)) by @chaliy
* fix(interpreter): reset getopts cursor across shell boundaries ([#2115](https://github.com/everruns/bashkit/pull/2115)) by @chaliy
* fix(snapshot): validate restored last background pid ([#2114](https://github.com/everruns/bashkit/pull/2114)) by @chaliy
* fix(snapshot): validate restored directory stack ([#2113](https://github.com/everruns/bashkit/pull/2113)) by @chaliy
* fix(deps): bump langsmith 0.8.5 -> 0.8.18 (GHSA-f4xh-w4cj-qxq8) ([#2112](https://github.com/everruns/bashkit/pull/2112)) by @chaliy
* docs(site): add six public guides and reorganize docs nav ([#2111](https://github.com/everruns/bashkit/pull/2111)) by @chaliy
* fix(site): expand too-short meta descriptions on docs and builtins pages ([#2110](https://github.com/everruns/bashkit/pull/2110)) by @chaliy
* feat(site): self-host Python + TypeScript API references at /api ([#2109](https://github.com/everruns/bashkit/pull/2109)) by @chaliy
* fix(builtins): include special builtins in inventory ([#2108](https://github.com/everruns/bashkit/pull/2108)) by @chaliy
* fix(expansion): fail closed on quote marker collision ([#2107](https://github.com/everruns/bashkit/pull/2107)) by @chaliy
* feat(site): link skill source and enrich llms.txt for agents ([#2106](https://github.com/everruns/bashkit/pull/2106)) by @chaliy
* docs(site): cross-link Markdown surfaces to llms.txt + document contract ([#2105](https://github.com/everruns/bashkit/pull/2105)) by @chaliy
* feat(tool): add BashToolBuilder::configure for full BashBuilder access ([#2104](https://github.com/everruns/bashkit/pull/2104)) by @chaliy
* refactor(dirstack): move directory stack to typed interpreter state ([#2103](https://github.com/everruns/bashkit/pull/2103)) by @chaliy
* docs(skills): list http_client, ssh, jq, bot-auth in rust install features ([#2102](https://github.com/everruns/bashkit/pull/2102)) by @chaliy
* docs(site): add LLM tools guide ([#2101](https://github.com/everruns/bashkit/pull/2101)) by @chaliy
* docs(site): add Embedding getting-started guide ([#2100](https://github.com/everruns/bashkit/pull/2100)) by @chaliy
* feat(site): add llms.txt agent entry points ([#2099](https://github.com/everruns/bashkit/pull/2099)) by @chaliy
* docs(python): fix BashKit → Bashkit in FileSystem docstring ([#2098](https://github.com/everruns/bashkit/pull/2098)) by @chaliy
* refactor(interpreter): move $! to typed state, drop dead _BG_EXIT_CODE ([#2097](https://github.com/everruns/bashkit/pull/2097)) by @chaliy
* refactor(interpreter): move getopts cluster cursor to typed state ([#2096](https://github.com/everruns/bashkit/pull/2096)) by @chaliy
* refactor(builtins): share RuntimeLimits core across Python/TypeScript VMs ([#2095](https://github.com/everruns/bashkit/pull/2095)) by @chaliy
* refactor(interpreter): decompose monolith + group scoped shell state ([#2094](https://github.com/everruns/bashkit/pull/2094)) by @chaliy
* feat(lib): add ExecOptions request struct + exec_with_options entry point ([#2093](https://github.com/everruns/bashkit/pull/2093)) by @chaliy
* refactor(interpreter): remove _EVAL_CMD magic-variable channel ([#2092](https://github.com/everruns/bashkit/pull/2092)) by @chaliy
* feat(tool): gate BashTool wrapper behind default `bash_tool` feature ([#2091](https://github.com/everruns/bashkit/pull/2091)) by @chaliy
* fix(deps): patch newly-disclosed dependency security advisories ([#2090](https://github.com/everruns/bashkit/pull/2090)) by @chaliy
* fix(eval): require balanced CSV quote matches ([#2089](https://github.com/everruns/bashkit/pull/2089)) by @chaliy
* fix(rg): skip option values in delimiter scan ([#2088](https://github.com/everruns/bashkit/pull/2088)) by @chaliy
* fix(read): trim trailing IFS whitespace when assigning final variable ([#2087](https://github.com/everruns/bashkit/pull/2087)) by @chaliy
* fix(parser): keep literal case patterns unexpanded ([#2086](https://github.com/everruns/bashkit/pull/2086)) by @chaliy
* fix(interpreter): suppress ERR trap in conditions ([#2085](https://github.com/everruns/bashkit/pull/2085)) by @chaliy
* fix(strings): preserve double-dash delimiter ([#2084](https://github.com/everruns/bashkit/pull/2084)) by @chaliy
* fix(interpreter): preserve mixed word IFS boundaries ([#2083](https://github.com/everruns/bashkit/pull/2083)) by @chaliy
* fix(deps): patch npm security advisories in lockfiles ([#2082](https://github.com/everruns/bashkit/pull/2082)) by @chaliy
* fix(parser): preserve expanded backslashes in glob dirs ([#2081](https://github.com/everruns/bashkit/pull/2081)) by @chaliy
* fix(expansion): preserve quoted operands when markers collide ([#2076](https://github.com/everruns/bashkit/pull/2076)) by @chaliy
* fix(fs): avoid duplicate lower hide accounting ([#2074](https://github.com/everruns/bashkit/pull/2074)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.11.0...v0.12.0

## [0.11.0] - 2026-06-16

### Highlights

- **`cwd` and `env` construction options for the Node and Python bindings** —
  callers can now set the starting working directory and initial environment
  directly at `Bash` construction time, instead of paying for a leading
  `cd`/`export` prelude on every run
  ([#2072](https://github.com/everruns/bashkit/pull/2072)).

### What's Changed

* feat(site): span runtime surface across full hero width ([#2079](https://github.com/everruns/bashkit/pull/2079)) by @chaliy
* Add GitHub sponsor username ([#2078](https://github.com/everruns/bashkit/pull/2078)) by @chaliy
* chore: pre-release maintenance — deps update, vet refresh, threat-model & changelog sync ([#2077](https://github.com/everruns/bashkit/pull/2077)) by @chaliy
* feat(site): simplify hero runtime snippet card ([#2075](https://github.com/everruns/bashkit/pull/2075)) by @chaliy
* chore: set package author metadata across PyPI, npm, and crates.io ([#2073](https://github.com/everruns/bashkit/pull/2073)) by @chaliy
* feat(bindings): expose cwd and env options to Node and Python ([#2072](https://github.com/everruns/bashkit/pull/2072)) by @chaliy
* chore(deps): bump zeroize to 1.9.0 and napi to 3.9.2 ([#2071](https://github.com/everruns/bashkit/pull/2071)) by @chaliy
* chore(ci): bump github-actions group (setup-uv, codecov, taiki-e) ([#2070](https://github.com/everruns/bashkit/pull/2070)) by @chaliy
* fix(deps): patch esbuild and PyO3 security advisories ([#2069](https://github.com/everruns/bashkit/pull/2069)) by @chaliy
* fix(paste): handle trailing -d flag ([#2057](https://github.com/everruns/bashkit/pull/2057)) by @chaliy
* fix(fs): preserve recursive delete child whiteouts ([#2056](https://github.com/everruns/bashkit/pull/2056)) by @chaliy
* fix(awk): cap multi-subscript arrays ([#2055](https://github.com/everruns/bashkit/pull/2055)) by @chaliy
* fix(parser): escape ANSI-C NUL sentinel collisions ([#2053](https://github.com/everruns/bashkit/pull/2053)) by @chaliy
* test(specs): back limitations.md stance rows with evidence tests ([#2051](https://github.com/everruns/bashkit/pull/2051)) by @chaliy
* fix(compgen): list builtins from the live registry, not hardcoded copies ([#2040](https://github.com/everruns/bashkit/pull/2040)) by @chaliy
* chore(specs): threat-model ledger — backfill 12 code-cited IDs, add drift lint, compress 21 KB ([#2039](https://github.com/everruns/bashkit/pull/2039)) by @chaliy
* feat: generated builtin inventory, limitations negative spec, spec/agent-config compression ([#2038](https://github.com/everruns/bashkit/pull/2038)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.10.0...v0.11.0

## [0.10.0] - 2026-06-11

### Highlights

- **Python custom builtins can now read and write the VFS** via a new `ctx.fs` handle on `BuiltinContext` — a Python `custom_builtins` callback gets a live, sandbox-respecting view of the interpreter's filesystem, just like the embedded `python3` builtin ([#2010](https://github.com/everruns/bashkit/pull/2010)). Huge thanks to first-time external contributor **[@dedeswim](https://github.com/dedeswim)** (Edoardo Debenedetti) for designing, testing, and landing this. 🎉
- **JS ↔ Python binding parity** — the JS bindings close the remaining gaps with the Python API (`ctx.fs`, network access, `shellState`) so custom builtins behave consistently across hosts ([#2036](https://github.com/everruns/bashkit/pull/2036)).
- **Real PCRE for `grep -P`** via `fancy-regex`, plus GNU long-option aliases ([#1846](https://github.com/everruns/bashkit/pull/1846)).
- **Broad security & resource-safety hardening sweep** — a deep DoS/panic audit ([#2006](https://github.com/everruns/bashkit/pull/2006)) plus dozens of targeted caps and budget-enforcement fixes across the interpreter, parser, and builtins (`rg`, `grep`, `awk`, `curl`, `find`, `tar`, `sqlite`, `bc`, `tr`, `iconv`), the VFS (CSPRNG random devices, lazy-materialization limits, FIFO file-count caps), streaming callbacks, and snapshot/restore.

### Contributors

Welcome and thank you to our first external contributor this cycle, **[@dedeswim](https://github.com/dedeswim)**, whose [#2010](https://github.com/everruns/bashkit/pull/2010) brings VFS access to Python custom builtins.

### What's Changed

* feat(js): close Python-binding parity gaps (ctx.fs, network, shellState) ([#2036](https://github.com/everruns/bashkit/pull/2036)) by @chaliy
* chore: maintenance pass — cargo update, vet refresh, doc/spec sync ([#2035](https://github.com/everruns/bashkit/pull/2035)) by @chaliy
* fix(history): bound persistent command history ([#2024](https://github.com/everruns/bashkit/pull/2024)) by @chaliy
* fix(awk): stream redirected output through vfs to enforce quotas ([#2023](https://github.com/everruns/bashkit/pull/2023)) by @chaliy
* fix(interpreter): preserve array budget for local shadows ([#2018](https://github.com/everruns/bashkit/pull/2018)) by @chaliy
* fix(readlink): cap symlink canonicalization paths ([#2015](https://github.com/everruns/bashkit/pull/2015)) by @chaliy
* fix(find): enforce 1 MiB output cap for -printf and default output ([#2034](https://github.com/everruns/bashkit/pull/2034)) by @chaliy
* fix(git): contain inspection pathspecs and refs ([#2032](https://github.com/everruns/bashkit/pull/2032)) by @chaliy
* fix(js): prevent ScriptedTool.executeSync deadlock on registered-tool invocation ([#2033](https://github.com/everruns/bashkit/pull/2033)) by @chaliy
* fix(expand): cap output bytes to prevent unbounded allocation by @chaliy
* fix(vfs): enforce file-count limit on FIFO creation by @chaliy
* fix(curl): cap multipart body assembly at request body limit by @chaliy
* fix(grep): enforce max-count limit to prevent unbounded output by @chaliy
* fix(rg): cap passthrough output at 10 MB per invocation by @chaliy
* feat(python): expose VFS to custom builtins via BuiltinContext.fs ([#2010](https://github.com/everruns/bashkit/pull/2010)) by @dedeswim
* fix(tree): bound traversal resources by @chaliy
* fix(vfs): use CSPRNG for random devices by @chaliy
* fix(awk): reject oversized single output writes by @chaliy
* fix(python): avoid async callback GIL deadlock via unbounded work channel by @chaliy
* fix(builtins): reject zero join fields ([#2027](https://github.com/everruns/bashkit/pull/2027)) by @chaliy
* fix(parser): avoid brace range budget overflow ([#2020](https://github.com/everruns/bashkit/pull/2020)) by @chaliy
* fix(parser): avoid quadratic quote marker insertion ([#2013](https://github.com/everruns/bashkit/pull/2013)) by @chaliy
* fix(interpreter): shadow arrays for bare local declarations ([#2011](https://github.com/everruns/bashkit/pull/2011)) by @chaliy
* fix(python): restore deterministic teardown for async-callback machinery ([#2009](https://github.com/everruns/bashkit/pull/2009)) by @chaliy
* fix(python): keep private-loop worker off Python during interpreter exit ([#2008](https://github.com/everruns/bashkit/pull/2008)) by @chaliy
* fix: harden DoS and panic surfaces found in deep security audit ([#2006](https://github.com/everruns/bashkit/pull/2006)) by @chaliy
* fix(ci): repair drift-workflow YAML and fix GIL deadlocks hanging Coverage ([#2007](https://github.com/everruns/bashkit/pull/2007)) by @chaliy
* fix(ci): suppress phantom failure for coreutils-args-drift on push events by @chaliy
* fix(interpreter): restore scoped local arrays ([#1936](https://github.com/everruns/bashkit/pull/1936)) by @chaliy
* fix(interpreter): clear BASH_SOURCE after cancelled exec ([#1931](https://github.com/everruns/bashkit/pull/1931)) by @chaliy
* fix(rg): cap colorized output growth by @chaliy
* fix(python): yield private async callbacks for timeouts ([#1918](https://github.com/everruns/bashkit/pull/1918)) by @chaliy
* fix(interpreter): resolve array default subscripts consistently ([#1965](https://github.com/everruns/bashkit/pull/1965)) by @chaliy
* fix(rg): emit all passthru only matches ([#1957](https://github.com/everruns/bashkit/pull/1957)) by @chaliy
* fix(ci): pin release action SHAs and scope permissions to job level ([#2001](https://github.com/everruns/bashkit/pull/2001)) by @chaliy
* fix(limits): count exec calls before parsing ([#2000](https://github.com/everruns/bashkit/pull/2000)) by @chaliy
* fix(parser): split unquoted mixed-quote suffix expansions ([#1969](https://github.com/everruns/bashkit/pull/1969)) by @chaliy
* fix(redirect): scope fd3 pending buffers ([#1923](https://github.com/everruns/bashkit/pull/1923)) by @chaliy
* fix(rg): merge context windows before expansion to prevent CPU DoS ([#1905](https://github.com/everruns/bashkit/pull/1905)) by @chaliy
* fix(expansion): bound operand quote marker search ([#1999](https://github.com/everruns/bashkit/pull/1999)) by @chaliy
* fix(grep): preserve recursive indexed search semantics ([#1987](https://github.com/everruns/bashkit/pull/1987)) by @chaliy
* fix(rg): correct quiet files-without-match status ([#1956](https://github.com/everruns/bashkit/pull/1956)) by @chaliy
* fix(builtins): reject checksum options ([#1945](https://github.com/everruns/bashkit/pull/1945)) by @chaliy
* fix(interpreter): bound explicit subshell nesting ([#1941](https://github.com/everruns/bashkit/pull/1941)) by @chaliy
* fix(interpreter): clear errexit_suppressed at subshell/function boundaries ([#1986](https://github.com/everruns/bashkit/pull/1986)) by @chaliy
* fix(interpreter): escape quoted expansions adjacent to unquoted globs ([#1972](https://github.com/everruns/bashkit/pull/1972)) by @chaliy
* fix(examples): avoid provider symlink clobber ([#1970](https://github.com/everruns/bashkit/pull/1970)) by @chaliy
* fix(read): treat adjacent mixed IFS delimiters as one sequence ([#1964](https://github.com/everruns/bashkit/pull/1964)) by @chaliy
* fix(test): isolate real bash spec comparisons ([#1995](https://github.com/everruns/bashkit/pull/1995)) by @chaliy
* fix(jq): bind setpath arguments before recursion ([#1993](https://github.com/everruns/bashkit/pull/1993)) by @chaliy
* fix(builtins): resolve readlink canonical symlinks ([#1992](https://github.com/everruns/bashkit/pull/1992)) by @chaliy
* fix(bench): isolate I/O benchmark file writes ([#1991](https://github.com/everruns/bashkit/pull/1991)) by @chaliy
* fix(bench): secure parallel benchmark cache ([#1990](https://github.com/everruns/bashkit/pull/1990)) by @chaliy
* fix(pi): isolate bashkit state per agent start ([#1989](https://github.com/everruns/bashkit/pull/1989)) by @chaliy
* fix(security): remove repo-controlled Claude startup hook ([#1988](https://github.com/everruns/bashkit/pull/1988)) by @chaliy
* fix(iconv): reject unsupported target suffixes ([#1974](https://github.com/everruns/bashkit/pull/1974)) by @chaliy
* fix(fuzz): exercise template renderer in template_fuzz ([#1973](https://github.com/everruns/bashkit/pull/1973)) by @chaliy
* fix(builtins): gate jq command metadata ([#1971](https://github.com/everruns/bashkit/pull/1971)) by @chaliy
* fix(alias): preserve mixed quoted glob reparse ([#1968](https://github.com/everruns/bashkit/pull/1968)) by @chaliy
* fix(parser): ignore subscript equals in array appends ([#1967](https://github.com/everruns/bashkit/pull/1967)) by @chaliy
* fix(strings): preserve dash-prefixed filenames ([#1966](https://github.com/everruns/bashkit/pull/1966)) by @chaliy
* fix(fs): enforce POSIX mount path prefixes ([#1963](https://github.com/everruns/bashkit/pull/1963)) by @chaliy
* fix(bench): avoid predictable sqlite temp file ([#1962](https://github.com/everruns/bashkit/pull/1962)) by @chaliy
* fix(rg): honor rgignore precedence over gitignore ([#1961](https://github.com/everruns/bashkit/pull/1961)) by @chaliy
* fix(interpreter): clear BASH_SOURCE transient state ([#1951](https://github.com/everruns/bashkit/pull/1951)) by @chaliy
* fix(curl): validate multipart URLs before upload reads ([#1943](https://github.com/everruns/bashkit/pull/1943)) by @chaliy
* fix(awk): bound getline file cache ([#1932](https://github.com/everruns/bashkit/pull/1932)) by @chaliy
* fix(vfs): preserve UTF-8 file decoding ([#1985](https://github.com/everruns/bashkit/pull/1985)) by @chaliy
* fix(find): consume negated type predicate ([#1978](https://github.com/everruns/bashkit/pull/1978)) by @chaliy
* fix(api): clear tty state when disabled ([#1984](https://github.com/everruns/bashkit/pull/1984)) by @chaliy
* fix(sort): preserve stable equal-key order ([#1983](https://github.com/everruns/bashkit/pull/1983)) by @chaliy
* fix(interpreter): honor errexit for final and-or failures ([#1982](https://github.com/everruns/bashkit/pull/1982)) by @chaliy
* fix(builtins): enforce head byte limit for utf8 stdin ([#1981](https://github.com/everruns/bashkit/pull/1981)) by @chaliy
* fix(interpreter): scope errexit suppression ([#1980](https://github.com/everruns/bashkit/pull/1980)) by @chaliy
* fix(parser): decode escaped-dollar sentinel in literal continuations ([#1979](https://github.com/everruns/bashkit/pull/1979)) by @chaliy
* fix(js): restore BashTool VFS compatibility APIs ([#1976](https://github.com/everruns/bashkit/pull/1976)) by @chaliy
* fix(builtins): preserve read tail delimiters ([#1977](https://github.com/everruns/bashkit/pull/1977)) by @chaliy
* fix(interpreter): reset all set short option state ([#1975](https://github.com/everruns/bashkit/pull/1975)) by @chaliy
* fix(interpreter): use CallFrame::new in test to avoid field drift by @chaliy
* fix(rg): honor `--` delimiter when checking help/version flags ([#1960](https://github.com/everruns/bashkit/pull/1960)) by @chaliy
* fix(rg): escape glob class set operators ([#1959](https://github.com/everruns/bashkit/pull/1959)) by @chaliy
* fix(rg): sort metadata across explicit paths ([#1958](https://github.com/everruns/bashkit/pull/1958)) by @chaliy
* fix(rg): preserve indexed explicit binary inputs ([#1955](https://github.com/everruns/bashkit/pull/1955)) by @chaliy
* fix(tests): target consolidated integration harness ([#1954](https://github.com/everruns/bashkit/pull/1954)) by @chaliy
* fix(find): honor -print0, support negated -type, and fail on dangling -not ([#1953](https://github.com/everruns/bashkit/pull/1953)) by @chaliy
* fix(interpreter): respect parentheses in conditional precedence ([#1952](https://github.com/everruns/bashkit/pull/1952)) by @chaliy
* fix(curl): escape multipart backslashes ([#1950](https://github.com/everruns/bashkit/pull/1950)) by @chaliy
* fix(interpreter): isolate RANDOM state in child contexts ([#1949](https://github.com/everruns/bashkit/pull/1949)) by @chaliy
* fix(expansion): keep operand quote state out of variable data ([#1948](https://github.com/everruns/bashkit/pull/1948)) by @chaliy
* fix(cli): reserve removed mcp command ([#1947](https://github.com/everruns/bashkit/pull/1947)) by @chaliy
* fix(tar): enforce limits for stdout extraction ([#1946](https://github.com/everruns/bashkit/pull/1946)) by @chaliy
* fix(base64): preserve binary data ([#1996](https://github.com/everruns/bashkit/pull/1996)) by @chaliy
* test(redirects): verify combined file redirection ([#1994](https://github.com/everruns/bashkit/pull/1994)) by @chaliy
* fix(eval): enforce CSV row expectations ([#1997](https://github.com/everruns/bashkit/pull/1997)) by @chaliy
* fix(interpreter): propagate shell opts through subshells by @chaliy
* fix(interpreter): reset fd redirect state after subshell exec failure by @chaliy
* fix(python): expose keyed snapshot restore APIs by @chaliy
* fix(tool): honor timeouts in ScriptedTool ([#1944](https://github.com/everruns/bashkit/pull/1944)) by @chaliy
* fix(bc): cap scale precision ([#1942](https://github.com/everruns/bashkit/pull/1942)) by @chaliy
* fix(interpreter): guard malformed nameref array targets ([#1940](https://github.com/everruns/bashkit/pull/1940)) by @chaliy
* fix(fs): allow snapshot restores at file count limit ([#1939](https://github.com/everruns/bashkit/pull/1939)) by @chaliy
* fix(builtins): bound tr unicode range expansion ([#1938](https://github.com/everruns/bashkit/pull/1938)) by @chaliy
* fix(trace): clear events after failed exec ([#1937](https://github.com/everruns/bashkit/pull/1937)) by @chaliy
* fix(grep): validate indexed recursive search paths ([#1934](https://github.com/everruns/bashkit/pull/1934)) by @chaliy
* fix(history): persist history clear immediately ([#1935](https://github.com/everruns/bashkit/pull/1935)) by @chaliy
* fix(fs): reject live self mounts ([#1933](https://github.com/everruns/bashkit/pull/1933)) by @chaliy
* fix(interpreter): avoid quadratic invalid bracket glob scans ([#1930](https://github.com/everruns/bashkit/pull/1930)) by @chaliy
* fix(interpreter): suppress streaming for captured EXIT traps ([#1929](https://github.com/everruns/bashkit/pull/1929)) by @chaliy
* fix(interpreter): keep local arrays scoped to functions ([#1928](https://github.com/everruns/bashkit/pull/1928)) by @chaliy
* fix(vfs): enforce lazy file materialization limits ([#1927](https://github.com/everruns/bashkit/pull/1927)) by @chaliy
* fix(curl): defer data-file reads until URL/network validation and cap request body ([#1926](https://github.com/everruns/bashkit/pull/1926)) by @chaliy
* fix(typescript): cap VM timeout by Bash deadline ([#1925](https://github.com/everruns/bashkit/pull/1925)) by @chaliy
* fix(awk): constant-time output accounting + redirect-target cap ([#1924](https://github.com/everruns/bashkit/pull/1924)) by @chaliy
* fix(limits): preserve strict zero budgets ([#1922](https://github.com/everruns/bashkit/pull/1922)) by @chaliy
* fix(realfs): reject movable symlink parent targets ([#1920](https://github.com/everruns/bashkit/pull/1920)) by @chaliy
* fix(ci): verify pinned ripgrep archive digest ([#1904](https://github.com/everruns/bashkit/pull/1904)) by @chaliy
* fix(rg): contain followed symlink targets ([#1903](https://github.com/everruns/bashkit/pull/1903)) by @chaliy
* fix(rg): restore multiline match early exit ([#1901](https://github.com/everruns/bashkit/pull/1901)) by @chaliy
* fix(python): use VFS append API ([#1900](https://github.com/everruns/bashkit/pull/1900)) by @chaliy
* fix(grep): stream only-matching ranges ([#1899](https://github.com/everruns/bashkit/pull/1899)) by @chaliy
* fix(tool): sanitize ToolImpl callback errors ([#1917](https://github.com/everruns/bashkit/pull/1917)) by @chaliy
* fix(glob): keep quoted expansion metachars literal ([#1916](https://github.com/everruns/bashkit/pull/1916)) by @chaliy
* fix(fs): check overlay mtime limits before lower reads ([#1915](https://github.com/everruns/bashkit/pull/1915)) by @chaliy
* fix(python): bound lazy file provider materialization ([#1914](https://github.com/everruns/bashkit/pull/1914)) by @chaliy
* fix(streaming): enforce stdout/stderr caps for live callbacks ([#1912](https://github.com/everruns/bashkit/pull/1912)) by @chaliy
* fix(parser): bound process substitution body parsing ([#1911](https://github.com/everruns/bashkit/pull/1911)) by @chaliy
* fix(interpreter): restore timeout function depth baseline ([#1910](https://github.com/everruns/bashkit/pull/1910)) by @chaliy
* fix(python): bound direct glob traversal ([#1909](https://github.com/everruns/bashkit/pull/1909)) by @chaliy
* fix(interpreter): reset fd3 capture state across execs ([#1908](https://github.com/everruns/bashkit/pull/1908)) by @chaliy
* fix(sqlite): strip BOM before policy parsing ([#1907](https://github.com/everruns/bashkit/pull/1907)) by @chaliy
* fix(coreutils-port): reject shadowable `value_parser!` macros ([#1906](https://github.com/everruns/bashkit/pull/1906)) by @chaliy
* fix(ci): verify release tag integrity before creating GitHub release ([#1897](https://github.com/everruns/bashkit/pull/1897)) by @chaliy
* fix(ci): pin publish.yml action refs to immutable commit SHAs by @chaliy
* fix(ci): pin publish-python.yml action refs to immutable commit SHAs ([#1895](https://github.com/everruns/bashkit/pull/1895)) by @chaliy
* fix(ci): add --ignore-scripts to pnpm add in publish-js.yml ([#1894](https://github.com/everruns/bashkit/pull/1894)) by @chaliy
* fix(ci): pin publish-js.yml action refs to immutable commit SHAs ([#1893](https://github.com/everruns/bashkit/pull/1893)) by @chaliy
* fix(ci): verify publish source is on main before running code with secrets in publish-js.yml ([#1892](https://github.com/everruns/bashkit/pull/1892)) by @chaliy
* fix(ci): pin js.yml action refs to immutable commit SHAs ([#1891](https://github.com/everruns/bashkit/pull/1891)) by @chaliy
* fix(ci): restrict secret-bearing steps to push-to-main only in js.yml ([#1890](https://github.com/everruns/bashkit/pull/1890)) by @chaliy
* fix(ci): restrict secret-bearing steps to push events only in ci.yml ([#1889](https://github.com/everruns/bashkit/pull/1889)) by @chaliy
* fix(ci): prevent shell injection via workflow_dispatch duration input in fuzz.yml ([#1887](https://github.com/everruns/bashkit/pull/1887)) by @chaliy
* fix(ci): pin nightly.yml actions to immutable commit SHAs ([#1888](https://github.com/everruns/bashkit/pull/1888)) by @chaliy
* fix(ci): pin fuzz.yml actions to immutable commit SHAs ([#1886](https://github.com/everruns/bashkit/pull/1886)) by @chaliy
* fix(ci): pin coverage.yml actions to immutable commit SHAs ([#1885](https://github.com/everruns/bashkit/pull/1885)) by @chaliy
* fix(ci): pin coreutils-args-drift.yml actions to immutable commit SHAs ([#1884](https://github.com/everruns/bashkit/pull/1884)) by @chaliy
* fix(ci): pin cli-binaries.yml actions to immutable commit SHAs ([#1883](https://github.com/everruns/bashkit/pull/1883)) by @chaliy
* fix(ci): pin ci.yml actions to immutable commit SHAs ([#1882](https://github.com/everruns/bashkit/pull/1882)) by @chaliy
* fix(parser): cap nested parameter expansion lexing ([#1881](https://github.com/everruns/bashkit/pull/1881)) by @chaliy
* fix(ci): harden release and CLI tag validation ([#1879](https://github.com/everruns/bashkit/pull/1879)) by @chaliy
* fix(sqlite): bound .dump output cumulatively across all tables ([#1880](https://github.com/everruns/bashkit/pull/1880)) by @chaliy
* fix(limits): prevent exec counter overflow via saturating arithmetic ([#1878](https://github.com/everruns/bashkit/pull/1878)) by @chaliy
* fix(js): escape tool output XML delimiters in openai wrapper ([#1877](https://github.com/everruns/bashkit/pull/1877)) by @chaliy
* chore(ci): pin site workflow actions to commit SHAs ([#1875](https://github.com/everruns/bashkit/pull/1875)) by @chaliy
* fix(js): suppress stack traces from onOutput callback errors ([#1873](https://github.com/everruns/bashkit/pull/1873)) by @chaliy
* fix(js): escape tool output XML delimiters in anthropic wrapper ([#1876](https://github.com/everruns/bashkit/pull/1876)) by @chaliy
* chore(ci): pin python workflow actions to commit SHAs ([#1874](https://github.com/everruns/bashkit/pull/1874)) by @chaliy
* fix(examples): enforce timeout parameter in bashkit-pi bash tool ([#1872](https://github.com/everruns/bashkit/pull/1872)) by @chaliy
* chore(deepsec): upgrade scanner ([#1871](https://github.com/everruns/bashkit/pull/1871)) by @chaliy
* feat(grep): real PCRE -P via fancy-regex and GNU long-option aliases ([#1846](https://github.com/everruns/bashkit/pull/1846)) by @chaliy
* fix(ci): drop redundant version stanza from Homebrew formula ([#1845](https://github.com/everruns/bashkit/pull/1845)) by @chaliy


**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.9.0...v0.10.0

## [0.9.0] - 2026-06-02

### Highlights

- **Pyodide/Emscripten (wasm32) Python wheel** — a reduced-feature `wasm32-unknown-emscripten` Python wheel now ships, enabling the embedded Python builtin in browser/wasm hosts ([#1811](https://github.com/everruns/bashkit/pull/1811)).
- **Broad resource-safety hardening sweep** — fuel/budget enforcement and memory caps across the interpreter, parser, `rg`, `sqlite`, snapshot, and expansion paths (arithmetic expansion bounds, coproc/process-substitution budgets, heredoc reinjection fuel, brace-step overflow, compound-array limits, replacement-growth caps, sqlite result memory cap).
- **JS BashTool snapshot authentication** plus keyed snapshot APIs and snapshot counter/byte-accounting fixes for correct resume.
- Benches snapshot site page and CI hardening for the release/publish workflows.

### What's Changed

* chore(ci): pin Pyodide wheel toolchain and document browser verification ([#1843](https://github.com/everruns/bashkit/pull/1843)) by @chaliy
* fix(js): authenticate BashTool snapshots ([#1838](https://github.com/everruns/bashkit/pull/1838)) by @chaliy
* fix(interpreter): bound arithmetic variable expansion ([#1828](https://github.com/everruns/bashkit/pull/1828)) by @chaliy
* fix(streaming): clear output callback on cancellation by @chaliy
* fix(snapshot): account function source bytes by @chaliy
* fix(awk): reject chained range patterns by @chaliy
* fix(snapshot): preserve counters on resume by @chaliy
* fix(sqlite): cap result memory growth by @chaliy
* fix(sqlite): invalidate engine cache on snapshot restore by @chaliy
* fix(scripted-tool): isolate extension invocation traces by @chaliy
* fix(tool_def): bound parsed array flag inputs by @chaliy
* fix(rg): cap replacement expansion by @chaliy
* fix(rg): stream summary scans to avoid eager line allocation by @chaliy
* fix(parser): charge heredoc reinjection to parser fuel by @chaliy
* fix(ci): scope Doppler token to secret fetch steps by @chaliy
* fix(interpreter): prevent brace step overflow by @chaliy
* fix(parser): enforce coproc parser limits by @chaliy
* fix(limits): enforce budgets for local compound arrays by @chaliy
* fix(interpreter): scope deferred process substitutions by @chaliy
* fix(interpreter): gate allexport env updates by @chaliy
* fix(interpreter): cap word-split array assignments by @chaliy
* fix(ci): validate CLI release tag input by @chaliy
* fix(interpreter): avoid IFS nameref recursion by @chaliy
* fix(js): expose keyed snapshot APIs by @chaliy
* fix(interpreter): clear transient stdin after timeouts by @chaliy
* fix(ci): verify release publish refs by @chaliy
* fix(parser): debit nested process substitution budgets by @chaliy
* fix(expansion): cap per-element replacement growth by @chaliy
* fix(rg): bound ignore rule resource use by @chaliy
* fix(ci): use integration test binary for cat/tac spec tests in drift workflow by @chaliy
* feat(python): add Pyodide/Emscripten (wasm32) wheel ([#1811](https://github.com/everruns/bashkit/pull/1811)) by @chaliy
* chore(deps): bump the rust-dependencies group with 3 updates by @dependabot
* fix(interpreter): preserve legacy nameref targets ([#1810](https://github.com/everruns/bashkit/pull/1810)) by @chaliy
* feat(site): add benches snapshot page ([#1789](https://github.com/everruns/bashkit/pull/1789)) by @chaliy
* chore(python): bump monty to v0.0.18 ([#1809](https://github.com/everruns/bashkit/pull/1809)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.8.0...v0.9.0

## [0.8.0] - 2026-05-28

### Highlights

- **Python `open()` support** — VFS-backed `open()` / `Path.open()` read, write, and append now work in the embedded Python builtin, so LLM-generated `with open("/tmp/...")` scripts run instead of failing. Host filesystem and network stay unavailable to Python ([#1800](https://github.com/everruns/bashkit/pull/1800)).
- Further `rg` parity and hardening fixes (default type globs, JSON context fanout cap, root-arg allocation) plus interpreter fixes for variable attribute/nameref persistence and persistent file descriptor validation.

### What's Changed

* ci: reclaim runner disk before disk-hungry scheduled jobs ([#1807](https://github.com/everruns/bashkit/pull/1807)) by @chaliy
* fix(rg): align r and tf default type globs with ripgrep ([#1805](https://github.com/everruns/bashkit/pull/1805)) by @chaliy
* fix(rg): cap JSON context event fanout ([#1804](https://github.com/everruns/bashkit/pull/1804)) by @chaliy
* fix(interpreter): persist var attrs and namerefs across shell state restore ([#1803](https://github.com/everruns/bashkit/pull/1803)) by @chaliy
* fix(interpreter): reject negative persistent file descriptors ([#1802](https://github.com/everruns/bashkit/pull/1802)) by @chaliy
* fix(rg): avoid root arg string cloning across candidates ([#1801](https://github.com/everruns/bashkit/pull/1801)) by @chaliy
* feat(python): support vfs-backed open ([#1800](https://github.com/everruns/bashkit/pull/1800)) by @chaliy
* feat(site): add bashkit logo assets ([#1799](https://github.com/everruns/bashkit/pull/1799)) by @chaliy
* fix(ci): bypass pnpm `--` separator that breaks napi build flag forwarding ([#1798](https://github.com/everruns/bashkit/pull/1798)) by @chaliy
* fix(site): add homepage canonical link header ([#1797](https://github.com/everruns/bashkit/pull/1797)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.7.2...v0.8.0

## [0.7.2] - 2026-05-27

### Highlights

- **Maintenance release** — rolls up ~25 `rg` hardening fixes, a CoW subshell-snapshot perf landmark ([#1767](https://github.com/everruns/bashkit/pull/1767)), security tightening (FD cap [#1780](https://github.com/everruns/bashkit/pull/1780), tool-hook enforcement for `command` [#1781](https://github.com/everruns/bashkit/pull/1781)), a `BuiltinHelper` refactor ([#1788](https://github.com/everruns/bashkit/pull/1788)), and test/build hygiene work.

### What's Changed

* chore(tests): move OverlayFs path-validation tests inline ([#1795](https://github.com/everruns/bashkit/pull/1795)) by @chaliy
* chore(tests): consolidate integration test binaries into one ([#1794](https://github.com/everruns/bashkit/pull/1794)) by @chaliy
* chore(build): slim test binaries, document cargo test --all-features hazard ([#1793](https://github.com/everruns/bashkit/pull/1793)) by @chaliy
* feat(site): add homepage markdown negotiation by @chaliy
* fix(interpreter): isolate bash -c / sh -c from parent shell state ([#1791](https://github.com/everruns/bashkit/pull/1791)) by @chaliy
* fix(interpreter): resolve array elements in arithmetic param expansion ([#1790](https://github.com/everruns/bashkit/pull/1790)) by @chaliy
* refactor(builtins): BuiltinHelper trait, centralized limits, split ls/awk ([#1788](https://github.com/everruns/bashkit/pull/1788)) by @chaliy
* fix(rg): resolve type filters after type db mutations ([#1787](https://github.com/everruns/bashkit/pull/1787)) by @chaliy
* chore: normalize Bashkit capitalization ([#1786](https://github.com/everruns/bashkit/pull/1786)) by @chaliy
* fix(rg): apply global sort for explicit path sets ([#1785](https://github.com/everruns/bashkit/pull/1785)) by @chaliy
* fix(rg): harden hyperlink URL interpolation ([#1784](https://github.com/everruns/bashkit/pull/1784)) by @chaliy
* fix(rg): bound color match amplification for dense patterns ([#1783](https://github.com/everruns/bashkit/pull/1783)) by @chaliy
* fix(rg): bound --colors parsing and sanitize invalid spec echo ([#1782](https://github.com/everruns/bashkit/pull/1782)) by @chaliy
* fix(interpreter): enforce tool hooks for command host-builtins ([#1781](https://github.com/everruns/bashkit/pull/1781)) by @chaliy
* fix(security): cap persistent file descriptors ([#1780](https://github.com/everruns/bashkit/pull/1780)) by @chaliy
* chore(bench): refresh runtime comparison + add in-proc reminder ([#1778](https://github.com/everruns/bashkit/pull/1778)) by @chaliy
* chore(bench): move criterion results to crates/bashkit/benches/results ([#1774](https://github.com/everruns/bashkit/pull/1774)) by @chaliy
* chore(eval): refresh model lineup with Opus 4.7 and GPT-5.5 ([#1773](https://github.com/everruns/bashkit/pull/1773)) by @chaliy
* chore(skills): hide private workflow skills ([#1772](https://github.com/everruns/bashkit/pull/1772)) by @chaliy
* test(bench): cover VarAttrs/BashFlags + add VFS/rg/glob benches ([#1770](https://github.com/everruns/bashkit/pull/1770)) by @chaliy
* chore(deps): bump serde_json to 1.0.150 and reqwest to 0.13.4 ([#1769](https://github.com/everruns/bashkit/pull/1769)) by @dependabot
* chore(ci): bump pnpm/action-setup from 4 to 6 ([#1768](https://github.com/everruns/bashkit/pull/1768)) by @dependabot
* perf(interpreter): CoW subshell snapshots, attribute bitset, flag cache ([#1767](https://github.com/everruns/bashkit/pull/1767)) by @chaliy
* chore(js): migrate packages to pnpm ([#1766](https://github.com/everruns/bashkit/pull/1766)) by @chaliy
* fix(rg): honor explicit file path parity ([#1765](https://github.com/everruns/bashkit/pull/1765)) by @chaliy
* chore(deps): bump turso_core from 0.6.0 to 0.6.1 ([#1764](https://github.com/everruns/bashkit/pull/1764)) by @dependabot
* ci(nightly): raise ASAN timeout to 90 minutes ([#1761](https://github.com/everruns/bashkit/pull/1761)) by @chaliy
* fix(tac): preserve unterminated last line on reversal ([#1760](https://github.com/everruns/bashkit/pull/1760)) by @chaliy
* fix(rg): match output mode precedence ([#1759](https://github.com/everruns/bashkit/pull/1759)) by @chaliy
* chore(site): allow AI content signals ([#1758](https://github.com/everruns/bashkit/pull/1758)) by @chaliy
* fix(docs-grep-agent): stop mounting lockfile-bearing example dirs ([#1757](https://github.com/everruns/bashkit/pull/1757)) by @chaliy
* test(rg): cover binary default reporting for explicit inputs and stdin ([#1756](https://github.com/everruns/bashkit/pull/1756)) by @chaliy
* fix(rg): preserve collected diagnostics in quiet match paths ([#1755](https://github.com/everruns/bashkit/pull/1755)) by @chaliy
* fix(rg): count unrestricted flags independently ([#1754](https://github.com/everruns/bashkit/pull/1754)) by @chaliy
* fix(rg): skip indexed prefilter for --crlf searches ([#1753](https://github.com/everruns/bashkit/pull/1753)) by @chaliy
* fix(rg): apply max-count after multiline invert ([#1752](https://github.com/everruns/bashkit/pull/1752)) by @chaliy
* fix(rg): align -u ignore classes with --no-ignore ([#1751](https://github.com/everruns/bashkit/pull/1751)) by @chaliy
* fix(rg): clear explicit line-number state on negation ([#1750](https://github.com/everruns/bashkit/pull/1750)) by @chaliy
* fix(rg): honor --no-context-separator between files ([#1749](https://github.com/everruns/bashkit/pull/1749)) by @chaliy
* fix(rg): avoid false --generate detection in value arguments ([#1748](https://github.com/everruns/bashkit/pull/1748)) by @chaliy
* fix(rg): skip indexed prefilter for --no-unicode non-literal queries ([#1747](https://github.com/everruns/bashkit/pull/1747)) by @chaliy
* fix(rg): keep parent dot-ignore active for --no-ignore-vcs ([#1746](https://github.com/everruns/bashkit/pull/1746)) by @chaliy
* fix(rg): bound ignore rule parsing and traversal memory ([#1745](https://github.com/everruns/bashkit/pull/1745)) by @chaliy
* fix(rg): avoid quadratic glob toggle recompilation ([#1744](https://github.com/everruns/bashkit/pull/1744)) by @chaliy
* fix(rg): cap brace alternation recursion depth ([#1743](https://github.com/everruns/bashkit/pull/1743)) by @chaliy
* fix(rg): avoid eager match vector allocation ([#1742](https://github.com/everruns/bashkit/pull/1742)) by @chaliy
* fix(ci): close DOPPLER_AVAILABLE bypass in examples workflow ([#1741](https://github.com/everruns/bashkit/pull/1741)) by @chaliy
* feat(site): negotiate markdown docs by @chaliy
* docs(site): add agent development quickstart by @chaliy
* docs(readme): remove stale install version pins by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.7.1...v0.7.2

## [0.7.1] - 2026-05-25

### Fixed

* fix(ci): skip publish-js AI examples step on Windows + Node 24. The libuv assertion `!(handle->flags & UV_HANDLE_CLOSING)` fires during process shutdown of the example scripts on that combination only, blocking the npm publish in v0.7.0. The same scripts pass on every other platform/Node combination, so the step is gated off for `runner.os == 'Windows' && matrix.node == '24'`.

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.7.0...v0.7.1

## [0.7.0] - 2026-05-25

### Highlights

- **Ripgrep (`rg`) parity push** — ~80 PRs landed expanding the `rg` builtin to near-feature-parity with upstream ripgrep: pcre2, multiline, encoding, glob brace/character-class/globstar, comprehensive default file types, ignore-file precedence (parent + global git ignore), preprocessor controls, hyperlink prefixes, ansi/hex colour styles, sort-by-modified, stats, max-filesize, mmap/engine flags, gzip search, follow-symlinks, and many bug fixes for output-mode precedence and binary-search behaviour.
- **Host-owned `BuiltinRegistry` API** — embedders (JS, Python, Rust) can now register and remove builtins at any point in the interpreter's lifetime via `Bash::builder().builtin_registry(...)` and `addBuiltin` / `removeBuiltin` on `Bash` / `BashTool`. Replaces the rebuild-on-register approach (which silently wiped the in-memory VFS). Brought to Python parity via `add_builtin` / `remove_builtin` ([#1721](https://github.com/everruns/bashkit/pull/1721), [#1732](https://github.com/everruns/bashkit/pull/1732), [#1733](https://github.com/everruns/bashkit/pull/1733)).
- **VFS read-only enforcement for live mounts** — `readonly_filesystem` now reliably blocks runtime mount writes ([#1691](https://github.com/everruns/bashkit/pull/1691)).
- **Maintenance pass** — turso 0.5.3→0.6.0, langchain examples to v1.x, fuzz leak-guard hardening, dependency-edge cleanup ([#1632](https://github.com/everruns/bashkit/pull/1632), [#1635](https://github.com/everruns/bashkit/pull/1635), [#1636](https://github.com/everruns/bashkit/pull/1636), [#1639](https://github.com/everruns/bashkit/pull/1639)).

### What's Changed

* fix(rg): avoid eager rg allocations in low-output/search-json paths ([#1690](https://github.com/everruns/bashkit/pull/1690)) by @chaliy
* fix(rg): cap replacement expansion output ([#1650](https://github.com/everruns/bashkit/pull/1650)) by @chaliy
* feat(python): wire custom builtins through BuiltinRegistry ([#1733](https://github.com/everruns/bashkit/pull/1733)) by @chaliy
* chore(ci): scope homebrew-tap push to dedicated PAT ([#1735](https://github.com/everruns/bashkit/pull/1735)) by @chaliy
* fix(rg): match explicit binary search ([#1736](https://github.com/everruns/bashkit/pull/1736)) by @chaliy
* test(js): benchmark customBuiltins callback overhead from bash ([#1734](https://github.com/everruns/bashkit/pull/1734)) by @chaliy
* fix(ci): close fork-PR secret exfiltration in examples job (TM-INF-026) ([#1728](https://github.com/everruns/bashkit/pull/1728)) by @chaliy
* docs(js): add customBuiltins example, README sections, and public guide ([#1726](https://github.com/everruns/bashkit/pull/1726)) by @chaliy
* feat(js): guardrail against executeSync + custom builtin deadlock ([#1732](https://github.com/everruns/bashkit/pull/1732)) by @chaliy
* fix(rg): avoid quadratic multiline matching hot path ([#1689](https://github.com/everruns/bashkit/pull/1689)) by @chaliy
* fix(rg): bound gzip decompression in search-zip mode ([#1687](https://github.com/everruns/bashkit/pull/1687)) by @chaliy
* fix(fs): enforce readonly_filesystem for runtime live mounts ([#1691](https://github.com/everruns/bashkit/pull/1691)) by @chaliy
* fix(rg): gate explicit symlink dereference behind --follow ([#1688](https://github.com/everruns/bashkit/pull/1688)) by @chaliy
* fix(rg): reject empty pattern with --only-matching ([#1649](https://github.com/everruns/bashkit/pull/1649)) by @chaliy
* fix(rg): match quiet output precedence by @chaliy
* fix(rg): match json event modes ([#1730](https://github.com/everruns/bashkit/pull/1730)) by @chaliy
* fix(rg): match only-output modes ([#1729](https://github.com/everruns/bashkit/pull/1729)) by @chaliy
* fix(rg): match zip extension behavior ([#1727](https://github.com/everruns/bashkit/pull/1727)) by @chaliy
* feat(core,js): host-owned mutable BuiltinRegistry ([#1721](https://github.com/everruns/bashkit/pull/1721)) by @chaliy
* fix(rg): match pre and zip precedence ([#1723](https://github.com/everruns/bashkit/pull/1723)) by @chaliy
* feat(rg): sort by modified time ([#1720](https://github.com/everruns/bashkit/pull/1720)) by @chaliy
* fix(ci): harden python wheel builds ([#1722](https://github.com/everruns/bashkit/pull/1722)) by @chaliy
* feat(rg): support pcre2 patterns ([#1719](https://github.com/everruns/bashkit/pull/1719)) by @chaliy
* feat(rg): complete real file types ([#1718](https://github.com/everruns/bashkit/pull/1718)) by @chaliy
* feat(rg): add document file types ([#1717](https://github.com/everruns/bashkit/pull/1717)) by @chaliy
* feat(rg): add project file types ([#1716](https://github.com/everruns/bashkit/pull/1716)) by @chaliy
* feat(rg): add metadata file types ([#1715](https://github.com/everruns/bashkit/pull/1715)) by @chaliy
* feat(rg): add more real file types ([#1714](https://github.com/everruns/bashkit/pull/1714)) by @chaliy
* feat(rg): add format file types ([#1713](https://github.com/everruns/bashkit/pull/1713)) by @chaliy
* feat(rg): add common real rg file types ([#1712](https://github.com/everruns/bashkit/pull/1712)) by @chaliy
* feat(rg): add early real rg file types ([#1711](https://github.com/everruns/bashkit/pull/1711)) by @chaliy
* feat(rg): add more real rg file types ([#1710](https://github.com/everruns/bashkit/pull/1710)) by @chaliy
* feat(rg): add additional default file types ([#1709](https://github.com/everruns/bashkit/pull/1709)) by @chaliy
* feat(rg): add more language file types ([#1708](https://github.com/everruns/bashkit/pull/1708)) by @chaliy
* feat(rg): support globstar directory prefixes ([#1707](https://github.com/everruns/bashkit/pull/1707)) by @chaliy
* feat(rg): add more default file types ([#1706](https://github.com/everruns/bashkit/pull/1706)) by @chaliy
* feat(rg): support escaped glob metacharacters ([#1705](https://github.com/everruns/bashkit/pull/1705)) by @chaliy
* feat(rg): support glob brace alternation ([#1704](https://github.com/everruns/bashkit/pull/1704)) by @chaliy
* feat(rg): support glob character classes ([#1703](https://github.com/everruns/bashkit/pull/1703)) by @chaliy
* feat(rg): add common file types ([#1702](https://github.com/everruns/bashkit/pull/1702)) by @chaliy
* feat(rg): support hex ansi color numbers ([#1701](https://github.com/everruns/bashkit/pull/1701)) by @chaliy
* feat(rg): support ansi color numbers ([#1700](https://github.com/everruns/bashkit/pull/1700)) by @chaliy
* feat(rg): support highlight colors ([#1699](https://github.com/everruns/bashkit/pull/1699)) by @chaliy
* feat(rg): validate sort choices ([#1698](https://github.com/everruns/bashkit/pull/1698)) by @chaliy
* feat(rg): support all file types ([#1697](https://github.com/everruns/bashkit/pull/1697)) by @chaliy
* feat(rg): honor option delimiter ([#1696](https://github.com/everruns/bashkit/pull/1696)) by @chaliy
* feat(rg): parse separator escapes as bytes ([#1695](https://github.com/everruns/bashkit/pull/1695)) by @chaliy
* feat(rg): emit hyperlink prefixes ([#1694](https://github.com/everruns/bashkit/pull/1694)) by @chaliy
* feat(rg): expand custom color styles ([#1693](https://github.com/everruns/bashkit/pull/1693)) by @chaliy
* feat(rg): honor custom color styles ([#1692](https://github.com/everruns/bashkit/pull/1692)) by @chaliy
* feat(rg): add ansi color output ([#1686](https://github.com/everruns/bashkit/pull/1686)) by @chaliy
* feat(rg): honor global git ignore files ([#1685](https://github.com/everruns/bashkit/pull/1685)) by @chaliy
* feat(rg): honor parent ignore files ([#1684](https://github.com/everruns/bashkit/pull/1684)) by @chaliy
* feat(rg): expand generated completion flags ([#1683](https://github.com/everruns/bashkit/pull/1683)) by @chaliy
* feat(rg): gate preprocessors with pre-glob ([#1682](https://github.com/everruns/bashkit/pull/1682)) by @chaliy
* feat(rg): honor ascii regex mode ([#1681](https://github.com/everruns/bashkit/pull/1681)) by @chaliy
* feat(rg): add generate output mode ([#1680](https://github.com/everruns/bashkit/pull/1680)) by @chaliy
* feat(rg): add reset compatibility flags ([#1679](https://github.com/everruns/bashkit/pull/1679)) by @chaliy
* feat(rg): accept diagnostic controls ([#1678](https://github.com/everruns/bashkit/pull/1678)) by @chaliy
* feat(rg): accept preprocessor controls ([#1677](https://github.com/everruns/bashkit/pull/1677)) by @chaliy
* feat(rg): add gzip search mode ([#1676](https://github.com/everruns/bashkit/pull/1676)) by @chaliy
* feat(rg): follow symlink search paths ([#1675](https://github.com/everruns/bashkit/pull/1675)) by @chaliy
* feat(rg): add context separator controls ([#1674](https://github.com/everruns/bashkit/pull/1674)) by @chaliy
* feat(rg): add null-data record search ([#1673](https://github.com/everruns/bashkit/pull/1673)) by @chaliy
* feat(rg): add color and engine compatibility flags ([#1672](https://github.com/everruns/bashkit/pull/1672)) by @chaliy
* feat(rg): add compatibility flag aliases ([#1671](https://github.com/everruns/bashkit/pull/1671)) by @chaliy
* feat(rg): add ignore toggle parity ([#1670](https://github.com/everruns/bashkit/pull/1670)) by @chaliy
* feat(rg): add max depth aliases ([#1669](https://github.com/everruns/bashkit/pull/1669)) by @chaliy
* feat(rg): add ignore file control flags ([#1668](https://github.com/everruns/bashkit/pull/1668)) by @chaliy
* feat(rg): add max-filesize filtering ([#1667](https://github.com/everruns/bashkit/pull/1667)) by @chaliy
* feat(rg): add case-insensitive glob filters ([#1666](https://github.com/everruns/bashkit/pull/1666)) by @chaliy
* fix(rg): handle multiline invert matches ([#1665](https://github.com/everruns/bashkit/pull/1665)) by @chaliy
* feat(rg): add multiline mode ([#1664](https://github.com/everruns/bashkit/pull/1664)) by @chaliy
* feat(rg): add crlf mode ([#1663](https://github.com/everruns/bashkit/pull/1663)) by @chaliy
* feat(rg): add encoding support ([#1662](https://github.com/everruns/bashkit/pull/1662)) by @chaliy
* feat(rg): add engine and mmap flags ([#1661](https://github.com/everruns/bashkit/pull/1661)) by @chaliy
* feat(rg): add path separator output ([#1660](https://github.com/everruns/bashkit/pull/1660)) by @chaliy
* feat(rg): add config and git ignore controls ([#1659](https://github.com/everruns/bashkit/pull/1659)) by @chaliy
* feat(rg): add unrestricted filter mode ([#1658](https://github.com/everruns/bashkit/pull/1658)) by @chaliy
* feat(rg): add stats output ([#1657](https://github.com/everruns/bashkit/pull/1657)) by @chaliy
* feat(rg): add message controls ([#1656](https://github.com/everruns/bashkit/pull/1656)) by @chaliy
* feat(rg): add max columns modes ([#1655](https://github.com/everruns/bashkit/pull/1655)) by @chaliy
* feat(rg): add binary text modes ([#1654](https://github.com/everruns/bashkit/pull/1654)) by @chaliy
* feat(examples): reduce docs agent token waste by @chaliy
* feat(rg): add ignore file support ([#1652](https://github.com/everruns/bashkit/pull/1652)) by @chaliy
* feat(rg): add type definition flags ([#1651](https://github.com/everruns/bashkit/pull/1651)) by @chaliy
* feat(rg): add hidden and type filters ([#1648](https://github.com/everruns/bashkit/pull/1648)) by @chaliy
* feat(rg): add output modes ([#1645](https://github.com/everruns/bashkit/pull/1645)) by @chaliy
* feat(rg): add next parity flags ([#1644](https://github.com/everruns/bashkit/pull/1644)) by @chaliy
* feat(examples): improve docs agent search by @chaliy
* feat(rg): improve ripgrep parity by @chaliy
* feat(rg): support context and glob search by @chaliy
* feat(examples): add docs grep agent by @chaliy
* refactor(deps): remove unused dependency edges ([#1639](https://github.com/everruns/bashkit/pull/1639)) by @chaliy
* fix(date): force UTC formatting under virtual clock modes ([#1637](https://github.com/everruns/bashkit/pull/1637)) by @chaliy
* chore(deps): bump turso_core 0.5.3 → 0.6.0 ([#1636](https://github.com/everruns/bashkit/pull/1636)) by @chaliy
* fix(testing): prevent fuzz leak guard false negatives on clap invalid-value lines ([#1631](https://github.com/everruns/bashkit/pull/1631)) by @chaliy
* chore: deep-maintenance follow-ups — just vet, count drift, TM-INF-018, deps ([#1635](https://github.com/everruns/bashkit/pull/1635)) by @chaliy
* chore(examples): bump @langchain/* to v1.x major ([#1633](https://github.com/everruns/bashkit/pull/1633)) by @chaliy
* chore: deep-maintenance pass — fuzz fix, dep bumps, doc sync ([#1632](https://github.com/everruns/bashkit/pull/1632)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.6.0...v0.7.0

## [0.6.0] - 2026-05-16

### Highlights

- **Continue coreutils adoption experiment** — Extends the codegen pipeline beyond `uu_app()` argument surfaces to vendor whole upstream uutils modules with a manifest and drift-detection CI. `tee`, `mktemp`, `realpath`, `stat`, and `od` now flow through codegen; `printf` runs on a vendored copy of uucore's format implementation; and `env` is ported through a virtual-env shim (TM-INF-024) ([#1592](https://github.com/everruns/bashkit/pull/1592), [#1593](https://github.com/everruns/bashkit/pull/1593), [#1594](https://github.com/everruns/bashkit/pull/1594)).
- **MCP server mode removed from CLI** — The `bashkit mcp` server mode has been removed. The recommended path for MCP integrations is now to embed bashkit via the library bindings.
- **Security hardening across the sandbox** — Fail-closed fixes across realfs (no-follow resolver for stat/read_link/remove; reject leaf-symlink writes), snapshot/restore (atomic, fail-closed `vfs_restore`), sqlite (reject `VACUUM`/`VACUUM INTO`; row caps; engine cache invalidation), network (SSRF precheck fails closed; IPv4-mapped IPv6 normalization), jq (replace `halt` to stop sandbox escape via `process::exit`; fancy-regex execution + file-binding caps), and ssh (shell-escape sftp `ls`; try `none`-auth before password/key). The final 6 OPEN entries in the threat model are now marked mitigated ([#1568](https://github.com/everruns/bashkit/pull/1568), [#1581](https://github.com/everruns/bashkit/pull/1581), [#1582](https://github.com/everruns/bashkit/pull/1582), [#1583](https://github.com/everruns/bashkit/pull/1583), [#1584](https://github.com/everruns/bashkit/pull/1584), [#1585](https://github.com/everruns/bashkit/pull/1585), [#1586](https://github.com/everruns/bashkit/pull/1586), [#1587](https://github.com/everruns/bashkit/pull/1587), [#1588](https://github.com/everruns/bashkit/pull/1588), [#1589](https://github.com/everruns/bashkit/pull/1589), [#1590](https://github.com/everruns/bashkit/pull/1590), [#1591](https://github.com/everruns/bashkit/pull/1591), [#1599](https://github.com/everruns/bashkit/pull/1599), [#1601](https://github.com/everruns/bashkit/pull/1601), [#1613](https://github.com/everruns/bashkit/pull/1613), [#1615](https://github.com/everruns/bashkit/pull/1615)).

### Breaking Changes

- **CLI MCP server mode removed**: The `bashkit mcp` subcommand and the MCP server transport bundled in the CLI have been removed.
  - Before: `bashkit mcp --transport stdio`
  - After: embed bashkit via the library bindings (`bashkit` crate, `@everruns/bashkit` on npm, `bashkit` on PyPI) and expose tools through your own MCP server.

### What's Changed

* fix(coreutils-port): constrain uu_app builder macro arguments ([#1629](https://github.com/everruns/bashkit/pull/1629)) by @chaliy
* fix(coreutils-port): accept localized-Command let-binding in uu_app ([#1628](https://github.com/everruns/bashkit/pull/1628)) by @chaliy
* chore(deps): bump the rust-dependencies group with 3 updates ([#1626](https://github.com/everruns/bashkit/pull/1626)) by @dependabot
* fix(fuzz): strip real-shell error lines from stderr before banned-shape check ([#1623](https://github.com/everruns/bashkit/pull/1623)) by @chaliy
* fix(fuzz): drop arithmetic_fuzz inputs that contain banned debug shapes ([#1622](https://github.com/everruns/bashkit/pull/1622)) by @chaliy
* fix(fuzz): drop glob_fuzz inputs that contain banned debug shapes ([#1621](https://github.com/everruns/bashkit/pull/1621)) by @chaliy
* fix(coreutils-port): allow safe clap macros in uu_app validator ([#1620](https://github.com/everruns/bashkit/pull/1620)) by @chaliy
* fix(bashkit-eval): make rustls provider init idempotent ([#1619](https://github.com/everruns/bashkit/pull/1619)) by @chaliy
* fix(printf): cap float exponent magnitude in format validation ([#1618](https://github.com/everruns/bashkit/pull/1618)) by @chaliy
* fix(coreutils-port): harden uu_app builder validation ([#1617](https://github.com/everruns/bashkit/pull/1617)) by @chaliy
* fix(sqlite): enforce row cap while stepping ([#1615](https://github.com/everruns/bashkit/pull/1615)) by @chaliy
* fix(ci): isolate coreutils drift external execution ([#1614](https://github.com/everruns/bashkit/pull/1614)) by @chaliy
* fix(jq): cap file binding memory ([#1613](https://github.com/everruns/bashkit/pull/1613)) by @chaliy
* fix(ci): sandbox coreutils drift generation ([#1611](https://github.com/everruns/bashkit/pull/1611)) by @chaliy
* fix(export): continue after invalid identifier to avoid stale env sync ([#1610](https://github.com/everruns/bashkit/pull/1610)) by @chaliy
* fix(js): correct sqlite maxMemory unit handling ([#1609](https://github.com/everruns/bashkit/pull/1609)) by @chaliy
* chore(specs): mark TM-DOS-057 partial on WASM ([#1607](https://github.com/everruns/bashkit/pull/1607)) by @chaliy
* fix(bashkit-eval): install rustls provider for library providers ([#1606](https://github.com/everruns/bashkit/pull/1606)) by @chaliy
* fix(python): preserve credential placeholder env on snapshot restore ([#1605](https://github.com/everruns/bashkit/pull/1605)) by @chaliy
* fix(export): sync successful exports when readonly args fail ([#1604](https://github.com/everruns/bashkit/pull/1604)) by @chaliy
* fix(tool_def): reject bare array flags without values ([#1603](https://github.com/everruns/bashkit/pull/1603)) by @chaliy
* fix(jq): enforce fancy-regex execution limits ([#1601](https://github.com/everruns/bashkit/pull/1601)) by @chaliy
* fix(bindings): derive sqlite limits from host time and memory caps ([#1600](https://github.com/everruns/bashkit/pull/1600)) by @chaliy
* fix(sqlite): invalidate cached engine when VFS file changes ([#1599](https://github.com/everruns/bashkit/pull/1599)) by @chaliy
* fix(tool_def): bound aggregate JSON flag coercion ([#1598](https://github.com/everruns/bashkit/pull/1598)) by @chaliy
* fix(scripted-tool): isolate and bound extension invocation traces ([#1597](https://github.com/everruns/bashkit/pull/1597)) by @chaliy
* fix(scripts): follow redirects and bump just to 1.50.0 in init-cloud-env ([#1595](https://github.com/everruns/bashkit/pull/1595)) by @chaliy
* refactor(builtins): port tee/mktemp/realpath/stat/od to codegen args ([#1594](https://github.com/everruns/bashkit/pull/1594)) by @chaliy
* feat(coreutils-port): add module-vendor mode with manifest and drift CI ([#1593](https://github.com/everruns/bashkit/pull/1593)) by @chaliy
* feat(builtins): port uutils env-default surface via virtual-env shim (TM-INF-024) ([#1592](https://github.com/everruns/bashkit/pull/1592)) by @chaliy
* fix(network): fail closed in SSRF precheck and document handler responsibility ([#1591](https://github.com/everruns/bashkit/pull/1591)) by @chaliy
* fix(network): normalize IPv4-mapped IPv6 in is_private_ip to block SSRF ([#1590](https://github.com/everruns/bashkit/pull/1590)) by @chaliy
* fix(jq): replace halt native to stop sandbox-escape via process::exit ([#1589](https://github.com/everruns/bashkit/pull/1589)) by @chaliy
* fix(sqlite): reject VACUUM to block VFS escape via VACUUM INTO ([#1588](https://github.com/everruns/bashkit/pull/1588)) by @chaliy
* fix(interop): mark filesystem import unsafe and own the foreign vtable ([#1587](https://github.com/everruns/bashkit/pull/1587)) by @chaliy
* fix(snapshot): make vfs_restore fail closed and apply atomically ([#1586](https://github.com/everruns/bashkit/pull/1586)) by @chaliy
* fix(realfs): reject leaf-symlink writes to block dangling-symlink escape ([#1585](https://github.com/everruns/bashkit/pull/1585)) by @chaliy
* fix(realfs): use no-follow resolver for stat/read_link/remove ([#1584](https://github.com/everruns/bashkit/pull/1584)) by @chaliy
* fix(ln): surface remove failure under -f instead of falling through to symlink ([#1583](https://github.com/everruns/bashkit/pull/1583)) by @chaliy
* fix(ssh): try none-auth before password/key to avoid leaking defaults ([#1582](https://github.com/everruns/bashkit/pull/1582)) by @chaliy
* fix(ssh): shell-escape sftp ls path to prevent remote command injection ([#1581](https://github.com/everruns/bashkit/pull/1581)) by @chaliy
* docs(threat-model): mark final 6 OPEN entries mitigated ([#1568](https://github.com/everruns/bashkit/pull/1568)) by @chaliy
* fix(coreutils-port): accept let-bound Command chain in uu_app validator by @chaliy
* fix(fuzz): strip uutils clap error chrome before banned-shape check by @chaliy
* chore(ci): bump artifact actions by @dependabot
* feat(printf): vendor uucore format by @chaliy
* fix(truncate): enforce VFS limits before resize by @chaliy
* fix(shuf): cap range and repeat output allocation by @chaliy
* fix(cli): remove MCP server mode by @chaliy
* chore(maintenance): add deepsec scanning workspace by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.5.0...v0.6.0

## [0.5.0] - 2026-05-06

### Highlights

- **Coreutils argument surface via codegen** — New POC pipeline ports uutils' `uu_app()` clap definitions into bashkit so builtins share the real coreutils argument shape; `cat`, `tac`, `truncate`, `shuf`, and `readlink` now flow through this surface, with a coreutils differential testing harness to catch parity drift. The codegen pipeline reads a single pinned uutils revision so generated builtins, the differential harness, and CI all agree on the upstream source of truth ([#1529](https://github.com/everruns/bashkit/pull/1529), [#1535](https://github.com/everruns/bashkit/pull/1535), [#1536](https://github.com/everruns/bashkit/pull/1536), [#1537](https://github.com/everruns/bashkit/pull/1537), [#1538](https://github.com/everruns/bashkit/pull/1538), [#1542](https://github.com/everruns/bashkit/pull/1542)).
- **Site updates** — Bashkit agent skill is now published on the site, alongside rustdoc guides and content signal declarations for discoverability.

### What's Changed

* refactor(builtins): migrate readlink to codegen-ported argument surface ([#1542](https://github.com/everruns/bashkit/pull/1542)) by @chaliy
* chore(site): publish bashkit agent skill ([#1541](https://github.com/everruns/bashkit/pull/1541)) by @chaliy
* chore(site): declare content signals by @chaliy
* docs(site): publish rustdoc guides by @chaliy
* feat(builtins): add shuf via codegen with helper-fn inlining ([#1538](https://github.com/everruns/bashkit/pull/1538)) by @chaliy
* chore(builtins): pin uutils revision as single source of truth ([#1537](https://github.com/everruns/bashkit/pull/1537)) by @chaliy
* feat(builtins): add truncate via codegen-ported argument surface ([#1536](https://github.com/everruns/bashkit/pull/1536)) by @chaliy
* test(builtins): add coreutils differential testing harness ([#1535](https://github.com/everruns/bashkit/pull/1535)) by @chaliy
* feat(builtins): port uutils argument surfaces via codegen (POC: cat, tac) ([#1529](https://github.com/everruns/bashkit/pull/1529)) by @chaliy
* feat(tool_def): accept --flag key=value... syntax for object/array flags ([#1528](https://github.com/everruns/bashkit/pull/1528)) by @chaliy
* fix(tool_def): coerce stringified JSON for array/object flag schemas ([#1527](https://github.com/everruns/bashkit/pull/1527)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.4.1...v0.5.0

## [0.4.1] - 2026-05-04

### Highlights

- **Fix `bashkit` v0.4.0 crates.io publish** — Move `docs/clap-builtins.md` into `crates/bashkit/docs/` (matching the rustdoc-guides convention) and update the `include_str!` path so the guide is packaged inside the crate. v0.4.0 was published to PyPI, npm, and Homebrew but the crates.io publish failed because the guide lived outside the crate directory.

### What's Changed

* fix(docs): move clap-builtins guide inside bashkit crate so cargo publish includes it by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.4.0...v0.4.1

## [0.4.0] - 2026-05-04

### Highlights

- **Builtin extension abstraction** — New public `Extension` trait groups related builtins for one-call registration on `BashBuilder`/`BashToolBuilder`. TypeScript registration now flows through `TypeScriptExtension`, and `ScriptedTool` reuses a shared `ToolDefExtension` for its per-call logic shell ([#1515](https://github.com/everruns/bashkit/pull/1515), [#1518](https://github.com/everruns/bashkit/pull/1518)).
- **Clap-backed custom builtins** — Custom builtins can now be defined declaratively against a `clap` parser, replacing hand-rolled arg parsing for new integrations ([#1514](https://github.com/everruns/bashkit/pull/1514)).
- **SQLite session engine cache** — The `sqlite` builtin keeps a session-scoped engine alive across `exec()` calls, so transactions and prepared state survive multiple shell invocations within one session ([#1513](https://github.com/everruns/bashkit/pull/1513)).
- **SQLite hardening follow-up** — PRAGMA policy parsing now handles SQL comments and quoted/bracket/backtick identifiers (closing a `PRAGMA main."cache_size"` bypass), and `max_db_bytes` is enforced consistently across VFS writes/truncates and memory-backend persistence ([#1521](https://github.com/everruns/bashkit/pull/1521)).
- **Python + toolchain bumps** — Embedded Python (`monty`) bumped to `0.0.17` and Rust toolchain bumped to `1.95.0` across `rust-toolchain.toml` and matching CI workflow refs ([#1520](https://github.com/everruns/bashkit/pull/1520)).

### What's Changed

* bench(sqlite): add Criterion benchmark for sqlite builtin ([#1523](https://github.com/everruns/bashkit/pull/1523)) by @chaliy
* chore(python): bump monty to 49faa4c (0.0.17) and Rust to 1.95.0 ([#1520](https://github.com/everruns/bashkit/pull/1520)) by @chaliy
* fix(deps): bump postcss to 8.5.13 in browser example ([#1522](https://github.com/everruns/bashkit/pull/1522)) by @chaliy
* fix(sqlite): harden pragma policy and db caps ([#1521](https://github.com/everruns/bashkit/pull/1521)) by @chaliy
* test(ssh): retry live supabase smoke ([#1519](https://github.com/everruns/bashkit/pull/1519)) by @chaliy
* feat(scripted-tool): add ToolDef extension ([#1518](https://github.com/everruns/bashkit/pull/1518)) by @chaliy
* feat(sqlite): session-scoped engine cache for transactions across exec() ([#1513](https://github.com/everruns/bashkit/pull/1513)) by @chaliy
* feat(extension): add builtin extension abstraction ([#1515](https://github.com/everruns/bashkit/pull/1515)) by @chaliy
* feat(builtins): support clap-backed custom builtins ([#1514](https://github.com/everruns/bashkit/pull/1514)) by @chaliy
* test(sqlite): add differential tests vs host sqlite3 binary ([#1511](https://github.com/everruns/bashkit/pull/1511)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.3.0...v0.4.0

## [0.3.0] - 2026-05-02

### Highlights

- **Embedded SQLite via Turso** — New `sqlite` builtin with `MemoryIO` and `VfsIO` backends, dot-commands (`.tables`, `.schema`, `.dump`), and a hardened deny list that blocks `ATTACH`/`DETACH` and dangerous `PRAGMA`s. Exposed to Python and JS bindings ([#1502](https://github.com/everruns/bashkit/pull/1502), [#1507](https://github.com/everruns/bashkit/pull/1507), [#1510](https://github.com/everruns/bashkit/pull/1510)).
- **jq parity expansion** — Filter module restructured for parity with real jq, regex backend swapped from `regex` to `fancy-regex` for advanced patterns (lookaround, backreferences), `@tsv`/`@csv` defs and short jq-style runtime errors with cross-tool no-Debug-leak guard (TM-INF-022) ([#1501](https://github.com/everruns/bashkit/pull/1501), [#1503](https://github.com/everruns/bashkit/pull/1503), [#1508](https://github.com/everruns/bashkit/pull/1508)).
- **Scripted-tool logic-only mode** — Orchestrator scripts can now run in a restricted "code mode" that disables shell features unrelated to control flow, narrowing the attack surface for LLM-authored scripts.
- **Python network credentials** — Phase 2 of [#1348](https://github.com/everruns/bashkit/pull/1348) lands `credentials=` and `credential_placeholders=` kwargs on `Bash(network=...)`, completing the Python-side network policy surface ([#1499](https://github.com/everruns/bashkit/pull/1499)).
- **Toolchain pinning** — Rust toolchain pinned via `rust-toolchain.toml` and matched in CI workflow refs to prevent same-day rustc releases from breaking CI; RSA advisory mirrored locally and dead code gated ([#1509](https://github.com/everruns/bashkit/pull/1509)).

### What's Changed

* feat(bindings): expose sqlite builtin to Python and JS bindings ([#1510](https://github.com/everruns/bashkit/pull/1510)) by @chaliy
* chore(ci): pin Rust toolchain, mirror RSA advisory, gate dead code ([#1509](https://github.com/everruns/bashkit/pull/1509)) by @chaliy
* feat(jq): replace regex backend with fancy-regex for advanced patterns ([#1508](https://github.com/everruns/bashkit/pull/1508)) by @chaliy
* feat(sqlite): block ATTACH/DETACH, PRAGMA deny list, dependabot rule ([#1507](https://github.com/everruns/bashkit/pull/1507)) by @chaliy
* fix(ci): green up failing main-branch tests and example ([#1506](https://github.com/everruns/bashkit/pull/1506)) by @chaliy
* refactor: move git and ssh modules into builtins/ ([#1505](https://github.com/everruns/bashkit/pull/1505)) by @chaliy
* feat(jq): expand parity with real jq + restructure into module ([#1503](https://github.com/everruns/bashkit/pull/1503)) by @chaliy
* feat(sqlite): embedded SQLite via Turso (Phase 1 + Phase 2) ([#1502](https://github.com/everruns/bashkit/pull/1502)) by @chaliy
* fix(jq): @tsv/@csv defs + short jq-style errors; cross-tool no-Debug-leak guard (TM-INF-022) ([#1501](https://github.com/everruns/bashkit/pull/1501)) by @chaliy
* chore(deps): bump all workspace dependencies ([#1500](https://github.com/everruns/bashkit/pull/1500)) by @chaliy
* feat(python): add credentials + credential_placeholders to network= (phase 2 of #1348) ([#1499](https://github.com/everruns/bashkit/pull/1499)) by @chaliy
* fix(curl): use curl user agent by default ([#1498](https://github.com/everruns/bashkit/pull/1498)) by @chaliy
* fix(bashkit): gate Path import behind realfs ([#1497](https://github.com/everruns/bashkit/pull/1497)) by @chaliy
* fix(cli): enable python execution by default by @chaliy
* ci(python): build aarch64 wheels on native ubuntu-24.04-arm ([#1495](https://github.com/everruns/bashkit/pull/1495)) by @chaliy
* feat(scripted-tool): run scripts in logic-only code mode by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.2.1...v0.3.0

## [0.2.1] - 2026-04-30

### Highlights

- **Windows mount path validation** — `MountableFs::mount` now uses `Path::has_root` instead of `Path::is_absolute`, so POSIX-style mount points like `/workspace` are accepted on every host. The v0.2.0 interop FS roundtrip test (`vfs › filesystem external roundtrip mounts into bash`) regressed silently on Windows because PR CI runs Rust tests on Linux only ([#1492](https://github.com/everruns/bashkit/pull/1492)).
- **rustls switched to ring** — Replaces the `aws-lc-rs`/`aws-lc-sys` C crypto stack with pure-Rust ring across the workspace. Unblocks the aarch64 manylinux wheel build, which had failed in v0.2.0 with `'AT_HWCAP2' undeclared` from the cross-compiled `aws-lc-sys 0.39.1`. `cargo tree -i aws-lc-sys` now returns no match ([#1493](https://github.com/everruns/bashkit/pull/1493)).

### What's Changed

* fix(fs): validate mount paths with POSIX semantics on Windows ([#1492](https://github.com/everruns/bashkit/pull/1492)) by @chaliy
* fix(http): switch rustls crypto provider to ring ([#1493](https://github.com/everruns/bashkit/pull/1493)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.2.0...v0.2.1

## [0.2.0] - 2026-04-30

### Highlights

- **Filesystem interop ABI** — New `bashkit::interop::fs` (behind the `interop` cargo feature) exposes a versioned `repr(C)` filesystem handle + vtable, plus Python `FileSystem.from_capsule()` / `to_capsule()` and Node `FileSystem.fromExternal()` / `toExternal()` so downstream native extensions can mount custom filesystems without sharing addon-private layouts ([#1353](https://github.com/everruns/bashkit/pull/1353))
- **Python `network=` constructor kwarg** — `Bash(network=...)` now controls outbound network access at construction time, the first phase of the network policy work tracked in [#1348](https://github.com/everruns/bashkit/pull/1348) ([#1489](https://github.com/everruns/bashkit/pull/1489))
- **jq compatibility** — Added `input_filename` / `input_line_number` / `$ENV` stubs ([#1490](https://github.com/everruns/bashkit/pull/1490)) and bounded, jq-like runtime error messages that no longer dump full input values to stderr ([#1488](https://github.com/everruns/bashkit/pull/1488))

### What's Changed

* feat(jq): add input_filename / input_line_number / $ENV stubs ([#1490](https://github.com/everruns/bashkit/pull/1490)) by @chaliy
* feat(python): add network= constructor kwarg (phase 1 of #1348) ([#1489](https://github.com/everruns/bashkit/pull/1489)) by @chaliy
* fix(jq): format runtime errors without value dumps ([#1488](https://github.com/everruns/bashkit/pull/1488)) by @chaliy
* feat(site): add canonical sitemap generation ([#1485](https://github.com/everruns/bashkit/pull/1485)) by @chaliy
* chore(deps): bump the rust-dependencies group with 5 updates ([#1483](https://github.com/everruns/bashkit/pull/1483)) by @dependabot
* feat(interop): add filesystem ABI handles ([#1353](https://github.com/everruns/bashkit/pull/1353)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.21...v0.2.0

## [0.1.21] - 2026-04-25

### Highlights

- **Codex security run** — Large-scale security and hardening sweep landed 100+ fixes: panic-safety across `expr`/`sed`/`sort`/`date`/`extglob`, resource limits for `local`/allexport/lazy files/`yes`/`dirstack`, depth and size caps in `jq`/`sed`/`mktemp`/snapshot restore, RealFs symlink-escape blocks, bot-auth signatures bound to method+URI, JS real-FS mount allowlist, scripted-tool injection blocks, MCP stdin bounds, `unzip` path-traversal blocks, parser timeout/input limits in WASM/`eval`/`source`/nested-bash, and credential/log redaction
- **Site and docs** — New `bashkit.sh` homepage (Astro + Cloudflare), public CLI reference rewrite, canonical `/docs` rendering, builtins index, and refreshed homepage proof and sourcing
- **External contributions** — Thanks to @oliverlambson for `BuiltinResult` support in Python custom builtins ([#1427](https://github.com/everruns/bashkit/pull/1427)) and publishing Python 3.14 wheels to PyPI ([#1351](https://github.com/everruns/bashkit/pull/1351))

### What's Changed

* chore(deps): address security advisories ([#1481](https://github.com/everruns/bashkit/pull/1481)) by @chaliy
* fix(interpreter): restore errexit for mixed and-or lists ([#1480](https://github.com/everruns/bashkit/pull/1480)) by @chaliy
* fix(parser): preserve literal semantics for single-quoted =~ regex patterns ([#1479](https://github.com/everruns/bashkit/pull/1479)) by @chaliy
* fix(read): split on mixed whitespace/non-whitespace IFS ([#1478](https://github.com/everruns/bashkit/pull/1478)) by @chaliy
* fix(interpreter): assign array elements for parameter := expansion ([#1477](https://github.com/everruns/bashkit/pull/1477)) by @chaliy
* fix(strings): restore `-NUM` shorthand argument handling ([#1476](https://github.com/everruns/bashkit/pull/1476)) by @chaliy
* fix(find): preserve missing-path errors in -exec execution plans ([#1475](https://github.com/everruns/bashkit/pull/1475)) by @chaliy
* fix(awk): avoid double evaluation in boolean binops ([#1474](https://github.com/everruns/bashkit/pull/1474)) by @chaliy
* fix(interpreter): preserve truncating redirects with empty mixed fd output ([#1473](https://github.com/everruns/bashkit/pull/1473)) by @chaliy
* fix(interpreter): parse arithmetic parameter operators at first operator ([#1472](https://github.com/everruns/bashkit/pull/1472)) by @chaliy
* fix(js): enforce allowlist for real filesystem mounts ([#1471](https://github.com/everruns/bashkit/pull/1471)) by @chaliy
* fix(python): virtualize datetime clock in sandbox ([#1470](https://github.com/everruns/bashkit/pull/1470)) by @chaliy
* fix(credential): restrict placeholder replacement to credential headers ([#1469](https://github.com/everruns/bashkit/pull/1469)) by @chaliy
* fix(js): retain ScriptedTool callbacks for weak TSFN ([#1468](https://github.com/everruns/bashkit/pull/1468)) by @chaliy
* fix(snapshot): preserve legacy function snapshot deserialization ([#1467](https://github.com/everruns/bashkit/pull/1467)) by @chaliy
* fix(awk): close range when start and end match same record ([#1466](https://github.com/everruns/bashkit/pull/1466)) by @chaliy
* fix(grep): avoid quadratic context match lookup ([#1465](https://github.com/everruns/bashkit/pull/1465)) by @chaliy
* fix(logging): redact and sanitize execution errors before logging ([#1464](https://github.com/everruns/bashkit/pull/1464)) by @chaliy
* fix(jq): enforce depth limit for --argjson values ([#1463](https://github.com/everruns/bashkit/pull/1463)) by @chaliy
* fix(parser): preserve literal dollars in concatenated single quotes ([#1462](https://github.com/everruns/bashkit/pull/1462)) by @chaliy
* fix(builtins): harden mktemp against path collisions ([#1461](https://github.com/everruns/bashkit/pull/1461)) by @chaliy
* fix(sed): enforce grouped command depth at parse time ([#1460](https://github.com/everruns/bashkit/pull/1460)) by @chaliy
* fix(python): harden in-process opt-in against script overrides ([#1459](https://github.com/everruns/bashkit/pull/1459)) by @chaliy
* test: add regressions for #1414, #1421, #1401 hardening fixes ([#1458](https://github.com/everruns/bashkit/pull/1458)) by @chaliy
* fix(archive): reject malformed tar size headers ([#1457](https://github.com/everruns/bashkit/pull/1457)) by @chaliy
* fix(interpreter): prevent duplicate shell flags from leaking to parent state ([#1456](https://github.com/everruns/bashkit/pull/1456)) by @chaliy
* fix(expr): avoid UTF-8 panic in capture-group matches ([#1455](https://github.com/everruns/bashkit/pull/1455)) by @chaliy
* fix(interpreter): preserve control flow in case fallthrough ([#1454](https://github.com/everruns/bashkit/pull/1454)) by @chaliy
* fix(interpreter): restore env once per prefix assignment name ([#1453](https://github.com/everruns/bashkit/pull/1453)) by @chaliy
* fix(fs): enforce parent existence check in PosixFs::append_file ([#1452](https://github.com/everruns/bashkit/pull/1452)) by @chaliy
* fix(git): harden remote allowlist URL validation ([#1451](https://github.com/everruns/bashkit/pull/1451)) by @chaliy
* fix(parser): split assignments on first '=' to avoid += value regression ([#1450](https://github.com/everruns/bashkit/pull/1450)) by @chaliy
* fix(rg): propagate -m missing-value parse error ([#1449](https://github.com/everruns/bashkit/pull/1449)) by @chaliy
* fix(interpreter): restore full assoc subscript parameter expansion ([#1448](https://github.com/everruns/bashkit/pull/1448)) by @chaliy
* fix(fs): honor upper dir precedence in overlay read_dir ([#1447](https://github.com/everruns/bashkit/pull/1447)) by @chaliy
* fix(hooks): honor on_exit cancel and modified exit code ([#1446](https://github.com/everruns/bashkit/pull/1446)) by @chaliy
* fix(parsers): harden unicode and nesting guards ([#1445](https://github.com/everruns/bashkit/pull/1445)) by @chaliy
* fix(scripts): verify bootstrap binary integrity ([#1444](https://github.com/everruns/bashkit/pull/1444)) by @chaliy
* fix(grep): avoid panic in quoted include/exclude parsing ([#1443](https://github.com/everruns/bashkit/pull/1443)) by @chaliy
* docs(cli): rewrite public CLI reference ([#1442](https://github.com/everruns/bashkit/pull/1442)) by @chaliy
* fix(glob): honor dotglob during globstar directory traversal ([#1441](https://github.com/everruns/bashkit/pull/1441)) by @chaliy
* fix(parser): preserve quoting semantics for $'...' and $"..." ([#1440](https://github.com/everruns/bashkit/pull/1440)) by @chaliy
* fix(alias): preserve quoted words during alias reparse ([#1439](https://github.com/everruns/bashkit/pull/1439)) by @chaliy
* fix(parser): preserve quoted expansion semantics in mixed words ([#1438](https://github.com/everruns/bashkit/pull/1438)) by @chaliy
* fix(cli): keep network default-deny unless explicitly enabled ([#1437](https://github.com/everruns/bashkit/pull/1437)) by @chaliy
* fix(interpreter): suppress coproc output in streaming callbacks ([#1436](https://github.com/everruns/bashkit/pull/1436)) by @chaliy
* fix(js): keep cancellation working after reset ([#1435](https://github.com/everruns/bashkit/pull/1435)) by @chaliy
* fix(parser): enforce parser timeout in wasm parse path ([#1434](https://github.com/everruns/bashkit/pull/1434)) by @chaliy
* fix(parser): validate quoted command/process substitutions in budget pass ([#1433](https://github.com/everruns/bashkit/pull/1433)) by @chaliy
* fix(fs): enforce max_dir_count for recursive mkdir and dir CoW in OverlayFs ([#1432](https://github.com/everruns/bashkit/pull/1432)) by @chaliy
* fix(interpreter): isolate exec fd table across subshell contexts ([#1431](https://github.com/everruns/bashkit/pull/1431)) by @chaliy
* fix(interpreter): propagate [[ ]] expansion errors ([#1430](https://github.com/everruns/bashkit/pull/1430)) by @chaliy
* fix(cli): restore bounded limits for one-shot execution ([#1429](https://github.com/everruns/bashkit/pull/1429)) by @chaliy
* fix(interpreter): prevent fd3 pending output leakage ([#1428](https://github.com/everruns/bashkit/pull/1428)) by @chaliy
* fix(python): support BuiltinResult for custom builtins ([#1427](https://github.com/everruns/bashkit/pull/1427)) by @oliverlambson
* fix(python): validate timeout_seconds before Duration conversion ([#1425](https://github.com/everruns/bashkit/pull/1425)) by @chaliy
* fix(cli): disable interactive rc sourcing by default ([#1424](https://github.com/everruns/bashkit/pull/1424)) by @chaliy
* fix(interpreter): scope proc_sub cleanup to session-owned paths ([#1423](https://github.com/everruns/bashkit/pull/1423)) by @chaliy
* fix(trace): avoid unicode slice panic in equals-form redaction ([#1422](https://github.com/everruns/bashkit/pull/1422)) by @chaliy
* fix(snapshot): verify keyed HMAC in constant time ([#1421](https://github.com/everruns/bashkit/pull/1421)) by @chaliy
* fix(expansion): preserve quoted literalness in pattern operands ([#1420](https://github.com/everruns/bashkit/pull/1420)) by @chaliy
* fix(realfs): block symlink target escapes via host symlinks ([#1419](https://github.com/everruns/bashkit/pull/1419)) by @chaliy
* fix(hooks): enforce input size before before_exec hooks ([#1418](https://github.com/everruns/bashkit/pull/1418)) by @chaliy
* fix(network): revalidate HTTP URL after before_http hook rewrites ([#1417](https://github.com/everruns/bashkit/pull/1417)) by @chaliy
* fix(scripted-tool): sanitize custom dry-run handler errors ([#1416](https://github.com/everruns/bashkit/pull/1416)) by @chaliy
* fix(python): scope and cap direct glob traversal ([#1415](https://github.com/everruns/bashkit/pull/1415)) by @chaliy
* fix(interpreter): avoid overflow panic in array slice length ([#1414](https://github.com/everruns/bashkit/pull/1414)) by @chaliy
* fix(glob): avoid unbounded bracket-range expansion ([#1413](https://github.com/everruns/bashkit/pull/1413)) by @chaliy
* fix(interpreter): enforce nested bash parser input and timeout limits ([#1412](https://github.com/everruns/bashkit/pull/1412)) by @chaliy
* fix(awk): enforce configured loop iteration limits ([#1411](https://github.com/everruns/bashkit/pull/1411)) by @chaliy
* fix(interpreter): enforce parser timeout/input limits in eval/source ([#1410](https://github.com/everruns/bashkit/pull/1410)) by @chaliy
* fix(date): guard quote stripping against lone-quote panic ([#1409](https://github.com/everruns/bashkit/pull/1409)) by @chaliy
* fix(builtins): bound nl line-number width ([#1408](https://github.com/everruns/bashkit/pull/1408)) by @chaliy
* fix(python): require explicit opt-in for in-process Python execution ([#1407](https://github.com/everruns/bashkit/pull/1407)) by @chaliy
* fix(sed): bound grouped command recursion depth ([#1406](https://github.com/everruns/bashkit/pull/1406)) by @chaliy
* fix(split): reject zero line and byte sizes ([#1405](https://github.com/everruns/bashkit/pull/1405)) by @chaliy
* fix(builtins): cap retry attempts in retry builtin ([#1404](https://github.com/everruns/bashkit/pull/1404)) by @chaliy
* fix(builtins): block unzip path traversal entries ([#1403](https://github.com/everruns/bashkit/pull/1403)) by @chaliy
* fix(interpreter): clean up background jobs after each exec ([#1402](https://github.com/everruns/bashkit/pull/1402)) by @chaliy
* fix(security): keep unwind panics in release profile ([#1401](https://github.com/everruns/bashkit/pull/1401)) by @chaliy
* fix(fs): enforce limits for pre-mounted overlay files ([#1400](https://github.com/everruns/bashkit/pull/1400)) by @chaliy
* fix(interpreter): prevent alpha brace step wrap to zero ([#1399](https://github.com/everruns/bashkit/pull/1399)) by @chaliy
* fix(interpreter): avoid panic when truncating utf8 output ([#1398](https://github.com/everruns/bashkit/pull/1398)) by @chaliy
* fix(interpreter): bound and filter captured final_env ([#1397](https://github.com/everruns/bashkit/pull/1397)) by @chaliy
* fix(parser): reject leading pipeline and list operators ([#1396](https://github.com/everruns/bashkit/pull/1396)) by @chaliy
* fix(parser): require exact heredoc delimiter match ([#1395](https://github.com/everruns/bashkit/pull/1395)) by @chaliy
* fix(limits): close loop and pipeline resource-limit bypasses ([#1394](https://github.com/everruns/bashkit/pull/1394)) by @chaliy
* fix(mcp): bound stdin request line size ([#1393](https://github.com/everruns/bashkit/pull/1393)) by @chaliy
* fix(sed): avoid Unicode panic in command splitting ([#1392](https://github.com/everruns/bashkit/pull/1392)) by @chaliy
* fix(interpreter): restore call-stack and counters after timeout cancellation ([#1391](https://github.com/everruns/bashkit/pull/1391)) by @chaliy
* fix(timeout): prevent panic on oversized duration values ([#1390](https://github.com/everruns/bashkit/pull/1390)) by @chaliy
* fix(parser): fail fast when top-level parser makes no progress ([#1389](https://github.com/everruns/bashkit/pull/1389)) by @chaliy
* fix(vfs): preserve custom filesystem limits when mounting text files ([#1388](https://github.com/everruns/bashkit/pull/1388)) by @chaliy
* fix(interpreter): prevent recursive ERR trap reentry ([#1387](https://github.com/everruns/bashkit/pull/1387)) by @chaliy
* fix(builtins): cap yes output to prevent memory exhaustion ([#1386](https://github.com/everruns/bashkit/pull/1386)) by @chaliy
* fix(builtins): cap dirstack size from shell vars ([#1385](https://github.com/everruns/bashkit/pull/1385)) by @chaliy
* fix(interpreter): avoid UTF-8 panic in extglob backtracking ([#1384](https://github.com/everruns/bashkit/pull/1384)) by @chaliy
* fix(interpreter): restore function pipeline stdin on error ([#1383](https://github.com/everruns/bashkit/pull/1383)) by @chaliy
* fix(interpreter): prevent xargs stdin glob/brace expansion ([#1382](https://github.com/everruns/bashkit/pull/1382)) by @chaliy
* fix(interpreter): preserve arithmetic depth for array indexes ([#1381](https://github.com/everruns/bashkit/pull/1381)) by @chaliy
* fix(interpreter): quote execution-plan args to prevent find -exec expansion ([#1380](https://github.com/everruns/bashkit/pull/1380)) by @chaliy
* fix(fs): avoid double-counting hidden lower children on recursive delete ([#1379](https://github.com/everruns/bashkit/pull/1379)) by @chaliy
* fix(python): disable `re` imports to mitigate regex DoS ([#1378](https://github.com/everruns/bashkit/pull/1378)) by @chaliy
* fix(builtins): reject invalid unexpand tab-stop values ([#1377](https://github.com/everruns/bashkit/pull/1377)) by @chaliy
* fix(interpreter): enforce memory limits for local assignments ([#1376](https://github.com/everruns/bashkit/pull/1376)) by @chaliy
* fix(grep): validate indexed search paths via vfs reads ([#1375](https://github.com/everruns/bashkit/pull/1375)) by @chaliy
* fix(interpreter): restore env after path-script subprocess ([#1374](https://github.com/everruns/bashkit/pull/1374)) by @chaliy
* fix(interpreter): prevent exec argv reparse injection ([#1373](https://github.com/everruns/bashkit/pull/1373)) by @chaliy
* fix(network): enforce HttpHandler timeout and response-size guardrails ([#1372](https://github.com/everruns/bashkit/pull/1372)) by @chaliy
* fix(numfmt): bound padding and printf precision ([#1371](https://github.com/everruns/bashkit/pull/1371)) by @chaliy
* fix(fs): enforce limits for lazy files ([#1370](https://github.com/everruns/bashkit/pull/1370)) by @chaliy
* fix(snapshot): enforce limit checks during snapshot restore ([#1369](https://github.com/everruns/bashkit/pull/1369)) by @chaliy
* fix(network): bind bot-auth signatures to method and target URI ([#1368](https://github.com/everruns/bashkit/pull/1368)) by @chaliy
* fix(examples): pin ticket-cli upstream commit in CI ([#1367](https://github.com/everruns/bashkit/pull/1367)) by @chaliy
* feat(site): render /docs from canonical docs/ markdown ([#1366](https://github.com/everruns/bashkit/pull/1366)) by @chaliy
* fix(sort): avoid UTF-8 panic in -k character slicing ([#1365](https://github.com/everruns/bashkit/pull/1365)) by @chaliy
* fix(sed): bound fancy-regex fallback backtracking ([#1364](https://github.com/everruns/bashkit/pull/1364)) by @chaliy
* fix(realfs): canonicalize mount paths before policy checks ([#1363](https://github.com/everruns/bashkit/pull/1363)) by @chaliy
* fix(scripted-tool): block DiscoverTool command injection via shell separators ([#1362](https://github.com/everruns/bashkit/pull/1362)) by @chaliy
* fix(ci): prevent Homebrew PAT exposure in cli-binaries workflow ([#1361](https://github.com/everruns/bashkit/pull/1361)) by @chaliy
* feat(site): refine homepage and add builtins index ([#1360](https://github.com/everruns/bashkit/pull/1360)) by @chaliy
* fix(ci): skip quota-exhausted harness example ([#1359](https://github.com/everruns/bashkit/pull/1359)) by @chaliy
* fix(snapshot): enforce parser and function limits on restore ([#1358](https://github.com/everruns/bashkit/pull/1358)) by @chaliy
* fix(fs): block RealFs symlink escape via non-existent path suffix ([#1357](https://github.com/everruns/bashkit/pull/1357)) by @chaliy
* fix(interpreter): bound allexport env growth by memory limits ([#1356](https://github.com/everruns/bashkit/pull/1356)) by @chaliy
* fix(interpreter): enforce array entry limits for split array assignments ([#1355](https://github.com/everruns/bashkit/pull/1355)) by @chaliy
* fix(ci): pin harness ref for OpenAI example and scope Doppler secret ([#1354](https://github.com/everruns/bashkit/pull/1354)) by @chaliy
* feat(python): publish Python 3.14 wheels to PyPI ([#1351](https://github.com/everruns/bashkit/pull/1351)) by @oliverlambson
* fix(examples): patch vulnerable npm dependencies ([#1347](https://github.com/everruns/bashkit/pull/1347)) by @chaliy
* fix(site): improve homepage proof and sourcing ([#1346](https://github.com/everruns/bashkit/pull/1346)) by @chaliy
* test(source): regression for sourced fn with fd3 block redirect + procsub while-read ([#1345](https://github.com/everruns/bashkit/pull/1345)) by @chaliy
* feat(awk): implement range patterns (/start/,/end/) ([#1344](https://github.com/everruns/bashkit/pull/1344)) by @chaliy
* fix(site): drop ASSETS binding for static-only worker ([#1342](https://github.com/everruns/bashkit/pull/1342)) by @chaliy
* fix(parser): preserve glob expansion inside process substitution ([#1341](https://github.com/everruns/bashkit/pull/1341)) by @chaliy
* fix(examples): fail harness smoke test correctly ([#1340](https://github.com/everruns/bashkit/pull/1340)) by @chaliy
* feat(site): add bashkit.sh homepage (Astro + Cloudflare) ([#1339](https://github.com/everruns/bashkit/pull/1339)) by @chaliy
* fix(interpreter): keep repl alive after child exit ([#1338](https://github.com/everruns/bashkit/pull/1338)) by @chaliy
* fix(ci): retry npm publish verification by @chaliy
* feat(python): Jupyter compatibility for async custom_builtins + notebook example by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/commits/v0.1.21

## [0.1.20] - 2026-04-17

### Highlights

- **Snapshot fidelity** - Added shell-only snapshots, preserved shell functions in snapshots, and stored function source alongside AST for restore parity
- **Bindings parity** - Added Python `shell_state`, `custom_builtins`, `clear_cancel()`, and streaming callback support plus JS `clearCancel` and BashTool snapshot support
- **Bindings hardening** - Rejected same-instance callback re-entry and expanded cancel-state and FastAPI regression coverage
- **CI and release polish** - Added coverage uploads and Codecov config, removed duplicate example builds, and hardened crates publish verification
- **External contributions** - Thanks to @oliverlambson and @shubhlohiya for shipping Python and JS binding improvements in this release

### What's Changed

* fix(snapshot): store function source alongside ast ([#1332](https://github.com/everruns/bashkit/pull/1332)) by @chaliy
* fix(bindings): reject same-instance callback re-entry ([#1331](https://github.com/everruns/bashkit/pull/1331)) by @chaliy
* test(bindings): cover async cancel state recovery ([#1330](https://github.com/everruns/bashkit/pull/1330)) by @chaliy
* test(python): cover fastapi custom builtins ([#1329](https://github.com/everruns/bashkit/pull/1329)) by @chaliy
* fix(snapshot): preserve functions in shell snapshots ([#1328](https://github.com/everruns/bashkit/pull/1328)) by @chaliy
* feat(snapshot): add shell-only snapshots ([#1327](https://github.com/everruns/bashkit/pull/1327)) by @chaliy
* feat(python): expose shell_state on Bash and BashTool ([#1326](https://github.com/everruns/bashkit/pull/1326)) by @oliverlambson
* chore(ci): add codecov config ([#1324](https://github.com/everruns/bashkit/pull/1324)) by @chaliy
* docs(specs): remove numeric prefixes from spec names ([#1323](https://github.com/everruns/bashkit/pull/1323)) by @chaliy
* test(python): cover in-flight clear_cancel recovery ([#1322](https://github.com/everruns/bashkit/pull/1322)) by @chaliy
* feat(js): add clearCancel parity ([#1321](https://github.com/everruns/bashkit/pull/1321)) by @chaliy
* feat(ci): add binding coverage uploads ([#1318](https://github.com/everruns/bashkit/pull/1318)) by @chaliy
* fix(ci): split codecov upload job ([#1317](https://github.com/everruns/bashkit/pull/1317)) by @chaliy
* fix(ci): avoid duplicate example builds in test job ([#1316](https://github.com/everruns/bashkit/pull/1316)) by @chaliy
* feat(python): add custom_builtins to Bash and BashTool ([#1315](https://github.com/everruns/bashkit/pull/1315)) by @oliverlambson
* feat(python): add clear_cancel() to Bash and BashTool ([#1314](https://github.com/everruns/bashkit/pull/1314)) by @shubhlohiya
* fix(ci): harden crates publish verification ([#1313](https://github.com/everruns/bashkit/pull/1313)) by @chaliy
* feat(javascript): add BashTool snapshot support ([#1310](https://github.com/everruns/bashkit/pull/1310)) by @chaliy
* feat(node): expose streaming output callbacks ([#1309](https://github.com/everruns/bashkit/pull/1309)) by @oliverlambson
* feat(python): expose streaming output callbacks ([#1308](https://github.com/everruns/bashkit/pull/1308)) by @oliverlambson

**Full Changelog**: https://github.com/everruns/bashkit/commits/v0.1.20

## [0.1.19] - 2026-04-15

### Highlights

- **Scripted tool ergonomics** — New `ToolImpl` composition plus `--help`, `--dry-run`, and structured discover schema for MCP-backed callbacks
- **Python bindings** — Added direct VFS helpers, callable file providers, snapshot restore, stronger parity coverage, and security regression tests
- **Targeted fixes** — Correct `touch` mtimes for existing paths, quoted-adjacent glob expansion, Python publish stripping for multi-feature defaults, and `rustls-webpki` audit advisories
- **Docs and CI polish** — New snapshotting guide, richer Python/Node examples, aligned package docs, and JS type-check coverage in CI
- **External contribution** — Python snapshot restore support landed via @oliverlambson in [#1298](https://github.com/everruns/bashkit/pull/1298)

### What's Changed

* docs(readme): align Python and Node package guides ([#1307](https://github.com/everruns/bashkit/pull/1307)) by @chaliy
* test(python): tag security tests with threat-model ids ([#1306](https://github.com/everruns/bashkit/pull/1306)) by @chaliy
* test(python): add parity suites for builtins, strings, and scripts ([#1305](https://github.com/everruns/bashkit/pull/1305)) by @chaliy
* refactor(python): split binding tests by category ([#1304](https://github.com/everruns/bashkit/pull/1304)) by @chaliy
* fix(python): cover issue 1264 security gaps ([#1303](https://github.com/everruns/bashkit/pull/1303)) by @chaliy
* docs: add public snapshotting guide ([#1302](https://github.com/everruns/bashkit/pull/1302)) by @chaliy
* test(node): add missing security coverage ([#1300](https://github.com/everruns/bashkit/pull/1300)) by @chaliy
* test(node): add integration workflow coverage ([#1299](https://github.com/everruns/bashkit/pull/1299)) by @chaliy
* feat(python): add snapshot restore support ([#1298](https://github.com/everruns/bashkit/pull/1298)) by @oliverlambson
* feat(python): support callable file providers ([#1297](https://github.com/everruns/bashkit/pull/1297)) by @chaliy
* feat(python): add direct VFS convenience methods ([#1295](https://github.com/everruns/bashkit/pull/1295)) by @chaliy
* fix(touch): update mtimes for existing paths ([#1294](https://github.com/everruns/bashkit/pull/1294)) by @chaliy
* feat(scripted-tool): add --dry-run flag with pluggable validation ([#1293](https://github.com/everruns/bashkit/pull/1293)) by @chaliy
* feat(scripting-toolset): structured discover input schema for MCP ([#1292](https://github.com/everruns/bashkit/pull/1292)) by @chaliy
* docs(python): add @example blocks to type stubs and modules ([#1291](https://github.com/everruns/bashkit/pull/1291)) by @chaliy
* docs: add missing examples to Python and Node bindings ([#1290](https://github.com/everruns/bashkit/pull/1290)) by @chaliy
* ci(node): add TypeScript type-check job to JS workflow ([#1289](https://github.com/everruns/bashkit/pull/1289)) by @chaliy
* feat(scripted-tool): add --help flag to tool callbacks ([#1288](https://github.com/everruns/bashkit/pull/1288)) by @chaliy
* fix(glob): expand glob * adjacent to quoted variable expansion ([#1287](https://github.com/everruns/bashkit/pull/1287)) by @chaliy
* fix(security): resolve 6 CodeQL alerts in test code ([#1286](https://github.com/everruns/bashkit/pull/1286)) by @chaliy
* fix(ci): handle multi-feature default array in python stripping ([#1285](https://github.com/everruns/bashkit/pull/1285)) by @chaliy
* feat(scripted_tool): add ToolImpl combining ToolDef + sync/async exec ([#1284](https://github.com/everruns/bashkit/pull/1284)) by @chaliy
* feat(credential): generic credential injection for outbound HTTP requests ([#1282](https://github.com/everruns/bashkit/pull/1282)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/commits/v0.1.19

## [0.1.18] - 2026-04-14

### Highlights

- **Hooks system** — New interceptor hooks with tool-level pipeline integration and HTTP hook support
- **Interactive shell** — Full REPL mode with rustyline line editing, tab completion, and streaming output
- **Security hardening** — SSRF prevention, MCP rate limiting, template injection fixes, secret redaction, and host key verification
- **Expansion fixes** — Correct `${@/#/prefix}` per positional param, mixed literal+quoted `${var#pattern}`, and backreferences in sed
- **Async Python callbacks** — ScriptedTool now supports async Python callbacks with ContextVar propagation

### What's Changed

* chore: pre-release maintenance pass (2026-04-14) ([#1280](https://github.com/everruns/bashkit/pull/1280)) by @chaliy
* chore(bench): add 2026-04-13 benchmark results ([#1276](https://github.com/everruns/bashkit/pull/1276)) by @chaliy
* docs(hooks): add public hooks guide with examples ([#1275](https://github.com/everruns/bashkit/pull/1275)) by @chaliy
* docs: add contributing section to README and emphasize issues in CONTRIBUTING.md ([#1274](https://github.com/everruns/bashkit/pull/1274)) by @chaliy
* feat(cli): add cargo-binstall metadata ([#1273](https://github.com/everruns/bashkit/pull/1273)) by @chaliy
* feat(scripted_tool): async Python callbacks + ContextVar propagation ([#1272](https://github.com/everruns/bashkit/pull/1272)) by @chaliy
* fix(bench): enable jq feature and fix expected outputs for jq bench cases ([#1271](https://github.com/everruns/bashkit/pull/1271)) by @chaliy
* chore(specs): simplify specs — remove duplication, trim stale content ([#1270](https://github.com/everruns/bashkit/pull/1270)) by @chaliy
* feat(bench): add gbash and gbash-server benchmark runners ([#1269](https://github.com/everruns/bashkit/pull/1269)) by @chaliy
* feat(hooks): wire tool hooks into builtin pipeline, add HTTP hooks ([#1255](https://github.com/everruns/bashkit/pull/1255)) by @chaliy
* feat(python): bump monty to 0.0.11, add datetime/json support ([#1254](https://github.com/everruns/bashkit/pull/1254)) by @chaliy
* feat(hooks): implement interceptor hooks system ([#1253](https://github.com/everruns/bashkit/pull/1253)) by @chaliy
* fix(mount): add path validation, allowlist, and writable warnings ([#1252](https://github.com/everruns/bashkit/pull/1252)) by @chaliy
* fix(ln): allow symlinks in ReadWrite RealFs mounts ([#1251](https://github.com/everruns/bashkit/pull/1251)) by @chaliy
* fix(expansion): handle mixed literal+quoted var in ${var#pattern} ([#1250](https://github.com/everruns/bashkit/pull/1250)) by @chaliy
* chore(deps): bump the rust-dependencies group with 2 updates ([#1249](https://github.com/everruns/bashkit/pull/1249)) by @dependabot
* chore(ci): bump softprops/action-gh-release from 2 to 3 in the github-actions group ([#1248](https://github.com/everruns/bashkit/pull/1248)) by @dependabot
* fix(expansion): apply ${@/#/prefix} per positional param ([#1247](https://github.com/everruns/bashkit/pull/1247)) by @chaliy
* fix(sed): support backreferences in search patterns ([#1246](https://github.com/everruns/bashkit/pull/1246)) by @chaliy
* fix(bashkit-js): bump langsmith 0.5.16 → 0.5.18 ([#1244](https://github.com/everruns/bashkit/pull/1244)) by @chaliy
* fix(mcp): add request rate limiting for MCP tool calls ([#1243](https://github.com/everruns/bashkit/pull/1243)) by @chaliy
* fix(snapshot): add keyed HMAC API and document forgery limitation ([#1242](https://github.com/everruns/bashkit/pull/1242)) by @chaliy
* fix(interpreter): suppress DEBUG trap inside trap handlers ([#1241](https://github.com/everruns/bashkit/pull/1241)) by @chaliy
* fix(template): prevent injection via #each data values ([#1240](https://github.com/everruns/bashkit/pull/1240)) by @chaliy
* fix(tool): sanitize ScriptedTool callback errors ([#1239](https://github.com/everruns/bashkit/pull/1239)) by @chaliy
* fix(trace): extend redaction to common CLI secret flags ([#1238](https://github.com/everruns/bashkit/pull/1238)) by @chaliy
* fix(cli): emit warning when --mount-rw is used in MCP mode ([#1237](https://github.com/everruns/bashkit/pull/1237)) by @chaliy
* feat: add hooks system with on_exit interceptor for interactive mode ([#1236](https://github.com/everruns/bashkit/pull/1236)) by @chaliy
* fix(date): resolve relative paths in date -r against CWD ([#1234](https://github.com/everruns/bashkit/pull/1234)) by @chaliy
* fix(network): block private IPs in allowlist check (SSRF) ([#1233](https://github.com/everruns/bashkit/pull/1233)) by @chaliy
* fix(interpreter): re-validate budget after alias expansion ([#1232](https://github.com/everruns/bashkit/pull/1232)) by @chaliy
* fix(ai): add output sanitization and length limiting to AI integrations ([#1231](https://github.com/everruns/bashkit/pull/1231)) by @chaliy
* feat(builtins): add --help and --version support to all tools ([#1230](https://github.com/everruns/bashkit/pull/1230)) by @chaliy
* fix(python): add mutex timeout to prevent execute_sync deadlock ([#1229](https://github.com/everruns/bashkit/pull/1229)) by @chaliy
* fix(ssh): add host key verification to SSH client ([#1227](https://github.com/everruns/bashkit/pull/1227)) by @chaliy
* fix(interactive): flush stdout/stderr after streaming command output ([#1226](https://github.com/everruns/bashkit/pull/1226)) by @chaliy
* fix(interactive): avoid nested tokio runtime panic in tab completion ([#1224](https://github.com/everruns/bashkit/pull/1224)) by @chaliy
* refactor(deps): simplify dependency tree ([#1223](https://github.com/everruns/bashkit/pull/1223)) by @chaliy
* fix(interpreter): seed $RANDOM PRNG per-instance ([#1222](https://github.com/everruns/bashkit/pull/1222)) by @chaliy
* fix(interpreter): clean up process substitution temp files ([#1221](https://github.com/everruns/bashkit/pull/1221)) by @chaliy
* fix(mcp): sanitize JSON-RPC error responses ([#1220](https://github.com/everruns/bashkit/pull/1220)) by @chaliy
* fix(logging): add runtime guard for unsafe logging methods ([#1219](https://github.com/everruns/bashkit/pull/1219)) by @chaliy
* fix(interpreter): filter SHOPT_ variables from set/declare output ([#1218](https://github.com/everruns/bashkit/pull/1218)) by @chaliy
* fix(vfs): emit warnings when tar extraction skips unsupported entry types ([#1217](https://github.com/everruns/bashkit/pull/1217)) by @chaliy
* fix(limits): treat zero limit values as "use default" ([#1216](https://github.com/everruns/bashkit/pull/1216)) by @chaliy
* feat(cli): interactive shell mode with rustyline ([#1215](https://github.com/everruns/bashkit/pull/1215)) by @chaliy
* fix(interpreter): filter additional internal variables from declare -p and set ([#1212](https://github.com/everruns/bashkit/pull/1212)) by @chaliy
* fix(date): preserve spaces in format string from variable expansion ([#1211](https://github.com/everruns/bashkit/pull/1211)) by @chaliy
* fix(git): sanitize control characters in git output ([#1210](https://github.com/everruns/bashkit/pull/1210)) by @chaliy
* fix(integrations): propagate framework timeout to bashkit execution limits ([#1207](https://github.com/everruns/bashkit/pull/1207)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/commits/v0.1.18

## [0.1.17] - 2026-04-08

### Highlights

- **Expanded fuzz testing** — 10 new fuzz targets (tomlq, archive, csv, grep, template, yaml, sed, envsubst, base64, printf) for stronger security coverage
- **Redirect fixes** — Correct fd3 redirection routing and stderr suppression from builtins
- **Bug fixes** — VFS path resolution with `./` prefix, `date -r` flag, `tar -C`, `command -v` PATH search, and shopt preservation across `exec()`

### What's Changed

* feat(fuzz): add tomlq_fuzz target ([#1151](https://github.com/everruns/bashkit/pull/1151)) by @chaliy
* feat(fuzz): add archive_fuzz target ([#1150](https://github.com/everruns/bashkit/pull/1150)) by @chaliy
* feat(fuzz): add csv_fuzz target ([#1149](https://github.com/everruns/bashkit/pull/1149)) by @chaliy
* feat(fuzz): add grep_fuzz target for ReDoS prevention ([#1148](https://github.com/everruns/bashkit/pull/1148)) by @chaliy
* feat(fuzz): add template_fuzz target ([#1147](https://github.com/everruns/bashkit/pull/1147)) by @chaliy
* feat(fuzz): add yaml_fuzz target ([#1146](https://github.com/everruns/bashkit/pull/1146)) by @chaliy
* feat(fuzz): add sed_fuzz target ([#1145](https://github.com/everruns/bashkit/pull/1145)) by @chaliy
* feat(fuzz): add envsubst_fuzz target ([#1144](https://github.com/everruns/bashkit/pull/1144)) by @chaliy
* feat(fuzz): add base64_fuzz target ([#1143](https://github.com/everruns/bashkit/pull/1143)) by @chaliy
* fix(vfs): handle ./ prefix in path resolution ([#1142](https://github.com/everruns/bashkit/pull/1142)) by @chaliy
* fix(date): implement -r flag for file modification time ([#1141](https://github.com/everruns/bashkit/pull/1141)) by @chaliy
* feat(fuzz): add printf_fuzz target ([#1140](https://github.com/everruns/bashkit/pull/1140)) by @chaliy
* fix(redirect): fd3 redirection pattern 3>&1 >file now routes correctly ([#1139](https://github.com/everruns/bashkit/pull/1139)) by @chaliy
* fix(redirect): suppress stderr from builtins with 2>/dev/null ([#1138](https://github.com/everruns/bashkit/pull/1138)) by @chaliy
* feat(iconv): support //translit transliteration mode ([#1136](https://github.com/everruns/bashkit/pull/1136)) by @chaliy
* test(redirect): add append redirect spec tests ([#1137](https://github.com/everruns/bashkit/pull/1137)) by @chaliy
* fix(tar): pass -C directory to create_tar for VFS file resolution ([#1135](https://github.com/everruns/bashkit/pull/1135)) by @chaliy
* fix(builtins): command -v/-V now searches PATH for external scripts ([#1134](https://github.com/everruns/bashkit/pull/1134)) by @chaliy
* feat(js): expose mounts option, mountReal, and unmount on wrapper ([#1133](https://github.com/everruns/bashkit/pull/1133)) by @chaliy
* feat(js): readDir returns entries with metadata (Python parity) ([#1132](https://github.com/everruns/bashkit/pull/1132)) by @chaliy
* fix(interpreter): preserve shopt options across exec() calls ([#1131](https://github.com/everruns/bashkit/pull/1131)) by @chaliy
* fix(ci): strip python feature from all workspace crates before publish ([#1127](https://github.com/everruns/bashkit/pull/1127)) by @chaliy
* fix(ci): fix crates.io publish + add verification ([#1126](https://github.com/everruns/bashkit/pull/1126)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/commits/v0.1.17

## [0.1.16] - 2026-04-06

### Highlights

- **npm publish fix** — Stable releases now correctly tagged as `latest` on npm (was stuck at 0.1.10 since v0.1.11)
- **OpenAI Responses API migration** — Examples updated from deprecated Chat Completions function calling to the new Responses API

### What's Changed

* fix(ci): pass --ref tag to publish workflow dispatches ([#1124](https://github.com/everruns/bashkit/pull/1124)) by @chaliy
* fix(examples): migrate OpenAI examples to Responses API ([#1122](https://github.com/everruns/bashkit/pull/1122)) by @chaliy
* fix(ci): commit Cargo.lock for reproducible builds ([#1123](https://github.com/everruns/bashkit/pull/1123)) by @chaliy
* fix(ci): update python3-dll-a cargo-vet exemption to 0.2.15 ([#1121](https://github.com/everruns/bashkit/pull/1121)) by @chaliy
* chore(deps): bump rand 0.8→0.10 and russh 0.52→0.60 by @dependabot[bot]
* feat(fuzz): add awk_fuzz target for awk builtin ([#1112](https://github.com/everruns/bashkit/pull/1112)) by @chaliy
* feat(fuzz): add jq_fuzz target for jq builtin ([#1111](https://github.com/everruns/bashkit/pull/1111)) by @chaliy
* fix(interpreter): prevent byte range panic in ${#arr[idx]} with malformed input ([#1110](https://github.com/everruns/bashkit/pull/1110)) by @chaliy
* fix(interpreter): Box::pin expand_word to prevent stack overflow in nested $() ([#1109](https://github.com/everruns/bashkit/pull/1109)) by @chaliy
* fix(interpreter): add max_subst_depth limit to prevent OOM from nested $() ([#1107](https://github.com/everruns/bashkit/pull/1107)) by @chaliy

## [0.1.15] - 2026-04-06

### Highlights

- **Transparent request signing (bot-auth)** — Ed25519 request signing per RFC 9421 for all outbound HTTP requests, configured via `BotAuthConfig`
- **Opt-in SSH/SCP/SFTP builtins** — Pluggable `SshHandler` trait with russh transport, host allowlists (default-deny), and session pooling
- **Opt-in TypeScript via ZapCode** — Embedded TS/JS runtime with `ts`, `node`, `deno`, `bun` builtins, VFS bridging, and configurable resource limits
- **AI SDK adapters** — First-class JS adapters for Vercel AI SDK, OpenAI SDK, and Anthropic SDK with zero-boilerplate tool integration
- **Snapshot/resume** — Serialize and restore interpreter state mid-execution for checkpointing and migration
- **wedow/harness compatibility** — Running the wedow/harness agent framework via bashkit as another bash compatibility milestone
- **Security hardening** — 20+ fixes: regex size limits, memory exhaustion caps, sandbox escape fix, credential leak prevention, header injection mitigation

### What's Changed

* chore(specs): make CI health a hard gate in maintenance checklist ([#1092](https://github.com/everruns/bashkit/pull/1092)) by @chaliy
* feat(examples): run wedow/harness via bashkit with OpenAI ([#1086](https://github.com/everruns/bashkit/pull/1086)) by @chaliy
* fix(interpreter): populate BASH_SOURCE[0] for PATH-resolved scripts ([#1087](https://github.com/everruns/bashkit/pull/1087)) by @chaliy
* feat(js): expose stat() and missing fs operations directly on Bash/BashTool ([#1084](https://github.com/everruns/bashkit/pull/1084)) by @chaliy
* feat(js): expose fs() accessor for direct VFS operations ([#1081](https://github.com/everruns/bashkit/pull/1081)) by @chaliy
* fix(parser): prevent word-splitting inside quoted strings during array assignment ([#1082](https://github.com/everruns/bashkit/pull/1082)) by @chaliy
* feat(builtins): add ls -C multi-column output ([#1079](https://github.com/everruns/bashkit/pull/1079)) by @chaliy
* feat(js): expose additional execution limits for Python parity ([#1078](https://github.com/everruns/bashkit/pull/1078)) by @chaliy
* fix(grep): grep -r on single file returns empty ([#1080](https://github.com/everruns/bashkit/pull/1080)) by @chaliy
* feat(js): expose real filesystem mounts with per-mount readOnly support ([#1077](https://github.com/everruns/bashkit/pull/1077)) by @chaliy
* feat: expose maxMemory to prevent OOM from untrusted input ([#1075](https://github.com/everruns/bashkit/pull/1075)) by @chaliy
* feat(cli): relax execution limits for CLI mode ([#1076](https://github.com/everruns/bashkit/pull/1076)) by @chaliy
* fix(parser): handle all token types in process substitution reconstruction ([#1073](https://github.com/everruns/bashkit/pull/1073)) by @chaliy
* feat(ssh): add ssh/scp/sftp builtins with russh transport ([#945](https://github.com/everruns/bashkit/pull/945)) by @chaliy
* fix(deps): resolve all npm security vulnerabilities ([#1064](https://github.com/everruns/bashkit/pull/1064)) by @chaliy
* docs: add GitHub links to PyPI metadata and Everruns ecosystem section ([#1065](https://github.com/everruns/bashkit/pull/1065)) by @chaliy
* chore: pre-release maintenance pass ([#1063](https://github.com/everruns/bashkit/pull/1063)) by @chaliy
* feat(network): add transparent request signing (bot-auth) ([#1062](https://github.com/everruns/bashkit/pull/1062)) by @chaliy
* fix(audit): update semver exemption to 1.0.28 ([#1059](https://github.com/everruns/bashkit/pull/1059)) by @chaliy
* fix(builtins): limit AWK getline file cache to prevent memory exhaustion ([#1061](https://github.com/everruns/bashkit/pull/1061)) by @chaliy
* fix(builtins): cap AWK printf width/precision to prevent memory exhaustion ([#1048](https://github.com/everruns/bashkit/pull/1048)) by @chaliy
* fix(interpreter): support exec {var}>&- fd-variable redirect syntax ([#1060](https://github.com/everruns/bashkit/pull/1060)) by @chaliy
* fix(builtins): cap AWK output buffer size to prevent memory exhaustion ([#1055](https://github.com/everruns/bashkit/pull/1055)) by @chaliy
* fix(builtins): cap parallel cartesian product size to prevent memory blowup ([#1054](https://github.com/everruns/bashkit/pull/1054)) by @chaliy
* fix(builtins): sanitize curl multipart field names to prevent header injection ([#1053](https://github.com/everruns/bashkit/pull/1053)) by @chaliy
* fix(interpreter): splat "${arr[@]}" elements individually in array assignment ([#1052](https://github.com/everruns/bashkit/pull/1052)) by @chaliy
* fix(builtins): reject path traversal in patch diff headers ([#1051](https://github.com/everruns/bashkit/pull/1051)) by @chaliy
* fix(js): use single interpreter instance in AI adapters ([#1050](https://github.com/everruns/bashkit/pull/1050)) by @chaliy
* fix(builtins): enforce regex size limits in sed, grep, and awk ([#1049](https://github.com/everruns/bashkit/pull/1049)) by @chaliy
* fix(js): use shared runtime and concurrency limit for tool callbacks ([#1047](https://github.com/everruns/bashkit/pull/1047)) by @chaliy
* fix(python): enforce recursion depth limits in monty_to_py and py_to_monty ([#1046](https://github.com/everruns/bashkit/pull/1046)) by @chaliy
* fix(builtins): parse combined short flags in paste builtin ([#1045](https://github.com/everruns/bashkit/pull/1045)) by @chaliy
* fix(js): use SeqCst ordering for cancellation flag ([#1044](https://github.com/everruns/bashkit/pull/1044)) by @chaliy
* fix(interpreter): support recursive function calls inside $() command substitution ([#1043](https://github.com/everruns/bashkit/pull/1043)) by @chaliy
* chore: update semver exemption to 1.0.28 in cargo-vet config ([#1058](https://github.com/everruns/bashkit/pull/1058)) by @chaliy
* chore: update cc exemption to 1.2.59 in cargo-vet config ([#1057](https://github.com/everruns/bashkit/pull/1057)) by @chaliy
* fix(mcp): apply CLI execution limits to MCP-created interpreters ([#1041](https://github.com/everruns/bashkit/pull/1041)) by @chaliy
* fix(interpreter): remove exported vars from env on unset ([#1042](https://github.com/everruns/bashkit/pull/1042)) by @chaliy
* fix(fs): prevent sandbox escape via TOCTOU fallback in RealFs::resolve ([#1040](https://github.com/everruns/bashkit/pull/1040)) by @chaliy
* fix(interpreter): expand parameter operators inside arithmetic base# expressions ([#1039](https://github.com/everruns/bashkit/pull/1039)) by @chaliy
* fix(interpreter): set BASH_SOURCE[0] when running bash /path/script.sh ([#1037](https://github.com/everruns/bashkit/pull/1037)) by @chaliy
* fix(interpreter): short-circuit && and || inside [[ ]] for set -u ([#1035](https://github.com/everruns/bashkit/pull/1035)) by @chaliy
* test(interpreter): add regression tests for bash -c exported variable visibility ([#1038](https://github.com/everruns/bashkit/pull/1038)) by @chaliy
* fix(interpreter): forward piped stdin to bash script/command child ([#1036](https://github.com/everruns/bashkit/pull/1036)) by @chaliy
* fix(interpreter): route exec fd redirects through VFS targets ([#1034](https://github.com/everruns/bashkit/pull/1034)) by @chaliy
* fix(interpreter): compose indirect expansion with default operator by @chaliy
* chore: update tagline to "Awesomely fast virtual sandbox with bash and file system" ([#1029](https://github.com/everruns/bashkit/pull/1029)) by @chaliy
* fix(interpreter): contain ${var:?msg} error within subshell boundary ([#1031](https://github.com/everruns/bashkit/pull/1031)) by @chaliy
* fix(interpreter): exec < file redirects stdin for subsequent commands ([#1030](https://github.com/everruns/bashkit/pull/1030)) by @chaliy
* fix(builtins): unescape \/ in sed replacement strings ([#1028](https://github.com/everruns/bashkit/pull/1028)) by @chaliy
* fix(builtins): filter internal markers from Python os.environ ([#1021](https://github.com/everruns/bashkit/pull/1021)) by @chaliy
* fix(builtins): harden curl redirect against credential leaks ([#1020](https://github.com/everruns/bashkit/pull/1020)) by @chaliy
* fix(parser): cap lookahead in looks_like_brace_expansion ([#1019](https://github.com/everruns/bashkit/pull/1019)) by @chaliy
* fix(parser): enforce subst depth limit in unquoted cmdsub ([#1018](https://github.com/everruns/bashkit/pull/1018)) by @chaliy
* fix(interpreter): cap global pattern replacement result size ([#1017](https://github.com/everruns/bashkit/pull/1017)) by @chaliy
* fix(interpreter): cap glob_match calls in remove_pattern_glob ([#1016](https://github.com/everruns/bashkit/pull/1016)) by @chaliy
* fix(interpreter): save/restore memory_budget in subshell/cmdsub ([#1015](https://github.com/everruns/bashkit/pull/1015)) by @chaliy
* fix(fs): handle symlinks in overlay rename and copy ([#1014](https://github.com/everruns/bashkit/pull/1014)) by @chaliy
* fix(builtins): block unset of internal variables and readonly marker bypass ([#1013](https://github.com/everruns/bashkit/pull/1013)) by @chaliy
* fix(builtins): emit stderr warning when sed branch loop limit is reached ([#1012](https://github.com/everruns/bashkit/pull/1012)) by @chaliy
* fix(cli): install custom panic hook to suppress backtrace information disclosure ([#1011](https://github.com/everruns/bashkit/pull/1011)) by @chaliy
* fix(builtins): clamp printf precision to prevent panic on large values ([#1010](https://github.com/everruns/bashkit/pull/1010)) by @chaliy
* fix(trace): handle all header flag formats and missing secret headers in redaction ([#1009](https://github.com/everruns/bashkit/pull/1009)) by @chaliy
* fix(builtins): URL-encode query params and form body in HTTP builtin ([#1008](https://github.com/everruns/bashkit/pull/1008)) by @chaliy
* fix(builtins): prevent JSON injection in HTTP build_json_body ([#1007](https://github.com/everruns/bashkit/pull/1007)) by @chaliy
* fix(builtins): clear variable on read at EOF with no remaining data ([#976](https://github.com/everruns/bashkit/pull/976)) by @chaliy
* fix(builtins): honor jq -j/--join-output flag to suppress trailing newline ([#975](https://github.com/everruns/bashkit/pull/975)) by @chaliy
* fix(builtins): add find -path predicate and fix -not argument consumption ([#974](https://github.com/everruns/bashkit/pull/974)) by @chaliy
* fix(builtins): support long options in tree builtin ([#973](https://github.com/everruns/bashkit/pull/973)) by @chaliy
* fix(parser): treat escaped dollar \\$ in double quotes as literal ([#972](https://github.com/everruns/bashkit/pull/972)) by @chaliy
* fix(builtins): produce empty JSON string for jq -Rs with empty stdin ([#971](https://github.com/everruns/bashkit/pull/971)) by @chaliy
* fix(parser): reconstruct braces in process substitution token loop ([#970](https://github.com/everruns/bashkit/pull/970)) by @chaliy
* feat(js): Vercel AI SDK adapter — first-class integration ([#958](https://github.com/everruns/bashkit/pull/958)) by @chaliy
* feat(js): OpenAI SDK adapter — first-class GPT integration ([#957](https://github.com/everruns/bashkit/pull/957)) by @chaliy
* feat(js): Anthropic SDK adapter — first-class Claude integration ([#956](https://github.com/everruns/bashkit/pull/956)) by @chaliy
* docs: fix rustdoc guides rendering on docs.rs ([#955](https://github.com/everruns/bashkit/pull/955)) by @chaliy
* feat: snapshot/resume — serialize interpreter state mid-execution ([#954](https://github.com/everruns/bashkit/pull/954)) by @chaliy
* feat(builtins): add embedded TypeScript/JS runtime via ZapCode ([#940](https://github.com/everruns/bashkit/pull/940)) by @chaliy
* test(security): adversarial tests — sparse arrays, extreme indices, expansion bombs ([#936](https://github.com/everruns/bashkit/pull/936)) by @chaliy
* docs: update README features to reflect current implementation ([#935](https://github.com/everruns/bashkit/pull/935)) by @chaliy
* feat(builtins): support `-d @-` and `-d @file` in curl builtin ([#929](https://github.com/everruns/bashkit/pull/929)) by @chaliy
* chore(supply-chain): update exemptions for hybrid-array, hyper ([#927](https://github.com/everruns/bashkit/pull/927)) by @chaliy
* test: implement missing glob_fuzz target ([#926](https://github.com/everruns/bashkit/pull/926)) by @chaliy
* test(builtins): add spec tests for jq --arg/--argjson ([#925](https://github.com/everruns/bashkit/pull/925)) by @chaliy
* feat(builtins): implement ls -F (classify) option ([#924](https://github.com/everruns/bashkit/pull/924)) by @chaliy
* feat(vfs): lazy file content loading for InMemoryFs ([#923](https://github.com/everruns/bashkit/pull/923)) by @chaliy
* feat(builtins): add numfmt builtin ([#922](https://github.com/everruns/bashkit/pull/922)) by @chaliy
* feat(network): custom HTTP handler / fetch interception callback ([#921](https://github.com/everruns/bashkit/pull/921)) by @chaliy
* feat(builtins): full sort -k KEYDEF parsing with multi-key support ([#920](https://github.com/everruns/bashkit/pull/920)) by @chaliy
* fix(security): sanitize internal state in error messages ([#919](https://github.com/everruns/bashkit/pull/919)) by @chaliy
* feat(builtins): implement sort -V version sort ([#918](https://github.com/everruns/bashkit/pull/918)) by @chaliy
* fix(interpreter): isolate command substitution subshell state ([#917](https://github.com/everruns/bashkit/pull/917)) by @chaliy
* fix(interpreter): handle ++/-- in complex arithmetic expressions (#916) by @chaliy
* fix(interpreter): preserve stdout from if/elif condition commands ([#905](https://github.com/everruns/bashkit/pull/905)) by @chaliy
* fix(interpreter): exit builtin terminates execution in compound commands ([#904](https://github.com/everruns/bashkit/pull/904)) by @chaliy
* fix(interpreter): get_ifs_separator respects local IFS ([#902](https://github.com/everruns/bashkit/pull/902)) by @chaliy
* fix(builtins): read builtin respects local variable scoping ([#901](https://github.com/everruns/bashkit/pull/901)) by @chaliy
* chore(ci): bump the github-actions group with 2 updates ([#899](https://github.com/everruns/bashkit/pull/899)) by @chaliy
* refactor(builtins): migrate base64 from manual arg parsing to ArgParser ([#890](https://github.com/everruns/bashkit/pull/890)) by @chaliy
* fix(interpreter): expand command substitutions in assoc array keys ([#883](https://github.com/everruns/bashkit/pull/883)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.14...v0.1.15

## [0.1.14] - 2026-03-28

### Highlights

- **Massive Bash compatibility push** — 25+ interpreter fixes covering errexit, namerefs, associative arrays, arithmetic expansion, redirects, glob patterns, and ANSI-C quoting
- **AWK engine hardened** — 8 fixes for regex literals, newline handling, printf, keyword tokenization, and multi-file FILENAME support
- **New Bash features** — `set -a` (allexport), `BASH_SOURCE` array, `exec` with command replacement, `declare -f`, `compgen -c` PATH scanning
- **Prebuilt CLI binaries** — macOS (ARM64/x86_64) and Linux x86_64 binaries now published to GitHub Releases with Homebrew formula
- **Dependency upgrades** — jaq 3.0, digest crates 0.11

### What's Changed

* feat(deps): upgrade jaq to 3.0, digest crates to 0.11 ([#893](https://github.com/everruns/bashkit/pull/893)) by @chaliy
* chore(deps): require major version upgrades in maintenance checklist ([#892](https://github.com/everruns/bashkit/pull/892)) by @chaliy
* ci(js): add Bun and Deno to JS CI matrix with runtime-compat tests ([#889](https://github.com/everruns/bashkit/pull/889)) by @chaliy
* fix(interpreter): handle compound array assignment in local builtin ([#888](https://github.com/everruns/bashkit/pull/888)) by @chaliy
* fix(interpreter): expand special variables ($#, $?, etc.) in arithmetic ([#887](https://github.com/everruns/bashkit/pull/887)) by @chaliy
* chore: pre-release maintenance (test counts, fuzz fix, code cleanup) ([#885](https://github.com/everruns/bashkit/pull/885)) by @chaliy
* fix(interpreter): set -e should not trigger on compound commands with && chain failure ([#879](https://github.com/everruns/bashkit/pull/879)) by @chaliy
* fix(interpreter): expand assoc array keys with command substitutions ([#878](https://github.com/everruns/bashkit/pull/878)) by @chaliy
* feat(release): add prebuilt CLI binary builds and Homebrew formula ([#871](https://github.com/everruns/bashkit/pull/871)) by @chaliy
* fix(builtins): preserve raw bytes from /dev/urandom through pipeline ([#870](https://github.com/everruns/bashkit/pull/870)) by @chaliy
* fix(interpreter): resolve namerefs in parameter expansion for assoc array subscripts ([#869](https://github.com/everruns/bashkit/pull/869)) by @chaliy
* fix(interpreter): propagate errexit_suppressed through compound commands ([#868](https://github.com/everruns/bashkit/pull/868)) by @chaliy
* test(parser): unskip parse_unexpected_do and parse_unexpected_rbrace ([#866](https://github.com/everruns/bashkit/pull/866)) by @chaliy
* fix(parser): expand $'\n' ANSI-C quoting in concatenated function args ([#865](https://github.com/everruns/bashkit/pull/865)) by @chaliy
* fix(interpreter): treat assoc array subscripts as literal strings ([#864](https://github.com/everruns/bashkit/pull/864)) by @chaliy
* fix(interpreter): correct left-to-right redirect ordering for fd dup + file combos ([#863](https://github.com/everruns/bashkit/pull/863)) by @chaliy
* fix(parser): handle $'...' ANSI-C quoting in parameter expansion patterns ([#856](https://github.com/everruns/bashkit/pull/856)) by @chaliy
* fix(awk): check word boundary before emitting keyword tokens ([#859](https://github.com/everruns/bashkit/pull/859)) by @chaliy
* fix(builtins): preserve full path in ls output for file arguments ([#858](https://github.com/everruns/bashkit/pull/858)) by @chaliy
* fix(builtins): suppress rg line numbers by default (non-tty behavior) ([#857](https://github.com/everruns/bashkit/pull/857)) by @chaliy
* fix(interpreter): resolve nameref for ${!ref[@]} key enumeration ([#855](https://github.com/everruns/bashkit/pull/855)) by @chaliy
* fix(interpreter): fire EXIT trap inside command substitution subshell ([#854](https://github.com/everruns/bashkit/pull/854)) by @chaliy
* fix(js): update exec security test for sandbox-safe exec behavior ([#851](https://github.com/everruns/bashkit/pull/851)) by @chaliy
* fix(interpreter): reset last_exit_code in VFS subprocess isolation ([#850](https://github.com/everruns/bashkit/pull/850)) by @chaliy
* fix(interpreter): treat invalid glob bracket expressions as literals ([#845](https://github.com/everruns/bashkit/pull/845)) by @chaliy
* fix(awk): support backslash-newline line continuation ([#841](https://github.com/everruns/bashkit/pull/841)) by @chaliy
* fix(awk): treat # inside regex literals as literal, not comment ([#840](https://github.com/everruns/bashkit/pull/840)) by @chaliy
* fix(interpreter): resolve namerefs before nounset check ([#839](https://github.com/everruns/bashkit/pull/839)) by @chaliy
* fix(builtins): sort -n extracts leading numeric prefix from strings ([#838](https://github.com/everruns/bashkit/pull/838)) by @chaliy
* feat(interpreter): implement BASH_SOURCE array variable ([#832](https://github.com/everruns/bashkit/pull/832)) by @chaliy
* fix(awk): treat newlines as statement separators in action blocks ([#831](https://github.com/everruns/bashkit/pull/831)) by @chaliy
* feat(api): add BashBuilder::tty() for configurable terminal detection ([#830](https://github.com/everruns/bashkit/pull/830)) by @chaliy
* fix(awk): accept expressions as printf format string ([#829](https://github.com/everruns/bashkit/pull/829)) by @chaliy
* fix(vfs): preserve raw bytes when reading /dev/urandom ([#828](https://github.com/everruns/bashkit/pull/828)) by @chaliy
* fix(awk): evaluate regex literals against $0 in boolean context ([#827](https://github.com/everruns/bashkit/pull/827)) by @chaliy
* fix(parser): preserve double quotes inside $() in double-quoted strings ([#826](https://github.com/everruns/bashkit/pull/826)) by @chaliy
* fix(interpreter): set -e respects AND-OR lists in functions and loops ([#824](https://github.com/everruns/bashkit/pull/824)) by @chaliy
* test(allexport): add regression tests for set -a behavior ([#823](https://github.com/everruns/bashkit/pull/823)) by @chaliy
* fix(builtins): implement `declare -f` for function display and lookup ([#822](https://github.com/everruns/bashkit/pull/822)) by @chaliy
* feat(interpreter): nameref resolution for associative array operations ([#821](https://github.com/everruns/bashkit/pull/821)) by @chaliy
* test(awk): add spec tests for delete array (already implemented) ([#820](https://github.com/everruns/bashkit/pull/820)) by @chaliy
* feat(compgen): scan PATH directories for executables in compgen -c ([#819](https://github.com/everruns/bashkit/pull/819)) by @chaliy
* feat(test): configurable -t fd terminal detection ([#818](https://github.com/everruns/bashkit/pull/818)) by @chaliy
* feat(awk): route /dev/stderr and /dev/stdout to interpreter streams ([#817](https://github.com/everruns/bashkit/pull/817)) by @chaliy
* feat(awk): implement FILENAME built-in variable for multi-file processing ([#816](https://github.com/everruns/bashkit/pull/816)) by @chaliy
* feat(interpreter): exec with command argument — execute and don't return ([#815](https://github.com/everruns/bashkit/pull/815)) by @chaliy
* feat(interpreter): implement set -a (allexport) ([#814](https://github.com/everruns/bashkit/pull/814)) by @chaliy
* feat(interpreter): subprocess isolation for VFS script-by-path execution ([#813](https://github.com/everruns/bashkit/pull/813)) by @chaliy
* feat(interpreter): pipe stdin to VFS script execution ([#812](https://github.com/everruns/bashkit/pull/812)) by @chaliy
* refactor(scripted_tool): ScriptingToolSet returns tools() instead of implementing Tool ([#789](https://github.com/everruns/bashkit/pull/789)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.13...v0.1.14

## [0.1.13] - 2026-03-23

### Highlights

- **Community contribution from @achicu**: fixed `find` with multiple paths silently discarding results when one path is missing ([#781](https://github.com/everruns/bashkit/pull/781))
- **Python/Node binding parity** — both bindings now expose the same API surface ([#785](https://github.com/everruns/bashkit/pull/785))
- **Live mount/unmount** on running `Bash` instances for dynamic filesystem composition ([#784](https://github.com/everruns/bashkit/pull/784))

### What's Changed

* fix(examples): exit langchain example to prevent NAPI event loop hang ([#786](https://github.com/everruns/bashkit/pull/786)) by @chaliy
* feat(bindings): add Python/Node binding parity ([#785](https://github.com/everruns/bashkit/pull/785)) by @chaliy
* feat(fs): expose live mount/unmount on running Bash instance ([#784](https://github.com/everruns/bashkit/pull/784)) by @chaliy
* chore: add cargo-vet exemptions for jni-sys 0.3.1, 0.4.1 and jni-sys-macros 0.4.1 ([#783](https://github.com/everruns/bashkit/pull/783)) by @chaliy
* fix: find with multiple paths no longer discards results on missing path ([#781](https://github.com/everruns/bashkit/pull/781)) by @achicu

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.12...v0.1.13

## [0.1.12] - 2026-03-21

### Highlights

- **Restored SearchCapable/SearchProvider traits** for indexed filesystem search
- **Improved text file handling** across 17 builtins with shared lossy read helpers

### What's Changed

* feat(fs): restore SearchCapable/SearchProvider traits ([#779](https://github.com/everruns/bashkit/pull/779))
* refactor(builtins): adopt read_text_file helper across 17 builtins ([#778](https://github.com/everruns/bashkit/pull/778))
* chore(skills): move repo skills under .agents ([#777](https://github.com/everruns/bashkit/pull/777))
* refactor(builtins): share lossy text file reads ([#775](https://github.com/everruns/bashkit/pull/775))

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.11...v0.1.12

## [0.1.11] - 2026-03-20

### Highlights

- **Second external contribution!** Welcome @shubham-lohiya, who exposed the `Bash` class with Monty Python execution and external function handler in the Python bindings ([#760](https://github.com/everruns/bashkit/pull/760)) — making it easy to extend bashkit with custom Python functions
- **Browser terminal example**: Bashkit now runs entirely in the browser via WebAssembly (`wasm32-wasip1-threads`), with a single-file terminal UI — no framework required
- **New features**: structured execution trace events, per-instance memory budgets, static AST budget validation, `head -c` byte mode, IFS separator + `$_` tracking, final environment state in `ExecResult`
- **Security hardening**: blackbox security audit surfaced 15 vulnerabilities — all fixed; readonly variable bypass blocked; stack overflow, memory exhaustion, and source recursion depth limits enforced; shell injection prevented in JS VFS helpers
- **Major refactoring**: FileSystem split into core + FileSystemExt, shared ArgParser extracted, register_builtins! macro replacing 120+ insert calls, ShellRef Context API, shell options split-brain fix

### What's Changed

* chore: pre-release maintenance — docs, fuzz, threat model, cargo-vet ([#774](https://github.com/everruns/bashkit/pull/774))
* fix(interpreter): stabilize command-not-found suggestions ([#773](https://github.com/everruns/bashkit/pull/773))
* refactor: remove blanket clippy::unwrap_used allows ([#772](https://github.com/everruns/bashkit/pull/772))
* chore: move /ship from command to skill format ([#771](https://github.com/everruns/bashkit/pull/771))
* refactor(fs): split FileSystem into core + FileSystemExt ([#770](https://github.com/everruns/bashkit/pull/770))
* refactor(builtins): extract shared ArgParser (#744) ([#769](https://github.com/everruns/bashkit/pull/769))
* refactor: replace hardcoded if-name dispatch with ShellRef Context API ([#767](https://github.com/everruns/bashkit/pull/767))
* refactor: break up 6 monster functions into smaller helpers ([#766](https://github.com/everruns/bashkit/pull/766))
* refactor(interpreter): fix shell options split brain (#736) ([#764](https://github.com/everruns/bashkit/pull/764))
* refactor(builtins): replace 120+ insert calls with register_builtins! macro ([#762](https://github.com/everruns/bashkit/pull/762))
* refactor(builtins): move find/xargs/timeout execution plans from interpreter to builtins ([#761](https://github.com/everruns/bashkit/pull/761))
* feat(python): expose `Bash` class with Monty Python execution and external function handler ([#760](https://github.com/everruns/bashkit/pull/760)) by @shubham-lohiya
* fix(git): error on non-HEAD revision in git show rev:path ([#758](https://github.com/everruns/bashkit/pull/758))
* refactor(builtins): extract git_err helper to eliminate 24 identical error wrapping lines ([#757](https://github.com/everruns/bashkit/pull/757))
* refactor(error): simplify Error enum by merging Parse/ParseAt and removing dead CommandNotFound ([#756](https://github.com/everruns/bashkit/pull/756))
* refactor(fs): remove dead SearchCapable/SearchProvider traits ([#755](https://github.com/everruns/bashkit/pull/755))
* fix(vfs): use fs.remove() for patch file deletion instead of empty write ([#754](https://github.com/everruns/bashkit/pull/754))
* refactor(interpreter): deduplicate declare/local compound assignment and flag parsing ([#753](https://github.com/everruns/bashkit/pull/753))
* refactor(builtins): extract shared search utilities from grep and rg ([#752](https://github.com/everruns/bashkit/pull/752))
* refactor: deduplicate is_valid_var_name into single pub(crate) function ([#751](https://github.com/everruns/bashkit/pull/751))
* refactor(builtins): replace magic variable hack with BuiltinSideEffect enum ([#750](https://github.com/everruns/bashkit/pull/750))
* chore(skills): add design quality review phase to ship command ([#749](https://github.com/everruns/bashkit/pull/749))
* refactor(interpreter): extract glob/pattern matching to glob.rs ([#748](https://github.com/everruns/bashkit/pull/748))
* fix(skills): delegate process-issues shipping to /ship skill ([#747](https://github.com/everruns/bashkit/pull/747))
* chore: convert process-issues command to .claude/skills/ format ([#746](https://github.com/everruns/bashkit/pull/746))
* feat: IFS separator, $_ tracking, and prefix assignment order ([#724](https://github.com/everruns/bashkit/pull/724))
* fix(deps): bump ai SDK to ^5.0.52 and override jsondiffpatch >=0.7.2 ([#723](https://github.com/everruns/bashkit/pull/723))
* fix(deps): override langsmith >=0.4.6 to fix SSRF vulnerability ([#722](https://github.com/everruns/bashkit/pull/722))
* fix(js): wrap napi structs in Arc<SharedState> to prevent invalid pointer access ([#721](https://github.com/everruns/bashkit/pull/721))
* fix: hex escapes, POSIX classes, DEBUG trap, noclobber, indirect arrays ([#719](https://github.com/everruns/bashkit/pull/719))
* fix(js): prevent shell injection in Bash/BashTool VFS helpers ([#718](https://github.com/everruns/bashkit/pull/718))
* fix(interpreter): prevent stack overflow in nested command substitution ([#717](https://github.com/everruns/bashkit/pull/717))
* fix(builtins): bound seq output to prevent memory exhaustion ([#716](https://github.com/everruns/bashkit/pull/716))
* feat(builtins): add head -c byte count mode ([#715](https://github.com/everruns/bashkit/pull/715))
* fix(interpreter): reset transient state between exec() calls (TM-ISO-005/006/007) ([#714](https://github.com/everruns/bashkit/pull/714))
* fix(interpreter): block readonly variable bypass via unset/declare/export (TM-INJ-019/020/021) ([#713](https://github.com/everruns/bashkit/pull/713))
* fix(interpreter): enforce execution timeout via tokio::time::timeout (TM-DOS-057) ([#712](https://github.com/everruns/bashkit/pull/712))
* fix(interpreter): source recursion depth limit (TM-DOS-056) ([#711](https://github.com/everruns/bashkit/pull/711))
* fix(interpreter): declare -a/-i and local -a with inline init ([#710](https://github.com/everruns/bashkit/pull/710))
* feat(fs): optional SearchCapable trait for indexed search ([#709](https://github.com/everruns/bashkit/pull/709))
* feat(trace): structured execution trace events ([#708](https://github.com/everruns/bashkit/pull/708))
* feat(limits): per-instance memory budget for variables/arrays/functions ([#707](https://github.com/everruns/bashkit/pull/707))
* feat(limits): YAML/template depth limits + session-level cumulative counters ([#706](https://github.com/everruns/bashkit/pull/706))
* fix(fs): OverlayFs validate_path + directory count limits + accounting gaps ([#701](https://github.com/everruns/bashkit/pull/701))
* test(python): add advanced security tests for Python integration ([#705](https://github.com/everruns/bashkit/pull/705))
* test(security): add JavaScript integration security tests ([#700](https://github.com/everruns/bashkit/pull/700))
* test(security): blackbox security testing — 15 vulnerability findings ([#688](https://github.com/everruns/bashkit/pull/688))
* fix(security): guard all builtins against internal variable namespace injection ([#696](https://github.com/everruns/bashkit/pull/696))
* feat(interpreter): return final environment state in ExecResult ([#695](https://github.com/everruns/bashkit/pull/695))
* feat(parser): static budget validation on parsed AST before execution ([#694](https://github.com/everruns/bashkit/pull/694))

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.10...v0.1.11

## [0.1.10] - 2026-03-15

### Highlights

- **Node.js native bindings** (`@everruns/bashkit`): Full npm package with NAPI-RS, async execute API, VFS file helpers, lazy file values — 6 platforms, tested on Node 20/22/24, with 200+ tests and 6 examples including OpenAI, Vercel AI, and LangChain integrations
- **Pi coding agent integration**: Bashkit extension for [pi.dev](https://pi.dev/) terminal coding agent — replaces shell, read, write, and edit tools with bashkit-backed virtual implementations, zero real filesystem access
- **41 new builtins** (109→150): rg, patch, zip/unzip, iconv, compgen, json, csv, tomlq, yaml, template, parallel, http, help, fc, tree, readlink, clear, fold, expand/unexpand, envsubst, join, split, and more
- **Performance**: Criterion benchmark harness with auto-save, 7-runner comparison suite, lazy-init HTTP client, trimmed CLI one-shot startup path
- **Coprocess & background execution**: `coproc` support with named FD pairs, background `&` execution with `wait` builtin, cancellation via AtomicBool token

### New Tools & Builtins

- 14 new builtins batch 2: rg, patch, zip/unzip, iconv, compgen, json, csv, tomlq, yaml, template, parallel, http, help, fc
- 7 non-standard builtins + alias/unalias docs
- join and split commands
- clear, fold, expand/unexpand, envsubst
- tree, readlink
- ScriptingToolSet with exclusive/discovery modes
- MCP: expose ScriptedTool as MCP tool
- help builtin for runtime schema introspection

### What's Changed

* feat(pi-integration): add Pi coding agent extension with bashkit VFS ([#638](https://github.com/everruns/bashkit/pull/638))
* feat(find): add -printf format flag support ([#637](https://github.com/everruns/bashkit/pull/637))
* test: un-ignore exec_azure_query_capacity, now passing ([#636](https://github.com/everruns/bashkit/pull/636))
* feat(awk): add Unicode \u escape sequences ([#635](https://github.com/everruns/bashkit/pull/635))
* feat(jq): upgrade jaq crates to latest stable versions ([#634](https://github.com/everruns/bashkit/pull/634))
* feat(vfs): add /dev/urandom and /dev/random to virtual filesystem ([#632](https://github.com/everruns/bashkit/pull/632))
* feat: fix bindings stderr, agent prompt, jq 1.8, awk --csv ([#631](https://github.com/everruns/bashkit/pull/631))
* fix(errexit): assignment-only commands now return exit code 0 ([#630](https://github.com/everruns/bashkit/pull/630))
* chore: pre-release maintenance pass ([#627](https://github.com/everruns/bashkit/pull/627))
* fix(awk): implement output redirection for print/printf ([#626](https://github.com/everruns/bashkit/pull/626))
* feat(js): expose VFS file helpers for agent integrations ([#624](https://github.com/everruns/bashkit/pull/624))
* fix(builtins): preserve empty fields in read IFS splitting ([#623](https://github.com/everruns/bashkit/pull/623))
* fix(interpreter): correct &&/|| operator precedence in [[ ]] conditional ([#622](https://github.com/everruns/bashkit/pull/622))
* fix(js): prevent invalid pointer access in napi bindings ([#621](https://github.com/everruns/bashkit/pull/621))
* fix(builtins): correct -a/-o operator precedence in test/[ builtin ([#620](https://github.com/everruns/bashkit/pull/620))
* refactor(net): lazy-init http client ([#613](https://github.com/everruns/bashkit/pull/613))
* feat(cancel): add cancellation support via AtomicBool token ([#612](https://github.com/everruns/bashkit/pull/612))
* fix(eval): stop scoring tool-call trajectory ([#611](https://github.com/everruns/bashkit/pull/611))
* refactor(cli): trim one-shot startup path ([#609](https://github.com/everruns/bashkit/pull/609))
* fix(parser): track bracket/brace depth in array subscript reader ([#603](https://github.com/everruns/bashkit/pull/603))
* fix(lexer): track brace depth in unquoted ${...} tokenization ([#602](https://github.com/everruns/bashkit/pull/602))
* fix(interpreter): expand ${...} syntax in arithmetic contexts ([#601](https://github.com/everruns/bashkit/pull/601))
* feat(js): support lazy file values in VFS ([#598](https://github.com/everruns/bashkit/pull/598))
* feat(js): add async execute API ([#597](https://github.com/everruns/bashkit/pull/597))
* feat(history): persistent searchable history across Bash instances ([#596](https://github.com/everruns/bashkit/pull/596))
* feat(git): add show/ls-files/rev-parse/restore/merge-base/grep ([#595](https://github.com/everruns/bashkit/pull/595))
* feat(interpreter): implement coproc (coprocess) support ([#594](https://github.com/everruns/bashkit/pull/594))
* feat(eval): improve discovery prompts and bump to gpt-5.4 ([#593](https://github.com/everruns/bashkit/pull/593))
* fix(tool): align toolkit library contract ([#592](https://github.com/everruns/bashkit/pull/592))
* feat(vfs): add mkfifo and named pipe (FIFO) support ([#591](https://github.com/everruns/bashkit/pull/591))
* feat(interpreter): implement background execution with & and wait ([#590](https://github.com/everruns/bashkit/pull/590))
* feat(bench): add Criterion parallel bench with auto-save ([#589](https://github.com/everruns/bashkit/pull/589))
* feat(builtins): add 14 new builtins batch 2 ([#588](https://github.com/everruns/bashkit/pull/588))
* feat(eval): improve scripted tool evals with ScriptingToolSet ([#587](https://github.com/everruns/bashkit/pull/587))
* fix(fs): flush RealFs append to prevent data loss race ([#586](https://github.com/everruns/bashkit/pull/586))
* feat(builtins): add 7 non-standard builtins + alias/unalias docs ([#585](https://github.com/everruns/bashkit/pull/585))
* feat(builtins): add join and split commands ([#584](https://github.com/everruns/bashkit/pull/584))
* feat(bench): 7-runner benchmark comparison with expanded test suite ([#583](https://github.com/everruns/bashkit/pull/583))
* feat(builtins): add clear, fold, expand/unexpand, envsubst commands ([#582](https://github.com/everruns/bashkit/pull/582))
* feat(builtins): add tree command ([#581](https://github.com/everruns/bashkit/pull/581))
* chore(maintenance): extract /maintain skill, add simplification ([#580](https://github.com/everruns/bashkit/pull/580))
* feat(builtins): add readlink command ([#579](https://github.com/everruns/bashkit/pull/579))
* feat(scripted_tool): add ScriptingToolSet with discovery mode support ([#534](https://github.com/everruns/bashkit/pull/534))
* chore(agents): clarify worktree sync and commit identity ([#533](https://github.com/everruns/bashkit/pull/533))
* feat(mcp): expose ScriptedTool as MCP tool ([#532](https://github.com/everruns/bashkit/pull/532))
* docs(scripted_tool): shared context and state patterns ([#530](https://github.com/everruns/bashkit/pull/530))
* feat(scripted_tool): help builtin for runtime schema introspection ([#529](https://github.com/everruns/bashkit/pull/529))
* feat(js): add JavaScript/TypeScript package with npm publishing ([#528](https://github.com/everruns/bashkit/pull/528))
* feat: upgrade to Rust edition 2024 + add doppler to cloud setup ([#527](https://github.com/everruns/bashkit/pull/527))
* feat(eval): add scripting tool evals with multi-dataset support ([#525](https://github.com/everruns/bashkit/pull/525))
* fix: prevent fuzz-found panics on multi-byte input ([#513](https://github.com/everruns/bashkit/pull/513))

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.9...v0.1.10

## [0.1.9] - 2026-03-04

### Highlights

- **First external contribution!** Welcome @achicu, who contributed external function handler support for the Python bindings ([#394](https://github.com/everruns/bashkit/pull/394)) — a milestone for the project as our first community-contributed feature. Thank you!
- Comprehensive security hardening: deep audit with 40+ fixes across VFS, parser, interpreter, network, and Python bindings
- HTTP, git, and Python features now enabled by default in the CLI
- Multi-byte UTF-8 safety across builtins (awk, tr, printf, expr)
- Python runtime improvements: GIL release, tokio runtime reuse, security config preservation

### What's Changed

* feat(python): add external function handler support ([#394](https://github.com/everruns/bashkit/pull/394)) by Alexandru Chiculita
* feat(cli): enable http, git, python by default ([#507](https://github.com/everruns/bashkit/pull/507))
* chore: run maintenance checklist (maintenance) ([#508](https://github.com/everruns/bashkit/pull/508))
* docs: convert doc examples to tested doctests ([#504](https://github.com/everruns/bashkit/pull/504))
* fix(security): batch 3 — issues #498-#499 ([#503](https://github.com/everruns/bashkit/pull/503))
* fix(security): batch 2 — issues #493-#497 ([#502](https://github.com/everruns/bashkit/pull/502))
* fix(security): batch 1 — issues #488-#492 ([#501](https://github.com/everruns/bashkit/pull/501))
* docs: align rustdoc with README, add doc review to maintenance ([#500](https://github.com/everruns/bashkit/pull/500))
* test(security): deep security audit with regression tests ([#487](https://github.com/everruns/bashkit/pull/487))
* fix(builtins): make exported variables visible to Python's os.getenv ([#486](https://github.com/everruns/bashkit/pull/486))
* refactor(interpreter): extract inline builtins from execute_dispatched_command ([#485](https://github.com/everruns/bashkit/pull/485))
* fix(parser): allow glob expansion on unquoted suffix after quoted prefix ([#484](https://github.com/everruns/bashkit/pull/484))
* fix(parser): handle quotes inside ${...} in double-quoted strings ([#483](https://github.com/everruns/bashkit/pull/483))
* fix(parser): expand variables in [[ =~ $var ]] regex patterns ([#482](https://github.com/everruns/bashkit/pull/482))
* fix(builtins): count newlines for wc -l instead of logical lines ([#481](https://github.com/everruns/bashkit/pull/481))
* fix(interpreter): reset OPTIND between bash script invocations ([#478](https://github.com/everruns/bashkit/pull/478))
* fix(builtins): awk array features — SUBSEP, multi-subscript, pre-increment ([#477](https://github.com/everruns/bashkit/pull/477))
* fix(builtins): prevent awk parser panic on multi-byte UTF-8 ([#476](https://github.com/everruns/bashkit/pull/476))
* fix(network): use byte-safe path boundary check in allowlist ([#475](https://github.com/everruns/bashkit/pull/475))
* fix(interpreter): use byte-safe indexing for arithmetic compound assignment ([#474](https://github.com/everruns/bashkit/pull/474))
* fix(builtins): add recursion depth limit to AWK function calls ([#473](https://github.com/everruns/bashkit/pull/473))
* fix(network): use try_from instead of truncating u64-to-usize cast ([#472](https://github.com/everruns/bashkit/pull/472))
* fix(network): redact credentials from allowlist error messages ([#471](https://github.com/everruns/bashkit/pull/471))
* fix(scripted_tool): use Display not Debug format in errors ([#470](https://github.com/everruns/bashkit/pull/470))
* fix(python): add depth limit to py_to_json/json_to_py ([#469](https://github.com/everruns/bashkit/pull/469))
* fix(builtins): handle multi-byte UTF-8 in tr expand_char_set() ([#468](https://github.com/everruns/bashkit/pull/468))
* fix(builtins): use char-based precision truncation in printf ([#467](https://github.com/everruns/bashkit/pull/467))
* fix(builtins): use char count instead of byte length in expr ([#466](https://github.com/everruns/bashkit/pull/466))
* fix(interpreter): detect cyclic nameref to prevent wrong resolution ([#465](https://github.com/everruns/bashkit/pull/465))
* fix(interpreter): sandbox $$ to return 1 instead of host PID ([#464](https://github.com/everruns/bashkit/pull/464))
* fix(python): preserve security config across Bash.reset() ([#463](https://github.com/everruns/bashkit/pull/463))
* fix(git): validate branch names to prevent path injection ([#462](https://github.com/everruns/bashkit/pull/462))
* fix(tool): preserve custom builtins across create_bash calls ([#461](https://github.com/everruns/bashkit/pull/461))
* fix(fs): add validate_path to all InMemoryFs methods ([#460](https://github.com/everruns/bashkit/pull/460))
* fix(fs): recursive delete whiteouts lower-layer children in OverlayFs ([#459](https://github.com/everruns/bashkit/pull/459))
* fix(fs): use combined usage for OverlayFs write limits ([#458](https://github.com/everruns/bashkit/pull/458))
* fix(fs): prevent usage double-counting in OverlayFs ([#457](https://github.com/everruns/bashkit/pull/457))
* fix(fs): enforce write limits on chmod copy-on-write ([#456](https://github.com/everruns/bashkit/pull/456))
* fix(archive): prevent tar path traversal in VFS ([#455](https://github.com/everruns/bashkit/pull/455))
* fix(fs): prevent TOCTOU race in InMemoryFs::append_file() ([#454](https://github.com/everruns/bashkit/pull/454))
* docs: add quick install section to README ([#453](https://github.com/everruns/bashkit/pull/453))
* fix(jq): prevent process env pollution in jq builtin ([#452](https://github.com/everruns/bashkit/pull/452))
* fix(python): reuse tokio runtime instead of creating per call ([#451](https://github.com/everruns/bashkit/pull/451))
* fix(python): release GIL before blocking on tokio runtime ([#450](https://github.com/everruns/bashkit/pull/450))
* fix(python): prevent heredoc delimiter injection in write() ([#449](https://github.com/everruns/bashkit/pull/449))
* fix(python): prevent shell injection in BashkitBackend ([#448](https://github.com/everruns/bashkit/pull/448))
* fix(interpreter): add depth limit to extglob pattern matching ([#447](https://github.com/everruns/bashkit/pull/447))
* fix(interpreter): block internal variable namespace injection ([#445](https://github.com/everruns/bashkit/pull/445))
* chore(ci): bump the github-actions group with 2 updates ([#479](https://github.com/everruns/bashkit/pull/479))
* chore: add tokio-macros 2.6.1 to cargo-vet exemptions ([#480](https://github.com/everruns/bashkit/pull/480))

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.8...v0.1.9

## [0.1.8] - 2026-03-01

### Highlights

- Stderr and combined redirects (`2>`, `2>&1`, `&>`) for real-world script compatibility
- ANSI-C quoting (`$'...'`) and `$"..."` syntax support
- New builtins: `base64`, `md5sum`/`sha1sum`/`sha256sum`, `find -exec`, `grep -L/--exclude-dir`
- `jq` enhancements: `setpath`, `leaf_paths`, improved `match`/`scan`
- Recursive variable deref and array access in arithmetic expressions
- `awk` user-defined functions, `curl -F` multipart form data
- `tar -C/-O` flags, `xargs` command execution
- Per-tool-call `timeout_ms` in ToolRequest
- 244 new Oils-inspired spec tests
- 20+ interpreter/parser bug fixes: heredoc pipes, IFS splitting, subshell isolation, exit code truncation, unicode `${#x}`, shift builtin, and more

### What's Changed

* fix(ci): trigger Python publish workflow on release ([#403](https://github.com/everruns/bashkit/pull/403))
* chore(eval): 2026-02-28 eval run across 5 models with v0.1.7 analysis ([#402](https://github.com/everruns/bashkit/pull/402))
* feat: process remaining issues (#308, #310, #311, #312, #321, #327, #329, #331, #332, #333, #334) ([#393](https://github.com/everruns/bashkit/pull/393))
* chore: add rebase hint to process-issues step 9 ([#392](https://github.com/everruns/bashkit/pull/392))
* fix: reduce skipped spec tests, implement cut/tr features (#309, #314) ([#391](https://github.com/everruns/bashkit/pull/391))
* fix(ci): switch tarpaulin to LLVM engine to fix coverage failures ([#390](https://github.com/everruns/bashkit/pull/390))
* fix: implement var operators, IFS splitting, parser errors, nameref, alias ([#389](https://github.com/everruns/bashkit/pull/389))
* fix(builtins): add jq -R raw input and awk printf parens ([#388](https://github.com/everruns/bashkit/pull/388))
* chore: update pin-project-lite cargo-vet exemption to 0.2.17 ([#387](https://github.com/everruns/bashkit/pull/387))
* feat(builtins): implement find -exec command execution ([#386](https://github.com/everruns/bashkit/pull/386))
* feat(builtins): add grep -L, --exclude-dir, -s, -Z flags ([#385](https://github.com/everruns/bashkit/pull/385))
* feat(builtins): implement jq setpath, leaf_paths, fix match/scan ([#384](https://github.com/everruns/bashkit/pull/384))
* fix(parser): handle heredoc pipe ordering and edge cases ([#379](https://github.com/everruns/bashkit/pull/379))
* fix(interpreter): count unicode chars in ${#x} and add printf \u/\U escapes ([#378](https://github.com/everruns/bashkit/pull/378))
* feat(interpreter): implement stderr and combined redirects (2>, 2>&1, &>) ([#377](https://github.com/everruns/bashkit/pull/377))
* fix(interpreter): isolate subshell state for functions, cwd, traps, positional params ([#376](https://github.com/everruns/bashkit/pull/376))
* chore(specs): document sort/uniq flags, update spec test counts ([#375](https://github.com/everruns/bashkit/pull/375))
* fix(interpreter): split command substitution output on IFS in list context ([#374](https://github.com/everruns/bashkit/pull/374))
* feat(interpreter): implement recursive variable deref and array access in arithmetic ([#373](https://github.com/everruns/bashkit/pull/373))
* feat(parser): implement $'...' ANSI-C quoting and $"..." syntax ([#371](https://github.com/everruns/bashkit/pull/371))
* fix(interpreter): write heredoc content when redirected to file ([#370](https://github.com/everruns/bashkit/pull/370))
* feat(eval): add OpenAI Responses API provider ([#366](https://github.com/everruns/bashkit/pull/366))
* fix(interpreter): truncate exit codes to 8-bit range ([#365](https://github.com/everruns/bashkit/pull/365))
* fix(builtins): make xargs execute commands instead of echoing ([#364](https://github.com/everruns/bashkit/pull/364))
* chore: add ignored-test review step to process-issues ([#363](https://github.com/everruns/bashkit/pull/363))
* test: add 14 Oils-inspired spec test files (244 tests) ([#351](https://github.com/everruns/bashkit/pull/351))
* feat(tool): add per-tool-call timeout_ms to ToolRequest ([#350](https://github.com/everruns/bashkit/pull/350))
* chore(eval): expand eval suite to 52 tasks, add multi-model results ([#349](https://github.com/everruns/bashkit/pull/349))
* feat(eval): add database, config, and build simulation eval categories ([#344](https://github.com/everruns/bashkit/pull/344))
* feat(tool): list all 80+ builtins in help text ([#343](https://github.com/everruns/bashkit/pull/343))
* fix(wc): match real bash output padding behavior ([#342](https://github.com/everruns/bashkit/pull/342))
* chore(tests): update spec_tests.rs skip count from 66 to 18 ([#341](https://github.com/everruns/bashkit/pull/341))
* refactor(error): add From<regex::Error> impl for Error ([#340](https://github.com/everruns/bashkit/pull/340))
* chore: add /process-issues claude command ([#339](https://github.com/everruns/bashkit/pull/339))
* chore: close verified-not-reproducible issues #279, #282 ([#307](https://github.com/everruns/bashkit/pull/307))
* test: verify issues #275, #279, #282 are not reproducible ([#306](https://github.com/everruns/bashkit/pull/306))
* feat(curl): add -F multipart form data support ([#305](https://github.com/everruns/bashkit/pull/305))
* feat(find): parse -exec flag without erroring ([#304](https://github.com/everruns/bashkit/pull/304))
* feat(awk): add user-defined function support ([#303](https://github.com/everruns/bashkit/pull/303))
* feat(tar): add -C (change directory) and -O (stdout) flags ([#302](https://github.com/everruns/bashkit/pull/302))
* feat(base64): add base64 encode/decode builtin command ([#301](https://github.com/everruns/bashkit/pull/301))
* fix(eval): add /var/log to script_health_check task files ([#300](https://github.com/everruns/bashkit/pull/300))
* fix(eval): accept both quoted and unquoted CSV in json_to_csv_export ([#299](https://github.com/everruns/bashkit/pull/299))
* fix(jq): return ExecResult::err instead of Error::Execution for stderr suppression ([#298](https://github.com/everruns/bashkit/pull/298))
* fix(test): resolve relative paths against cwd in file test operators ([#297](https://github.com/everruns/bashkit/pull/297))
* fix(interpreter): shift builtin now updates positional parameters ([#296](https://github.com/everruns/bashkit/pull/296))
* fix(lexer): handle backslash-newline line continuation between tokens ([#295](https://github.com/everruns/bashkit/pull/295))
* fix(interpreter): forward pipeline stdin to user-defined functions ([#294](https://github.com/everruns/bashkit/pull/294))
* fix(test): trim whitespace in parse_int for integer comparisons ([#293](https://github.com/everruns/bashkit/pull/293))

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.7...v0.1.8

## [0.1.7] - 2026-02-26

### Highlights

- 20+ new builtins: `declare`/`typeset`, `let`, `getopts`, `trap`, `caller`, `shopt`, `pushd`/`popd`/`dirs`, `seq`, `tac`, `rev`, `yes`, `expr`, `mktemp`, `realpath`, and more
- Glob options: `dotglob`, `nocaseglob`, `failglob`, `noglob`, `globstar`
- Shell flags: `bash -e/-x/-u/-f/-o`, `set -x` xtrace debugging
- `select` construct, `case ;;&` fallthrough, `FUNCNAME` variable
- Nameref variables (`declare -n`), case conversion (`declare -l/-u`)
- 10+ bug fixes for quoting, arrays, globs, and redirections

### What's Changed

* feat(interpreter): implement bash/sh -e/-x/-u/-f/-o flags ([#270](https://github.com/everruns/bashkit/pull/270))
* chore(eval): run 2026-02-25 evals across 4 models ([#271](https://github.com/everruns/bashkit/pull/271))
* feat(interpreter): implement glob options (dotglob, nocaseglob, failglob, noglob, globstar) ([#269](https://github.com/everruns/bashkit/pull/269))
* feat(builtins): implement pushd, popd, dirs ([#268](https://github.com/everruns/bashkit/pull/268))
* feat(builtins): implement file comparison test operators ([#267](https://github.com/everruns/bashkit/pull/267))
* feat(builtins): implement expr builtin ([#266](https://github.com/everruns/bashkit/pull/266))
* feat(builtins): implement yes and realpath builtins ([#265](https://github.com/everruns/bashkit/pull/265))
* feat(interpreter): implement caller builtin ([#264](https://github.com/everruns/bashkit/pull/264))
* feat(builtins): implement printf %q shell quoting ([#263](https://github.com/everruns/bashkit/pull/263))
* feat(builtins): implement tac and rev builtins ([#262](https://github.com/everruns/bashkit/pull/262))
* feat(builtins): implement seq builtin ([#261](https://github.com/everruns/bashkit/pull/261))
* chore(deps): bump pyo3 to 0.28.2 and pyo3-async-runtimes to 0.28 ([#260](https://github.com/everruns/bashkit/pull/260))
* feat(builtins): implement mktemp builtin ([#259](https://github.com/everruns/bashkit/pull/259))
* feat(interpreter): implement trap -p flag and sorted trap listing ([#258](https://github.com/everruns/bashkit/pull/258))
* feat(builtins): implement set -o / set +o option display ([#257](https://github.com/everruns/bashkit/pull/257))
* feat(interpreter): implement declare -l/-u case conversion attributes ([#256](https://github.com/everruns/bashkit/pull/256))
* feat(interpreter): implement declare -n nameref variables ([#255](https://github.com/everruns/bashkit/pull/255))
* feat(builtins): implement shopt builtin with nullglob enforcement ([#254](https://github.com/everruns/bashkit/pull/254))
* feat(interpreter): implement set -x xtrace debugging ([#253](https://github.com/everruns/bashkit/pull/253))
* feat(bash): auto-populate shell variables (PWD, HOME, USER, etc.) ([#252](https://github.com/everruns/bashkit/pull/252))
* feat(bash): implement select construct ([#251](https://github.com/everruns/bashkit/pull/251))
* feat(bash): implement let builtin and fix declare -i arithmetic ([#250](https://github.com/everruns/bashkit/pull/250))
* feat(bash): case ;& and ;;& fallthrough/continue-matching ([#249](https://github.com/everruns/bashkit/pull/249))
* feat(bash): implement FUNCNAME special variable ([#248](https://github.com/everruns/bashkit/pull/248))
* fix(bash): backslash-newline line continuation in double quotes ([#247](https://github.com/everruns/bashkit/pull/247))
* fix(bash): nested double quotes inside $() in double-quoted strings ([#246](https://github.com/everruns/bashkit/pull/246))
* fix(bash): input redirections on compound commands ([#245](https://github.com/everruns/bashkit/pull/245))
* fix(bash): glob pattern matching in [[ == ]] and [[ != ]] ([#244](https://github.com/everruns/bashkit/pull/244))
* fix(bash): negative array indexing ${arr[-1]} ([#243](https://github.com/everruns/bashkit/pull/243))
* fix(bash): BASH_REMATCH not populated when regex starts with parens ([#242](https://github.com/everruns/bashkit/pull/242))
* feat(bash): arithmetic exponentiation, base literals, mapfile ([#241](https://github.com/everruns/bashkit/pull/241))
* feat: grep binary detection, awk %.6g and sorted for-in ([#240](https://github.com/everruns/bashkit/pull/240))
* feat: bash compatibility — compound arrays, grep -f, awk getline, jq env/input ([#238](https://github.com/everruns/bashkit/pull/238))
* feat: string ops, read -r, heredoc tests ([#237](https://github.com/everruns/bashkit/pull/237))
* feat: associative arrays, chown/kill builtins, array slicing tests ([#236](https://github.com/everruns/bashkit/pull/236))
* feat: cat -v, sort -m, brace/date/lexer fixes ([#234](https://github.com/everruns/bashkit/pull/234))
* feat: type/which/declare/ln builtins, errexit, nounset fix, sort -z, cut -z ([#233](https://github.com/everruns/bashkit/pull/233))
* feat: paste, command, getopts, nounset, [[ =~ ]], glob **, backtick subst ([#232](https://github.com/everruns/bashkit/pull/232))
* feat(date): add -R, -I flags and %N format ([#231](https://github.com/everruns/bashkit/pull/231))
* fix(lexer): handle backslash-escaped metacharacters ([#230](https://github.com/everruns/bashkit/pull/230))
* feat(grep): add --include/--exclude glob patterns ([#229](https://github.com/everruns/bashkit/pull/229))
* feat(sort,uniq,cut,tr): add sort/uniq/cut/tr missing options ([#228](https://github.com/everruns/bashkit/pull/228))
* feat(sed): grouped commands, branching, Q quit, step/zero addresses ([#227](https://github.com/everruns/bashkit/pull/227))
* chore(deps): upgrade monty to latest main (87f8f31) ([#226](https://github.com/everruns/bashkit/pull/226))
* fix(ci): repair nightly CI and add fuzz compile guard ([#225](https://github.com/everruns/bashkit/pull/225))

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.6...v0.1.7

## [0.1.6] - 2026-02-20

### Highlights

- ScriptedTool for composing multi-tool bash orchestration with Python/LangChain bindings
- Streaming output support for Tool trait
- Script file execution by path
- 10 interpreter bug fixes surfaced by eval harness

### What's Changed

* chore: pre-release maintenance checklist ([#223](https://github.com/everruns/bashkit/pull/223)) by @chaliy
* feat(interpreter): support executing script files by path ([#222](https://github.com/everruns/bashkit/pull/222)) by @chaliy
* fix(jq): fix argument parsing, add test coverage, update docs ([#221](https://github.com/everruns/bashkit/pull/221)) by @chaliy
* feat(tool): add streaming output support ([#220](https://github.com/everruns/bashkit/pull/220)) by @chaliy
* feat(python): ScriptedTool bindings + LangChain integration ([#219](https://github.com/everruns/bashkit/pull/219)) by @chaliy
* refactor(examples): extract fake tools into separate module ([#218](https://github.com/everruns/bashkit/pull/218)) by @chaliy
* chore: add small-PR preference to AGENTS.md ([#217](https://github.com/everruns/bashkit/pull/217)) by @chaliy
* fix(builtins): resolve 10 eval-surfaced interpreter bugs ([#216](https://github.com/everruns/bashkit/pull/216)) by @chaliy
* fix: address 10 code TODOs across codebase ([#215](https://github.com/everruns/bashkit/pull/215)) by @chaliy
* test: add skipped tests for eval-surfaced interpreter bugs ([#214](https://github.com/everruns/bashkit/pull/214)) by @chaliy
* feat(scripted_tool): add ScriptedTool for multi-tool bash composition ([#213](https://github.com/everruns/bashkit/pull/213)) by @chaliy
* ci(python): add Python bindings CI with ruff and pytest ([#212](https://github.com/everruns/bashkit/pull/212)) by @chaliy
* fix(interpreter): apply brace/glob expansion in for-loop word list ([#211](https://github.com/everruns/bashkit/pull/211)) by @chaliy
* feat(python): add PydanticAI integration and example ([#210](https://github.com/everruns/bashkit/pull/210)) by @chaliy
* fix(ci): add --allow-dirty for cargo publish after stripping monty ([#209](https://github.com/everruns/bashkit/pull/209)) by @chaliy
* fix(ci): strip git-only monty dep before crates.io publish ([#208](https://github.com/everruns/bashkit/pull/208)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.5...v0.1.6

## [0.1.5] - 2026-02-17

### Highlights

- Direct Monty Python integration (removed subprocess worker) for simpler embedding
- Improved AWK parser: match, gensub, power operators, printf formats
- PyPI publishing with pre-built wheels for all major platforms
- Bug fixes for sed, parser redirections, array expansion, and env assignments

### What's Changed

* chore: pre-release maintenance — deps, docs, specs ([#206](https://github.com/everruns/bashkit/pull/206)) by @chaliy
* test(python): regression tests for monty v0.0.5/v0.0.6 ([#205](https://github.com/everruns/bashkit/pull/205)) by @chaliy
* refactor(python): direct Monty integration, remove worker subprocess ([#203](https://github.com/everruns/bashkit/pull/203)) by @chaliy
* docs: add overview video to README ([#202](https://github.com/everruns/bashkit/pull/202)) by @chaliy
* fix(interpreter): expand array args as separate fields ([#201](https://github.com/everruns/bashkit/pull/201)) by @chaliy
* fix(interpreter): prefix env assignments visible to commands ([#200](https://github.com/everruns/bashkit/pull/200)) by @chaliy
* chore(specs): add domain egress allowlist threat model ([#199](https://github.com/everruns/bashkit/pull/199)) by @chaliy
* chore(deps): update pyo3 requirement from 0.24 to 0.24.2 ([#198](https://github.com/everruns/bashkit/pull/198)) by @chaliy
* chore: reframe language from sandboxed bash to virtual bash ([#197](https://github.com/everruns/bashkit/pull/197)) by @chaliy
* fix(builtins): fix sed ampersand replacement and escape handling ([#196](https://github.com/everruns/bashkit/pull/196)) by @chaliy
* fix(parser): support output redirection on compound commands ([#195](https://github.com/everruns/bashkit/pull/195)) by @chaliy
* fix(builtins): use streaming JSON deserializer in jq for multi-line input ([#194](https://github.com/everruns/bashkit/pull/194)) by @chaliy
* fix(builtins): handle escape sequences in AWK -F field separator ([#193](https://github.com/everruns/bashkit/pull/193)) by @chaliy
* fix(builtins): improve AWK parser with match, gensub, power, printf ([#192](https://github.com/everruns/bashkit/pull/192)) by @chaliy
* docs(examples): use bashkit from PyPI instead of local build ([#190](https://github.com/everruns/bashkit/pull/190)) by @chaliy
* fix(python): enable PyO3 generate-import-lib for Windows wheels ([#189](https://github.com/everruns/bashkit/pull/189)) by @chaliy
* feat(python): add PyPI publishing with pre-built wheels ([#188](https://github.com/everruns/bashkit/pull/188)) by @chaliy
* chore(ci): Bump taiki-e/cache-cargo-install-action from 2 to 3 ([#186](https://github.com/everruns/bashkit/pull/186)) by @chaliy
* feat(eval): expand dataset to 37 tasks with JSON scenarios ([#185](https://github.com/everruns/bashkit/pull/185)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.4...v0.1.5

## [0.1.4] - 2026-02-09

### Highlights

- jq builtin now supports file arguments

### What's Changed

* fix(builtins): support file arguments in jq builtin ([#183](https://github.com/everruns/bashkit/pull/183)) by @chaliy
* chore(ci): split monolithic check job and move heavy analysis to nightly ([#182](https://github.com/everruns/bashkit/pull/182)) by @chaliy
* refactor(test): drop 'new_' prefix from curl/wget flag test modules ([#181](https://github.com/everruns/bashkit/pull/181)) by @chaliy
* fix(publish): remove unpublished monty git dep for v0.1.3 ([#180](https://github.com/everruns/bashkit/pull/180)) by @chaliy
* fix(publish): remove cargo dep on unpublished bashkit-monty-worker by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.3...v0.1.4

## [0.1.3] - 2026-02-08

### Highlights

- 9 new CLI tools: nl, paste, column, comm, diff, strings, od, xxd, hexdump
- Security hardening: parser depth limits, path validation, nested loop threat mitigation
- Embedded Python interpreter via Monty with subprocess isolation and crash protection
- LLM evaluation harness for tool usage testing across multiple models
- Improved bash compatibility for LLM-generated scripts

### What's Changed

* chore(eval): multi-model eval results and docs ([#177](https://github.com/everruns/bashkit/pull/177)) by @chaliy
* chore: pre-release maintenance — deps, docs, security, specs ([#176](https://github.com/everruns/bashkit/pull/176)) by @chaliy
* chore(specs): document file size reporting requirements ([#175](https://github.com/everruns/bashkit/pull/175)) by @chaliy
* fix(date): support compound expressions, prevent 10k cmd limit blow-up ([#174](https://github.com/everruns/bashkit/pull/174)) by @chaliy
* fix(limits): reset execution counters per exec() call ([#173](https://github.com/everruns/bashkit/pull/173)) by @chaliy
* fix(interpreter): complete source/. function loading ([#172](https://github.com/everruns/bashkit/pull/172)) by @chaliy
* feat(builtins): add 9 CLI tools — nl, paste, column, comm, diff, strings, od, xxd, hexdump ([#171](https://github.com/everruns/bashkit/pull/171)) by @chaliy
* feat(tool): add language warnings and rename llmtext to help ([#170](https://github.com/everruns/bashkit/pull/170)) by @chaliy
* fix(eval): remove llmtext from system prompt ([#169](https://github.com/everruns/bashkit/pull/169)) by @chaliy
* docs: update READMEs and lib.rs with latest features ([#168](https://github.com/everruns/bashkit/pull/168)) by @chaliy
* fix: close 5 critical bashkit gaps blocking LLM-generated scripts ([#167](https://github.com/everruns/bashkit/pull/167)) by @chaliy
* fix(security): mitigate path validation and nested loop threats ([#166](https://github.com/everruns/bashkit/pull/166)) by @chaliy
* feat(python): upgrade monty to v0.0.4 ([#165](https://github.com/everruns/bashkit/pull/165)) by @chaliy
* feat: improve bash compatibility for LLM-generated scripts ([#164](https://github.com/everruns/bashkit/pull/164)) by @chaliy
* fix(security): add depth limits to awk/jq builtin parsers (TM-DOS-027) ([#163](https://github.com/everruns/bashkit/pull/163)) by @chaliy
* feat(python): subprocess isolation for Monty crash protection ([#162](https://github.com/everruns/bashkit/pull/162)) by @chaliy
* fix(security): mitigate parser depth overflow attacks ([#161](https://github.com/everruns/bashkit/pull/161)) by @chaliy
* feat(eval): multi-model evals with tool call success metric ([#160](https://github.com/everruns/bashkit/pull/160)) by @chaliy
* feat(python): embed Monty Python interpreter with VFS bridging ([#159](https://github.com/everruns/bashkit/pull/159)) by @chaliy
* feat(eval): add bashkit-eval crate for LLM tool usage evaluation ([#158](https://github.com/everruns/bashkit/pull/158)) by @chaliy
* chore: rename BashKit → Bashkit ([#157](https://github.com/everruns/bashkit/pull/157)) by @chaliy
* docs(readme): add security links by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.2...v0.1.3

## [0.1.2] - 2026-02-06

### Highlights

- Python bindings with LangChain and Deep Agents integrations
- Virtual git support (branch, checkout, diff, reset)
- Bash/sh script execution commands
- Virtual filesystem improvements: /dev/null support, duplicate name prevention, FsBackend trait

### What's Changed

* feat(interpreter): add bash and sh commands for script execution ([#154](https://github.com/everruns/bashkit/pull/154)) by @chaliy
* fix(vfs): prevent duplicate file/directory names + add FsBackend trait ([#153](https://github.com/everruns/bashkit/pull/153)) by @chaliy
* feat(python): add Deep Agents integration with shared VFS ([#152](https://github.com/everruns/bashkit/pull/152)) by @chaliy
* test(fs): add file size reporting tests ([#150](https://github.com/everruns/bashkit/pull/150)) by @chaliy
* chore(ci): bump github-actions group dependencies ([#149](https://github.com/everruns/bashkit/pull/149)) by @chaliy
* fix(sandbox): normalize paths and support root directory access ([#148](https://github.com/everruns/bashkit/pull/148)) by @chaliy
* feat(python): add Python bindings and LangChain integration ([#147](https://github.com/everruns/bashkit/pull/147)) by @chaliy
* docs: add security policy reference to README ([#146](https://github.com/everruns/bashkit/pull/146)) by @chaliy
* chore: add .claude/settings.json ([#145](https://github.com/everruns/bashkit/pull/145)) by @chaliy
* feat(examples): add git_workflow example ([#144](https://github.com/everruns/bashkit/pull/144)) by @chaliy
* feat(git): add sandboxed git support with branch/checkout/diff/reset ([#143](https://github.com/everruns/bashkit/pull/143)) by @chaliy
* test(find,ls): add comprehensive subdirectory recursion tests ([#142](https://github.com/everruns/bashkit/pull/142)) by @chaliy
* fix(ls): add -t option for sorting by modification time ([#141](https://github.com/everruns/bashkit/pull/141)) by @chaliy
* feat(jq): add --version flag support ([#140](https://github.com/everruns/bashkit/pull/140)) by @chaliy
* feat(vfs): add /dev/null support at interpreter level ([#139](https://github.com/everruns/bashkit/pull/139)) by @chaliy
* chore: clarify commit type for specs and AGENTS.md updates ([#138](https://github.com/everruns/bashkit/pull/138)) by @chaliy
* feat(grep): add missing flags and unskip tests ([#137](https://github.com/everruns/bashkit/pull/137)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.1...v0.1.2

## [0.1.1] - 2026-02-04

### Highlights

- Network commands: curl/wget now support timeout flags (--max-time, --timeout)
- Parser improvements: $LINENO variable and line numbers in error messages
- jq enhanced: new flags (-S, -s, -e, --tab, -j, -c, -n)
- sed: in-place editing with -i flag
- Structured logging with automatic security redaction

### What's Changed

* fix(test): fix printf format repeat and update test coverage ([#135](https://github.com/everruns/bashkit/pull/135)) by @chaliy
* feat(network): implement curl/wget timeout support with safety limits ([#134](https://github.com/everruns/bashkit/pull/134)) by @chaliy
* docs: consolidate intentionally unimplemented features documentation ([#133](https://github.com/everruns/bashkit/pull/133)) by @chaliy
* feat(parser): add line number support for $LINENO and error messages ([#132](https://github.com/everruns/bashkit/pull/132)) by @chaliy
* feat(sed): enable -i in-place editing flag ([#131](https://github.com/everruns/bashkit/pull/131)) by @chaliy
* feat(tool): refactor Tool trait with improved outputs ([#130](https://github.com/everruns/bashkit/pull/130)) by @chaliy
* docs(vfs): clarify symlink handling is intentional security decision ([#129](https://github.com/everruns/bashkit/pull/129)) by @chaliy
* fix(test): fix failing tests and remove dead code ([#128](https://github.com/everruns/bashkit/pull/128)) by @chaliy
* feat(curl): implement --max-time per-request timeout ([#127](https://github.com/everruns/bashkit/pull/127)) by @chaliy
* feat(jq): add -S, -s, -e, --tab, -j flags ([#126](https://github.com/everruns/bashkit/pull/126)) by @chaliy
* feat(for): implement positional params iteration in for loops ([#125](https://github.com/everruns/bashkit/pull/125)) by @chaliy
* test(jq): enable group_by test that already passes ([#124](https://github.com/everruns/bashkit/pull/124)) by @chaliy
* docs(agents): add testing requirements to pre-PR checklist ([#123](https://github.com/everruns/bashkit/pull/123)) by @chaliy
* test(jq): enable jq_del test that already passes ([#122](https://github.com/everruns/bashkit/pull/122)) by @chaliy
* chore(deps): update reqwest, schemars, criterion, colored, tabled ([#121](https://github.com/everruns/bashkit/pull/121)) by @chaliy
* docs: add Everruns ecosystem reference ([#120](https://github.com/everruns/bashkit/pull/120)) by @chaliy
* feat(jq): add compact output (-c) and null input (-n) flags ([#119](https://github.com/everruns/bashkit/pull/119)) by @chaliy
* docs(network): remove outdated 'stub' references for curl/wget ([#118](https://github.com/everruns/bashkit/pull/118)) by @chaliy
* docs: remove benchmark interpretation from README ([#117](https://github.com/everruns/bashkit/pull/117)) by @chaliy
* feat(logging): add structured logging with security redaction ([#116](https://github.com/everruns/bashkit/pull/116)) by @chaliy
* fix(security): prevent panics and add internal error handling ([#115](https://github.com/everruns/bashkit/pull/115)) by @chaliy
* fix(parser): support quoted heredoc delimiters ([#114](https://github.com/everruns/bashkit/pull/114)) by @chaliy
* fix(date): handle timezone format errors gracefully ([#113](https://github.com/everruns/bashkit/pull/113)) by @chaliy
* fix: implement missing parameter expansion and fix output mismatches ([#112](https://github.com/everruns/bashkit/pull/112)) by @chaliy
* docs(security): add threat model with stable IDs and public doc ([#111](https://github.com/everruns/bashkit/pull/111)) by @chaliy
* chore(bench): add performance benchmark results ([#110](https://github.com/everruns/bashkit/pull/110)) by @chaliy
* docs: update KNOWN_LIMITATIONS.md with current test counts ([#109](https://github.com/everruns/bashkit/pull/109)) by @chaliy
* refactor(builtins): extract shared resolve_path helper ([#108](https://github.com/everruns/bashkit/pull/108)) by @chaliy
* refactor(vfs): rename to mount_text/mount_readonly_text with custom fs support ([#107](https://github.com/everruns/bashkit/pull/107)) by @chaliy
* fix(echo): support combined flags and fix test expectations ([#106](https://github.com/everruns/bashkit/pull/106)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/compare/v0.1.0...v0.1.1

## [0.1.0] - 2026-02-02

### Highlights

- Initial release of Bashkit virtual bash interpreter
- Core interpreter with bash-compatible syntax support
- Virtual filesystem (VFS) abstraction for virtual file operations
- Resource limits: memory, execution time, operation count
- Built-in commands: echo, printf, cat, head, tail, wc, grep, sed, awk, jq, sort, uniq, cut, tr, date, base64, md5sum, sha256sum, gzip, gunzip, etc
- CLI tool for running scripts and interactive REPL
- Security testing with fail-point injection

### What's Changed

* feat(test): add grammar-based differential fuzzing ([#83](https://github.com/everruns/bashkit/pull/83)) by @chaliy
* feat: implement missing grep and sed flags ([#82](https://github.com/everruns/bashkit/pull/82)) by @chaliy
* feat(test): add compatibility report generator ([#81](https://github.com/everruns/bashkit/pull/81)) by @chaliy
* feat(grep): implement missing grep flags (-A/-B/-C, -m, -q, -x, -e) ([#80](https://github.com/everruns/bashkit/pull/80)) by @chaliy
* feat(test): add script to check expected outputs against bash ([#79](https://github.com/everruns/bashkit/pull/79)) by @chaliy
* feat: implement release process for 0.1.0 ([#78](https://github.com/everruns/bashkit/pull/78)) by @chaliy
* test(spec): enable bash comparison tests in CI ([#77](https://github.com/everruns/bashkit/pull/77)) by @chaliy
* feat: implement POSIX Shell Command Language compliance ([#76](https://github.com/everruns/bashkit/pull/76)) by @chaliy
* docs: embed custom guides in rustdoc via include_str ([#75](https://github.com/everruns/bashkit/pull/75)) by @chaliy
* docs: update built-in commands documentation to reflect actual implementation ([#74](https://github.com/everruns/bashkit/pull/74)) by @chaliy
* test(builtins): add example and integration tests for custom builtins ([#73](https://github.com/everruns/bashkit/pull/73)) by @chaliy
* docs: update KNOWN_LIMITATIONS and compatibility docs ([#72](https://github.com/everruns/bashkit/pull/72)) by @chaliy
* fix: resolve cargo doc collision and rustdoc warnings ([#71](https://github.com/everruns/bashkit/pull/71)) by @chaliy
* docs(specs): document 18 new CLI builtins ([#70](https://github.com/everruns/bashkit/pull/70)) by @chaliy
* docs: add comprehensive rustdoc documentation for public API ([#69](https://github.com/everruns/bashkit/pull/69)) by @chaliy
* docs(tests): complete skipped tests TODO list ([#68](https://github.com/everruns/bashkit/pull/68)) by @chaliy
* feat: implement bash compatibility features ([#67](https://github.com/everruns/bashkit/pull/67)) by @chaliy
* feat(parser): add fuel-based operation limit to prevent DoS ([#66](https://github.com/everruns/bashkit/pull/66)) by @chaliy
* feat(parser): add AST depth limit to prevent stack overflow ([#65](https://github.com/everruns/bashkit/pull/65)) by @chaliy
* feat(parser): add input size validation to prevent DoS ([#64](https://github.com/everruns/bashkit/pull/64)) by @chaliy
* feat(parser): add parser timeout to prevent DoS ([#63](https://github.com/everruns/bashkit/pull/63)) by @chaliy
* fix(interpreter): handle command not found like bash ([#61](https://github.com/everruns/bashkit/pull/61)) by @chaliy
* feat(builtins): add custom builtins support ([#60](https://github.com/everruns/bashkit/pull/60)) by @chaliy
* docs: document skipped tests and curl coverage gap ([#59](https://github.com/everruns/bashkit/pull/59)) by @chaliy
* fix(timeout): make timeout tests reliable with virtual time ([#58](https://github.com/everruns/bashkit/pull/58)) by @chaliy
* test(bash): enable bash core tests in CI ([#57](https://github.com/everruns/bashkit/pull/57)) by @chaliy
* chore(clippy): enable clippy::unwrap_used lint ([#56](https://github.com/everruns/bashkit/pull/56)) by @chaliy
* feat(security): add cargo-vet for supply chain tracking ([#54](https://github.com/everruns/bashkit/pull/54)) by @chaliy
* ci: add AddressSanitizer job for stack overflow detection ([#52](https://github.com/everruns/bashkit/pull/52)) by @chaliy
* fix(ci): add checks:write permission for cargo-audit ([#51](https://github.com/everruns/bashkit/pull/51)) by @chaliy
* chore(ci): add Dependabot configuration ([#50](https://github.com/everruns/bashkit/pull/50)) by @chaliy
* test: port comprehensive test cases from just-bash ([#49](https://github.com/everruns/bashkit/pull/49)) by @chaliy
* fix(awk): fix multi-statement parsing and add gsub/split support ([#48](https://github.com/everruns/bashkit/pull/48)) by @chaliy
* feat(time,timeout): implement time keyword and timeout command ([#47](https://github.com/everruns/bashkit/pull/47)) by @chaliy
* refactor(test): optimize proptest for CI speed ([#46](https://github.com/everruns/bashkit/pull/46)) by @chaliy
* feat(builtins): implement 18 new CLI commands ([#45](https://github.com/everruns/bashkit/pull/45)) by @chaliy
* feat(system): add configurable username and hostname to BashBuilder ([#44](https://github.com/everruns/bashkit/pull/44)) by @chaliy
* feat(security): add security tooling for vulnerability detection ([#43](https://github.com/everruns/bashkit/pull/43)) by @chaliy
* feat(sed): implement case insensitive flag and multiple commands ([#42](https://github.com/everruns/bashkit/pull/42)) by @chaliy
* docs: update testing docs to reflect current status ([#41](https://github.com/everruns/bashkit/pull/41)) by @chaliy
* feat(grep): implement -w and -l stdin support ([#40](https://github.com/everruns/bashkit/pull/40)) by @chaliy
* fix(jq): use pretty-printed output for arrays and objects ([#39](https://github.com/everruns/bashkit/pull/39)) by @chaliy
* feat(jq): implement -r/--raw-output flag ([#38](https://github.com/everruns/bashkit/pull/38)) by @chaliy
* feat(fs): enable custom filesystem implementations from external crates ([#37](https://github.com/everruns/bashkit/pull/37)) by @chaliy
* fix(parser,interpreter): add support for arithmetic commands and C-style for loops ([#36](https://github.com/everruns/bashkit/pull/36)) by @chaliy
* feat(grep): implement -o flag for only-matching output ([#35](https://github.com/everruns/bashkit/pull/35)) by @chaliy
* docs(agents): add test-first principle for bug fixes ([#34](https://github.com/everruns/bashkit/pull/34)) by @chaliy
* docs: update testing spec and known limitations with accurate counts ([#33](https://github.com/everruns/bashkit/pull/33)) by @chaliy
* docs: add PR convention to never include Claude session links ([#32](https://github.com/everruns/bashkit/pull/32)) by @chaliy
* feat(examples): add LLM agent example with real Claude integration ([#31](https://github.com/everruns/bashkit/pull/31)) by @chaliy
* fix: resolve Bashkit parsing and filesystem bugs ([#30](https://github.com/everruns/bashkit/pull/30)) by @chaliy
* feat(bench): add parallel execution benchmark ([#29](https://github.com/everruns/bashkit/pull/29)) by @chaliy
* feat(fs): add direct filesystem access via Bash.fs() ([#28](https://github.com/everruns/bashkit/pull/28)) by @chaliy
* feat(bench): add benchmark tool to compare bashkit, bash, and just-bash ([#27](https://github.com/everruns/bashkit/pull/27)) by @chaliy
* fix(test): isolate fail-point tests for CI execution ([#26](https://github.com/everruns/bashkit/pull/26)) by @chaliy
* ci: add examples execution to CI workflow ([#25](https://github.com/everruns/bashkit/pull/25)) by @chaliy
* feat: add comprehensive builtins, job control, and test coverage ([#24](https://github.com/everruns/bashkit/pull/24)) by @chaliy
* feat(security): add fail-rs security testing and threat model ([#23](https://github.com/everruns/bashkit/pull/23)) by @chaliy
* docs: update CONTRIBUTING and prepare repo for publishing ([#22](https://github.com/everruns/bashkit/pull/22)) by @chaliy
* docs: remove MCP server mode references from README ([#21](https://github.com/everruns/bashkit/pull/21)) by @chaliy
* docs: update compatibility scorecard with array fixes ([#20](https://github.com/everruns/bashkit/pull/20)) by @chaliy
* docs: add acknowledgment for Vercel's just-bash inspiration ([#19](https://github.com/everruns/bashkit/pull/19)) by @chaliy
* feat(bashkit): fix array edge cases (102 tests passing) ([#18](https://github.com/everruns/bashkit/pull/18)) by @chaliy
* docs: add licensing and attribution files ([#17](https://github.com/everruns/bashkit/pull/17)) by @chaliy
* feat(bashkit): improve spec test coverage from 78% to 100% ([#16](https://github.com/everruns/bashkit/pull/16)) by @chaliy
* docs: add compatibility scorecard ([#15](https://github.com/everruns/bashkit/pull/15)) by @chaliy
* feat(bashkit): Phase 12 - Spec test framework for compatibility testing ([#14](https://github.com/everruns/bashkit/pull/14)) by @chaliy
* docs: update README with project overview ([#13](https://github.com/everruns/bashkit/pull/13)) by @chaliy
* feat(bashkit): Phase 11 - Text processing commands (jq, grep, sed, awk) ([#12](https://github.com/everruns/bashkit/pull/12)) by @chaliy
* feat(bashkit-cli): Phase 10 - MCP server mode ([#11](https://github.com/everruns/bashkit/pull/11)) by @chaliy
* feat(bashkit): Phase 9 - Network allowlist and HTTP client ([#10](https://github.com/everruns/bashkit/pull/10)) by @chaliy
* feat(bashkit): Phase 8 - OverlayFs and MountableFs ([#9](https://github.com/everruns/bashkit/pull/9)) by @chaliy
* feat(bashkit): Phase 7 - Resource limits for sandboxing ([#8](https://github.com/everruns/bashkit/pull/8)) by @chaliy
* feat(bashkit-cli): Add CLI binary for command line usage ([#7](https://github.com/everruns/bashkit/pull/7)) by @chaliy
* feat(bashkit): Phase 5 - Array support ([#6](https://github.com/everruns/bashkit/pull/6)) by @chaliy
* feat(bashkit): Phase 4 - Here documents, builtins, and parameter expansion ([#5](https://github.com/everruns/bashkit/pull/5)) by @chaliy
* feat(bashkit): Phase 3 - Command substitution and arithmetic expansion ([#4](https://github.com/everruns/bashkit/pull/4)) by @chaliy
* feat(bashkit): Phase 2 complete - control flow, functions, builtins ([#3](https://github.com/everruns/bashkit/pull/3)) by @chaliy
* feat(bashkit): Phase 1 - Foundation with variables, pipes, redirects ([#2](https://github.com/everruns/bashkit/pull/2)) by @chaliy
* feat(bashkit): Phase 0 - Bootstrap minimal working shell ([#1](https://github.com/everruns/bashkit/pull/1)) by @chaliy

**Full Changelog**: https://github.com/everruns/bashkit/commits/v0.1.0
