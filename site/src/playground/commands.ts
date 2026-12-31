// Commands the page adds to the sandbox: `agent`, `llm`, `markkit`, `fetchkit`.
//
// Decisions:
// - Bashkit's own versions of these are native add-on packages without a
//   browser build. These are small stand-ins with the same syntax for what they
//   support. Anything else fails by name instead of being ignored.
//   Replace them when `@everruns/bashkit-wasm` ships the real ones.
// - `markkit` is the real extractor (`@everruns/markkit-wasm`), loaded on first use.
// - `fetchkit` uses the browser's `fetch`, so only sites that allow requests
//   from other origins (CORS) work. There is no proxy: an open one on our
//   domain would be abused.

import type { BuiltinRequest, BuiltinResult } from "@everruns/bashkit-wasm";
import type { Extraction, MarkkitOptions } from "@everruns/markkit-wasm";
import { apiKey, chat, DEFAULT_MODEL, modelId, MODELS, type Message } from "./openrouter";

const MAX_DOWNLOAD = 5 * 1024 * 1024;

class UsageError extends Error {}

/** Split argv into positionals and the options a command supports. */
function parse(argv: string[], flags: Record<string, string>, values: Record<string, string>) {
  const rest: string[] = [];
  const on = new Set<string>();
  const set: Record<string, string> = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--") {
      rest.push(...argv.slice(i + 1));
      break;
    }
    const [name, inline] = /^--[^=]+=/.test(arg)
      ? [arg.slice(0, arg.indexOf("=")), arg.slice(arg.indexOf("=") + 1)]
      : [arg, undefined];
    if (!arg.startsWith("-") || arg === "-") rest.push(arg);
    else if (name in flags && inline === undefined) on.add(flags[name]);
    else if (name in values) {
      const value = inline ?? argv[++i];
      if (value === undefined) throw new UsageError(`option '${name}' needs a value`);
      set[values[name]] = value;
    } else throw new UsageError(`the playground version has no option '${name}'`);
  }
  return { rest, on, set };
}

const resolve = (cwd: string, path: string) =>
  path.startsWith("/") ? path : `${cwd.replace(/\/$/, "")}/${path}`;

type Run = (ctx: BuiltinRequest) => Promise<string | BuiltinResult>;

/** Report failures the way a command does: `name: message`, exit 1 or 2. */
const command =
  (run: Run): Run =>
  async (ctx) => {
    try {
      return await run(ctx);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return {
        stderr: `${ctx.name}: ${message}\n`,
        exitCode: err instanceof UsageError ? 2 : 1,
      };
    }
  };

let markkitModule: Promise<typeof import("@everruns/markkit-wasm")> | undefined;

async function extract(
  bytes: Uint8Array,
  hint: { contentType?: string; fileName?: string },
  options: MarkkitOptions,
): Promise<Extraction> {
  markkitModule ??= import("@everruns/markkit-wasm").then(async (module) => {
    await module.initMarkkit();
    return module;
  });
  // A failed download must not break the command until the next reload.
  markkitModule.catch(() => (markkitModule = undefined));
  const { Markkit } = await markkitModule;
  const markkit = new Markkit(options);
  try {
    return markkit.extractDocument(bytes, hint);
  } finally {
    markkit.free();
  }
}

async function download(target: string, signal: AbortSignal) {
  let url: URL;
  try {
    url = new URL(target);
  } catch {
    throw new UsageError(`not a URL: ${target}`);
  }
  if (url.protocol !== "https:") throw new UsageError("only https:// URLs work in the playground");
  // github.com blocks other origins, so a repository page becomes its README,
  // which is also what the real fetchkit makes the center of its answer.
  const repo = /^\/([\w.-]+)\/([\w.-]+)\/?$/.exec(url.pathname);
  if (url.hostname === "github.com" && repo) {
    url = new URL(`https://raw.githubusercontent.com/${repo[1]}/${repo[2]}/HEAD/README.md`);
  }
  let response: Response;
  try {
    response = await fetch(url, { signal, credentials: "omit", referrerPolicy: "no-referrer" });
  } catch {
    if (signal.aborted) throw new Error("interrupted");
    throw new Error(
      `cannot fetch ${url.href}: the site is down or does not allow requests from web pages (CORS). ` +
        "GitHub repositories, raw.githubusercontent.com and bashkit.sh work.",
    );
  }
  const chunks: Uint8Array[] = [];
  let size = 0;
  const reader = response.body?.getReader();
  while (reader) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.length;
    if (size > MAX_DOWNLOAD) {
      await reader.cancel();
      throw new Error("the page is larger than 5 MB");
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.length;
  }
  return {
    url: url.href,
    status: response.status,
    contentType: response.headers.get("content-type") ?? undefined,
    bytes,
  };
}

const MARKKIT_HELP = `Extract Markdown from HTML, PDF, DOCX, spreadsheets, CSV and notebooks

Usage: markkit extract [OPTIONS] <FILE | URL | ->

Options:
      --file          Treat the source as a file (the default for paths)
      --main-content  Keep only the article of an HTML page
      --json          Print title, format, statistics and Markdown as JSON
`;

const FETCHKIT_HELP = `Fetch a URL as Markdown

Usage: fetchkit fetch [OPTIONS] <URL>

Options:
  -o, --output <md|json>  Output format [default: md]

The playground can fetch only sites that allow requests from web pages.
`;

const LLM_HELP = `Prompt a language model with your own OpenRouter key

Usage: llm [OPTIONS] [PROMPT]
       llm models
       llm keys set openrouter

Options:
  -m, --model <MODEL>   Model to use [default: ${DEFAULT_MODEL}]
  -s, --system <TEXT>   System prompt

Get a key at https://openrouter.ai/keys. It stays in this tab.

Text piped in goes before the prompt.
`;

const AGENT_HELP = `Give a task to an agent that works in this terminal

Usage: agent [-m MODEL] TASK

The model is any OpenRouter model id [default: ${DEFAULT_MODEL}]

Press Ctrl-C to stop it.
`;

const wantsHelp = (argv: string[]) => argv.length === 0 || argv[0] === "--help" || argv[0] === "-h";

export interface CommandHost {
  /** Ask for a key on the page, once the shell is back at its prompt. */
  askKey(): void;
  /** Run the agent once the shell is back at its prompt. */
  startAgent(task: string, model?: string): void;
  /** Aborts when the visitor presses Ctrl-C. */
  signal(): AbortSignal;
}

export function commands(host: CommandHost): Record<string, Run> {
  const markkit: Run = async (ctx) => {
    if (wantsHelp(ctx.argv)) return MARKKIT_HELP;
    const [sub, ...args] = ctx.argv;
    if (sub !== "extract") throw new UsageError(`the playground version has no '${sub}' command`);
    const { rest, on } = parse(
      args,
      { "--file": "file", "--main-content": "main", "--json": "json" },
      {},
    );
    if (rest.length !== 1) throw new UsageError("give one file, URL or -");
    const source = rest[0];
    const isUrl = !on.has("file") && /^https?:\/\//.test(source);
    let bytes: Uint8Array;
    let hint: { contentType?: string; fileName?: string } = {};
    let baseUrl: string | undefined;
    if (source === "-") {
      bytes = new TextEncoder().encode(ctx.stdin ?? "");
    } else if (isUrl) {
      const page = await download(source, host.signal());
      if (page.status >= 400) throw new Error(`${page.url} answered with status ${page.status}`);
      ({ bytes } = page);
      hint = { contentType: page.contentType, fileName: new URL(page.url).pathname };
      baseUrl = page.url;
    } else {
      const path = resolve(ctx.cwd, source);
      if (!ctx.fs.exists(path)) throw new Error(`${source}: No such file or directory`);
      bytes = ctx.fs.readFileBytes(path);
      hint = { fileName: source };
    }
    const doc = await extract(bytes, hint, { mainContent: on.has("main"), baseUrl });
    const { markdown, title, format, stats, warnings } = doc;
    return on.has("json")
      ? JSON.stringify({ title, format, stats, warnings, markdown }, null, 2) + "\n"
      : { stdout: markdown.replace(/\n*$/, "\n"), stderr: warnings.map((w) => `warning: ${w.detail}\n`).join("") };
  };

  const fetchkit: Run = async (ctx) => {
    if (wantsHelp(ctx.argv)) return FETCHKIT_HELP;
    const [sub, ...args] = ctx.argv;
    if (sub !== "fetch") throw new UsageError(`the playground version has no '${sub}' command`);
    const { rest, set } = parse(args, {}, { "-o": "output", "--output": "output" });
    if (rest.length !== 1) throw new UsageError("give one URL");
    const output = set.output ?? "md";
    if (output !== "md" && output !== "json") throw new UsageError(`unknown format '${output}'`);
    const page = await download(rest[0], host.signal());
    const type = page.contentType ?? "";
    // Markdown, JSON and source files are already text; HTML and documents convert.
    const content = /html|pdf|officedocument|opendocument/.test(type)
      ? (await extract(page.bytes, { contentType: type }, { mainContent: true, baseUrl: page.url })).markdown
      : new TextDecoder().decode(page.bytes);
    if (output === "json") {
      return JSON.stringify({ url: page.url, status_code: page.status, content_type: type, content }) + "\n";
    }
    const head = [
      "---",
      `url: ${JSON.stringify(page.url)}`,
      `status_code: ${page.status}`,
      ...(type ? [`source_content_type: ${JSON.stringify(type)}`] : []),
      `source_size: ${page.bytes.length}`,
      "---",
    ];
    return `${head.join("\n")}\n${content.replace(/\n*$/, "\n")}`;
  };

  const llm: Run = async (ctx) => {
    if (wantsHelp(ctx.argv) && !ctx.stdin) return LLM_HELP;
    if (ctx.argv[0] === "models") {
      return MODELS.map((id) => `${id}\n`).join("") + "Any other OpenRouter model id works too.\n";
    }
    if (ctx.argv[0] === "keys") {
      const [, sub, name = "openrouter", ...more] = ctx.argv;
      if (sub === undefined) return apiKey() ? "openrouter\n" : "No keys found\n";
      // Real llm has `keys get` too; here scripts must not read the key.
      if (sub !== "set") throw new UsageError(`the playground version has no 'keys ${sub}'`);
      if (name !== "openrouter") throw new UsageError("only openrouter keys work here");
      if (more.length > 0) {
        throw new UsageError("do not put the key on the command line. Run: llm keys set openrouter");
      }
      host.askKey();
      return "";
    }
    const { rest, set } = parse(
      ctx.argv,
      {},
      { "-m": "model", "--model": "model", "-s": "system", "--system": "system" },
    );
    const prompt = [ctx.stdin?.trimEnd(), rest.join(" ")].filter(Boolean).join("\n");
    if (!prompt) throw new UsageError("give a prompt or pipe text in");
    const messages: Message[] = [{ role: "user", content: prompt }];
    if (set.system) messages.unshift({ role: "system", content: set.system });
    const reply = await chat({ model: modelId(set.model ?? DEFAULT_MODEL), messages }, host.signal());
    return `${reply.message.content ?? ""}\n`;
  };

  const agent: Run = async (ctx) => {
    if (wantsHelp(ctx.argv)) return AGENT_HELP;
    const { rest, set } = parse(ctx.argv, {}, { "-m": "model", "--model": "model" });
    const task = rest.join(" ").trim();
    if (!task) throw new UsageError("give a task");
    host.startAgent(task, set.model && modelId(set.model));
    return "";
  };

  return {
    agent: command(agent),
    fetchkit: command(fetchkit),
    llm: command(llm),
    markkit: command(markkit),
  };
}
