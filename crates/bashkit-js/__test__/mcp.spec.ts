import test from "ava";
import { Bash, BashTool, type McpMountConfig } from "../wrapper.js";

// ============================================================================
// mcp option — MCP servers mounted as files (openai/mcpfs interface)
// ============================================================================

const TOOL = {
  name: "do_stuff",
  description: "Return the arguments",
  inputSchema: {
    type: "object",
    properties: { foo: { type: "integer" } },
  },
};

/** Minimal in-process MCP server: one tool, one resource. */
function server() {
  const methods: string[] = [];
  const request = async (method: string, params: any): Promise<unknown> => {
    methods.push(method);
    switch (method) {
      case "initialize":
        return {
          protocolVersion: "2025-11-25",
          capabilities: { tools: {}, resources: {} },
        };
      case "tools/list":
        return { tools: [TOOL] };
      case "resources/list":
        return { resources: [{ uri: "memo://notes/today", name: "today" }] };
      case "resources/read":
        return { contents: [{ uri: params.uri, text: "hello\n" }] };
      case "tools/call":
        if (params.arguments?.foo === 13) {
          throw Object.assign(new Error("unlucky"), { code: -32000 });
        }
        return { content: [], structuredContent: params.arguments };
      default:
        throw Object.assign(new Error(`no ${method}`), { code: -32601 });
    }
  };
  return { methods, request };
}

function mount(
  request: (method: string, params: unknown) => unknown,
  single = true,
): McpMountConfig[] {
  return [{ path: "/mcp", single, servers: [{ name: "demo", request }] }];
}

test("mcp: tools, resources and search over a request server", async (t) => {
  const s = server();
  const bash = new Bash({ mcp: mount(s.request) });
  t.deepEqual(s.methods, []); // nothing connects at construction
  const r = await bash.execute("/mcp/tools/do_stuff --foo 7");
  t.is(r.stdout, '{"foo":7}\n', r.stderr);
  t.is(
    (await bash.execute("cat /mcp/resources/memo/notes/today")).stdout,
    "hello\n",
  );
  t.is(
    (await bash.execute("/mcp/search --tools arguments")).stdout,
    "tools/do_stuff\n",
  );
});

test("mcp: callback errors become exit 1 with the message", async (t) => {
  const bash = new Bash({ mcp: mount(server().request) });
  const r = await bash.execute("/mcp/tools/do_stuff --foo 13");
  t.is(r.exitCode, 1);
  t.true(r.stdout.includes("unlucky"), r.stdout);
});

test("mcp: multi-server layout survives reset", async (t) => {
  const bash = new Bash({ mcp: mount(server().request, false) });
  t.deepEqual(
    (await bash.execute("ls /mcp")).stdout.split(/\s+/).filter(Boolean),
    ["demo", "resources", "search", "tools"],
  );
  bash.reset();
  t.is(
    (await bash.execute("/mcp/demo/tools/do_stuff --foo 1")).stdout,
    '{"foo":1}\n',
  );
});

test("mcp: executeSync cannot wait on a request callback", (t) => {
  const bash = new Bash({ mcp: mount(server().request) });
  const r = bash.executeSync("ls /mcp/tools");
  t.not(r.exitCode, 0);
  t.true(r.stderr.includes("execute()"), r.stderr);
});

test("mcp: BashTool prompt names the mount and executes", async (t) => {
  const tool = new BashTool({ mcp: mount(server().request) });
  t.true(tool.systemPrompt().includes("mounted at /mcp"));
  t.is(
    (await tool.execute("/mcp/tools/do_stuff --foo 2")).stdout,
    '{"foo":2}\n',
  );
});

test("mcp: url servers go through the allowlist and hide credentials", async (t) => {
  const bash = new Bash({
    mcp: [
      {
        path: "/mcp",
        servers: [
          { name: "x", url: "https://mcp.example.invalid/mcp", bearer: "tok" },
        ],
      },
    ],
  });
  const r = await bash.execute("ls /mcp");
  t.not(r.exitCode, 0);
  t.false((await bash.execute("env")).stdout.includes("tok"));
});

const INVALID: Array<[string, unknown]> = [
  ["no path", [{ servers: [{ name: "a", url: "https://x" }] }]],
  [
    "relative path",
    [{ path: "mcp", servers: [{ name: "a", url: "https://x" }] }],
  ],
  ["empty servers", [{ path: "/mcp", servers: [] }]],
  [
    "both url and request",
    [
      {
        path: "/mcp",
        servers: [{ name: "a", url: "https://x", request: () => ({}) }],
      },
    ],
  ],
  ["neither", [{ path: "/mcp", servers: [{ name: "a" }] }]],
  [
    "bad name",
    [{ path: "/mcp", servers: [{ name: "a/b", url: "https://x" }] }],
  ],
  [
    "bearer on request",
    [
      {
        path: "/mcp",
        servers: [{ name: "a", request: () => ({}), bearer: "t" }],
      },
    ],
  ],
  [
    "unknown key",
    [{ path: "/mcp", servers: [{ name: "a", url: "https://x", token: "t" }] }],
  ],
  [
    "single with two",
    [
      {
        path: "/mcp",
        single: true,
        servers: [
          { name: "a", url: "https://x" },
          { name: "b", url: "https://y" },
        ],
      },
    ],
  ],
  [
    "non-http url",
    [{ path: "/mcp", servers: [{ name: "a", url: "file:///etc" }] }],
  ],
];

for (const [label, mcp] of INVALID) {
  test(`mcp: rejects ${label}`, (t) => {
    t.throws(() => new Bash({ mcp: mcp as McpMountConfig[] }));
  });
}

test("mcp: toolTimeoutMs bounds a tool call", async (t) => {
  const s = server();
  const delay = (ms: number) => async (method: string, params: unknown) => {
    if (method === "tools/call") await new Promise((r) => setTimeout(r, ms));
    return s.request(method, params);
  };
  const [slow] = mount(delay(1_500));
  const cut = new Bash({ mcp: [{ ...slow, toolTimeoutMs: 100 }] });
  const r = await cut.execute("/mcp/tools/do_stuff --foo 7");
  t.is(r.exitCode, 1);
  t.true(r.stdout.includes("request timed out"), r.stdout);

  // Longer than the 5 s default.
  const [slower] = mount(delay(5_500));
  const patient = new Bash({ mcp: [{ ...slower, toolTimeoutMs: 20_000 }] });
  const ok = await patient.execute("/mcp/tools/do_stuff --foo 7");
  t.is(ok.stdout, '{"foo":7}\n', ok.stderr);
});

test("mcp: timeouts must be positive integers", (t) => {
  const [m] = mount(server().request);
  for (const bad of [0, -1, 1.5, NaN]) {
    t.throws(() => new Bash({ mcp: [{ ...m, toolTimeoutMs: bad }] }), {
      message: /toolTimeoutMs/,
    });
    t.throws(() => new Bash({ mcp: [{ ...m, resourceTimeoutMs: bad }] }), {
      message: /resourceTimeoutMs/,
    });
  }
});
