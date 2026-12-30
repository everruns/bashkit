// The add-on packages with the bashkit package. Build crates/bashkit-js and
// contrib/*/node first; ADD_ONS="markkit fetchkit" picks some of them.
//
//   node --test contrib/tests/add-ons.test.mjs

import assert from "node:assert/strict";
import { createServer } from "node:http";
import { after, before, test } from "node:test";
import { Bash, BashTool } from "../../crates/bashkit-js/wrapper.js";

const picked = (process.env.ADD_ONS ?? "markkit fetchkit llm").split(" ");
const addOns = {};
for (const name of picked)
  addOns[name] = (await import(`../${name}/node/index.js`))[name];

const asked = [];
const server = createServer(async (request, response) => {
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
});

const network = () => ({ allow: [url], blockPrivateIps: false });

for (const name of picked.filter((name) => name !== "llm")) {
  test(`${name} is on where it is passed`, () => {
    const commands = [addOns[name]()];
    assert.equal(commands[0].name, name);
    const script = `${name} --version`;
    assert.equal(new Bash().executeSync(script).exitCode, 127);
    assert.equal(new Bash({ commands }).executeSync(script).exitCode, 0);
    assert.match(new BashTool({ commands }).help(), new RegExp(`- ${name}: `));
  });
}

test("markkit", { skip: !addOns.markkit }, async () => {
  const bash = new Bash({ commands: [addOns.markkit()], network: network() });
  const result = bash.executeSync("echo '<h1>Hi</h1>' | markkit extract -");
  assert.equal(result.stdout, "# Hi\n");
  const page = await bash.execute(`markkit extract ${url}/page`);
  assert.match(page.stdout, /# Title/);
  const denied = await bash.execute("markkit extract http://not-allowed.example/");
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
