---
type: Package Design
title: Blood Package
description: Experimental Blood binding over the libbashkit C ABI, its copying C shim, and how CI tests it.
tags:
  - bashkit
  - blood
  - ffi
  - c-api
---

# Blood Package

## Status

Experimental. Linux x86-64 is tested in CI; macOS arm64 is configured but untested.
Not published: Blood has no package registry.

## Decision

`examples/blood/bashkit` lets programs written in
[Blood](https://github.com/anomalyco/blood), a pre-alpha compiled language,
embed bashkit through the [C API](c-api.md). It adds no core or C ABI changes.
Running Blood code inside bashkit is a different problem and is not provided:
the compiler is native and needs Clang.

- **Copying shim**: `shim.c` copies every view `libbashkit` returns into a
  buffer Blood owns. Reading a raw pointer in Blood needs `std.Unsafe`, which
  Blood refuses to fetched packages, so direct bindings would work only when
  the package is vendored.
- **Linear handle**: `Bash` is a `linear struct`, so the compiler rejects a
  missing or repeated `close`. Result, buffer and error handles never leave the
  package.
- **Header copy**: a fetched Blood package holds only its own folder, so it
  carries `bashkit.h`. `scripts/tests/test_blood_package.py` fails when the copy
  differs or when the shim, manifest and bindings name different symbols.
- **Library location**: Blood manifests accept only package-local or system
  library folders and no per-user setting, so the package links from
  `/usr/local/lib`.
- **ABI check**: `Bash.open` refuses a library whose ABI version is not 1.

Streaming, cancellation and runtime callbacks are deferred: each needs C to call
into Blood or a handle shared between tasks.

## Testing

`.github/workflows/blood.yml` builds `libbashkit`, installs a Blood release
pinned by version and SHA-256, then runs check, tests, lint and the example
against the real library. It is outside the required `Check` gate because Blood
promises no compatibility before 1.0. To move to a newer Blood release, change
`BLOOD_VERSION` and `BLOOD_SHA256` together.

## See also

- [C API](c-api.md), the ABI this package wraps.
- [Java Package](java-package.md), a binding that avoids native code.
