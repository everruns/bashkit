import test from "ava";
import {
  Bash,
  BashTool,
  ExecutionProfile,
  FileSystem,
  type BashOptions,
} from "../wrapper.js";

// Limits that both native bindings accept (#3249). A host that ports its setup
// from Python must not lose a bound, so each one is checked on every way to
// build an instance.

const LOOPS =
  "for a in 1 2 3 4; do for b in 1 2 3 4; do :; done; done; echo done";

function builds(options: BashOptions): Array<[string, Bash | BashTool]> {
  const reset = new Bash(options);
  reset.reset();
  const resetTool = new BashTool(options);
  resetTool.reset();
  const key = Buffer.from("limit-options-test-key");
  const seed = new Bash();
  seed.executeSync("SEEDED=1");
  return [
    ["Bash", new Bash(options)],
    ["BashTool", new BashTool(options)],
    ["Bash.reset", reset],
    ["BashTool.reset", resetTool],
    [
      "Bash.fromSnapshotKeyed",
      Bash.fromSnapshotKeyed(seed.snapshotKeyed(key), key, options),
    ],
  ];
}

test("fsLimits: a lower file size quota is enforced on every build path", (t) => {
  for (const [name, bash] of builds({ fsLimits: { maxFileSize: 4 } })) {
    t.is(bash.executeSync("printf 1234 > /tmp/a && echo ok").stdout, "ok\n");
    const big = bash.executeSync("printf 12345 > /tmp/b && echo ok");
    t.not(big.exitCode, 0, name);
    t.is(big.stdout, "", name);
  }
});

test("fsLimits: applies to Bash.create", async (t) => {
  const bash = await Bash.create({ fsLimits: { maxFileSize: 4 } });
  t.not((await bash.execute("printf 12345 > /tmp/b")).exitCode, 0);
});

test("fsLimits: names left out keep the profile's quota", (t) => {
  const bash = new Bash({
    profile: ExecutionProfile.Hardened,
    maxCommands: 100_000,
    fsLimits: { maxFileSize: 1 << 20 },
  });
  // Hardened allows 2,500 files.
  const result = bash.executeSync(
    "i=0; while [ $i -lt 2600 ]; do : > /tmp/f$i || break; i=$((i+1)); done; echo $i",
  );
  t.true(Number(result.stdout) < 2600);
});

test("fsLimits: a standalone FileSystem takes them", (t) => {
  const fs = new FileSystem({ fsLimits: { maxFileSize: 4 } });
  fs.writeFile("/ok", "1234");
  t.throws(() => fs.writeFile("/big", "12345"));
});

for (const [label, bad] of [
  ["an unknown name", { maxFiles: 1 }],
  ["a snake_case name", { max_file_size: 1 }],
  ["a negative value", { maxFileCount: -1 }],
  ["a fraction", { maxFileCount: 1.5 }],
  ["NaN", { maxFileCount: Number.NaN }],
  ["a string", { maxFileCount: "5" }],
  ["an array", [1]],
  ["null", null],
] as Array<[string, any]>) {
  test(`fsLimits: refuses ${label}`, async (t) => {
    t.throws(() => new Bash({ fsLimits: bad }), { instanceOf: TypeError });
    t.throws(() => new BashTool({ fsLimits: bad }), { instanceOf: TypeError });
    t.throws(() => new FileSystem({ fsLimits: bad }), {
      instanceOf: TypeError,
    });
    await t.throwsAsync(Bash.create({ fsLimits: bad }), {
      instanceOf: TypeError,
    });
  });
}

test("readonlyFilesystem: scripts read seed files and change nothing", (t) => {
  const options = { files: { "/data/a": "seed" }, readonlyFilesystem: true };
  const reset = new Bash(options);
  reset.reset();
  for (const bash of [new Bash(options), new BashTool(options), reset]) {
    t.is(bash.executeSync("cat /data/a").stdout, "seed");
    for (const script of [
      "echo x > /tmp/new",
      "echo x >> /data/a",
      "rm /data/a",
      "mkdir /tmp/d",
      "mv /data/a /data/b",
    ]) {
      t.not(bash.executeSync(script).exitCode, 0, script);
    }
    t.is(bash.executeSync("cat /data/a").stdout, "seed");
    t.throws(() => bash.writeFile("/tmp/host", "x"));
  }
});

test("readonlyFilesystem: false and left out stay writable", (t) => {
  for (const options of [{}, { readonlyFilesystem: false }]) {
    const result = new Bash(options).executeSync("echo x > /tmp/a; cat /tmp/a");
    t.is(result.stdout, "x\n");
  }
});

test("maxTotalLoopIterations: counts nested loops together on every build path", (t) => {
  t.is(new Bash().executeSync(LOOPS).stdout, "done\n");
  for (const [name, bash] of builds({ maxTotalLoopIterations: 10 })) {
    const result = bash.executeSync(LOOPS);
    t.not(result.exitCode, 0, name);
    t.false(result.stdout.includes("done"), name);
  }
});

test("maxInputBytes: a longer script is refused on every build path", (t) => {
  for (const [name, bash] of builds({ maxInputBytes: 10 })) {
    t.is(bash.executeSync("echo 12345").stdout, "12345\n", name);
    let ran = "";
    try {
      const result = bash.executeSync("echo 123456");
      t.not(result.exitCode, 0, name);
      ran = result.stdout;
    } catch {
      // Refusing with an exception is fine too.
    }
    t.is(ran, "", name);
  }
});
