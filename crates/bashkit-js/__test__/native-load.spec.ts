import test from "ava";
import { readFileSync } from "node:fs";
import { nativeLoadHint } from "../internal.js";

const { napi, files } = JSON.parse(
  readFileSync(new URL("../package.json", import.meta.url), "utf8"),
);
const loader = readFileSync(new URL("../index.cjs", import.meta.url), "utf8");

test("every published target has a package that the loader looks for", (t) => {
  t.true(napi.targets.length >= 5);
  for (const target of napi.targets as string[]) {
    const os = target.includes("darwin")
      ? "darwin"
      : target.includes("windows")
        ? "win32"
        : "linux";
    const cpu = target.startsWith("x86_64") ? "x64" : "arm64";
    const hint = nativeLoadHint(`${os}-${cpu}`, () => false);
    const name = /needs the package (\S+),/.exec(hint)?.[1];
    t.truthy(name, `${target}: ${hint}`);
    t.true(
      loader.includes(`require('${name}')`),
      `the loader does not know ${name}`,
    );
  }
});

test("the binding is not in the main package", (t) => {
  t.false(files.some((file: string) => file.endsWith(".node")));
});

test("the hint tells a missing package from one that does not load", (t) => {
  t.regex(
    nativeLoadHint("linux-x64", () => false),
    /not installed.*--omit=optional/,
  );
  t.regex(
    nativeLoadHint("linux-x64", () => true),
    /could not load.*Alpine/,
  );
  t.notRegex(
    nativeLoadHint("darwin-arm64", () => true),
    /Alpine/,
  );
  t.regex(
    nativeLoadHint("freebsd-x64", () => false),
    /no native binding for freebsd-x64.*bashkit-wasm/,
  );
});
