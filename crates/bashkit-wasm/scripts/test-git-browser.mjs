// The /git bundle in real Chromium, on the page and in a module worker, served
// without isolation headers: the browser's clock, random numbers and stack.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFileSync, existsSync } from "node:fs";
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright");
const base = new URL("../pkg/git/", import.meta.url);
const files = new Map(
  ["index.js", "runtime-functions.js", "bashkit_wasm.js", "bashkit_wasm_bg.wasm"]
    .filter((name) => existsSync(new URL(name, base)))
    .map((name) => [`/${name}`, readFileSync(new URL(name, base))]),
);
const script = `cd /tmp && git init -q -b main r && cd r && git config maintenance.auto false
seq 1 200 > a; git add a; git commit -qm one
git checkout -q -b side; sed -i s/^5$/FIVE/ a; git commit -qam side
git checkout -q main; sed -i s/^150$/x/ a; git commit -qam two
git merge -q --no-edit side; git checkout -q side; sed -i s/^90$/y/ a; git commit -qam more; git rebase -q main
git clone -q . ../c; cd ../c; git log --format=%s; git fsck --no-dangling; git diff HEAD~1 --stat
[ $(( $(date +%s) - $(git log -1 --format=%ct) )) -lt 60 ] && echo now`;
const want = "Auto-merging a\nmore\nMerge branch 'side'\ntwo\nside\none\n a | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\nnow\n";
const run = `const { Bash, initBashkit } = await import("/index.js");
await initBashkit();
const git = { author: { name: "A", email: "a@example.com" } };
const { stdout, stderr } = await new Bash({ git }).execute(${JSON.stringify(script)});
const sync = new Bash({ git }).executeSync(${JSON.stringify(script)});`;
const pages = {
  "/": ["text/html", "<!doctype html><title>git</title>"],
  "/page.mjs": ["text/javascript", `${run} export default [stdout, stderr, sync.stdout];`],
  "/worker.mjs": ["text/javascript", `${run} postMessage([stdout, stderr, sync.stdout]);`],
};
const server = createServer((req, res) => {
  const type = req.url.endsWith(".wasm") ? "application/wasm" : "text/javascript";
  const [kind, body] = pages[req.url] ?? [type, files.get(req.url)];
  if (!body) return res.writeHead(404).end();
  res.writeHead(200, { "Content-Type": kind }).end(body);
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const executablePath =
  process.env.CHROME_EXECUTABLE ??
  process.env.BASHKIT_CHROMIUM ??
  ["/usr/bin/chromium", "/usr/bin/google-chrome"].find(existsSync);
let browser;
try {
  browser = await chromium.launch({ executablePath, headless: true });
  const page = await browser.newPage();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  const seen = await page.evaluate(async () => ({
    page: (await import("/page.mjs")).default,
    worker: await new Promise((resolve, reject) => {
      const worker = new Worker("/worker.mjs", { type: "module" });
      worker.onmessage = (event) => resolve(event.data);
      worker.onerror = (event) => reject(new Error(event.message));
    }),
  }));
  for (const [place, result] of Object.entries(seen)) assert.deepEqual(result, [want, "", want], place);
  console.log(`git works on the page and in a worker, Chromium ${browser.version()}`);
} finally {
  await browser?.close();
  server.close();
}
