// Integration tests for the browser wasm bundle (@everruns/bashkit-wasm).
//
// Run against the real built package (crates/bashkit-wasm/pkg, produced by
// scripts/build.sh) under Node's built-in test runner:
//
//   node --test crates/bashkit-wasm/__test__/
//
// Feeding the .wasm bytes straight to init (no fetch, no DOM, no COOP/COEP
// headers) exercises the same "no host configuration required" contract the
// browser relies on.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { initBashkit, Bash, ExecutionProfile } from "../pkg/index.js";

// Init once for the whole suite.
const wasmBytes = readFileSync(
  fileURLToPath(new URL("../pkg/bashkit_wasm_bg.wasm", import.meta.url)),
);
await initBashkit(wasmBytes);

// --- Sync execution --------------------------------------------------------

test("compat: bracket function overrides the builtin", () => {
  const bash = new Bash();
  const r = bash.executeSync('[() { echo override; return 7; }; [ x ]; echo status=$?');
  assert.equal(r.stdout, "override\nstatus=7\n");
  assert.equal(r.stderr, "");
});

test("compat: structured builtin results preserve output and status", async () => {
  for (const asyncCallback of [false, true]) {
    const result = { stdout: "out\n", stderr: "err\n", exitCode: 7, extra: "host metadata" };
    const bash = new Bash({
      customBuiltins: { probe: asyncCallback ? async () => result : () => result },
    });
    const r = await bash.execute('probe; echo status=$?; probe && echo wrong || echo failed');
    assert.equal(r.stdout, "out\nstatus=7\nout\nfailed\n");
    assert.equal(r.stderr, "err\nerr\n");
    assert.equal((await bash.execute('probe')).exitCode, 7);
    if (!asyncCallback) assert.equal(bash.executeSync('probe').exitCode, 7);
    const stopped = await bash.execute('set -e; probe; echo unreachable');
    assert.equal(stopped.exitCode, 7);
    assert.equal(stopped.stdout, "out\n");
  }
});

test("compat: false custom test is silent and drives shell control flow", async () => {
  const bash = new Bash({ customBuiltins: { '[': () => ({ stdout: undefined, stderr: undefined, exitCode: 1 }) } });
  const r = await bash.execute('[ x ]; echo status=$?; if [ x ]; then echo wrong; else echo false; fi');
  assert.equal(r.stdout, "status=1\nfalse\n");
  assert.equal(r.stderr, "");
});

test("sync: pipes and text tools", () => {
  const bash = new Bash();
  const r = bash.executeSync('echo "hello world" | tr a-z A-Z');
  assert.equal(r.stdout, "HELLO WORLD\n");
  assert.equal(r.exitCode, 0);
  assert.equal(r.success, true);
});

test("sync: jq is available", () => {
  const bash = new Bash();
  const r = bash.executeSync(`echo '{"a":1,"b":2}' | jq -c '.a + .b'`);
  assert.equal(r.stdout.trim(), "3");
});

test("sync: multi-line script with loop and variables", () => {
  const bash = new Bash();
  const r = bash.executeSync(`
    total=0
    for n in 1 2 3 4; do total=$((total + n)); done
    echo "sum=$total"
  `);
  assert.equal(r.stdout.trim(), "sum=10");
});

test("sync: non-zero exit surfaces", () => {
  const bash = new Bash();
  const r = bash.executeSync("false");
  assert.equal(r.exitCode, 1);
  assert.equal(r.success, false);
});

test("sync: stderr is captured", () => {
  const bash = new Bash();
  const r = bash.executeSync("echo oops >&2");
  assert.equal(r.stderr, "oops\n");
});

test("sync: binary stdout bytes are exact", () => {
  const bash = new Bash();
  const r = bash.executeSync("printf 'AAH//g==' | base64 -d | cat");
  assert.deepEqual(Array.from(r.stdoutBytes), [0x00, 0x01, 0xff, 0xfe]);
});

// --- Child shell (bash / sh builtin) ---------------------------------------
test("compat: invalid builtin results fail with a plain diagnostic", async () => {
  for (const result of [null, 7, { exitCode: 1.5 }, { exitCode: NaN }, { stdout: 7 }]) {
    const bash = new Bash({ customBuiltins: { probe: () => result } });
    const r = await bash.execute('probe');
    assert.equal(r.exitCode, 1);
    assert.match(r.stderr, /^probe: expected a stdout string or/);
  }
});

// Regression: the bash/sh builtin re-parses its child script. On
// wasm32-unknown-unknown that parse must run inline — the native path wraps it
// in tokio::time::timeout + spawn_blocking, whose timer calls std::time, which
// panics ("time not implemented") and poisons the entire wasm module. A single
// `echo hi` at the top level takes a different path, so this only surfaces when
// a subshell is spawned. See execute_shell in the interpreter.

test("child shell: bash -c runs without panicking", async () => {
  const bash = new Bash();
  const r = await bash.execute("bash -c 'echo from-child'");
  assert.equal(r.stdout, "from-child\n");
  assert.equal(r.exitCode, 0);
});

test("child shell: sh -c with a pipe", async () => {
  const bash = new Bash();
  const r = await bash.execute("sh -c 'echo hi | tr a-z A-Z'");
  assert.equal(r.stdout, "HI\n");
  assert.equal(r.exitCode, 0);
});

test("child shell: running a script file", async () => {
  const bash = new Bash({
    files: { "/demo.sh": 'for i in 1 2 3; do echo "iter $i"; done\necho done' },
  });
  const r = await bash.execute("bash /demo.sh");
  assert.equal(r.stdout, "iter 1\niter 2\niter 3\ndone\n");
  assert.equal(r.exitCode, 0);
});

test("child shell: piping a script into bash", async () => {
  const bash = new Bash();
  const r = await bash.execute("echo 'echo piped' | bash");
  assert.equal(r.stdout, "piped\n");
  assert.equal(r.exitCode, 0);
});

// --- Timers, jobs, awk file I/O --------------------------------------------
// Each of these used to panic and poison the whole module on wasm32: they
// reached for a tokio timer (sleep/timeout), tokio::spawn (background jobs), or
// std::thread::spawn (awk file redirects). On single-threaded wasm they must
// run inline instead. See knowledge/runtimes/browser-package.md.

test("sleep yields to the host wall clock", async () => {
  const bash = new Bash();
  const started = performance.now();
  const r = await bash.execute("sleep 0.02; echo slept");
  assert.equal(r.stdout, "slept\n");
  assert.equal(r.exitCode, 0);
  assert.ok(performance.now() - started >= 10);
});

test("timeout enforces a host wall-clock deadline", async () => {
  const bash = new Bash({
    customBuiltins: { pending: () => new Promise(() => {}) },
  });
  const r = await bash.execute("timeout 0.02 pending");
  assert.equal(r.stdout, "");
  assert.equal(r.exitCode, 124);
});

test("options: timeoutMs bounds a pending async builtin", async () => {
  const bash = new Bash({
    timeoutMs: 20,
    customBuiltins: { pending: () => new Promise(() => {}) },
  });
  await assert.rejects(bash.execute("pending"), /execution timeout/i);
});

test("background job runs and wait collects it", async () => {
  const bash = new Bash();
  const r = await bash.execute("echo bg & wait");
  assert.equal(r.stdout, "bg\n");
  assert.equal(r.exitCode, 0);
});

test("awk redirects a write into the VFS", async () => {
  const bash = new Bash();
  const r = await bash.execute(
    'awk \'BEGIN{print "line" > "/out.txt"}\'; cat /out.txt',
  );
  assert.equal(r.stdout, "line\n");
  assert.equal(r.exitCode, 0);
});

test("awk getline reads from the VFS", async () => {
  const bash = new Bash({ files: { "/in.txt": "alpha\nbeta\n" } });
  const r = await bash.execute(
    'awk \'BEGIN{while((getline l < "/in.txt") > 0) print "got:" l}\'',
  );
  assert.equal(r.stdout, "got:alpha\ngot:beta\n");
  assert.equal(r.exitCode, 0);
});

// --- Options ---------------------------------------------------------------

test("options: env and cwd", () => {
  const bash = new Bash({ env: { GREETING: "hi" }, cwd: "/tmp" });
  const r = bash.executeSync('echo "$GREETING from $(pwd)"');
  assert.equal(r.stdout, "hi from /tmp\n");
});

test("options: an invalid username is refused", () => {
  assert.throws(() => new Bash({ username: "../../x" }), /one path segment/);
  assert.throws(() => new Bash({ username: "" }), /must not be empty/);
});

test("options: username and hostname", () => {
  const bash = new Bash({ username: "agent", hostname: "sandbox" });
  assert.equal(bash.executeSync("whoami").stdout.trim(), "agent");
  assert.equal(bash.executeSync("hostname").stdout.trim(), "sandbox");
});

test("options: hardened profile preserves isolated filesystem writes", () => {
  const bash = new Bash({ profile: ExecutionProfile.Hardened });
  const r = bash.executeSync("printf profile > /tmp/profile; cat /tmp/profile");
  assert.equal(r.exitCode, 0);
  assert.equal(r.stdout, "profile");
});

test("options: unknown profiles are rejected at construction", () => {
  assert.throws(
    () => new Bash({ profile: "permissive" }),
    /profile must be 'hardened', 'standard', or 'interactive'/,
  );
});

test("options: maxLoopIterations bounds runaway loops", () => {
  const bash = new Bash({ maxLoopIterations: 100 });
  // The loop is capped, so this throws a resource-limit error rather than
  // hanging — the browser build's answer to the absence of a wall-clock timeout.
  assert.throws(
    () => bash.executeSync("while true; do :; done"),
    /loop iterations/,
  );
});

test("sync: word iteration stays synchronous with arithmetic in its body", () => {
  const bash = new Bash();
  const result = bash.executeSync(
    "total=0; for i in {1..100}; do ((total+=i)); done; printf '%s\\n' \"$total\"",
  );
  assert.equal(result.stdout, "5050\n");
  assert.equal(result.stderr, "");
  assert.equal(result.exitCode, 0);
});

test("output is capped and reports truncation", () => {
  const bash = new Bash();
  const r = bash.executeSync(`printf '${"x".repeat(1_100_000)}'`);
  assert.equal(r.stdout.length, 1_048_576);
  assert.equal(r.stdoutTruncated, true);
});

test("options: fsLimits change the quotas of the in-memory filesystem", () => {
  const write = "head -c 11000000 /dev/zero > big && head -c 3 big | wc -c";
  assert.notEqual(new Bash().executeSync(write).exitCode, 0);
  const large = new Bash({ fsLimits: { maxFileSize: 20_000_000, maxFileCount: undefined } });
  assert.equal(large.executeSync(write).stdout.trim(), "3");
  assert.notEqual(new Bash({ fsLimits: { maxFileSize: 1 } }).executeSync("echo ab > f").exitCode, 0);
  assert.notEqual(new Bash({ fsLimits: { maxFileCount: 0 } }).executeSync("echo a > f").exitCode, 0);
  large.reset();
  assert.equal(large.executeSync(write).stdout.trim(), "3");
  for (const fsLimits of [5, [], null, { maxSize: 1 }, { maxFileSize: -1 }, { maxFileSize: 1.5 }, { maxFileSize: "1" }]) {
    assert.throws(() => new Bash({ fsLimits }), /fsLimits/);
  }
});

test("options: seeded files", () => {
  const bash = new Bash({ files: { "/config.json": '{"debug":true}' } });
  assert.equal(
    bash.executeSync("jq -c .debug /config.json").stdout.trim(),
    "true",
  );
});

// --- Virtual filesystem (Bash helpers) -------------------------------------

test("vfs: write / read / exists / ls / remove", () => {
  const bash = new Bash();
  bash.mkdir("/data");
  bash.writeFile("/data/x.txt", "abc\n");
  assert.equal(bash.readFile("/data/x.txt"), "abc\n");
  assert.equal(bash.exists("/data/x.txt"), true);
  assert.deepEqual(bash.ls("/data"), ["x.txt"]);
  bash.appendFile("/data/x.txt", "def\n");
  assert.equal(bash.readFile("/data/x.txt"), "abc\ndef\n");
  bash.remove("/data/x.txt");
  assert.equal(bash.exists("/data/x.txt"), false);
});

test("vfs: files created by helpers are visible to scripts (and vice versa)", () => {
  const bash = new Bash();
  bash.writeFile("/from-js.txt", "js\n");
  assert.equal(bash.executeSync("cat /from-js.txt").stdout, "js\n");
  bash.executeSync("echo script > /from-script.txt");
  assert.equal(bash.readFile("/from-script.txt"), "script\n");
});

test("vfs: bash.fs() returns a live handle", () => {
  const bash = new Bash();
  const fs = bash.fs();
  fs.writeFile("/via-handle.txt", "handle\n");
  assert.equal(bash.executeSync("cat /via-handle.txt").stdout, "handle\n");
});

test("vfs: binary data round-trips without UTF-8 conversion", () => {
  const bash = new Bash();
  const bytes = Uint8Array.from([0, 255, 128, 10, 42]);
  bash.writeFileBytes("/binary.dat", bytes);
  assert.deepEqual(bash.readFileBytes("/binary.dat"), bytes);
  bash.fs().appendFileBytes("/binary.dat", Uint8Array.from([1, 2]));
  assert.deepEqual(
    bash.fs().readFileBytes("/binary.dat"),
    Uint8Array.from([0, 255, 128, 10, 42, 1, 2]),
  );
});

// --- Gatekeeper analysis --------------------------------------------------

test("analyze exposes the permission-gate projection without executing", () => {
  const bash = new Bash();
  const analysis = bash.analyze("cat notes.txt | grep todo > out.txt");
  assert.deepEqual(analysis.commandNames, ["cat", "grep"]);
  assert.deepEqual(analysis.commands.map((command) => command.name), ["cat", "grep"]);
  assert.deepEqual(analysis.redirects, [
    { path: "out.txt", mode: "write", isWrite: true },
  ]);
  assert.equal(analysis.isOpaque, false);
  assert.equal(bash.exists("/out.txt"), false);
});

test("analyze marks dynamic dispatch opaque and rejects malformed scripts", () => {
  const bash = new Bash();
  assert.equal(bash.analyze("$cmd /tmp/file").isOpaque, true);
  assert.throws(() => bash.analyze("if then"));
});

// --- Streaming and cancellation ------------------------------------------

test("executeWithOutput streams stdout and stderr before the final result", async () => {
  const bash = new Bash();
  const chunks = [];
  const result = await bash.executeWithOutput(
    "echo one; echo bad >&2; echo two",
    (stdout, stderr) => chunks.push([stdout, stderr]),
  );
  assert.deepEqual(chunks, [
    ["one\n", ""],
    ["", "bad\n"],
    ["two\n", ""],
  ]);
  assert.equal(result.stdout, "one\ntwo\n");
  assert.equal(result.stderr, "bad\n");
});

test("callback errors do not leak host paths or stacks", async () => {
  const bash = new Bash({
    customBuiltins: {
      unsafeError: () => {
        const error = new Error("builtin failed at file:///home/server/secret.ts:7");
        error.stack = "at secret (file:///home/server/secret.ts:7)";
        throw error;
      },
    },
  });
  const builtinResult = await bash.execute("unsafeError");
  assert.doesNotMatch(builtinResult.stderr, /\/home\/|secret\.ts|at secret/);
  assert.match(builtinResult.stderr, /<path>/);

  await assert.rejects(
    bash.executeWithOutput("echo chunk", () => {
      const error = new Error("stream failed at(/home/server/output.ts:9)");
      error.stack = "at callback (/home/server/output.ts:9)";
      throw error;
    }),
    (error) => {
      assert.doesNotMatch(error.message, /\/home\/|output\.ts|at callback/);
      assert.match(error.message, /<path>/);
      return true;
    },
  );
});

test("cancel aborts in-flight work and remains sticky until clearCancel", async () => {
  let release;
  let startedResolve;
  const started = new Promise((resolve) => { startedResolve = resolve; });
  const bash = new Bash({
    customBuiltins: {
      pause: () => {
        startedResolve();
        return new Promise((resolve) => { release = resolve; });
      },
    },
  });
  const running = bash.execute("pause; echo should-not-run");
  await started;
  bash.cancel();
  release("");
  await assert.rejects(running, /cancelled/);
  await assert.rejects(bash.execute("echo still-cancelled"), /cancelled/);
  bash.clearCancel();
  assert.equal((await bash.execute("echo reusable")).stdout, "reusable\n");
});

// --- Content-addressed persistence ---------------------------------------

test("commit and checkout restore persistent state", async () => {
  const source = new Bash();
  await source.execute("export TOKEN=kept");
  source.writeFileBytes("/data.bin", Uint8Array.from([0, 255]));
  const commit = source.commit({ meta: { turn: "one" } });
  assert.match(commit.id, /^[0-9a-f]{64}$/);
  assert.equal(commit.objectCount, Object.keys(commit.objects).length);
  assert.ok(commit.selfContained);

  const restored = new Bash();
  restored.checkout(commit.id, commit.objects);
  assert.equal((await restored.execute("echo $TOKEN")).stdout, "kept\n");
  assert.deepEqual(restored.readFileBytes("/data.bin"), Uint8Array.from([0, 255]));
});

// --- Async custom builtins -------------------------------------------------

test("async builtin: awaited by execute(), with argv + stdin", async () => {
  const bash = new Bash({
    customBuiltins: {
      fetchy: async (ctx) => {
        await Promise.resolve();
        return `got:${ctx.argv[0]}:${ctx.stdin ?? ""}`;
      },
    },
  });
  const r = await bash.execute("echo -n payload | fetchy 42 | tr a-z A-Z");
  assert.equal(r.stdout, "GOT:42:PAYLOAD");
});

test("builtin ctx: env is a plain object, not a Map", async () => {
  let seenEnv;
  const bash = new Bash({
    env: { TOKEN: "secret" },
    customBuiltins: {
      inspect: (ctx) => {
        seenEnv = ctx.env;
        return "";
      },
    },
  });
  await bash.execute("inspect");
  assert.equal(typeof seenEnv, "object");
  assert.ok(!(seenEnv instanceof Map));
  assert.equal(seenEnv.TOKEN, "secret");
});

test("builtin ctx.fs: reads and writes the same VFS as the script", async () => {
  const bash = new Bash({
    customBuiltins: {
      // Reads an input file via ctx.fs, writes a derived output file.
      transform: (ctx) => {
        const input = ctx.fs.readFile(ctx.argv[0]);
        ctx.fs.writeFile("/out.txt", input.toUpperCase());
        return "done\n";
      },
    },
  });
  bash.writeFile("/in.txt", "hello\n");
  const r = await bash.execute("transform /in.txt");
  assert.equal(r.stdout, "done\n");
  assert.equal(bash.readFile("/out.txt"), "HELLO\n");
});

test("async builtin under executeSync fails fast without invoking callback", () => {
  let invoked = false;
  const bash = new Bash({
    customBuiltins: {
      slowly: async () => {
        invoked = true;
        return "nope";
      },
    },
  });
  const r = bash.executeSync("slowly");
  assert.equal(r.exitCode, 1);
  assert.match(r.stderr, /execute\(\)/);
  assert.equal(invoked, false);
});

test("sync builtin works under executeSync", () => {
  const bash = new Bash({
    customBuiltins: {
      shout: (ctx) => (ctx.argv[0] ?? "").toUpperCase() + "\n",
    },
  });
  assert.equal(bash.executeSync("shout hello").stdout, "HELLO\n");
});

test("throwing builtin -> stderr, exit 1", async () => {
  const bash = new Bash({
    customBuiltins: {
      boom: () => {
        throw new Error("kaboom");
      },
    },
  });
  const r = await bash.execute("boom");
  assert.equal(r.exitCode, 1);
  assert.match(r.stderr, /kaboom/);
});

test("builtins compose in a pipeline with jq", async () => {
  const bash = new Bash({
    customBuiltins: {
      graphql: async (ctx) => {
        await Promise.resolve();
        // Pretend this issued ctx.stdin as a query and got JSON back.
        return JSON.stringify({ data: { echo: ctx.stdin?.trim() } });
      },
    },
  });
  const r = await bash.execute('echo -n "ping" | graphql | jq -r .data.echo');
  assert.equal(r.stdout, "ping\n");
});

// --- Lifecycle -------------------------------------------------------------

test("reset clears env and VFS", () => {
  const bash = new Bash();
  bash.executeSync("export X=1; echo keep > /f.txt");
  bash.reset();
  const r = bash.executeSync(
    "echo [${X-unset}] $(cat /f.txt 2>/dev/null || echo gone)",
  );
  assert.equal(r.stdout, "[unset] gone\n");
});

test("reset preserves registered custom builtins", async () => {
  const bash = new Bash({
    customBuiltins: { ping: () => "pong\n" },
  });
  bash.reset();
  const r = await bash.execute("ping");
  assert.equal(r.stdout, "pong\n");
});

test("multiple independent instances do not share state", () => {
  const a = new Bash();
  const b = new Bash();
  a.executeSync("export SHARED=a; echo a > /marker.txt");
  assert.equal(b.executeSync("echo [${SHARED-none}]").stdout, "[none]\n");
  assert.equal(b.exists("/marker.txt"), false);
});

// Independent brush-web reproduction: cumulative reads must not exhaust the
// retained array-entry budget or corrupt later arrays in the same instance.
test("mapfile: repeated large reads preserve session arrays", async () => {
  const bash = new Bash();
  const r = await bash.execute(`
    seq 50000 > /tmp/s
    for i in 1 2 3; do
      mapfile -t a < /tmp/s
      echo "mapfile=$? n=\${#a[@]}"
    done
    b=(x y z); echo "b=\${#b[@]}"
  `);
  assert.equal(r.exitCode, 0);
  assert.equal(r.stderr, "");
  assert.equal(r.stdout, "mapfile=0 n=50000\n".repeat(3) + "b=3\n");
  const next = await bash.execute("c=(still works); echo \"${c[*]}\"");
  assert.equal(next.exitCode, 0);
  assert.equal(next.stdout, "still works\n");
});

test("mapfile: entry exhaustion fails visibly and the session recovers", async () => {
  const bash = new Bash();
  await assert.rejects(
    bash.execute("seq 50001 > /tmp/rows; seq 50000 >> /tmp/rows; mapfile -t a < /tmp/rows"),
    /array entry limit \(100000\) exceeded/,
  );
  const next = await bash.execute("unset a; b=(x y z); echo ${#b[@]}");
  assert.equal(next.exitCode, 0);
  assert.equal(next.stdout, "3\n");
});

test("executeSync: pipelines of commands that may wait elsewhere stay in one poll", () => {
  const bash = new Bash({ customBuiltins: { probe: () => "p\n" } });
  const r = bash.executeSync("echo $(echo a) | cat; probe | cat; x=$(echo b) | cat; sleep 0 | echo c");
  assert.equal(r.stderr, "");
  assert.equal(r.stdout, "a\np\nc\n");
});

test("a stage that sleeps does not hold up the others", async () => {
  const bash = new Bash();
  const start = Date.now();
  const r = await bash.execute("sleep 0.6 | sleep 0.6 | sleep 0.6; echo done");
  assert.equal(r.stdout, "done\n");
  assert.ok(Date.now() - start < 1500, `${Date.now() - start} ms`);
});
