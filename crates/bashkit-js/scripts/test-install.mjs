// Install the staged packages (scripts/platform-packages.mjs) the way a user
// does, from a local registry, and run a command.
//
// The registry serves every platform package, so the package manager has to
// choose. A request for another platform's archive fails the test.
//
// Usage: node scripts/test-install.mjs [npm|pnpm|bun|deno ...] [DIR ...]
//   Default: npm. DIR is a staged add-on (contrib/*/node), installed as well.

import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const staged = fileURLToPath(new URL("../npm", import.meta.url));
const work = mkdtempSync(join(tmpdir(), "bashkit-install-"));
const windows = process.platform === "win32";
const isAddOn = (arg) => /[\\/]/.test(arg);
const managers = process.argv.slice(2).filter((arg) => !isAddOn(arg));
// `contrib/markkit/node` is the add-on `markkit`.
const addOnDirs = process.argv.slice(2).filter(isAddOn).map((dir) => resolve(dir));
const addOns = addOnDirs.map((dir) => basename(dirname(dir)));
if (managers.length === 0) managers.push("npm");

const packages = new Map();
const stagedDirs = [staged, ...addOnDirs.map((dir) => join(dir, "npm"))].flatMap(
  (npm) => readdirSync(npm).map((dir) => join(npm, dir)),
);
for (const dir of stagedDirs) {
  const [packed] = JSON.parse(
    execFileSync(
      "npm",
      ["pack", "--json", "--ignore-scripts", "--pack-destination", work],
      {
        cwd: dir,
        encoding: "utf8",
        shell: windows,
        stdio: ["ignore", "pipe", "ignore"],
      },
    ),
  );
  const manifest = JSON.parse(
    readFileSync(join(dir, "package.json"), "utf8"),
  );
  packages.set(manifest.name, {
    manifest,
    bytes: readFileSync(join(work, packed.filename)),
    empty:
      manifest.main.endsWith(".node") &&
      !packed.files.some((f) => f.path === manifest.main),
  });
}

const fetched = new Set();
const server = createServer((request, response) => {
  const [name, archive] = decodeURIComponent(request.url.slice(1)).split("/-/");
  const found = packages.get(name);
  if (!found) {
    response.writeHead(404).end("{}");
  } else if (archive) {
    fetched.add(name);
    response.end(found.bytes);
  } else {
    const { version } = found.manifest;
    response.setHeader("content-type", "application/json");
    response.end(
      JSON.stringify({
        name,
        "dist-tags": { latest: version },
        // pnpm can require it. Old, so that no minimum release age applies.
        time: { [version]: "2020-01-01T00:00:00.000Z" },
        versions: {
          [version]: {
            ...found.manifest,
            dist: {
              tarball: `${origin}/${name}/-/package.tgz`,
              integrity: `sha512-${createHash("sha512").update(found.bytes).digest("base64")}`,
            },
          },
        },
      }),
    );
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const origin = `http://127.0.0.1:${server.address().port}`;

// Async, since the registry runs in this process.
function run(command, args, cwd, shell = windows) {
  return new Promise((resolve, reject) => {
    // Empty caches: `npm pack` leaves the archives in the normal one. A cache
    // named in the environment (GitHub's Windows image has one) would win over
    // the .npmrc of the test.
    const inherited = Object.entries(process.env).filter(
      ([key]) => !/^npm_config_(cache|store_dir)$/i.test(key),
    );
    const env = {
      ...Object.fromEntries(inherited),
      BUN_INSTALL_CACHE_DIR: join(cwd, "bun-cache"),
      DENO_DIR: join(cwd, "deno-cache"),
    };
    const child = spawn(command, args, {
      cwd,
      shell,
      env,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let output = "";
    child.stdout.on("data", (data) => (output += data));
    child.stderr.on("data", (data) => (output += data));
    child.on("error", reject);
    child.on("close", (code) => resolve({ code, output }));
  });
}

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function install(manager, flags) {
  const dir = join(work, `${manager}${flags.length}`);
  mkdirSync(dir);
  writeFileSync(
    join(dir, "package.json"),
    '{"name":"app","private":true,"type":"module"}',
  );
  writeFileSync(
    join(dir, ".npmrc"),
    `@everruns:registry=${origin}\nstore-dir=${join(dir, "store")}\ncache=${join(dir, "cache")}\n`,
  );
  writeFileSync(
    join(dir, "app.js"),
    [
      'import { Bash } from "@everruns/bashkit";',
      ...addOns.map((n) => `import { ${n} } from "@everruns/bashkit-${n}";`),
      // llm wants a key. The script does not use it.
      `const commands = [${addOns.map((n) => (n === "llm" ? 'llm({ openaiKey: "none" })' : `${n}()`))}];`,
      // A command need not have the name of its package: markkit's is `mk`.
      'const script = [...commands.map((c) => `${c.name} --version >/dev/null`), "echo works"].join(" && ");',
      "console.log(new Bash({ commands }).executeSync(script).stdout);",
    ].join("\n"),
  );
  const verb = manager === "npm" ? "install" : "add";
  const names = ["bashkit", ...addOns.map((n) => `bashkit-${n}`)].map(
    (name) => `${manager === "deno" ? "npm:" : ""}@everruns/${name}`,
  );
  const result = await run(manager, [verb, ...names, ...flags], dir);
  check(result.code === 0, `${manager} failed:\n${result.output}`);
  const runtimes = { bun: ["bun"], deno: ["deno", "run", "-A"] };
  const [command, ...args] = runtimes[manager] ?? [process.execPath];
  const app = await run(command, [...args, "app.js"], dir, false);
  return app;
}

try {
  for (const manager of managers) {
    fetched.clear();
    const app = await install(manager, []);
    check(
      app.code === 0 && app.output.trim() === "works",
      `${manager}: ${app.output}`,
    );
    check(fetched.size === 2 * (1 + addOns.length), `${manager} fetched ${[...fetched].join(", ")}`);
    for (const name of fetched)
      check(!packages.get(name).empty, `${manager} chose ${name}`);
    console.log(`${manager}: ok, fetched ${[...fetched].join(" and ")}`);
  }
  // Without the platform package the error has to name it and the way out.
  const app = await install("npm", ["--omit=optional"]);
  const [platform] = [...fetched].filter((name) =>
    /^@everruns\/bashkit-(linux|darwin|win32)-/.test(name),
  );
  check(app.code !== 0, "bashkit loaded without its platform package");
  check(app.output.includes(`needs the package ${platform}`), app.output);
  console.log("npm --omit=optional: ok, the error names the package");
} finally {
  server.close();
  server.closeAllConnections?.();
  rmSync(work, { recursive: true, force: true, maxRetries: 5 });
}
