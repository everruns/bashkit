// Stage the npm packages under npm/: one per platform that holds the native
// binding, and npm/bashkit, the package people install.
//
// Decision: one package per platform. npm installs only the one whose os, cpu
// and libc match, so an install is about 45 MB instead of 240 MB.
//
// Decision: the optionalDependencies exist only in the staged manifest. In
// package.json they would name versions that are not on npm until the release,
// and the frozen lockfile could not resolve them.
//
// Usage: node scripts/platform-packages.mjs [--local] [DIR]
//   --local   allow missing bindings, for a machine that built only its own
//   DIR       the package, by default this one; or an add-on, contrib/*/node

import { execFileSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const [dir] = process.argv.slice(2).filter((arg) => !arg.startsWith("--"));
const root = dir ? resolve(dir) : fileURLToPath(new URL("..", import.meta.url));
const local = process.argv.includes("--local");
const manifest = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
const out = join(root, "npm");

rmSync(out, { recursive: true, force: true });
// napi names the packages, and it also generates the loader that looks for them.
const napi = join(
  dirname(createRequire(import.meta.url).resolve("@napi-rs/cli/package.json")),
  "dist",
  "cli.js",
);
execFileSync(process.execPath, [napi, "create-npm-dirs"], {
  cwd: root,
  stdio: ["ignore", "ignore", "inherit"],
});

const platforms = readdirSync(out).sort();
if (platforms.length !== manifest.napi.targets.length) {
  throw new Error(`expected ${manifest.napi.targets.length} platform packages`);
}
const optionalDependencies = {};
let bindings = 0;
for (const platform of platforms) {
  const dir = join(out, platform);
  const { name, version, main } = JSON.parse(
    readFileSync(join(dir, "package.json"), "utf8"),
  );
  if (version !== manifest.version) {
    throw new Error(`${name} has version ${version}, not ${manifest.version}`);
  }
  optionalDependencies[name] = version;
  if (existsSync(join(root, main))) {
    copyFileSync(join(root, main), join(dir, main));
    bindings += 1;
  } else if (!local) {
    throw new Error(`${main} is missing`);
  }
}
if (bindings === 0) throw new Error("no native binding is built");

const main = join(out, "bashkit");
mkdirSync(main);
for (const file of [...manifest.files, "README.md"]) {
  copyFileSync(join(root, file), join(main, file));
}
writeFileSync(
  join(main, "package.json"),
  `${JSON.stringify({ ...manifest, optionalDependencies }, null, 2)}\n`,
);
console.log(
  `staged ${platforms.length} platform packages, ${bindings} with a binding`,
);
