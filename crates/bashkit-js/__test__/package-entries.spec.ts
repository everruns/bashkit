import test from "ava";
import { existsSync, readFileSync } from "node:fs";

// Up to 0.25.0 the "browser" entry named a WASI build that was never published,
// so bundlers resolved @everruns/bashkit to a file that is not in the package.

const root = new URL("../", import.meta.url);
const manifest = JSON.parse(
  readFileSync(new URL("package.json", root), "utf8"),
);

function paths(entry: unknown): string[] {
  if (typeof entry === "string") return [entry];
  if (entry && typeof entry === "object") {
    return Object.values(entry).flatMap(paths);
  }
  return [];
}

test("every package entry point exists and is published", (t) => {
  const { main, browser, types, exports: exported, files } = manifest;
  const entries = [main, browser, types, exported].flatMap(paths);
  t.true(entries.length > 5);
  for (const entry of entries) {
    const name = entry.replace(/^\.\//, "");
    t.true(existsSync(new URL(name, root)), `${name} is not built`);
    t.true(files.includes(name), `${name} is not in "files"`);
  }
});
