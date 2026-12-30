import test from "ava";
import { mkdirSync, mkdtempSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { Bash, FileSystem } from "../wrapper.js";
import { removeTempDir } from "./temp-dir.js";

// ============================================================================
// VFS — readFile / writeFile
// ============================================================================

test("writeFile + readFile roundtrip", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/hello.txt", "Hello, VFS!");
  t.is(bash.readFile("/tmp/hello.txt"), "Hello, VFS!");
});

test("writeFile overwrites existing content", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/over.txt", "first");
  bash.writeFile("/tmp/over.txt", "second");
  t.is(bash.readFile("/tmp/over.txt"), "second");
});

test("readFile throws on missing file", (t) => {
  const bash = new Bash();
  t.throws(() => bash.readFile("/nonexistent/file.txt"));
});

test("writeFile preserves binary-like content", (t) => {
  const bash = new Bash();
  const content = "line1\nline2\n\ttabbed\n";
  bash.writeFile("/tmp/multi.txt", content);
  t.is(bash.readFile("/tmp/multi.txt"), content);
});

test("writeFile with empty content", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/empty.txt", "");
  t.is(bash.readFile("/tmp/empty.txt"), "");
});

// ============================================================================
// VFS — mkdir
// ============================================================================

test("mkdir creates directory", (t) => {
  const bash = new Bash();
  bash.mkdir("/tmp/newdir");
  t.true(bash.exists("/tmp/newdir"));
});

test("mkdir recursive creates parent chain", (t) => {
  const bash = new Bash();
  bash.mkdir("/a/b/c/d", true);
  t.true(bash.exists("/a/b/c/d"));
  t.true(bash.exists("/a/b/c"));
  t.true(bash.exists("/a/b"));
});

test("mkdir non-recursive fails without parent", (t) => {
  const bash = new Bash();
  t.throws(() => bash.mkdir("/x/y/z"));
});

// ============================================================================
// VFS — exists
// ============================================================================

test("exists returns false for missing path", (t) => {
  const bash = new Bash();
  t.false(bash.exists("/does/not/exist"));
});

test("exists returns true for file", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/e.txt", "x");
  t.true(bash.exists("/tmp/e.txt"));
});

test("exists returns true for directory", (t) => {
  const bash = new Bash();
  bash.mkdir("/tmp/edir");
  t.true(bash.exists("/tmp/edir"));
});

// ============================================================================
// VFS — remove
// ============================================================================

test("remove deletes a file", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/rm.txt", "bye");
  t.true(bash.exists("/tmp/rm.txt"));
  bash.remove("/tmp/rm.txt");
  t.false(bash.exists("/tmp/rm.txt"));
});

test("remove recursive deletes directory tree", (t) => {
  const bash = new Bash();
  bash.mkdir("/tmp/tree/sub", true);
  bash.writeFile("/tmp/tree/sub/f.txt", "data");
  bash.remove("/tmp/tree", true);
  t.false(bash.exists("/tmp/tree"));
});

test("remove throws on missing path", (t) => {
  const bash = new Bash();
  t.throws(() => bash.remove("/no/such/file"));
});

// ============================================================================
// VFS ↔ bash interop
// ============================================================================

test("bash executeSync sees VFS-written files", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/from-vfs.txt", "vfs-content");
  const r = bash.executeSync("cat /tmp/from-vfs.txt");
  t.is(r.stdout, "vfs-content");
});

test("readFile sees bash-created files", (t) => {
  const bash = new Bash();
  bash.executeSync("echo bash-content > /tmp/from-bash.txt");
  t.is(bash.readFile("/tmp/from-bash.txt"), "bash-content\n");
});

test("VFS mkdir makes directory visible to bash ls", (t) => {
  const bash = new Bash();
  bash.mkdir("/project/src/lib", true);
  bash.writeFile("/project/src/lib/mod.rs", "// rust");
  const r = bash.executeSync("ls /project/src/lib/");
  t.is(r.stdout.trim(), "mod.rs");
});

test("bash mkdir makes directory visible to VFS exists", (t) => {
  const bash = new Bash();
  bash.executeSync("mkdir -p /project/pkg");
  t.true(bash.exists("/project/pkg"));
});

test("reset clears VFS state", (t) => {
  const bash = new Bash();
  bash.writeFile("/tmp/persist.txt", "data");
  t.true(bash.exists("/tmp/persist.txt"));
  bash.reset();
  t.false(bash.exists("/tmp/persist.txt"));
});

test("filesystem external roundtrip mounts into bash", (t) => {
  const source = new FileSystem();
  source.mkdir("/org/repo", true);
  source.writeFile("/org/repo/README.md", "hello from external\n");

  const external = source.toExternal();
  const imported = FileSystem.fromExternal(external);

  const bash = new Bash();
  bash.mount("/workspace", imported);

  const result = bash.executeSync("cat /workspace/org/repo/README.md");
  t.is(result.exitCode, 0);
  t.is(result.stdout, "hello from external\n");
});

test("filesystem external import rejects plain objects", (t) => {
  t.throws(() => FileSystem.fromExternal({}), {
    message: /native External/,
  });
});

test("filesystem external import rejects untagged native Externals", (t) => {
  const source = new FileSystem();
  // `source.native` is a NAPI External<NativeFileSystemState>, not a tagged
  // BashkitFsAbiOwnedHandleV1 external token.
  t.throws(() => FileSystem.fromExternal((source as any).native), {
    message: /tagged Bashkit filesystem External/,
  });
});

test("filesystem external export is cached", (t) => {
  const source = new FileSystem();
  t.is(source.toExternal(), source.toExternal());
});

test("real filesystem requires and enforces allowedMountPaths", (t) => {
  const allowed = mkdtempSync(path.join(tmpdir(), "bashkit-allowed-"));
  const denied = mkdtempSync(path.join(tmpdir(), "bashkit-denied-"));
  const sshDir = path.join(allowed, ".ssh");
  try {
    mkdirSync(sshDir);
    writeFileSync(path.join(allowed, "hello.txt"), "host\n");

    t.throws(() => (FileSystem.real as any)(allowed), {
      message: /allowedMountPaths/,
    });
    t.throws(() => FileSystem.real(denied, { allowedMountPaths: [allowed] }), {
      message: /allowedMountPaths/,
    });
    // Sensitive subdirectories require an exact allowlist entry.
    t.throws(() => FileSystem.real(sshDir, { allowedMountPaths: [allowed] }), {
      message: /sensitive host path/,
    });

    const fs = FileSystem.real(allowed, { allowedMountPaths: [allowed] });
    t.is(fs.readFile("/hello.txt"), "host\n");

    // Naming the sensitive path explicitly still permits mounting it.
    const explicit = FileSystem.real(sshDir, { allowedMountPaths: [sshDir] });
    t.truthy(explicit);
  } finally {
    removeTempDir(allowed);
    removeTempDir(denied);
  }
});

// `files` must not change what `mounts` gives (issue #3314).
for (const writable of [false, true]) {
  const sets: Record<string, string>[] = [{}, { "/note.txt": "n\n" }, { "/project/seed": "s\n" }];
  for (const files of sets) {
    const given = Object.keys(files).join() || "none";
    test(`host mount keeps its mode with files: ${given}, writable: ${writable}`, (t) => {
      const dir = mkdtempSync(path.join(tmpdir(), "bashkit-files-mounts-"));
      try {
        writeFileSync(path.join(dir, "a"), "a\n");
        const bash = new Bash({
          files,
          mounts: [{ path: "/project", root: dir, writable }],
          allowedMountPaths: [dir],
        });
        const result = bash.executeSync(
          "cd /project; echo x > new; echo $?; mkdir d; echo $?; rm a; echo $?; cat /project/seed",
        );
        const seed = "/project/seed" in files ? "s\n" : "";
        t.is(result.stdout, (writable ? "0\n0\n0\n" : "1\n1\n1\n") + seed);
        t.deepEqual(readdirSync(dir).sort(), writable ? ["d", "new"] : ["a"]);
      } finally {
        removeTempDir(dir);
      }
    });
  }
}
