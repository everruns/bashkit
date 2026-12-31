import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { checkArtifactBudget, limits } from "../bench/artifact.mjs";

test("size: each cap is enforced on its own", () => {
  checkArtifactBudget({ total: limits });
  for (const [kind, limit] of Object.entries(limits)) {
    assert.throws(() => checkArtifactBudget({ total: { ...limits, [kind]: limit + 1 } }), new RegExp(kind));
  }
});

test("size: the artifact CLI enforces the budget", () => {
  const pkg = mkdtempSync(join(tmpdir(), "bashkit-budget-"));
  try {
    const header = Buffer.from([0, 97, 115, 109, 1, 0, 0, 0]);
    // A valid custom section exceeds the raw cap while compressing easily.
    const padding = Buffer.alloc(limits.raw + 1);
    const leb = [];
    for (let size = padding.length; ; size >>>= 7) {
      leb.push((size & 127) | (size > 127 ? 128 : 0));
      if (size <= 127) break;
    }
    const command = [fileURLToPath(new URL("../bench/artifact.mjs", import.meta.url)), pkg, "--check"];
    writeFileSync(join(pkg, "bashkit_wasm_bg.wasm"), header);
    const run = spawnSync(process.execPath, command, { encoding: "utf8" });
    assert.equal(run.status, 0, run.stderr);
    writeFileSync(join(pkg, "bashkit_wasm_bg.wasm"), Buffer.concat([header, Buffer.from([0, ...leb]), padding]));
    const rejected = spawnSync(process.execPath, command, { encoding: "utf8" });
    assert.notEqual(rejected.status, 0);
    assert.match(rejected.stderr, new RegExp(`raw: .* exceeds ${limits.raw} byte budget`));
  } finally {
    rmSync(pkg, { recursive: true, force: true });
  }
});
