# Bashkit for Blood

Run sandboxed bash scripts from [Blood](https://github.com/anomalyco/blood)
programs. The `bashkit` package wraps the [`libbashkit` C API](../../docs/c-api.md):
scripts run inside your process, on a virtual filesystem, with no host shell.

**Experimental.** Blood is pre-alpha and changes without backward
compatibility. This package is tested with Blood 0.0.19 on Linux x86-64. macOS
on Apple Silicon is set up but not tested.

## Install

1. Get `libbashkit`. Download the archive for your platform from
   [Bashkit releases](https://github.com/everruns/bashkit/releases), or run
   `./scripts/build-c-api.sh --release` in this repository.
2. Copy the library to `/usr/local/lib`, where the package looks for it. On
   Linux, then run `sudo ldconfig`.
3. Copy the [`bashkit`](bashkit/) folder into your workspace, add it to the
   `members` in your `workspace.blood`, and allow its native code in your
   `package.blood`:

   ```blood
   deps: [Dep { name: "bashkit", allow_ffi: true }]
   ```

## Use

```blood
pub fn greet() -> str needs { bashkit.Native } fails { bashkit.Error, std.Malformed } {
    let bash = bashkit.Bash.open()?
    defer bash.close()
    bash.write_file("/tmp/name", "Blood")?
    bash.run(r#"echo "Hello, $(cat /tmp/name)""#)?.stdout.to_str()?
}
```

Wire the library once, in `main` or a test: `provide { bashkit.Native } { ... }`.
[`examples/hello`](examples/hello/main.blood) is a complete program.

| Call | What it does |
|---|---|
| `Bash.open()` | Opens a shell with the standard limits |
| `Bash.open_json(config)` | Opens a shell from [configuration JSON](../../crates/bashkit-capi/README.md#configuration) |
| `run(script)` | Runs a script; returns `exit_code`, `stdout` bytes, `stderr`, truncation flags |
| `read_file`, `write_file`, `make_dir`, `remove` | Work on the virtual filesystem |
| `mount`, `unmount` | Expose a host directory listed in `allowed_mount_paths` |
| `close()` | Releases the shell; the compiler requires it exactly once |
| `bashkit.version()` | Version of the loaded library |

- Variables, functions and files last between `run` calls on one shell. Two
  shells share nothing.
- A nonzero exit code is a normal `Output`. `bashkit.Error` means that the script
  could not run or was stopped, for example by a limit.
- `run` blocks until the script ends. Set `limits` in the configuration to bound it.

Streaming output, cancelling from another task and Python/TypeScript host
functions are in the C API but not in this package yet.

## Security

Scripts are sandboxed. `libbashkit` and `shim.c` are native code that runs with
your program's privileges, which is what `allow_ffi: true` accepts. The Blood
code uses no `std.Unsafe`. Blood itself lists
[known gaps](https://github.com/anomalyco/blood/blob/HEAD/.github/SECURITY.md)
in its memory safety, so do not use this in production.

## Develop

With `libbashkit` in `/usr/local/lib`, from this folder:

```sh
blood check && blood test bashkit && blood lint
```

`bashkit/bashkit.h` is a copy of the public C header. After changing the header,
run `cp crates/bashkit-capi/include/bashkit.h bindings/blood/bashkit/` from the
repository root.
