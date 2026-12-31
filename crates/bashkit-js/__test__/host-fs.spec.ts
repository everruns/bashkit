// FileSystem.host(): a filesystem that a JS object answers (issue #3322).
import test from "ava";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { Bash, BashTool, FileSystem } from "../wrapper.js";
import type { HostFileSystem } from "../wrapper.js";

// The host object of the WASM package's tests: one object works in both.
const fixture = fileURLToPath(
  new URL("../../bashkit-wasm/__test__/host-fs-fixture.mjs", import.meta.url),
);
const { FakeHost } = createRequire(import.meta.url)(fixture) as {
  FakeHost: new (seed?: Record<string, string>) => any;
};

const fail = (code: unknown, message = "at /home/host/x") => {
  throw Object.assign(new Error(message), { code });
};

/** A read-only tree of three methods. */
function tree(extra: Partial<HostFileSystem> = {}): HostFileSystem {
  const files: Record<string, string | Uint8Array> = {
    "/a.txt": "alpha\n",
    "/d/b.bin": new Uint8Array([0, 255, 10]),
    "/d/big": "0123456789abcdef".repeat(1 << 18),
  };
  const stat = (path: string) => {
    if (path === "/" || path === "/d") return { type: "dir" as const };
    if (path === "/secret") return { type: "file" as const, size: 1, mode: 0o600 };
    const file = files[path];
    if (file === undefined) return fail("ENOENT");
    return { type: "file" as const, size: file.length, mode: 0o640, mtimeMs: 86400000 };
  };
  return {
    stat,
    readDir: (path) =>
      (path === "/" ? ["a.txt", "d", "secret"] : ["b.bin", "big"]).map((name) => ({
        name,
        ...stat(path === "/" ? `/${name}` : `${path}/${name}`),
      })),
    read: (path) => (path === "/secret" ? fail("EACCES") : (files[path] ?? fail("ENOENT"))),
    ...extra,
  };
}

function mounted(host: HostFileSystem, options?: { maxFileSize?: number; maxDirEntries?: number }) {
  const bash = new Bash();
  bash.mount("/p", FileSystem.host(host, options));
  return bash;
}

test("host: the shell works on the tree", async (t) => {
  const bash = mounted(tree());
  const r = await bash.execute(
    "cd /p && cat *.txt && echo * && [ -f a.txt ] && [ ! -e no ] && find . -type f | sort && wc -c < d/b.bin && stat -c '%a %s %Y' a.txt",
  );
  t.is(r.stderr, "");
  t.is(
    r.stdout.replace(/ +(?=3\n)/, ""),
    "alpha\na.txt d secret\n./a.txt\n./d/b.bin\n./d/big\n./secret\n3\n640 6 86400\n",
  );
});

test("host: codes are errors of the command and texts stay out", async (t) => {
  const r = await mounted(tree()).execute("cat /p/secret; cat /p/no; cat /p/d");
  t.is(
    r.stderr,
    "cat: /p/secret: Permission denied\ncat: /p/no: No such file or directory\ncat: /p/d: Is a directory\n",
  );
  const other = await mounted(tree({ read: () => fail(undefined) })).execute("cat /p/a.txt");
  t.is(other.stderr, "cat: /p/a.txt: at <path>\n");
});

test("host: without write it is read-only", async (t) => {
  const bash = mounted(tree({ mkdir: () => t.fail(), remove: () => t.fail() }));
  for (const script of [
    "echo x > /p/new",
    "echo x >> /p/a.txt",
    "mkdir /p/n",
    "rm /p/a.txt",
    "mv /p/a.txt /p/b.txt",
    "chmod 600 /p/a.txt",
  ]) {
    const r = await bash.execute(script);
    t.not(r.exitCode, 0, script);
    t.regex(r.stderr, /read-only/i, script);
  }
});

test("host: writes reach the object that the WASM package takes", async (t) => {
  const host = new FakeHost({ "/workspace/f": "one\n" });
  const bash = mounted(host);
  const r = await bash.execute(`cd /p/workspace
echo two >> f; mkdir -p a/b; cp f a/b/g; mv a/b/g h; chmod +x h; rm -r a; printf '\\xff' > raw; ls; cat h`);
  t.is(r.stderr, "");
  t.is(r.stdout, "f\nh\nraw\none\ntwo\n");
  t.is(host.text("/workspace/f"), "one\ntwo\n");
  t.deepEqual([...host.entries.get("/workspace/raw").content], [255]);
  t.false(host.entries.has("/workspace/a"));
});

test("host: a mount can refuse the writes of a writable object", async (t) => {
  const host = new FakeHost({ "/workspace/f": "one\n" });
  const bash = new Bash();
  bash.mount("/p", FileSystem.host(host), true);
  t.not((await bash.execute("echo x > /p/workspace/f")).exitCode, 0);
  t.is(host.text("/workspace/f"), "one\n");
});

test("host: own append, copy, rename, chmod and links are used", async (t) => {
  const calls: unknown[][] = [];
  const log =
    (name: string) =>
    (...args: unknown[]): any => {
      calls.push([name, ...args.map((a) => (a instanceof Uint8Array ? Buffer.from(a).toString() : a))]);
    };
  const bash = mounted(
    tree({
      write: log("write"),
      append: log("append"),
      copy: log("copy"),
      rename: log("rename"),
      chmod: log("chmod"),
      symlink: log("symlink"),
    }),
  );
  const r = await bash.execute(
    "cd /p; echo x >> a.txt; mv a.txt n; chmod 600 a.txt; ln -s a.txt l",
  );
  t.is(r.stderr, "");
  t.deepEqual(calls, [
    ["append", "/a.txt", "x\n"],
    ["rename", "/a.txt", "/n"],
    ["chmod", "/a.txt", 0o600],
    ["symlink", "a.txt", "/l"],
  ]);
});

test("host: readRange reads only what is needed", async (t) => {
  const parts: number[][] = [];
  const bash = mounted(
    tree({
      readRange: (_path, offset, size) => {
        parts.push([offset, size]);
        return new TextEncoder().encode("0123456789abcdef".repeat(1 << 18).slice(offset, offset + size));
      },
    }),
    { maxFileSize: 1000 },
  );
  t.is((await bash.execute("head -c 20 /p/d/big")).stdout, "0123456789abcdef0123");
  t.is(parts.length, 1);
  t.true(parts[0][1] <= 1 << 20);
  t.is((await bash.execute("wc -c < /p/d/big")).stdout.trim(), String(1 << 22));
});

test("host: maxFileSize bounds a read", async (t) => {
  const r = await mounted(tree(), { maxFileSize: 1000 }).execute("cat /p/d/big; cat /p/a.txt");
  t.is(r.stderr, "cat: /p/d/big: File too large\n");
  t.is(r.stdout, "alpha\n");
});

test("host: bad results fail the command", async (t) => {
  for (const name of ["", ".", "..", "a/b", "../x", "a\\b", "a\0b"]) {
    const r = await mounted(
      tree({ readDir: () => [{ name, type: "file" }] }),
    ).execute("ls /p");
    t.is(r.stdout, "", JSON.stringify(name));
    t.not(r.exitCode, 0);
  }
  const bad: Partial<HostFileSystem>[] = [
    { readDir: () => null as never },
    { readDir: () => [{ name: "x", type: "socket" as never }] },
    { stat: () => undefined as never },
    { stat: () => ({}) as never },
  ];
  for (const extra of bad) {
    const r = await mounted(tree(extra)).execute("ls /p");
    t.not(r.exitCode, 0, String(Object.values(extra)[0]));
  }
  t.regex(
    (await mounted(tree({ read: () => 1 as never })).execute("cat /p/a.txt")).stderr,
    /read must return/,
  );
});

test("host: required methods and sync access", (t) => {
  for (const name of ["read", "stat", "readDir"]) {
    t.throws(() => FileSystem.host({ ...tree(), [name]: undefined } as never), {
      message: new RegExp(`'${name}'`),
    });
  }
  t.throws(() => FileSystem.host(null as never), { instanceOf: TypeError });
  const bash = mounted(tree());
  const r = bash.executeSync("cat /p/a.txt");
  t.not(r.exitCode, 0);
  t.regex(r.stderr, /require async access/);
  t.throws(() => FileSystem.host(tree()).toExternal(), {
    message: /cannot be exported/,
  });
});

test("host: BashTool, reset and parallel runs", async (t) => {
  const tool = new BashTool();
  tool.mount("/p", FileSystem.host(tree()));
  t.is((await tool.execute("cat /p/a.txt")).stdout, "alpha\n");
  const bash = mounted(tree());
  bash.reset();
  t.is((await bash.execute("cat /p/a.txt")).stdout, "alpha\n");
  const fs = FileSystem.host(tree());
  const all = await Promise.all(
    Array.from({ length: 20 }, () => {
      const b = new Bash();
      b.mount("/p", fs);
      return b.execute("cat /p/a.txt | wc -l");
    }),
  );
  t.true(all.every((r) => r.stdout.trim() === "1"));
});

test("host: timeoutMs bounds a pending call", async (t) => {
  const bash = new Bash({ timeoutMs: 300 });
  bash.mount("/p", FileSystem.host(tree({ read: () => new Promise<never>(() => {}) })));
  t.not((await bash.execute("cat /p/a.txt")).exitCode, 0);
});

test("host: a glob over too many entries ends the script (issue #3360)", async (t) => {
  const many = (count: number): HostFileSystem => ({
    stat: (path) => ({ type: path === "/" ? "dir" : "file" }),
    readDir: () => Array.from({ length: count }, (_, i) => ({ name: `f${i}`, type: "file" })),
    read: () => "",
  });
  const refused = await mounted(many(6), { maxDirEntries: 5 })
    .execute("echo /p/*; echo after");
  t.is(refused.stdout, "");
  t.not(refused.exitCode, 0);
  t.regex(refused.stderr, /more than 5 entries/);
  const listed = await mounted(many(5), { maxDirEntries: 5 }).execute("set -- /p/*; echo $#");
  t.is(listed.stdout, "5\n", listed.stderr);
  // More than the default, and more than the default size of a response.
  const count = "ls /p | wc -l";
  t.regex((await mounted(many(100_001)).execute(count)).stderr, /more than 100000 entries/);
  const raised = await mounted(many(300_000), { maxDirEntries: 400_000 }).execute(count);
  t.is(raised.stdout.trim(), "300000", raised.stderr);
  for (const maxDirEntries of [-1, 1.5, NaN, "5"]) {
    t.throws(() => FileSystem.host(tree(), { maxDirEntries: maxDirEntries as number }), {
      instanceOf: TypeError,
    });
  }
});
