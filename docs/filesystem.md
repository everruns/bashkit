# Virtual filesystem

Every Bashkit script runs against an in-memory **virtual filesystem** (VFS), not
the host disk. `cat`, `ls`, `cp`, redirections, `mkdir`, they all work exactly
as a script expects, but the bytes live in memory and disappear when the
interpreter is dropped. Each run starts with a fresh filesystem — files written
anywhere including `/tmp` are discarded when execution finishes and do not
persist across runs. Mount inputs or export/import (for example via `tar`) to
carry files across runs. Path traversal like `../../../etc/passwd` is normalised
away, and symlinks are stored but never followed. The host is invisible by
default; you grant access deliberately, never by accident.

This is the foundation of the [security model](security.md): there is no real
filesystem to escape to unless you mount one.

Denied writes and deletes report command failures. `tee` still copies input to
stdout and attempts its other destinations; `rm -f` ignores missing operands,
but reports read-only and permission failures. Scripts can inspect the nonzero
status and continue. A project overlay's writable upper starts with only its root,
so a project mount gains no synthetic `dev`, `home`, or `tmp` directories.
Shell-root overlays created by `BashBuilder` retain the standard temporary,
home, and device layout.

## Ownership metadata

File metadata carries numeric `uid` and `gid` ownership, defaulting to sandbox
user/group 1000. `[ -O path ]` and `[ -G path ]` (also inside `[[ ... ]]`)
compare the reported owner or group against that sandbox identity. Host-backed
filesystems can supply different owners; Unix `RealFs` reports the host values.
Ownership metadata does not enable permission enforcement.
The shell identity remains 1000 even with `RealFs`: a file owned by a different
host account fails `-O`/`-G`, including when that account owns the embedding
process. These tests describe ownership relative to the sandbox identity, not
the host process's effective UID/GID.

Rust custom filesystems constructing `Metadata` literals must include `uid` and
`gid` or use `..Metadata::default()` for the sandbox defaults. Browser host
`stat` objects accept optional `uid` and `gid` fields.

## Copying directory contents

Use `cp -r source/. destination` to merge a directory's contents into an existing
destination, including hidden files and nested directories. The destination does
not gain an extra `source` directory. A plain `cp -r source/ destination` keeps
that directory name instead. No-clobber (`-n`), symlink preservation and filesystem
limits still apply.

```bash
mkdir -p package/nested workspace
echo content > package/nested/file.txt
cp -r package/. workspace
cat workspace/nested/file.txt
```

## The layering stack

A `Bash` instance composes its filesystem from layers. Each layer wraps the one
below it, so you can stack read-only enforcement, text mounts, and host mounts
over an in-memory base, and swap mounts at runtime.

<svg viewBox="0 0 560 320" role="img" aria-label="Filesystem layering stack from MountableFs at the top down to the base filesystem" xmlns="http://www.w3.org/2000/svg" style="max-width:100%;height:auto;margin:1rem 0;">
  <g font-family="ui-monospace,monospace" font-size="13">
    <rect x="40" y="16" width="280" height="44" rx="4" fill="#0a1636"/>
    <text x="180" y="42" text-anchor="middle" fill="#ffffff">MountableFs · live mounts</text>
    <rect x="40" y="68" width="280" height="44" rx="4" fill="#f5f5f5" stroke="#0a1636" stroke-opacity="0.3"/>
    <text x="180" y="94" text-anchor="middle" fill="#0a1636">ReadOnlyFs · optional</text>
    <rect x="40" y="120" width="280" height="44" rx="4" fill="#f5f5f5" stroke="#0a1636" stroke-opacity="0.3"/>
    <text x="180" y="146" text-anchor="middle" fill="#0a1636">MountableFs · real mounts</text>
    <rect x="40" y="172" width="280" height="44" rx="4" fill="#f5f5f5" stroke="#0a1636" stroke-opacity="0.3"/>
    <text x="180" y="198" text-anchor="middle" fill="#0a1636">OverlayFs · text mounts</text>
    <rect x="40" y="224" width="280" height="44" rx="4" fill="#fff" stroke="#d4a43a" stroke-width="1.5"/>
    <text x="180" y="250" text-anchor="middle" fill="#0a1636">base · InMemoryFs or custom</text>
    <g font-size="11" fill="#404040">
      <text x="338" y="42">Bash::mount() / unmount()</text>
      <text x="338" y="94">readonly_filesystem()</text>
      <text x="338" y="146">mount_real_*_at()</text>
      <text x="338" y="198">mount_text()</text>
      <text x="338" y="250">Bash::new()</text>
    </g>
    <g stroke="#0a1636" stroke-opacity="0.25">
      <line x1="180" y1="60" x2="180" y2="68"/>
      <line x1="180" y1="112" x2="180" y2="120"/>
      <line x1="180" y1="164" x2="180" y2="172"/>
      <line x1="180" y1="216" x2="180" y2="224"/>
    </g>
  </g>
</svg>

## Two-layer trait model

Internally the VFS splits raw storage from POSIX semantics:

| Layer | Trait | Responsibility |
|-------|-------|----------------|
| Backend | `FsBackend` | Raw storage operations and failure-atomic mutations |
| POSIX | `FileSystem` / `PosixFs` | POSIX-like validation (no duplicate names, type-safe ops, parent-dir rules) |

If you want a custom backend (a database, object store, key-value store),
implement the small `FsBackend` and wrap it in `PosixFs`, the POSIX checks come
for free. Implement `FileSystem` directly only when you need full control over
semantics.

`PosixFs` validates operations before delegating them, but it cannot make a raw
backend mutation atomic. A custom `FsBackend` must make failed `write`, `copy`,
and `rename` operations failure-atomic; a direct `FileSystem` has the same
obligation for `write_file`, `copy`, and `rename`. Errors must leave source and
destination entries, bytes, types, and reported usage unchanged. A wrapper
moving entries between independent backends must restore the previous
destination on failure or reject the move before mutation, usually with
`ErrorKind::CrossesDevices`.

`verify_filesystem_requirements()` is a structural smoke check for root access
and path normalization. It does not mutate the filesystem or certify failure
atomicity, symlink behavior, quota accounting, or error normalization; custom
adapter tests remain responsible for those invariants.

### Remote backends

When every `FileSystem` call is a network round trip, the call count decides
how fast `find`, `rg`, `grep -r` and `du` are. Bashkit's walkers list each
directory once and trust the metadata in `read_dir` entries, so a backend
should return the same metadata there that `lstat` returns. Two optional
methods cut the count further:

- `as_search_capable()`: a content index (`SearchCapable`). `rg` and `grep -r`
  then make one `search` call and read only the matching files, with
  `.gitignore`/`.ignore` rules still applied. An answer is taken as
  complete for the queried root, and an empty answer means no match: a
  provider whose index may be stale or partial must return `None` from
  `search_provider` or an error from `search`, and the command walks the
  tree instead.
- `walk(root, WalkOptions)`: the directory listings below `root` in one call
  (for example one path-prefix query), up to `max_entries` entries per answer
  (10,000 by default) so huge trees are fetched in bounded batches. The
  default issues one `read_dir` per directory. `find`, `du`, `ls -R` and
  `tree` use it and ask for the next batch as they descend.
  `WalkOptions::skip_hidden` tells it the caller will not enter dot
  directories; a backend may ignore it.

`cargo bench --bench remote_fs -- --counts` prints the calls each command makes
over a copy of the bashkit repository.

## Built-in implementations

| Implementation | Purpose |
|----------------|---------|
| **InMemoryFs** | Default (`Bash::new()`). `HashMap`-backed, thread-safe, no persistence. Seeds `/`, `/tmp`, `/home`, `/home/user`, `/dev`. |
| **OverlayFs** | Copy-on-write over another filesystem, with whiteout tracking for deletes. |
| **MountableFs** | Mount multiple filesystems at different paths (longest-prefix match). Always the outermost layer, enabling [live mounts](../crates/bashkit/docs/live_mounts.md). |
| **NamespaceFs** | Compose a static visible tree from rebased filesystem subtrees, with per-mount access and synthetic ancestors. |
| **ReadOnlyFs** | Delegates reads, denies every mutation with `PermissionDenied`, even writes to `/tmp`, `cp`, `mv`, `rm`, `chmod`. For inspection-only sessions. |
| **RealFs** (`realfs` feature) | Direct access to a host directory. Read-only (safe) or read-write (dangerous); path traversal blocked by canonicalisation + root-prefix checks. |

An overlay checks its traversal and whiteout budgets before recursively
deleting a lower-layer directory. Custom lower filesystems must implement
`FileSystem::read_dir_limited` to support this operation. If the overlay
refuses the deletion because of a budget or missing backend support, the
directory remains in place and `rm -rf` reports the error.

## Mounting host directories

Real host access is **opt-in and read-only by default**. The `realfs` feature
adds builder and CLI entry points:

```rust,no_run
use bashkit::Bash;

# fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .mount_real_readonly("/host/data")        // visible read-only inside the VFS
    .build();
# let _ = bash;
# Ok(())
# }
```

```bash
bashkit --mount-ro /host/data:/data -c 'ls /data'   # read-only
bashkit --mount-rw /host/out:/out  -c 'echo hi > /out/f'  # writable (dangerous)
```

Files over 1 MB in a host directory are read in parts by `cat`, `head`, `tail`,
`dd`, `wc`, `grep`, the checksum commands, `< FILE` and `open()` in `python3` on
CPython. `head -c 100` on an 8 GB file reads 64 KiB of it. What a script reads in
total stays below `ExecutionLimits::max_aggregate_input_bytes` (100 MB by
default).

Commands that need the whole file, such as `sort`, `jq` or `tac`, read files up
to `FsLimits::max_file_size`, 10 MB by default. For larger files raise the limit
where you create the shell; the shell's other limits on memory and input still
hold:

```rust
use bashkit::{Bash, FsLimits};

let bash = Bash::builder()
    .filesystem_limits(FsLimits::new().max_file_size(200_000_000))
    .mount_real_readonly_at("/host/data", "/data")
    .build();
```

In Python it is `Bash(fs_limits={"max_file_size": 200_000_000})`, in Node.js
`new Bash({ fsLimits: { maxFileSize: 200_000_000 } })`. A `FileSystem.real(...)`
that you create yourself takes `max_file_size` (`maxFileSize`).

A filesystem of your own can offer the same through `open_reader`, on
`FileSystem` or `FsBackend`. It returns a `FileReader`, which has the file's size
and reads up to a given number of bytes from an offset. The default returns
`None`, and then every command reads through `read_file`.

On a read-write host mount, scripts can modify entries inside the mounted
directory. Bashkit rejects attempts to remove or rename the mounted directory
itself, including when a shell command opts out of its own root check.

To freeze a session, including in-memory writes, wrap it with
`readonly_filesystem()`.

## Composing a static namespace

`NamespaceFs` creates an intentionally bounded path tree instead of a fallback
root plus live mounts. Each source may be rebased and independently read-only or
read-write:

```rust
use bashkit::{Bash, FileSystem, InMemoryFs, NamespaceFs};
use std::path::Path;
use std::sync::Arc;

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let repository = Arc::new(InMemoryFs::new());
repository.mkdir(Path::new("/repo/src"), true).await?;
repository.write_file(Path::new("/repo/src/lib.rs"), b"source").await?;
let output = Arc::new(InMemoryFs::new());

let namespace = NamespaceFs::builder()
    .mount_readonly_from("/src", repository, "/repo/src")?
    .mount_readwrite("/build", output)?
    .build();
let mut bash = Bash::builder().fs(Arc::new(namespace)).build();
assert_eq!(bash.exec("cat /src/lib.rs").await?.stdout, "source");
# Ok(())
# }
```

Nested targets use longest-prefix precedence. Missing ancestors and mount points
are visible as directories. Files and symlinks can be copied across mounts;
cross-mount rename reports a typed cross-device error because copy-delete is not
atomic.

## Host-backed filesystem (WASM)

The wasm bindings accept an `fs` object, so scripts run directly against storage
you own, a Durable Object, an OPFS handle, IndexedDB, instead of the in-memory
VFS. Nothing is copied in or diffed back out: every read and write during the run
is a call into your object.

```js
const bash = new Bash({ cwd: "/workspace", fs: myHost });
const r = await bash.execute("grep -rl TODO . | head -5");
```

Seven methods are required, `read`, `write`, `mkdir`, `remove`, `stat`,
`readDir`, `exists`, and each may return its value directly or as a `Promise`.
`append`, `copy`, `rename`, and `chmod` are optional and synthesized from the
required primitives when omitted. Your host implements raw storage only; POSIX
semantics (parent-directory checks, "is a directory", symlink resolution) are
enforced above it. Throw an `Error` carrying a `code` (`ENOENT`, `EEXIST`,
`EACCES`, …) so bash reports the failure the way a real shell does.

Two contract notes:

- **`execute()` only.** A host call can suspend the interpreter, and
  `executeSync` cannot await, it reports the suspension instead of blocking.
- **`files` is rejected alongside `fs`.** Seeding writes through the VFS
  synchronously, which a promise-returning host can never satisfy.

The host object is the security boundary and is yours to scope (mount root,
allowlist, read-only): paths are normalized before any host call, so traversal
cannot select a path you did not expose, but the sandbox reaches whatever the
object exposes. Reads and writes bypass the in-memory quotas. See
[`@everruns/bashkit-wasm`](https://github.com/everruns/bashkit/blob/main/crates/bashkit-wasm/README.md#host-backed-filesystem)
for the full method table and error-code list.

## Host-backed filesystem (Python and Node)

`FileSystem.host(obj)` mounts an object with the methods `stat`, `read_dir` and
`read_file` like any other filesystem, so `ls`, `find`, `cat`, `grep`, globs and
`[ -f x ]` work on content that is not on disk. `/tmp`, `/dev` and the rest stay
the interpreter's own.

```python
bash.mount("/project", FileSystem.host(project), read_only=True)
bash.execute_sync("grep -rl TODO /project | head -5")
```

`read_range` lets large files be read in parts, and `write_file` makes the
filesystem writable. An `OSError` raised by a method becomes the usual message of
its `errno`. As with WASM, the object is the security boundary. The methods are plain
ones, not `async`. See the
[Python README](https://github.com/everruns/bashkit/blob/main/crates/bashkit-python/README.md#a-file-system-answered-by-python).

In Node, `FileSystem.host(obj)` takes the object that the wasm bindings take as
`fs`, described above. `read`, `stat` and `readDir` are enough for a read-only
filesystem, and the methods may be `async`. Use `execute()`, not `executeSync()`.
`FileSystem.lazy({ readDir, readFile })` is for large read-only trees: it caches
what two callbacks return.

In Java, `fs(Path)` takes a path of any `java.nio.file` file system.

One listing may have 100,000 entries. `max_dir_entries` (`maxDirEntries`) changes
that for a host filesystem. Above the limit `ls` reports an error, and a glob such
as `/project/*` ends the script instead of matching nothing.

## System directories

By default a read-only system layer sits just above the base, so scripts see a
Linux-like root: `/etc` (`os-release`, `passwd`, `group`, `hostname`, `hosts`),
a static `/proc` (`cpuinfo`, `meminfo`, `version`, `loadavg`), `/bin` and
`/usr/bin` entries for every builtin, `/root` and `/dev/zero`.

```bash
which ls                  # /usr/bin/ls
grep ^ID= /etc/os-release # ID=bashkit
/usr/bin/env FOO=1 env    # stubs run the builtin
head -c 4 /dev/zero | od -An -tx1
```

Everything is synthetic and built from session config (username, hostname),
never read from the host. The synthetic `/etc/passwd` has no root entry.
Your own files win: anything in the base filesystem or a mount shadows the
system layer, and new files under `/etc` are created in your filesystem.
System files can't be modified or removed. The layer costs no quota and is not
part of snapshots. Turn it off with `Bash::builder().rootfs(false)`.

## Special files and symlinks

- **`/dev/null`** is handled at the interpreter level (not the filesystem), so a
  custom backend can't intercept it. **`/dev/urandom`** / **`/dev/random`**
  return bounded random data; **`/dev/zero`** returns 1 MiB of zeros per read.
- **Symlinks** are followed like on Linux (`cat link`, `cd linkdir`,
  `echo x > link`), but a target is always a VFS path: absolute targets start
  at the VFS root and `..` stops there, so a link can't reach the host
  (TM-ESC-002). A lookup gives up after 40 links with "Too many levels of
  symbolic links" (TM-DOS-011). `rm`, `mv`, `readlink`, `[ -L ]` and `ls -l`
  act on the link itself. `Bash::builder().follow_symlinks(false)` restores
  store-only links.

## Binding parity

Every language binding exposes the same concepts, so the model is identical from
Rust, Python, and Node:

```text
files:  { "/path": "content" }                 # writable in-memory text files
mounts: [{ host_path, vfs_path?, writable? }]  # real FS (read-only by default)
readonly_filesystem: bool                       # deny all VFS mutations after setup
```

The options do not affect each other. A host directory keeps its mode when
`files` is given: a read-only one refuses writes, and writes to a writable one
reach the host. A file given for a path inside a mounted directory is there too,
in memory, and hides a host file of that name.

The wasm bindings additionally accept `fs`, an embedder-supplied filesystem
that replaces the in-memory VFS entirely. See
[Host-backed filesystem (WASM)](#host-backed-filesystem-wasm) above. In Python and
Node, `FileSystem.host()` and `FileSystem.lazy()` are mounted instead, see
[Host-backed filesystem (Python and Node)](#host-backed-filesystem-python-and-node).

## See also

- [Security](security.md), the boundaries built on top of the VFS.
- [Live mounts](../crates/bashkit/docs/live_mounts.md), attach and detach filesystems at runtime.
- [MCP servers as files](../crates/bashkit/docs/mcpfs.md), mount MCP servers as a read-only tree (mcpfs-compatible), with tools to run and events to follow.
- [Filesystem namespaces](https://docs.rs/bashkit/latest/bashkit/namespace_filesystems_guide/), compose and rebase static mount trees.
- [Snapshotting](snapshotting.md), serialise and restore VFS + shell state.
- Spec: [`knowledge/foundations/vfs.md`](https://github.com/everruns/bashkit/blob/main/knowledge/foundations/vfs.md).
