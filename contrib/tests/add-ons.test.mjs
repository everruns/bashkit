// The add-on packages with the bashkit package. Build crates/bashkit-js and
// contrib/*/node first; ADD_ONS="markkit fetchkit" picks some of them.
//
//   node --test contrib/tests/add-ons.test.mjs

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { Bash, BashTool } from "../../crates/bashkit-js/wrapper.js";

const picked = (process.env.ADD_ONS ?? "markkit fetchkit git llm").split(" ");
const addOns = {};
for (const name of picked)
  addOns[name] = (await import(`../${name}/node/index.js`))[name];

const repositories = mkdtempSync(join(tmpdir(), "bashkit-git-"));

/** Repositories below `repositories`, through git's own CGI program. */
async function gitServer(request, response) {
  const parts = [];
  for await (const part of request) parts.push(part);
  const input = Buffer.concat(parts);
  const [path, query = ""] = request.url.slice("/git".length).split("?");
  const { stdout } = spawnSync("git", ["http-backend"], {
    input,
    maxBuffer: 1 << 26,
    env: {
      ...process.env,
      GIT_PROJECT_ROOT: repositories,
      GIT_HTTP_EXPORT_ALL: "1",
      PATH_INFO: path,
      QUERY_STRING: query,
      REQUEST_METHOD: request.method,
      CONTENT_TYPE: request.headers["content-type"] ?? "",
      CONTENT_LENGTH: String(input.length),
      HTTP_CONTENT_ENCODING: request.headers["content-encoding"] ?? "",
      GIT_PROTOCOL: request.headers["git-protocol"] ?? "",
      REMOTE_USER: "tester",
      REMOTE_ADDR: "127.0.0.1",
    },
  });
  const end = stdout.indexOf("\r\n\r\n");
  for (const line of stdout.toString("latin1", 0, end).split("\r\n")) {
    const [name, value] = line.split(": ");
    if (name === "Status") response.statusCode = parseInt(value);
    else response.setHeader(name, value);
  }
  response.end(stdout.subarray(end + 4));
}

const asked = [];
const server = createServer(async (request, response) => {
  if (request.url.startsWith("/git/")) return gitServer(request, response);
  if (request.method !== "POST") {
    response.setHeader("content-type", "text/html");
    response.end("<html><body><main><h1>Title</h1><p>Some text.</p></main></body></html>");
    return;
  }
  let body = "";
  for await (const chunk of request) body += chunk;
  asked.push([request.headers.authorization, body]);
  const { model } = JSON.parse(body);
  response.setHeader("content-type", "text/event-stream");
  const event = (data) => response.write(`data: ${JSON.stringify(data)}\n\n`);
  event({ type: "response.output_text.delta", delta: "four" });
  event({
    type: "response.completed",
    sequence_number: 2,
    response: {
      id: "x",
      object: "response",
      created_at: 0,
      model,
      status: "completed",
      output: [],
      usage: { input_tokens: 7, output_tokens: 3, total_tokens: 10, cost: 0.5 },
    },
  });
  response.end();
});
let url;
before(async () => {
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  url = `http://127.0.0.1:${server.address().port}`;
});
after(() => {
  server.closeAllConnections();
  server.close();
  rmSync(repositories, { recursive: true, force: true });
});

const network = () => ({ allow: [url], blockPrivateIps: false });

for (const addOn of picked.filter((name) => name !== "llm")) {
  const name = addOn === "markkit" ? "mk" : addOn;
  test(`${name} is on where it is passed`, () => {
    const commands = [addOns[addOn]()];
    assert.equal(commands[0].name, name);
    const script = `${name} --version`;
    assert.equal(new Bash().executeSync(script).exitCode, 127);
    assert.equal(new Bash({ commands }).executeSync(script).exitCode, 0);
    assert.match(new BashTool({ commands }).help(), new RegExp(`- ${name}: `));
  });
}

test("markkit", { skip: !addOns.markkit }, async () => {
  const bash = new Bash({ commands: [addOns.markkit()], network: network() });
  const result = bash.executeSync("echo '<h1>Hi</h1>' | mk extract -");
  assert.equal(result.stdout, "# Hi\n");
  const page = await bash.execute(`mk extract ${url}/page`);
  assert.match(page.stdout, /# Title/);
  const denied = await bash.execute("mk extract http://not-allowed.example/");
  assert.notEqual(denied.exitCode, 0);
  assert.match(denied.stderr, /access denied/);
});

test("fetchkit", { skip: !addOns.fetchkit }, async () => {
  const bash = new Bash({ commands: [addOns.fetchkit()], network: network() });
  const page = await bash.execute(`fetchkit fetch ${url}/page`);
  assert.match(page.stdout, /Some text\./);
  const denied = await bash.execute("fetchkit fetch http://not-allowed.example/");
  assert.match(denied.stderr, /access denied/);
});

/** Git itself, on the host. */
const realGit = (folder, ...args) => {
  const who = ["user.name=Real", "user.email=real@example.com", "core.autocrlf=false"];
  const options = who.flatMap((option) => ["-c", option]);
  return execFileSync("git", [...options, ...args], { cwd: folder, encoding: "utf8" });
};

test("git: what it pushes, git itself accepts and reads", { skip: !addOns.git }, async () => {
  realGit(repositories, "init", "-q", "-b", "main", "work");
  const work = join(repositories, "work");
  writeFileSync(join(work, "a.txt"), Array.from({ length: 40 }, (_, n) => `${n + 1}\n`).join(""));
  realGit(work, "add", ".");
  realGit(work, "commit", "-qm", "one");
  realGit(repositories, "clone", "-q", "--bare", "work", "up.git");
  const up = join(repositories, "up.git");
  realGit(up, "config", "http.receivepack", "true");

  const author = { name: "Agent", email: "agent@example.com" };
  const bash = new Bash({ commands: [addOns.git({ author })], network: network() });
  const result = await bash.execute(`set -e; cd /tmp; git clone -q ${url}/git/up.git r; cd r
    git switch -qc side; sed -i 's/^5$/five/' a.txt; git commit -qam side
    git switch -q main; sed -i 's/^30$/thirty/' a.txt; git commit -qam two
    git merge -q --no-edit side; git push -q; git push -q origin side`);
  assert.equal(result.exitCode, 0, result.stderr);
  realGit(up, "fsck", "--strict");
  assert.equal(
    realGit(up, "log", "-1", "--format=%an <%ae>%n%s", "main"),
    "Agent <agent@example.com>\nMerge branch 'side'\n",
  );
  const merged = realGit(up, "show", "main:a.txt");
  assert.match(merged, /five\n[^]*thirty\n/);
  assert.equal(bash.readFile("/tmp/r/a.txt"), merged);
  const denied = await bash.execute("git clone http://not-allowed.example/r.git /tmp/x");
  assert.equal(denied.exitCode, 128);
  assert.match(denied.stderr, /access denied/);
});

test("git: hooks and editors run in the shell, options and limits", { skip: !addOns.git }, () => {
  const author = { name: "A", email: "a@example.com" };
  const bash = new Bash({ commands: [addOns.git({ author, maxObjectBytes: 1000, cacheBytes: 0 })] });
  const result = bash.executeSync(`cd /tmp; git init -q r; cd r; echo a > a; git add a
    printf 'echo "from an editor" > "$1"\\n' > /tmp/edit
    printf '#!/bin/bash\\necho "hook in $PWD"\\n' > .git/hooks/post-commit; chmod +x .git/hooks/post-commit
    GIT_EDITOR="bash /tmp/edit" git commit -q; git log --format=%s`);
  assert.equal(result.stdout + result.stderr, "from an editor\nhook in /tmp/r\n");
  const large = bash.executeSync("head -c 5000 /dev/zero > b; git add b");
  assert.equal(large.exitCode, 128);
  assert.match(large.stderr, /1000/);
  assert.throws(() => addOns.git({ nope: 1 }), /unknown option nope/);
  assert.throws(() => addOns.git({ author: { name: "A" } }), /a name and an email/);
  assert.throws(() => addOns.git({ cacheBytes: -1 }), /cacheBytes must be/);
});

test("llm", { skip: !addOns.llm }, async () => {
  const command = addOns.llm({
    openrouterKey: "secret",
    baseUrls: { openrouter: `${url}/v1` },
    defaultModel: "openai/gpt-6-luna",
    maxCalls: 2,
  });
  const bash = new Bash({ commands: [command] });
  const result = await bash.execute("echo 2+2 | llm -s 'Only the number'");
  assert.equal(result.stdout, "four\n", result.stderr);
  assert.equal(asked[0][0], "Bearer secret");
  assert.match(asked[0][1], /2\+2/);
  assert.equal(command.callsUsed, 1);
  assert.equal(command.tokensUsed, 10);
  assert.ok(command.costUsd > 0);
  const other = new Bash({ commands: [command] });
  assert.equal((await other.execute("llm hi")).exitCode, 0);
  assert.notEqual((await other.execute("llm hi")).exitCode, 0);

  assert.throws(() => addOns.llm({}), /at least one provider/);
  assert.throws(() => addOns.llm({ openAiKey: "k" }), /unknown field `openAiKey`/);
  assert.throws(
    () => addOns.llm({ openaiKey: "k", defaultModel: "claude-haiku-4.5" }),
    /claude-haiku-4.5/,
  );
});
