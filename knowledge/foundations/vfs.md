---
type: Subsystem Design
title: Virtual Filesystem
description: Filesystem abstraction, path safety, implementations, and sandbox invariants.
tags:
  - bashkit
  - filesystem
  - sandbox
---

# Virtual Filesystem Design

`Metadata.uid` and `Metadata.gid` describe entry ownership; both default to the
sandbox identity 1000. `test -O` / `-G` and `[[ -O ... ]]` / `[[ -G ... ]]`
compare that metadata with the fixed sandbox user/group, rather than treating
every existing host entry as owned. Ownership is descriptive, not permission
enforcement. Existing backends that do not report owners retain the single-user
model. Rust backends constructing `Metadata` literals must supply the new fields
or use `..Metadata::default()`. The v1 filesystem ABI retains its existing layout
and uses sandbox ownership when converting metadata.
Unix `RealFs` reports real file owners, but tests still compare against the
sandbox identity, not the embedding process's effective IDs. This deliberate
divergence is recorded as L-FS-006 in [Limitations](../operations/limitations.md).

## Status
Implemented

## Decision

Two-layer filesystem abstraction:

| Layer | Trait/Type | Responsibility |
|-------|------------|----------------|
| Backend | `FsBackend` | Raw storage operations (minimal contract) |
| POSIX | `FileSystem` / `PosixFs` | POSIX-like semantics enforcement |

`FsBackend` handles raw storage without enforcing POSIX semantics; wrap with
`PosixFs` for type-safe behavior. See `crates/bashkit/src/fs/` for trait
definitions and implementations.

### Which Trait Should I Implement?

```
Do you need a custom filesystem?
    │
    ├─ NO → Use InMemoryFs (default with Bash::new())
    │
    └─ YES → Is your storage simple (key-value, database, cloud)?
              │
              ├─ YES → Implement FsBackend + wrap with PosixFs
              │        (POSIX checks are automatic, less code)
              │
              └─ NO → Implement FileSystem directly
                      (full control, you handle all checks)
```

| Approach | Implement | POSIX Checks | Best For |
|----------|-----------|--------------|----------|
| `FsBackend` + `PosixFs` | Raw storage only | Automatic | Databases, cloud, key-value stores |
| `FileSystem` directly | Everything | Manual | Complex caching, custom semantics |

### Implementations

#### InMemoryFs
- `HashMap<PathBuf, FsEntry>`, thread-safe via `RwLock`; no persistence
- Initial directories: `/`, `/tmp`, `/home`, `/home/user`, `/dev`
- Special handling for `/dev/null`, `/dev/urandom`, `/dev/random`
- Mount files at build time via `BashBuilder::mount_text()` /
  `mount_readonly_text()`

#### OverlayFs
- Copy-on-write layer over another FileSystem, whiteout tracking for deletes
- Its upper starts with root only; it does not seed `/dev`, `/home`, or `/tmp`
  into a mounted project or shadow lower entries under those names. The ordinary
  `InMemoryFs` shell-root constructor retains its standard layout.
- `BashBuilder` explicitly retains the standard shell layout for overlays at
  the shell root (mounted text inputs and root host overlays); these preserve
  `/tmp`, home directories and device behavior. Standalone/project overlays
  use the empty data upper. Existing lower parents are copied up before
  nonrecursive directory creation, with their modes preserved and all copied
  directories included in the preflight quota check.
- Upper storage also disables pathname-based device emulation: project files
  named `dev/null`, `dev/zero`, `dev/random`, and `dev/urandom` retain ordinary
  bytes across read/write/append and upper snapshot restore. Device emulation
  is construction policy, so the snapshot entry format is unchanged.
- Useful for: temp modifications, testing, isolation
- Uses the same POSIX-rooted path normalization as `InMemoryFs` on every host.
  On Windows, `\` is accepted as an alternate separator, host drive/UNC/device
  prefixes are discarded, and VFS lookup remains case-sensitive.
- Recursive lower-layer directory deletion stages whiteouts before changing the
  overlay. The entry budget is the sum of the configured file and directory
  counts, capped at 20,000. The budget also limits how many paths recursive
  deletion can add to the overlay's retained whiteout and usage records.
  Descendant paths must fit the configured path limits and the default path
  length and depth limits. If preflight fails, the overlay remains intact.
  The lower backend must support `read_dir_limited` so it can enforce the
  listing cap during enumeration. Recursive deletion returns an error if the
  backend lacks that support.

#### MountableFs
- Mount multiple filesystems at different paths
- Longest-prefix matching for nested mounts
- Always used as outermost FS layer for live mount/unmount support
- File and symlink copies and moves may cross mounts; failed moves restore the
  previous destination before returning the source-side error

#### NamespaceFs
- Static visible tree composed from arbitrary `FileSystem` instances
- Builder supports absolute targets, source-root rebasing, and read-only or
  read-write access per mount
- Longest target-prefix wins deterministically for nested mounts
- Missing ancestors and mount points are visible as synthetic directories;
  `stat()` and `read_dir()` metadata agree through rebasing
- File and symlink copies may cross mounts when the destination is writable
- Cross-mount rename returns `ErrorKind::CrossesDevices` instead of non-atomic
  copy-delete; cross-mount directory and FIFO copy is unsupported
- Visible paths are normalized before mount selection and source-root joining,
  preventing traversal, source-root escape, nested-mount escape, and read-only bypass
- Object ownership defines lifetime; there is no command/session lifetime mode

#### ReadOnlyFs
- Wraps another `FileSystem`, delegates read/stat/list, denies all mutations
  with `PermissionDenied`
- Useful for inspection-only tool sessions where even in-memory writes to
  `/tmp`, redirections, `cp`, `mv`, `mkdir`, `rm`, and `chmod` must fail
- Python `Bash.mount()` / `BashTool.mount()` and Node `mount()` accept a
  per-mount `read_only` / `readOnly` flag (default writable) that wraps the
  mounted tree in `ReadOnlyFs`; the recorded handle is the wrapped one so
  `reset()` replays the protection. Host-enforced: POSIX mode bits remain
  metadata-only and are not enforced — `chmod 444` alone does not stop a write.
- Python validates the resolved source against the interpreter's live filesystem
  before applying `ReadOnlyFs`; wrappers must never hide self-mount identity.

#### Reading in parts

`FileSystem::open_reader` and `FsBackend::open_reader` return
`Option<Box<dyn FileReader>>`: the size of the file and `read_at(offset, max)`.

- The default is `Ok(None)`, "use `read_file`", so existing implementations keep
  working. An error means the same; the error that a script sees is the one of
  `read_file`. `RealFs` is the implementation in the crate; in-memory files are
  whole already.
- Every wrapper must forward the call and apply the same checks as in its
  `read_file`. A wrapper that forgets it only loses the saving.
  `partial_read_tests.rs` checks each one.
- A reader holds the opened file. Replacing the path does not change what it
  reads, as with an open descriptor, and it stops working when its execution
  ends (`ExecutionFileReader`).
- `FileParts` (`fs/reader.rs`) is what builtins use. It reads 64 KiB at a time
  and charges each part as input before the command sees it, so
  `max_aggregate_input_bytes` bounds a file of any size (TM-DOS-148).
- `< FILE` is a file-backed `Pipe` (`Pipe::of_file`), so commands that stream
  from a pipe do so from a file. A command that collects its stdin leases the
  bytes and stops at `max_file_size` with `File too large`.
- The filesystem handed between native addons (`interop/fs.rs`, ABI v1) and
  filesystems written in Python or JavaScript have whole reads only.

#### RealFs (Optional, `realfs` feature)
- Direct access to a host directory as an `FsBackend`
- Two modes: `ReadOnly` (safe) and `ReadWrite` (dangerous)
- Async backend operations run host I/O on Tokio's blocking pool and never
  perform synchronous host filesystem I/O on the runtime worker
- `RealFs::open` is the async-safe constructor and preserves root validation
  and canonicalization semantics without blocking a current-thread runtime
- `RealFs::new` does the same but blocks. It is for callers that cannot await:
  `BashBuilder::build`, the Python and Node constructors, the C ABI
- Whole-file reads have a ceiling in both modes: `FsLimits::max_file_size` of
  the shell that the directory is mounted in, by `BashBuilder` or at runtime
  (default 10,000,000 bytes). A `RealFs` used alone takes it from
  `with_max_read_size`. RealFs checks the opened file size before allocating
  the read buffer and caps the read itself in case the size changes or is
  underreported. A larger file is `ErrorKind::FileTooLarge` (`EFBIG` in
  `python3`).
- Files above 1 MiB, or above the ceiling if that is lower, are also offered in
  parts, see [Reading in parts](#reading-in-parts). The ceiling does not apply
  to those reads, since no more than a part is in memory.
- Containment (TM-ESC-035): RealFs holds a `cap_std::fs::Dir` for the root and
  every operation passes a normalized relative path to it. Resolution happens
  inside the same kernel call as the operation (openat2 `RESOLVE_BENEATH` on
  Linux, per-component no-follow walks on other platforms), so there is no
  check-then-use window for a concurrent symlink swap. `..`, absolute symlinks,
  and relative symlinks that climb above the root fail with `PermissionDenied`.
  Absolute host symlinks inside a mount do not resolve even when they point
  back into the root.
- Windows drive-relative, drive-absolute, UNC, and device-style virtual paths
  are normalized into the POSIX VFS root before resolution. Symlinks,
  junctions, and other reparse points are resolved beneath the root handle;
  host lookup itself retains Windows case-insensitive behavior.
- Windows `RealFs::symlink()` does not create a host reparse point; it creates an
  empty file after applying target-containment validation. Pre-existing host
  symlinks and junctions are supported and containment-checked.
- Replacement write, append, and copy stage a sibling file and rename it only
  after a complete flush, so partial host I/O retains the prior destination;
  append streams existing bytes into staging instead of buffering the host file
- Copy and rename act on a symlink entry itself instead of dereferencing it
- Builder: `mount_real_readonly[_at]()`, `mount_real_readwrite()`; CLI:
  `--mount-ro` / `--mount-rw` (`host:vfs` syntax for mount point)

#### Live Mount/Unmount

Every `Bash` instance wraps its filesystem stack in a `MountableFs`, enabling
post-build `bash.mount(path, fs)` / `bash.unmount(path)` without rebuilding
the interpreter.

### FS Layering Stack

```text
┌──────────────────────────────────┐
│  FollowFs (symlinks, default)    │  ← BashBuilder::follow_symlinks(false)
├──────────────────────────────────┤
│  MountableFs (live mounts)       │  ← Bash::mount() / unmount()
├──────────────────────────────────┤
│  ReadOnlyFs (optional)           │  ← BashBuilder::readonly_filesystem()
├──────────────────────────────────┤
│  RootFs (system layout, default) │  ← BashBuilder::rootfs(false) to drop
├──────────────────────────────────┤
│  MountableFs (real mounts)       │  ← BashBuilder::mount_real_*_at()
├──────────────────────────────────┤
│  OverlayFs (text mounts)         │  ← BashBuilder::mount_text()
├──────────────────────────────────┤
│  Base filesystem                 │  ← InMemoryFs or custom
└──────────────────────────────────┘
```

Decision (#3314, TM-FS-021): the text mounts are below the real mounts. Their
`OverlayFs` answers every write itself, so above a host mount it accepted writes
that a read-only one refuses and kept those meant for a writable one. A text
file inside a real mount stays visible, in memory, through
`MountableFs::with_root_paths`; every other path there is the mount's. A
directory that only such a file needs is listed, cannot be moved, and is made
in the mount before something else goes into it, so a read-only mount refuses.
The base filesystem (`.fs()`) and a host directory at `/` are still below the
overlay and stay unchanged.

### Root Filesystem Layout (`RootFs`)

Decision: on by default. Agents probe
`/etc/os-release`, `which ls`, `/proc/cpuinfo`, `head -c N /dev/zero`;
an empty root made those fail in ways real Linux never does.

`fs/rootfs.rs` wraps the session filesystem with a read-only system layer
(an unlimited, read-only `InMemoryFs` shared process-wide per username +
hostname; startup cost is a cache lookup, ~10 µs). A path is served from the
system layer only when the session filesystem lacks it, so user files,
mounts and custom filesystems always win.

- `/etc`: `os-release` (`ID=bashkit`, crate version), `passwd` (session user
  at uid 1000, `nobody`; **no root line**, so `root:x:0:0` in output always
  means a host leak), `group`, `hostname`, `hosts`, `shells`, `timezone`.
- `/proc`: static `cpuinfo` (`VIRTUAL_NPROC` CPUs), `meminfo`, `version`
  (`VIRTUAL_KERNEL_RELEASE`, same as `uname -r`), `loadavg`,
  `sys/kernel/hostname`, and `sys/kernel/random/uuid` (a fresh v4 UUID from
  the OS CSPRNG on every read, like Linux), `uptime` (seconds since this
  filesystem was built), `mounts` (one `bashkit-vfs` root, as `df` shows).
  `self` and `1` (the shell, `$$` = `$BASHPID` = 1) hold identical static
  copies: `status` (uid/gid 1000, no capabilities), `comm`, `cmdline`,
  `stat`, `cgroup` (`0::/`), `mounts`, `exe` -> `/bin/bash` and
  `fd/{0,1,2}` -> `/dev/std*` (symlinks, stored not followed). No
  `environ`, no per-job pid directories.
- `/bin`, `/usr/bin`: one virtual stub per registered builtin that is not
  shell-only, answered from a shared name set on lookup and never stored as
  files (materializing them cost ~2 ms per `Bash` build). A stub's content starts with `STUB_MARKER`; executing it by
  path (`/usr/bin/env`, `/bin/ls`) dispatches the builtin. `bash` and `sh` also get stubs (when script execution is enabled) so `/bin/sh -c ...` and `#!/bin/bash` re-enter the in-process interpreter. `type`/`which`/
  `command -v` report `/usr/bin/NAME` for non-bash builtins via a PATH search
  (`search_path`), and keep `builtin` for the bash 5.2 set
  (`BASH_BUILTIN_NAMES`).
- `/root`, `/dev/zero` (a whole-file read returns 1 MiB of zeros, sized and
  streaming reads get what they ask; writes are discarded; generated in
  `InMemoryFs`).

Rules: system-only files cannot be written or removed (`PermissionDenied`);
creating a file in a system dir (`/etc/app.conf`) creates the parent in the
session fs first, except under `/proc`, which refuses new entries like Linux
procfs (`echo x > /proc/new`, `mkdir`, `touch`, `ln -s` fail with `No such
file or directory`) unless the session fs itself holds the parent directory; `mkdir /bin` shadows the system dir. Listings of `/`,
`/usr`, `/dev` merge both layers. Usage accounting, snapshots and
`fs()` writes go to the session fs only, so the layer costs no quota and is
never persisted. Restricted shells turn it off with `rootfs(false)` (the
logic-only `ScriptedTool` shell does).

`NamespaceFs` can be supplied as the base when callers need a bounded,
pre-composed tree. The usual outer `MountableFs` still enables later live mounts.

### Special Device Files

#### /dev/null
Handled at the **interpreter level**, not filesystem. Security-critical: custom
filesystem implementations cannot intercept `/dev/null` behavior. Path
normalization handles bypass attempts.

#### /dev/stdin, /dev/stdout, /dev/stderr, /dev/fd/N
Redirection targets resolved at the **interpreter level** (`dev_fd_alias` in
`interpreter/mod.rs`), like `/dev/null`: `> /dev/stderr` is `>&2`,
`> /dev/fd/3` is `>&3`, `< /dev/stdin` keeps the current stdin, and
`exec 3>/dev/stderr` dups fd 2. The target is the descriptor's *current*
target, so `2>&1 >/dev/stderr` sends both streams to stdout, as on Linux.
These paths never reach the VFS: writing them as regular files silently
swallowed agents' `echo err > /dev/stderr`. Same `..` normalization as
`/dev/null`.

Builtin file operands (`tee /dev/stderr`, `cat /dev/stdin`, `grep x
/dev/fd/0`) go through `StdStreamsFs` (`fs/std_streams.rs`): when an argument
names one of these paths, the builtin's VFS view is wrapped so reads of fd 0
return the command's stdin and writes to fd 1/2 are captured and appended to
the builtin's stdout/stderr. Writes land after the builtin's own output on the
same stream (`tee /dev/stdout` prints its copies back to back, as through a
pipe). Only fds 0-2: `/dev/fd/63` stays a real file for process
substitution.

`StdStreamsFs` receives the shared `ExecutionBudget` and stream ceilings.
Both write and append paths use `BudgetedBytes`: logical size and planned
capacity are admitted before growth; every write, including empty writes,
charges work and checks cancellation/deadlines. Combined builtin/capture
bytes are admitted before collection, and lossy cached text is built directly
into `BudgetedString`; byte/text leases remain held through redirects and
result hooks. A refused stream admission returns a resource-limit error even
when an outer redirect would discard the stream.

The wrapper's stdin snapshot and returned fd-0 copies reserve retained capacity.
Because `FileSystem::read_file` returns a plain `Vec`, the wrapper retains each
copy's lease (and the lease-vector capacity) conservatively until it drops.
Copy from fd 0 borrows admitted stdin. Copies involving another stream admit
temporary source storage from backend metadata before reading and retain it
through the destination write. Canonical system-device read ceilings apply even
when metadata reports zero; source aliases resolve and normalize back to POSIX
VFS spelling before that admission, including on Windows.
Ordinary copies still delegate to the backend.
Backend metadata/read-size correctness remains the filesystem contract.

#### /dev/zero
Handled in `InMemoryFs`: a plain whole-file read returns
`DEV_ZERO_READ_BYTES` (1 MiB) of zeros, writes and appends are discarded
like `/dev/null`. The directory entry comes from `RootFs` so base file counts
are unchanged.

#### /dev/urandom and /dev/random
Handled at filesystem level: a plain whole-file read returns 8192 bytes of
random data (bounded to prevent memory growth).

#### Endless devices are never cut short in silence (#3159)
`fs::EndlessDevice` (`fs/devices.rs`) recognizes these devices by canonical
path, as `dd` always did, and generates their bytes on demand:

- A reader that says how much it wants gets exactly that, up to
  `DEVICE_READ_MAX` (the `dd` ceiling, 64 MiB): `head -c N`/`-n N` on the
  file or through `< DEVICE`, `od -N`, `xxd -l`, `hexdump -n` (their `-j`/`-s`
  skip counts too), and `read`.
- A streaming reader takes the device as a live stream: `cat DEVICE` in a
  pipeline stage, and `< DEVICE` into `cat`/`grep`/`tr` or a streaming host
  command, which reads a bounded pipe fed until the reader stops.
- Past `DEVICE_READ_MAX` the command fails with status 1 and
  `CMD: PATH: read limit of 67108864 bytes from an endless device reached`.
- Only a plain whole-file read (no amount asked, not streaming, e.g.
  `x=$(cat /dev/urandom)`) still gets the bounded buffer above; see
  L-FS-006 in [Known Limitations](../operations/limitations.md).

### File Size Reporting

`Metadata.size` must be correct for `ls -l`, `stat`, `test -s`:
- Regular files: actual content length
- Empty files: 0
- Directories: always 0
- Both `stat()` and `read_dir()` must return consistent sizes

### POSIX Semantics Contract

All `FileSystem` implementations MUST enforce:
1. No duplicate names (file and dir can't share path)
2. Type-safe operations (`write_file` on dir → error)
3. Parent directory requirement (exception: `mkdir -p`)
4. Failed write/copy/rename leaves contents, entry types, and usage unchanged
5. Cross-backend rename restores the destination on failure, or is rejected
   before mutation when that rollback contract cannot be supported

### Path Separators Are Always `/`

The VFS is Unix-style on every host: `normalize_path` rebuilds paths from their
components with `/`, and every backend runs it on entry. Host path syntax
(drive-relative, drive-absolute, UNC, device) is discarded there
(THREAT[TM-ESC-033]).

`std::path::PathBuf::join`/`push` break that rule on Windows: they append
`MAIN_SEPARATOR` (`\`) whenever the buffer does not already end in a separator,
so `/d/proj` + `src` becomes `/d/proj\src`. The result still *resolves* (the
backends normalize `\` away), but builtins print these paths verbatim, so
`grep -r` and `du` emitted mixed separators such as `/d/proj\src\main.rs`, and
the read-error path in `tail`/`rev`/`tac`/`shuf`/`sort`/`uniq`/`wc` did the same
(issue #2425).

`InMemoryFs::rename` was worse than cosmetic: its directory fan-out wrote
`to.join(suffix)` straight into the entry map, so on Windows the renamed
children were keyed `\`-style and every normalized lookup afterwards missed
them.
The implicit-parent loops in `add_file`, `add_dir`, `add_lazy_file` and
recursive `mkdir` had the same shape (`current.push(component)` used as a map
key): lookups worked, but `snapshot()` exposed `/tmp\a` keys (issue #2830).
They now build keys with `vfs_join`.

The same host/VFS mismatch has a second shape: `Path::is_absolute()` is false
on Windows for a VFS-absolute path like `/etc/passwd`, because there is no
drive prefix. Two security guards tested it — the RealFs absolute-symlink-target
guard and the tar extraction traversal guard — so neither fired on Windows.
Containment held in both cases via their later checks (canonicalize-and-contain
for RealFs, `starts_with(extract_base)` for tar), so this was latent fragility
rather than an escape, but the guards now test `has_root()`, which is true for a
`/`-rooted path on every host.

Decision: VFS paths are built with `crate::fs::vfs_join`, never `Path::join`
(or `PathBuf::push`), and a guard that asks "is this path absolute?" about a VFS
path asks `has_root()`, never `is_absolute()`.
It joins with `/` on every host, keeps `Path::join` semantics (an absolute
child replaces the base) and leaves `.`/`..` for the backends to normalize.
It is re-exported as `bashkit::vfs_join`, since custom `FileSystem`
implementations have the same obligation.

The text scan below only knew two call shapes, so a second sweep still found
five more sites (issue #2933): `dev_fd_alias`'s private normalizer rebuilt
`/dev/stderr` as `/dev\stderr` on Windows, so `echo x > /dev/stderr` was
written to the VFS as a regular file; `PosixFs::mkdir -p` handed the backend
`/a\b` for its parent checks, before any normalization (a string-keyed custom
`FsBackend` misses); `cd x/..` and `readlink -f`/`realpath` probed the
filesystem with `\`-joined prefixes; `OverlayFs` counted missing upper
directories the same way (harmless, its upper is always `InMemoryFs`). The
public `custom_backend` and `custom_filesystem_impl` examples taught the
`push` pattern too; they now call `bashkit::normalize_path`/`vfs_join`.

Fuzzing cannot find this class: the fuzz targets run on Linux, where the
host separator already is `/`. These guards keep it out:
- `crates/bashkit/clippy.toml` bans `Path::join`, `PathBuf::push`,
  `PathBuf::set_file_name`, `Path::with_file_name` and `Path::is_absolute`
  (VFS code asks `has_root()`) in the `bashkit` crate
  (`clippy::disallowed_methods`, run by CI's `-D warnings` clippy on Linux).
  Host-path code opts out with a scoped `#[allow]` and a reason: `realfs.rs`,
  `HostMounts::host_path_for`, the non-UTF-8 fallback in `vfs_join`,
  `testing::child_profile_path`, and test/bench/example targets that build
  host temp paths.
- `bashkit::testing::CheckedFs` records every path a `FileSystem` receives;
  `assert_slash_only` fails on `\`. `tests/integration/vfs_separator_tests.rs`
  runs device redirects, `mkdir -p`, `cd ..` and `realpath` through it.
- `builtins::tests::no_host_separator_joins_on_vfs_paths` — static scan of
  every workspace crate's `src/` for the `cwd.join(` and `.join(&entry.name)`
  shapes, with a `// host-join-ok: <reason>` escape hatch.
- `windows_containment_host_path_hazards_are_still_real` — a Windows-only test
  pinning the platform behavior these rules exist for (`Path::join` inserting
  `\`, `is_absolute()` being false for `/etc/passwd`, `\` and `/` comparing
  equal). If std or the platform ever changed, it says so before the rules
  start looking arbitrary.
- `windows_containment_*` unit tests next to `vfs_join`, `grep`, `du`, `wc`,
  `InMemoryFs::rename`, `dev_fd_alias` and `PosixFs::mkdir`, which the Windows
  CI job runs (`cargo test -p bashkit --lib --features realfs
  windows_containment`). The `test-windows` job also runs the integration
  binary's `windows_containment`, `dev_fd_path_tests` and `dev_null_tests`.
- `.github/workflows/windows-nightly.yml` runs the whole lib, integration and
  `proptest_security` suites on `windows-latest` daily, including a proptest of
  random path scripts through `CheckedFs`. See
  [Testing](../operations/testing.md#windows-ci).

Host paths are the exception and keep using `Path::join`: `RealFs` joining
under its host root, and `HostMounts` mapping a VFS path back to a host path.
There the host separator is the correct one.

### Security Conformance Certification

`tests/support/filesystem_security_conformance.rs` is the shared, private
certification helper. The consolidated integration suite runs it against
`InMemoryFs`, `OverlayFs`, `MountableFs`, and read-write `NamespaceFs`; the
feature-isolated RealFs job runs the same helper through `PosixFs<RealFs>`.
Wrapper-specific cases additionally certify `ReadOnlyFs`, mount boundaries,
symlink identity, quota rollback, normalized errors, type-conflict rollback,
archive preflight, and injected partial-write failures. This remains test-only
instead of expanding the public API; external `FileSystem` authors follow the
trait's atomicity contract.

### Pathname Expansion Against the VFS

`Interpreter::expand_glob` (`interpreter/glob.rs`) globs **every** path
component, not just the trailing one, so mounted trees are fully addressable:
`cat /skills/*/SKILL.md` works against a read-only skills mount the same way it
does in bash.

Rules that fall out of the per-component walk:
- Non-final components only match directories, a regular file sharing the
  prefix is never descended into.
- The dotfile rule is applied per component: a component matches names starting
  with `.` only when `dotglob` is set or that component literally starts with `.`.
- Lookup uses the normalized absolute path while the emitted word is rebuilt
  from the caller's spelling, so `./` and `../` prefixes survive expansion.
- No match anywhere in the walk falls back to the literal pattern, or to nothing
  under `nullglob`, same as a trailing-component miss.
- A trailing `/` keeps only directories and stays on every match (`d/*/` gives
  `d/e/`).
- `**` with `globstar` is a component of the same walk: it matches zero or more
  directories (files too when last), visible ones unless `dotglob`. As the last
  component its zero-directory match is `d/` after a literal prefix (`d/**`),
  plain `d` after a glob (`*/**`), and nothing for a bare `**`; duplicates from
  several `**` collapse. The recursive walk is iterative, depth-capped by
  `max_path_depth` and stops at the candidate cap.
- THREAT[TM-DOS-095]: the candidate set multiplies per component, so patterns
  deeper than `FsLimits::max_path_depth` are rejected and the live candidate set
  is capped at `FsLimits::max_file_count`.

Known gap: backslash-escaped metacharacters (`echo /skills/\*`) still expand
instead of staying literal, the backslash is dropped before pathname expansion
runs. Pre-dates per-component expansion and affects trailing components too.

### Symlink Handling

Decision (2026-10-06): follow symlinks like Linux, on by default. Agents and
build tools (`node_modules/.bin`, `current -> releases/v2`) expect it; the
old store-only links made `cat link` fail with "No such file".

`FollowFs` (`fs/follow.rs`) is the outermost layer, so resolution sees the
whole composed namespace (mounts, overlays, rootfs). Inner layers never follow:
their `stat` is an `lstat`, and they refuse to read or write through a link.

- Opening a path (`read_file`, `write_file`, `read_dir`, `stat`, `exists`,
  `copy`, `chmod`, `mkdir -p`) follows links in every component.
  `lstat`, `read_link`, `remove`, `rename`, `symlink` and plain `mkdir`
  follow only the parent components. `FileSystem::lstat` is a trait method
  whose default forwards to `stat`; wrappers that sit above `FollowFs`
  (`ExecutionFileSystem`, `StdStreamsFs`) forward it explicitly.
- Builtins that describe a link use `lstat`: `test -L/-h`, `ls` operands
  under `-l/-d/-F` (and `-> target` in long lines), `stat` (unless `-L`),
  `file`, `rm`, `find` (`-P` default), Python `Path.is_symlink`.
- Targets are VFS paths: absolute from the VFS root, relative to the link's
  directory, `..` clamped at `/` (TM-ESC-002). Writes through a dangling link
  create the target. Writes resolve the final component even when a parent
  is a link (`> dl/link` with `dl -> sub`), so they never replace a link
  with a file (issue #2829).
- Recursive `find` and `grep` share `fs::canonicalize`, resolving links through
  `lstat`/`read_link` with the same 40-hop cap. It uses VFS joins and root-aware
  symlink targets on every host. Walkers compare resolved ancestor
  paths to reject directory cycles; the per-lookup cap alone cannot bound fan-out.
- At most 40 links per lookup, then "Too many levels of symbolic links"
  (TM-DOS-011). `exists` is false for dangling and looping links.
- Fast path: ops run on the inner fs first and resolve only on a
  link-related error (never on permission or limit errors, so real-mount
  containment errors stay as they are) or when `stat` reports a link.
  Writes cost one extra `lstat` on the final component.

### Remote Backends: Round Trips

Decision (2026-11-02): a custom `FileSystem` may be remote (a database, an
object store); each call is then a network round trip (~10 ms in Everruns).
Builtins are judged by call count, not CPU. Rules, pinned by
`tests/integration/remote_fs_round_trip_tests.rs` (`bashkit::testing::CountingFs`)
and measured by `benches/remote_fs.rs` over the bashkit checkout:

- **Listing metadata is authoritative.** `read_dir` entries carry `lstat`
  metadata; walkers (`find`, `du`, `grep -r`, `tar`, `cp -r`, `rg`) never
  `stat` an entry they just listed. Only roots, symlinks (`read_link` + target
  `stat`) and explicit operands get a lookup. `MountableFs` lists a mount point
  with the mounted root's `stat`, so the rule also holds at mounts.
- **`FileSystem::walk(root, WalkOptions { max_depth, max_entries })`** returns
  the listings of `root` and the directories below it in one call, as a
  bounded batch: it stops once the answer holds `max_entries` entries
  (default 10k; at most one listing over, never a split listing). The
  default is one `read_dir` per directory, depth first in path order (the
  order tree/ls -R/find consume, so a cut-short batch holds the next listings
  they need), reading a directory only when popped (`walk_with_read_dir`);
  bulk backends override it with a prefix query and a row limit, and should
  answer in path order too. Wrappers forward it when they map the subtree one-to-one
  (`FollowFs` rebases a linked root, `MountableFs` when no mount lies below the
  root, `RootFs` outside system trees, `ReadOnlyFs`, per-execution wrappers);
  otherwise they fall back to the default. Callers use it only when they would
  list every directory anyway: `find` without `-exec*`/`-delete`/`-prune`/
  `-quit`, `du`, `ls -R` and `tree` (not with `-I`), through
  `builtins/walk_cache.rs`: a directory missing
  from the cache triggers another bounded `walk` rooted there, listings are
  dropped as they are consumed, and an answer without the requested
  directory switches the run to plain `read_dir`. Memory stays at about one
  batch for trees of millions of files (TM-DOS-140). `ls -R`/`tree` without
  `-a` pass `WalkOptions::skip_hidden` so the default walk never enters dot
  directories (a `.git`), and `tree` caps each batch at its remaining entry
  budget. Not `rg`: ignore rules prune by file contents a walk cannot see.
- **`SearchCapable` reaches builtins.** `MountableFs` forwards the provider of
  the backend that serves the whole requested subtree (none if another mount
  sits below it) and maps result paths back under the mount point. A mount
  or unmount after the provider was handed out makes its `search` fail, so
  callers walk instead of trusting an index that no longer covers the
  subtree. Index answers must be complete for the queried root (an empty
  answer is "no match"); a backend with a possibly stale index returns no
  provider.
  `ExecutionFileSystem` hands out a lease-checked provider (TM-ISO-027): each
  `search` fails, and `capabilities` reports none, once the execution's
  capability is revoked. Before this both
  layers returned `None`, so indexed search never ran in a default session.
- **`rg` keeps the index with ignore rules on.** Index matches are filtered
  through the walk's rules, loaded only along the directories leading to a
  match (one `read_dir` each, ignored or hidden directories are not entered).
  The walk itself reads the listing first and opens only the ignore files the
  listing shows, and tracks "inside a git repo" down the walk instead of a
  `stat` per ancestor. `--max-depth` is applied to index matches. `-L`,
  `--type`, `--max-filesize`, `--sort` other than path still walk.
- `rg` searches each file as it reads it and drops the text (`RgSearch`), so
  memory holds the output, not the searched text. It still charges each
  file to the aggregate-input budget (default 100 MB) and stops at the first
  refusal (TM-DOS-140). In path order the walk visits entries sorted and
  reads each file as it finds it, so no candidate list is held; several
  roots stream one after another (sorted), which equals the global path
  sort unless one root lies inside another, which keeps the collected list.
  `-q` stops the walk at its answer. A non-path `--sort` and `--files` still
  collect every candidate (paths + metadata) before reading.
- `ls` (with `-R` or on one wide directory) stops appending lines once its
  output passes `max_stdout_bytes`
  (the rest would be cut), so its memory is bounded by the stdout limit.
- An index that answers with no match is an answer: `grep -r` no longer
  re-walks the tree on zero matches.
- `FollowFs` `copy`/`chmod`/`touch -d` take a fast path (one inner `stat` per
  path) instead of resolving every path component.
- Known remaining cost: `**` globs list each directory twice (walk, then the
  next component).

## Host Mount Table (`HostMounts`)

`realfs` mounts are recorded as a `HostMounts` table on the `Bash` instance:
`Bash::host_mounts()` lists them, `Bash::host_path_for(vfs)` maps a VFS path
back to the host path backing it. Mount points and lookup paths use the shared
POSIX VFS normalizer before longest-prefix selection and host joining. Thus
`.`/`..` cannot select a mount under their unnormalized spelling or survive in
the suffix passed to the host OS (TM-ESC-034).

Decision: published because embedders that bridge commands to host processes
must map a VFS cwd to a host directory to spawn in, and hand-rolling it is a
trap, a naive string prefix match puts `/workspace2` inside `/workspace`.
`HostMounts::resolve` matches whole path components and prefers the longest
match, so a specific mount beats a root overlay.

Rules:

- Only mounts that actually applied are recorded. A path skipped by the
  allowlist or a failed `canonicalize` is absent, so the table never reports a
  host path for something that was never mounted.
- `host_path` is the canonicalized host directory, which may differ from the
  path passed to the builder (symlinks, `/tmp` → `/private/tmp` on macOS).
- A root overlay mount (`mount_real_readonly` with no VFS path) is recorded at
  `/`, so it acts as the catch-all. Without one, an uncovered path resolves to
  `None`.
- `None` means "no mount covers this". Callers must treat it as an error rather
  than falling back to a default directory: spawning a host process in the
  wrong directory is worse than refusing to spawn it.
- `HostMounts::new` lets an embedder build the table up front. A
  `CommandResolver` is passed *into* the builder, so builtins it produces
  cannot call `Bash::host_mounts()` on an instance that does not exist yet;
  sharing one `Arc` between the resolver and the `mount_real_*` calls makes
  both agree by construction.

Tests: `crates/bashkit/tests/integration/host_mounts_tests.rs`.

## Binding API Parity

All language bindings must expose the same filesystem concepts:

```
files:  { "/path": "content" }                # text files (writable, in-memory)
mounts: [{ host_path, vfs_path?, writable? }] # real FS (read-only by default)
readonly_filesystem: bool                     # deny all VFS mutations after setup
FileSystem()                                  # standalone in-memory filesystem
FileSystem.real(host_path, writable=false,    # standalone real filesystem
                max_file_size=10_000_000)     # largest file it reads
                                              # JS requires allowed_mount_paths
```

Runtime methods:
- host-path mount: `mount(host_path, vfs_path, writable=false)`
- filesystem mount: `mount(vfs_path, filesystem)`
- `unmount(vfs_path)`

Lazy filesystems: the core [`LazyFs`](../../crates/bashkit/src/fs/lazy/mod.rs)
is a read-only `FsBackend` over an async `LazyProvider` (`read_dir`,
`read_file`). It owns path and entry validation, caching and request sharing,
so every binding behaves the same. Listings and contents are fetched on first
use and cached per `LazyFs` (bounded, oldest-first eviction, negative entries
for missing and oversized paths, which also hide missing paths from `stat` and
listings, one shared call, failures included, per in-flight path); `stat`
resolves through the parent listing, so only declared paths reach the provider.
Entry names follow `validate_path` and may not contain `/` or `\`: Windows
hosts split on `\` during normalization, so such an entry could be listed but
not read. A malformed listing fails in full and is not cached, so callers
never see a silently truncated tree. Listing count caps are fixed and separate
from `FsLimits` file, content-cache and path limits; `read_dir_limited` also
enforces the caller's per-operation cap. The execution deadline drops pending provider calls, which are then
neither cached nor shared; cancellation stays cooperative.
`LazyProvider::check_fetch` runs before every cache miss and before the
per-path lock, so a binding can refuse calls that would deadlock while cached
content stays readable. `LazyFs` implements the bounded listing and read
methods, and it does not implement `SearchCapable`, so `grep -r` and `rg`
walk the tree. Input paths are validated before parent resolution; directory
entry limits and memory charges apply before copying visible entries. The
content cache never retains a file larger than its total byte budget, and a
zero file-count budget disables content caching. Such files remain readable;
concurrent waiters share their completed bytes independently of cache retention.

The Node binding, `FileSystem.lazy({ readDir, readFile })`, implements
`LazyProvider` over a JSON dispatcher in the TS wrapper, which checks sizes,
entry counts and a listing's encoded size before encoding. Dispatch rejects
non-UTF-8 paths rather than substituting a different path. Lazy handles mount
directly (`mountLazyFileSystem`) and refuse `toExternal()` (as do `bash.fs()`
and callback `ctx.fs` of an instance with a lazy mount; an already exported
instance in turn refuses lazy mounts; both flags are sticky and set only on
success, see `lazy_fs::LazyMountGuard`), because the C ABI bridge blocks a
runtime worker per operation, which pending JS promises would starve. Other
handles keep the ABI path and its mount semantics. `check_fetch` in the
binding: an operation on the owning JS thread fails at once; one inside an
execution's task (`lazy_fs::in_execution`) proceeds and waits for a busy loop
(every execute path, live output included, runs in that scope); any other
(helper threads such as sqlite's VFS I/O) fails at once and is served from the
cache only. Helper threads block a runtime worker or the JS thread until they
finish and the execution deadline cannot reach them, so waiting on a promise
there starves or hangs the runtime; scripts load the file first (for sqlite,
`cp` it out of the read-only mount), and sqlite reports an unloaded file as an
empty database.
An error whose `code` is a known errno name is that error; its message is dropped.
Threats: TM-DOS-159, TM-INF-036. TODO: a writable mode (needs
an overlay with an empty upper layer), cache invalidation, and cancellation of
pending calls (needs the execution budget in `FsBackend` calls).

Host filesystems (#3322): in Python, `FileSystem.host(obj)` is an `FsBackend` over
an object that has the methods of `bashkit.FileSystem`, under `PosixFs`, as the
`fs` object of the WASM bindings is. It is separate from `LazyFs` because a Python
call is synchronous and cheap: nothing is cached, so the host may change its
content at any time, `stat` is asked directly, ranged reads (`read_range`) and
writes are possible, and `execute_sync()` works. The methods run on the thread
that runs the script; `async` ones are refused, since an event loop that waits for
the script could not run them. In Node, `FileSystem.host(obj)` takes the object of the WASM bindings, so one
object works in both, with `read`, `stat` and `readDir` as the required part. It
uses the transport of `FileSystem.lazy()` and its rules: `execute()` only, no
calls from helper threads, no C ABI export. The WASM `fs` object replaces the
whole filesystem and cannot be mounted. Java's `fs(Path)` takes any
`java.nio.file` file system. The C API mounts host directories only.
A listing over the bound (100,000 entries, `max_dir_entries` / `maxDirEntries`)
fails with `too_many_dir_entries`. Commands report that like any failed listing,
but a glob ends the script (#3360): bash treats a directory that it can't read as
empty, and a directory that is too large is not empty. Custom filesystems get the
same by returning that error, or any `ResourceLimit`.
All three bindings turn errno names into errors with one table,
`fs/errno.rs`.

Native-extension interop is binding-specific but must preserve bashkit-owned
filesystem objects when crossing the language runtime boundary:
- Python: `FileSystem.from_capsule(capsule)`, `FileSystem.to_capsule()`
- Node.js: `FileSystem.fromExternal(external)`, `FileSystem.toExternal()`

Interop contract:
- The native Rust contract lives at `bashkit::interop::fs` behind the
  `interop` cargo feature
- The cross-addon payload must be a versioned `repr(C)` handle + vtable
- Do not expose `Arc<dyn FileSystem>` or any addon-private Rust layout
- Python capsules carry the stable owned handle directly
- Node interop values carry stable handle bytes plus an owner token
- On import, bashkit reconstructs a binding-owned `FileSystem` wrapper from the
  stable handle payload
- Commands cross in the same way, see [Add-on Packages](../integrations/add-on-packages.md)

Safety: real mounts are **read-only by default**. Text files are writable
(sandboxed) unless the final session is wrapped with `readonly_filesystem`.

## Alternatives Considered

- Real filesystem with chroot: rejected, requires root, not portable, no WASM.
- tokio::fs wrapper: rejected, always hits real FS, can't isolate or virtualize.

## See also

- [Bashkit Architecture](architecture.md), how the VFS is owned and shared
- [Threat Model](../security/threat-model.md), path-escape threats the sandbox invariants answer
- [The git Command](../integrations/git-command.md), real repositories on the VFS
- [SQLite Builtin](../runtimes/sqlite-builtin.md), VfsIO backend bridging SQLite onto the VFS
- [Python Package](../runtimes/python-package.md), binding-side mount API parity
