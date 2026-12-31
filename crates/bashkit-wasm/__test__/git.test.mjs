// The git command in the browser package: every script of the corpus of
// contrib/git, which holds what upstream's git printed, on the real binary.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { execFileSync } from "node:child_process";

const variant = process.env.BASHKIT_WASM_VARIANT;
const corpus = new URL("../../../contrib/git/tests/corpus/", import.meta.url);

if (variant === "git") {
  // The corpus was recorded at this time.
  Date.now = () => 1_750_000_000_000;
  const { initBashkit, Bash } = await import("../pkg/git/index.js");
  await initBashkit(await readFile(new URL("../pkg/git/bashkit_wasm_bg.wasm", import.meta.url)));

  const steps = (text) =>
    text
      .split("\n\n")
      .map((step) => step.replace(/^\n+|\n+$/g, ""))
      .filter((step) => !step.split("\n").every((line) => line === "" || line.startsWith("#")));

  // As `show` in contrib/git/tests/corpus.rs.
  const decoder = new TextDecoder("utf-8", { fatal: true });
  function text(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; ) {
      const length = bytes[i] < 0x80 ? 1 : bytes[i] >= 0xf0 ? 4 : bytes[i] >= 0xe0 ? 3 : 2;
      let char;
      try {
        char = decoder.decode(bytes.subarray(i, i + length));
      } catch {
        out += `\\x${bytes[i].toString(16).padStart(2, "0")}`;
        i += 1;
        continue;
      }
      const code = char.codePointAt(0) ?? 0;
      const control = code < 0x20 || (code >= 0x7f && code < 0xa0);
      out += control && char !== "\t" ? `\\x${code.toString(16).padStart(2, "0")}` : char;
      i += length;
    }
    return out;
  }
  function show(step, result) {
    let out = step.split("\n").map((line, n) => `${n === 0 ? "$ " : "> "}${line}\n`).join("");
    for (const [mark, bytes] of [["| ", result.stdoutBytes], ["! ", result.stderrBytes]]) {
      for (let start = 0; start < bytes.length; ) {
        const newline = bytes.indexOf(10, start);
        const end = newline === -1 ? bytes.length : newline;
        const line = text(bytes.subarray(start, end));
        // The help texts are our own.
        if (line.startsWith("usage: git")) {
          out += `${mark}usage: git ...\n`;
          break;
        }
        out += `${mark}${line}${newline === -1 ? "\\\n" : "\n"}`;
        start = end + 1;
      }
    }
    return `${out}${result.exitCode === 0 ? "" : `= ${result.exitCode}\n`}\n`;
  }

  const read = (name) => readFile(new URL(name, corpus), "utf8");
  const [prologue, epilogue] = [await read("prologue.sh"), await read("epilogue.sh")];
  const names = (await readdir(corpus))
    .filter((name) => name.endsWith(".sh") && !/^(pro|epi)logue/.test(name))
    .map((name) => name.slice(0, -3));
  assert.ok(names.length > 25, `only ${names.length} scripts`);

  for (const name of names) {
    test(`same as git: ${name}`, async () => {
      const bash = new Bash({ git: true, username: "tester", env: { HOME: "/w/home" } });
      const ready = bash.executeSync(prologue);
      assert.equal(ready.exitCode, 0, ready.stderr);
      const want = (await read(`${name}.out`)).split("\n\n");
      const all = [...steps(await read(`${name}.sh`)), ...steps(epilogue)];
      let got = "";
      for (const step of all) got += show(step, bash.executeSync(step));
      got = got.split("\n\n");
      const differs = want.findIndex((step, n) => step !== got[n]);
      if (differs !== -1) assert.equal(got[differs], want[differs]);
      assert.equal(got.length, want.length);
    });
  }

  test("options: author, object size and refusals", async () => {
    const author = { name: "A", email: "a@example.com" };
    const bash = new Bash({ git: { author, maxObjectBytes: 1000 } });
    const script = `cd /tmp && git init -q r && cd r && echo a > a && git add a && git commit -qm one &&
      git log --format='%an <%ae>'; head -c 2000 /dev/zero > b; git add b; echo $?`;
    const result = await bash.execute(script);
    assert.equal(result.stdout, "A <a@example.com>\n128\n", result.stderr);
    // The host reads what the script committed, and the other way round.
    assert.equal(bash.fs().readFile("/tmp/r/.git/HEAD"), "ref: refs/heads/master\n");
    bash.fs().writeFile("/tmp/r/c", "from the page\n");
    assert.match((await bash.execute("git status --short")).stdout, /\?\? c/);
    assert.throws(() => new Bash({ git: { nope: 1 } }), /unknown git option/);
    assert.throws(() => new Bash({ git: { author: { name: "A" } } }), /name and an email/);
    assert.throws(() => new Bash({ git: 1 }), /boolean or an object/);
  });

  test("off unless asked for, and no network", async () => {
    assert.equal((await new Bash().execute("git --version")).exitCode, 127);
    const result = await new Bash({ git: true }).execute("git clone https://example.com/r.git");
    assert.equal(result.exitCode, 128);
    assert.match(result.stderr, /fatal: /);
  });

  test("editors and hooks run in the shell, also one that waits", async () => {
    const waits = async (ctx) => {
      await new Promise((resolve) => setTimeout(resolve, 5));
      const path = ctx.argv[0];
      ctx.fs.writeFile(path, `from an editor\n${ctx.fs.readFile(path)}`);
      return "";
    };
    const author = { name: "A", email: "a@example.com" };
    const bash = new Bash({ git: { author }, customBuiltins: { waits } });
    const result = await bash.execute(`git init -q r && cd r && echo a > a && git add a
      printf '#!/bin/bash\\necho hook >&2\\n' > .git/hooks/pre-commit; chmod +x .git/hooks/pre-commit
      GIT_EDITOR=waits git commit -q; git log --format=%s`);
    assert.equal(result.stdout, "from an editor\n");
    assert.equal(result.stderr, "hook\n");
  });

  test("the archive has the git entry point", () => {
    const [archive] = JSON.parse(
      execFileSync("npm", ["pack", "--dry-run", "--json", "--ignore-scripts"], {
        cwd: new URL("../pkg/", import.meta.url),
        encoding: "utf8",
        timeout: 30000,
      }),
    );
    const files = new Set(archive.files.map((file) => file.path));
    for (const name of ["index.js", "index.d.ts", "bashkit_wasm.js", "bashkit_wasm_bg.wasm"])
      assert.ok(files.has(`git/${name}`), `archive lacks git/${name}`);
  });
} else {
  test("the other bundles say where git is", async () => {
    const { initBashkit, Bash } = await import("../pkg/index.js");
    await initBashkit(await readFile(new URL("../pkg/bashkit_wasm_bg.wasm", import.meta.url)));
    assert.throws(() => new Bash({ git: true }), /@everruns\/bashkit-wasm\/git/);
  });
}
