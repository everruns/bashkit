import { Buffer } from "node:buffer";

const encoder = new TextEncoder();
const decoder = new TextDecoder();

function fsError(code, message) {
  const error = new Error(message);
  error.code = code;
  return error;
}

function contentSize(content) {
  return typeof content === "string" ? Buffer.byteLength(content) : content?.byteLength ?? 0;
}

// Minimal async host filesystem over a Map. Implements only the required
// methods, so `append`, `copy`, `rename`, and `chmod` exercise the synthesized
// fallbacks in the bridge.
export class FakeHost {
  // path -> {type, content?, mode, mtimeMs}
  entries = new Map();
  calls = [];

  constructor(seed = {}) {
    for (const path of ["/", "/tmp", "/dev", "/home", "/home/user", "/workspace"]) {
      this.entries.set(path, { type: "dir", mode: 0o755, mtimeMs: 0 });
    }
    // Scripts redirect to /dev/null often enough that a host which omits it
    // looks broken. Hosts are expected to provide it; this one does.
    this.addFile("/dev/null", new Uint8Array(), 0o666);
    for (const [path, text] of Object.entries(seed)) {
      this.addFile(path, encoder.encode(text));
    }
  }

  addFile(path, content, mode = 0o644) {
    this.entries.set(path, { type: "file", content, mode, mtimeMs: 0 });
  }

  text(path) {
    const content = this.entries.get(path)?.content;
    return typeof content === "string" || content === undefined ? content : decoder.decode(content);
  }

  // Every method resolves on a later microtask so nothing can complete in the
  // first poll — the suspension path is the one under test.
  async #tick(name) {
    this.calls.push(name);
    await Promise.resolve();
  }

  async read(path) {
    await this.#tick("read");
    const entry = this.entries.get(path);
    if (entry === undefined) throw fsError("ENOENT", `no such file: ${path}`);
    if (entry.type === "dir") throw fsError("EISDIR", `is a directory: ${path}`);
    return entry.content;
  }

  async write(path, content) {
    await this.#tick("write");
    if (path === "/dev/null") return;
    this.addFile(path, content);
  }

  async mkdir(path, recursive) {
    await this.#tick("mkdir");
    if (this.entries.has(path)) {
      if (recursive) return;
      throw fsError("EEXIST", `exists: ${path}`);
    }
    if (recursive) {
      const parts = path.split("/").filter(Boolean);
      let prefix = "";
      for (const part of parts) {
        prefix += `/${part}`;
        if (!this.entries.has(prefix)) {
          this.entries.set(prefix, { type: "dir", mode: 0o755, mtimeMs: 0 });
        }
      }
      return;
    }
    this.entries.set(path, { type: "dir", mode: 0o755, mtimeMs: 0 });
  }

  async remove(path, recursive) {
    await this.#tick("remove");
    if (!this.entries.has(path)) throw fsError("ENOENT", `no such file: ${path}`);
    this.entries.delete(path);
    if (!recursive) return;
    for (const key of [...this.entries.keys()]) {
      if (key.startsWith(`${path}/`)) this.entries.delete(key);
    }
  }

  async stat(path) {
    await this.#tick("stat");
    const entry = this.entries.get(path);
    if (entry === undefined) throw fsError("ENOENT", `no such file: ${path}`);
    return {
      type: entry.type,
      size: contentSize(entry.content),
      mode: entry.mode,
      mtimeMs: entry.mtimeMs ?? 0,
    };
  }

  async readDir(path) {
    await this.#tick("readDir");
    if (!this.entries.has(path)) throw fsError("ENOENT", `no such file: ${path}`);
    const prefix = path === "/" ? "/" : `${path}/`;
    const out = [];
    for (const [key, entry] of this.entries) {
      if (key === path || !key.startsWith(prefix)) continue;
      const rest = key.slice(prefix.length);
      if (rest.length === 0 || rest.includes("/")) continue;
      out.push({
        name: rest,
        type: entry.type,
        size: contentSize(entry.content),
        mode: entry.mode,
        mtimeMs: entry.mtimeMs ?? 0,
      });
    }
    return out;
  }

  async exists(path) {
    await this.#tick("exists");
    return this.entries.has(path);
  }
}

export { fsError };
