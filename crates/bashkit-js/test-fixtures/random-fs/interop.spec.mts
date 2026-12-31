// Kept outside the default AVA suite because release artifact jobs run `pnpm test` without Rust.

import test from "ava";
import { createRequire } from "node:module";
import { Bash, BashTool, FileSystem } from "../../wrapper.js";

const require = createRequire(import.meta.url);
const randomFsFixture = require(".");

test("downstream random filesystem external mounts into bash", (t) => {
  const seed = 2026;
  const external = randomFsFixture.createRandomFilesystemExternal(seed);
  const imported = FileSystem.fromExternal(external);

  const bash = new Bash();
  bash.mount("/remote", imported);

  const result = bash.executeSync("cat /remote/random.txt");
  t.is(result.exitCode, 0);
  t.is(result.stdout, randomFsFixture.expectedRandomText(seed, "/random.txt"));
});

const probe = () => ({
  name: "probe",
  external: randomFsFixture.createProbeExternal(),
});

for (const Shell of [Bash, BashTool]) {
  test(`${Shell.name}: an add-on's command reads pipes and files`, async (t) => {
    const script =
      "echo hi | probe upper | cat; cd /tmp && probe save x && cat /tmp/x";
    const bash = new Shell({ commands: [probe()] });
    t.is((await bash.execute(script)).stdout, "HI\nsaved\n");
    // Unlike a JS callback it also runs under executeSync.
    t.is(bash.executeSync(script).stdout, "HI\nsaved\n");
    bash.reset();
    t.is(bash.executeSync(script).stdout, "HI\nsaved\n");
  });
}

test("an add-on is on only where it is passed, under any name", async (t) => {
  t.is(new Bash().executeSync("probe upper").exitCode, 127);
  const bash = new Bash({ commands: { shout: probe() } });
  t.is(bash.executeSync("echo a | shout upper").stdout, "A\n");
  bash.addCommand("loud", probe());
  t.is(bash.executeSync("echo a | loud upper").stdout, "A\n");
  bash.removeBuiltin("loud");
  t.is(bash.executeSync("loud upper").exitCode, 127);
  const commands = [probe()];
  const snapshot = new Bash({ commands }).snapshot();
  const restored = Bash.fromSnapshot(snapshot, {}, { commands });
  t.is(restored.executeSync("echo b | probe upper").stdout, "B\n");
});

test("an add-on uses a filesystem of the host and the shell's limits", async (t) => {
  const files = new Map<string, Uint8Array>();
  const fs = FileSystem.host({
    stat: (path) => {
      if (path === "/") return { type: "dir" };
      const file = files.get(path);
      if (file) return { type: "file", size: file.length };
      throw Object.assign(new Error("none"), { code: "ENOENT" });
    },
    readDir: () => [],
    read: (path) => files.get(path)!,
    write: (path, content) => {
      files.set(path, content as Uint8Array);
    },
  });
  const bash = new Bash({ commands: [probe()], timeoutMs: 2000 });
  bash.mount("/host", fs);
  const result = await bash.execute("probe save /host/a; cat /host/a");
  t.is(result.stdout, "saved\n", result.stderr);
  t.is((await bash.execute("probe sleep")).exitCode, 124);
  t.is((await bash.execute("probe get http://example.com")).exitCode, 3);
});

test("a filesystem external is not a command", (t) => {
  const external = randomFsFixture.createRandomFilesystemExternal(1);
  t.throws(() => new Bash({ commands: [{ name: "x", external }] }), {
    message: /not a command/,
  });
});
