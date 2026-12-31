# Bashkit for Java

Experimental. Bashkit compiled to a `wasm32-wasip1` module and translated to JVM bytecode at
build time by [Endive](https://endive.run/), so it runs in pure Java 11+: no JNI, no native
libraries, no host processes. Scripts only see the shell's own filesystem, an in-memory
[ZeroFs](https://github.com/roastedroot/zerofs) by default.

`com.everruns:bashkit` is built from source, see [Building](#building).

## Usage

```java
try (Bash bash = Bash.builder().build()) {
    ExecResult result = bash.exec("echo '{\"a\":[1,2,3]}' | jq '.a | add'");
    result.exitCode(); // 0
    result.stdout();   // "6\n"
    result.stderr();   // ""

    // state persists across calls
    bash.exec("export NAME=bashkit; cd /tmp");
    bash.exec("echo $NAME $(pwd)").stdout(); // "bashkit /tmp\n"
}
```

Each `Bash` owns one Wasm instance and is not thread-safe.

### Configuration

```java
Bash bash = Bash.builder()
        .env("GREETING", "ciao")
        .cwd("/tmp")
        .username("agent")                   // $HOME is /home/agent
        .hostname("box")
        .timeout(Duration.ofSeconds(5))      // per exec, the profile's by default
        .limits(Limits.builder()             // any of Bashkit's limits
                .maxCommands(1_000)
                .maxStdoutBytes(1 << 20)
                .build())
        .profile(ExecutionProfile.HARDENED)           // Bashkit's baseline limits
        .commands("*", "python")             // every built-in command, plus python
        .build();
```

`commands` narrows the shell to the named commands, `*` being every built-in one; builtins that
are part of the shell language, such as `export`, `eval` and `source`, always remain. `python`
(Monty), `typescript` (ZapCode) and `git` exist only when named, and naming one of their commands
brings all of them: `node` also brings `ts`, `typescript`, `deno` and `bun`.
A script that commits sets `user.name` and `user.email` with `git config` first.

### Policy

Nothing outside the shell is reachable unless granted, and grants only add up. The builder
methods above and below edit a `Policy`, which can also be built once and shared:
`Bash.builder(policy)`. Credentials name their secrets, resolved by `secrets(...)` when the
`Bash` is built, so a policy is safe to log: `bash.policy()`.

### Network

`curl`, `wget` and `http` go through Bashkit's HTTP client, then through an `HttpTransport`, by
default `java.net.http`:

```java
Bash bash = Bash.builder()
        .allow(HttpAccess.readOnly("https://api.github.com/repos/")   // GET, HEAD
                .withCredential(Credential.bearer("GITHUB_TOKEN")))   // Authorization: Bearer ...
        .allow(HttpAccess.readWrite("https://uploads.example.com"))  // also POST, PUT, PATCH
        .allow(HttpAccess.full("https://*.example.org"))              // any method and subdomain
        .allow(HttpAccess.full("http://localhost:8080").withPrivateIps())
        .secrets(System::getenv)
        .httpTransport(request -> ...)                                // replaces the JDK transport
        .build();
```

A grant matches scheme, host and port exactly, and its path as a prefix ending at a segment;
`*` matches any URL. Every redirect hop is checked again, and a denied request makes `curl` exit
7 with `access denied: ...`. Private and reserved IPs (Bashkit's `is_private_ip`) need
`withPrivateIps()`, also when a host name resolves to one.

A credential is Bashkit's `credential(url, ...)` for the grant's URL. Like in Rust, it scopes
by URL alone: it goes on every request to that URL, whatever the method and whichever grant
allows it. It overwrites the script's header of the same name and never reaches the
environment; with `withPlaceholder("VAR")` the script gets an opaque `$VAR`, swapped for the
secret only on those requests. A URL with a literal private IP doesn't get its credential yet
([#3128](https://github.com/everruns/bashkit/issues/3128)).

### Hooks

A hook is a Java callback that gets an event and returns it, possibly changed, or cancels:

```java
Bash bash = Bash.builder()
        .beforeTool(tool ->
                tool.name().equals("rm") ? Hook.cancel("no rm") : Hook.proceed(tool))
        .beforeHttp(request ->
                Hook.proceed(request.withHeader("X-Request-Id", UUID.randomUUID().toString())))
        .afterExec(output -> {
            audit(output.script(), output.exitCode());
            return Hook.proceed(output);
        })
        .onError(message -> log.warn(message))
        .build();
```

They mirror Bashkit's: `beforeExec`, `afterExec`, `beforeTool`, `afterTool`, `beforeHttp`,
`afterHttp`, `onError` and `onExit`. Hooks run on the thread calling `exec` and can't call back
into the same `Bash`. A hook that throws or returns `null` cancels its event, and a transport
that throws fails only its request. The script sees only `hook failed`; the exception goes to the
`System.Logger` named `com.everruns.bashkit.Hooks`. `beforeHttp` sees injected credentials, and the policy checks
the request before and after it.

### Commands

`command(name, handler)` adds a command implemented in Java. It works in pipelines, loops and
`xargs`, and `type` and `which` find it:

```java
Bash bash = Bash.builder()
        .command("orders", c -> {
            var out = new PrintStream(c.stdout(), true);
            try (var rows = db.orders(c.args().get(0))) {
                while (rows.hasNext() && !out.checkError()) {
                    out.println(rows.next());
                }
            }
            return 0;                        // the exit code
        })
        .build();
bash.exec("orders open | grep urgent | head -5");
```

The handler gets `args()`, `env()`, `cwd()`, `stdin()`, `stdout()` and `stderr()`. Output reaches
the next stage while the handler runs, at most 4 KiB ahead of it, and `stdin` is read only as the
handler asks. When nobody reads any more, as after `head -5`, the next write throws an
`IOException` and the handler's thread is interrupted; the same happens on a timeout. A
`PrintStream` or `PrintWriter` hides that exception, so check `checkError()` as above.

Each run has a daemon thread of its own, so what handlers share must be thread-safe, and a
handler can't call back into the same `Bash`. One that ignores interrupts goes on after the shell
has left it. If a handler throws, it exits 1 and the script sees only `orders: command failed`;
the exception goes to the `System.Logger` named `com.everruns.bashkit.Commands`. A command
replaces a built-in one of its name, and `commands(...)` doesn't affect it.

### Files

The shell's `/` is a `java.nio.file.Path`, so Java and the shell share files:

```java
Files.writeString(bash.root().resolve("tmp/data.csv"), "a,b\n1,2\n");
bash.exec("wc -l < /tmp/data.csv").stdout(); // "2\n"
```

To bring your own filesystem, pass its root to `fileSystem(path)`; it needs the `unix`
attribute view (for ZeroFs: `Configuration.unix().toBuilder().setAttributeViews("unix")`).

### Snapshots

`snapshot()` returns a Bashkit snapshot of the shell state (variables, functions, aliases,
traps, cwd) and of every file under `root()`; `restoreSnapshot(bytes)` brings both back, also on a
new `Bash` built with the same options:

```java
byte[] snapshot = bash.snapshot();
bash.exec("rm -rf /tmp/*; unset NAME");
bash.restoreSnapshot(snapshot);
```

### Startup

The first `Bash` in a JVM loads the generated bytecode, so it takes much longer than the ones
after it. A class data archive (AppCDS, or the AOT cache on Java 25+) trained on your app removes
most of that cost. Without one, warm up at application start, off the request path:

```java
CompletableFuture.runAsync(() -> {
    try (Bash bash = Bash.builder().build()) {
        bash.exec("true");
    }
});
```

## Notes

- The available commands are Bashkit's [built-in commands](../../README.md#built-in-commands)
  (`bash.builtinNames()` lists them), except SSH, SQLite, `fetchkit` and `markkit`, which this
  binding doesn't include.
- WASI has no permission bits, so `chmod` modes are kept by the shell (and in snapshots), not
  in the filesystem. Files created from Java show as `0644`, directories as `0755`.
- The profile's filesystem limits (total bytes, file size and count, path depth and length)
  apply to the default root. A root passed to `fileSystem(path)` gets only the ones set in
  `Limits`, as with any filesystem given to Bashkit's `fs()`. Files Java writes count from the
  next `exec`.
- Symlinks are stored relative to the link, so `readlink` prints a relative target.
- As in Bashkit's in-memory filesystem, a `mkfifo` pipe is a file typed as a FIFO: writes
  replace its content and reads do not block. Java sees an empty file.
- HTTP requests are checked against the grants in the guest, then sent by Java. The JDK
  transport ignores JVM proxy settings. Bashkit checks the addresses of a host name before
  Java connects, but the JDK looks the name up again to connect, so a DNS server answering
  differently the second time can reach a private IP. Where that matters, pass an
  `HttpTransport` that connects to `request.addresses()`, such as OkHttp with a custom `Dns`.
- A custom `HttpTransport` gets the same check. Names are looked up with
  `InetAddress`; override `resolve(host)` if yours come from elsewhere, such as a proxy.
- The JDK refuses some request headers (`Expect`, and `Referer` on Java 11); they are dropped.
- A trap inside Bashkit, such as a panic or running out of stack, aborts the Wasm instance: that
  call and every later one throw `IllegalStateException`; build a new `Bash`, optionally from a
  snapshot.

## Building

```sh
rustup target add wasm32-wasip1
just build-java
```

This builds the guest (`src/`, a cdylib that wraps Bashkit and imports `http`, `resolve`,
`hook` and `command` from Java) with `cargo build -p bashkit-java --target wasm32-wasip1 --profile wasm-release`, then the
Maven project in this directory, whose `core` module translates it to bytecode and runs the
tests, and installs `com.everruns:bashkit:999-SNAPSHOT` in the local Maven repository. To test
another build of the guest, pass `-Dbashkit.wasm=<path>` to Maven.
