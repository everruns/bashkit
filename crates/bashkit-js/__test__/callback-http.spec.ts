// `ctx.http`: command callbacks use the shell's HTTP client and its allowlist.
// Mirrors crates/bashkit-python/tests/test_callback_http.py.

import test from "ava";
import { createServer } from "node:http";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { Bash, BashTool, type ShellHttpClient } from "../wrapper.js";

let server: Server;
let url: string;

test.before(async () => {
  server = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) body += chunk;
    if (request.url === "/slow")
      await new Promise((resolve) => setTimeout(resolve, 3000));
    if (request.url === "/redirect") {
      response.writeHead(302, { location: "http://not-allowed.example/" });
      response.end();
      return;
    }
    if (request.url === "/empty") {
      response.writeHead(204);
      response.end();
      return;
    }
    response.writeHead(request.url === "/missing" ? 404 : 200, {
      "content-type": "application/json",
    });
    response.end(
      JSON.stringify({
        method: request.method,
        path: request.url,
        auth: request.headers.authorization ?? null,
        type: request.headers["content-type"] ?? null,
        x: request.headers["x-test"] ?? null,
        body,
      }),
    );
  });
  await new Promise<void>((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve()),
  );
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
test.after.always(() => {
  server.closeAllConnections();
  server.close();
});

const network = (extra = {}) => ({
  allow: [url],
  blockPrivateIps: false,
  ...extra,
});

for (const Shell of [Bash, BashTool]) {
  test(`${Shell.name}: request with headers and body`, async (t) => {
    const bash = new Shell({
      network: network(),
      customBuiltins: {
        call: async (ctx) => {
          const reply = await ctx.http!.fetch(`${url}/a`, {
            method: "post",
            headers: { "X-Test": "1" },
            body: new URLSearchParams({ q: "hi" }),
          });
          t.true(reply.ok);
          t.is(reply.headers.get("content-type"), "application/json");
          return reply.text();
        },
      },
    });
    const result = await bash.execute("call");
    t.is(result.exitCode, 0, result.stderr);
    const seen = JSON.parse(result.stdout);
    t.like(seen, { method: "POST", x: "1", body: "q=hi" });
    t.regex(seen.type, /form-urlencoded/);
  });
}

test("status and empty replies are not errors", async (t) => {
  const bash = new Bash({
    network: network(),
    customBuiltins: {
      call: async (ctx) => {
        const missing = await ctx.http!.fetch(new URL(`${url}/missing`));
        const empty = await ctx.http!.fetch(`${url}/empty`);
        return `${missing.status} ${empty.status} ${await empty.text()}.`;
      },
    },
  });
  t.is((await bash.execute("call")).stdout, "404 204 .");
});

test("no network, no client", async (t) => {
  const bash = new Bash({
    customBuiltins: { call: (ctx) => String(ctx.http) },
  });
  t.is((await bash.execute("call")).stdout, "null");
});

test("the allowlist applies, also after a redirect", async (t) => {
  const bash = new Bash({
    network: network(),
    customBuiltins: {
      call: async (ctx) => {
        await t.throwsAsync(ctx.http!.fetch("http://not-allowed.example/"), {
          code: "EACCES",
        });
        const reply = await ctx.http!.fetch(`${url}/redirect`);
        t.is(reply.status, 302);
        await t.throwsAsync(
          ctx.http!.fetch(reply.headers.get("location")!),
          { code: "EACCES" },
        );
        await t.throwsAsync(ctx.http!.fetch(url, { method: "BREW" }), {
          message: /unsupported HTTP method/,
        });
        return "ok";
      },
    },
  });
  const result = await bash.execute("call");
  t.is(result.stdout, "ok", result.stderr);
});

test("private addresses are refused by default", async (t) => {
  const bash = new Bash({
    network: { allow: [url] },
    customBuiltins: {
      call: async (ctx) => {
        await t.throwsAsync(ctx.http!.fetch(url), { code: "EACCES" });
        return "ok";
      },
    },
  });
  t.is((await bash.execute("call")).stdout, "ok");
});

test("credentials are injected", async (t) => {
  const bash = new Bash({
    network: network({
      credentials: [{ pattern: url, kind: "bearer", token: "secret" }],
    }),
    customBuiltins: {
      call: async (ctx) =>
        ((await (await ctx.http!.fetch(url)).json()) as { auth: string }).auth,
    },
  });
  const result = await bash.execute("call");
  t.is(result.stdout, "Bearer secret", result.stderr);
});

test("a signal and a timeout end a request", async (t) => {
  const bash = new Bash({
    network: network(),
    timeoutMs: 1000,
    customBuiltins: {
      call: async (ctx) => {
        await t.throwsAsync(
          ctx.http!.fetch(`${url}/slow`, { signal: AbortSignal.timeout(100) }),
          { instanceOf: DOMException, name: "TimeoutError" },
        );
        await ctx.http!.fetch(`${url}/slow`);
        return "late";
      },
    },
  });
  const start = performance.now();
  t.is((await bash.execute("call")).exitCode, 124);
  t.true(performance.now() - start < 2500);
});

test("the client ends with the execution", async (t) => {
  let kept: ShellHttpClient | null = null;
  const bash = new Bash({
    network: network(),
    customBuiltins: {
      call: (ctx) => {
        kept = ctx.http;
        return "";
      },
    },
  });
  await bash.execute("call");
  await t.throwsAsync(kept!.fetch(url));
});

test("a live command has the client", async (t) => {
  const bash = new Bash({
    network: network(),
    commands: {
      call: async (ctx) => {
        const replies = await Promise.all(
          Array.from({ length: 20 }, (_, n) => ctx.http!.fetch(`${url}/${n}`)),
        );
        for (const reply of replies)
          await ctx.stdout.write(
            new TextEncoder().encode(
              `${((await reply.json()) as { path: string }).path} `,
            ),
          );
        return 0;
      },
    },
  });
  const result = await bash.execute("curl -s " + url + " >/dev/null; call | wc -w");
  t.is(result.stdout.trim(), "20", result.stderr);
});

test("Bash.fromSnapshot keeps the commands option", async (t) => {
  const commands = {
    hi: async (ctx: { stdout: { write(b: Uint8Array): Promise<void> } }) => {
      await ctx.stdout.write(new TextEncoder().encode("hi"));
      return 0;
    },
  };
  const data = new Bash().snapshot();
  t.is(
    (await Bash.fromSnapshot(data, {}, { commands }).execute("hi")).stdout,
    "hi",
  );
});

test("commands refuses other values", (t) => {
  const callback = async () => 0;
  t.throws(() => new Bash({ commands: [callback] as never }), {
    message: /markkit\(\)/,
  });
  t.throws(() => new Bash({ commands: [{}] as never }), {
    message: /add-on package/,
  });
  t.throws(
    () => new Bash({ commands: [{ name: "x", external: {} }] }),
    { message: /add-on package/ },
  );
});
