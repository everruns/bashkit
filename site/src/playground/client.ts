// Playground runtime: xterm.js wired to the `Terminal` of @everruns/bashkit-wasm.
//
// Decisions:
// - Loaded only by /playground through a dynamic import, so xterm.js and the
//   WebAssembly module never touch any other page's load.
// - The session is pull-driven: after each keystroke batch we await
//   `runUntilIdle()` and flush `takeOutput()` into xterm. While a command
//   runs, output is flushed every animation frame so `sleep` loops stream.
// - The prompt carries invisible marks (OSC 133, as terminals use for shell
//   integration). They tell a waiting shell from a program that wants input,
//   which the agent has to know, and let us redraw the prompt after our own text.

import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { initBashkit, Terminal } from "@everruns/bashkit-wasm";
import { runAgent } from "./agent";
import { commands } from "./commands";
import { addBinaryFiles, FILES } from "./examples";
import { DEFAULT_MODEL, setApiKey } from "./openrouter";

export interface Playground {
  /** Type a command as if the user entered it. */
  run(command: string): void;
  focus(): void;
}

const THEME = {
  background: "#0d1117",
  foreground: "#d1d5db",
  cursor: "#d4a43a",
  selectionBackground: "#264f78",
  black: "#484f58",
  red: "#ff7b72",
  green: "#3fb950",
  yellow: "#d29922",
  blue: "#58a6ff",
  magenta: "#bc8cff",
  cyan: "#39c5cf",
  white: "#b1bac4",
  brightBlack: "#6e7681",
  brightRed: "#ffa198",
  brightGreen: "#56d364",
  brightYellow: "#e3b341",
  brightBlue: "#79c0ff",
  brightMagenta: "#d2a8ff",
  brightCyan: "#56d4dd",
  brightWhite: "#f0f6fc",
};

const PROMPT_START = "\x1b]133;A\x07";
const PROMPT_END = "\x1b]133;B\x07";
const PS1 =
  `\\[${PROMPT_START}\\]\\[\\e[1;32m\\]\\u@\\h\\[\\e[0m\\]:` +
  `\\[\\e[1;34m\\]\\w\\[\\e[0m\\]\\$ \\[${PROMPT_END}\\]`;

const BANNER =
  "\x1b[1;32mbashkit\x1b[0m \x1b[2msandboxed bash, running in your browser\x1b[0m\r\n" +
  "Start with \x1b[1mcat README.md\x1b[0m or a command below.\r\n\r\n";

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Remove escape sequences, so the model reads plain text. */
export const plain = (text: string) =>
  text
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
    .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "")
    .replace(/\x1b[@-Z\\-_()][0-9A-B]?/g, "")
    .replace(/\r\n/g, "\n");

/** Text from a model or a file must not move the cursor or change the title. */
const printable = (text: string) => text.replace(/[\x00-\x09\x0b-\x1f\x7f-\x9f]/g, " ");

export async function startPlayground(mount: HTMLElement): Promise<Playground> {
  await initBashkit();

  const xterm = new XTerm({
    theme: THEME,
    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace',
    fontSize: 14,
    cursorBlink: true,
    convertEol: false,
    scrollback: 5000,
  });
  const fit = new FitAddon();
  xterm.loadAddon(fit);
  mount.replaceChildren();
  xterm.open(mount);
  fit.fit();
  xterm.write(BANNER);

  let session = await newSession();
  let agent: AbortController | null = null;
  let interrupt = new AbortController();

  async function newSession() {
    const term: Terminal = new Terminal({
      username: "user",
      hostname: "bashkit",
      cwd: "/home/user",
      env: { HOME: "/home/user", PS1 },
      files: FILES,
      // Model calls take longer than the default 30 seconds.
      timeoutMs: 180_000,
      rows: xterm.rows,
      cols: xterm.cols,
      customBuiltins: commands({
        askKey: () => {
          keyWanted = true;
        },
        signal: () => interrupt.signal,
        startAgent: (task, model) => {
          pendingAgent = { task, model };
        },
      }),
    });
    await addBinaryFiles(term.fs());
    return {
      term,
      decoder: new TextDecoder(),
      running: null as Promise<void> | null,
      again: false,
      exited: false,
      /** Output since the last command, for the agent. */
      captured: "",
      prompt: "",
      cwd: "~",
      atPrompt: false,
    };
  }

  let keyWanted = false;
  /** What was typed of a key so far; null when no key is being entered. */
  let typedKey: string | null = null;
  let pendingAgent: { task: string; model?: string } | null = null;

  function flush(s: typeof session) {
    const bytes = s.term.takeOutput();
    if (bytes.length === 0) return;
    if (s !== session) return;
    xterm.write(bytes);
    s.captured += s.decoder.decode(bytes, { stream: true });
    // Bounded, but enough for the agent's clipped view of both ends.
    if (s.captured.length > 200_000) {
      s.captured = s.captured.slice(0, 50_000) + s.captured.slice(-100_000);
    }
    s.atPrompt = s.captured.endsWith(PROMPT_END);
    if (s.atPrompt) {
      s.prompt = s.captured.slice(s.captured.lastIndexOf(PROMPT_START));
      s.cwd = /:(.*)\$ $/.exec(plain(s.prompt))?.[1] ?? s.cwd;
    }
  }

  /** Run the session until it waits for input. Safe to call at any time. */
  function pump(s = session): Promise<void> {
    if (s.running) {
      s.again = true;
      return s.running;
    }
    s.running = (async () => {
      let frame = 0;
      const tick = () => {
        flush(s);
        frame = requestAnimationFrame(tick);
      };
      frame = requestAnimationFrame(tick);
      try {
        do {
          s.again = false;
          const status = await s.term.runUntilIdle();
          if (status.status === "exited") {
            s.exited = true;
            flush(s);
            if (s === session) {
              xterm.write(
                `\r\n\x1b[2m[shell exited with code ${status.exitCode}; press Enter to start again]\x1b[0m\r\n`,
              );
            }
            break;
          }
        } while (s.again);
      } finally {
        cancelAnimationFrame(frame);
        flush(s);
        s.running = null;
      }
    })();
    return s.running;
  }

  /**
   * Keystrokes of `llm keys set`. They never reach the session, so the key is
   * in no history, variable or file that a command could read.
   */
  function enterKey(data: string) {
    for (const char of data) {
      if (char === "\x03") {
        typedKey = null;
        return printAbove(session, "Enter key: ^C");
      }
      if (char === "\r" || char === "\n") {
        const key = typedKey?.trim();
        typedKey = null;
        if (key) setApiKey(key);
        return printAbove(session, key ? "Key saved in this tab. Try: llm hello" : "No key given.");
      }
      if (char === "\x7f") typedKey = typedKey!.slice(0, -1);
      else if (char > " " && char <= "~") typedKey += char;
    }
  }

  /** After a command of the visitor: start what `llm keys set` or `agent` asked for. */
  async function settle(s = session) {
    await pump(s);
    if (s !== session || s.exited || !s.atPrompt) return;
    if (keyWanted) {
      keyWanted = false;
      typedKey = "";
      xterm.write("\r\x1b[KEnter key: ");
    } else if (pendingAgent && !agent) {
      const { task, model } = pendingAgent;
      pendingAgent = null;
      void launch(task, model);
    }
  }

  function stop() {
    interrupt.abort();
    interrupt = new AbortController();
    agent?.abort();
    pendingAgent = null;
    if (!session.exited) session.term.send("\x03");
    void settle();
  }

  async function reset() {
    agent?.abort();
    interrupt.abort();
    interrupt = new AbortController();
    pendingAgent = null;
    session.exited = true;
    session = await newSession();
    xterm.reset();
    xterm.write(BANNER);
    await settle();
  }

  xterm.onData((data) => {
    if (typedKey !== null) {
      // Escape sequences (arrows, bracketed paste) are not part of a key.
      return enterKey(data.replace(/\x1b\[[0-?]*[@-~]/g, ""));
    }
    if (data.includes("\x03")) return stop();
    // The agent has the keyboard until it is done or stopped.
    if (agent) return;
    if (session.exited) {
      if (data.includes("\r")) void reset();
      return;
    }
    session.term.send(data);
    void settle();
  });
  xterm.onResize(({ rows, cols }) => {
    if (session.exited) return;
    session.term.resize(rows, cols);
    void pump();
  });

  /** Print our own text where the prompt is, then draw the prompt again. */
  function printAbove(s: typeof session, text: string) {
    if (s !== session) return;
    xterm.write(`\r\x1b[K${text}\r\n${s.exited ? "" : s.prompt}`);
  }

  async function launch(task: string, model = DEFAULT_MODEL) {
    const s = session;
    const controller = new AbortController();
    const { signal } = controller;
    agent = controller;
    let script = 0;

    async function type(line: string) {
      const delay = Math.min(14, 700 / line.length);
      let owed = 0;
      for (const char of line) {
        if (signal.aborted) return;
        s.term.send(char);
        owed += delay;
        if (owed >= 14) {
          void pump(s);
          await pause(owed);
          owed = 0;
        }
      }
      await pump(s);
    }

    async function run(command: string): Promise<string> {
      let line = command;
      // The shell's line editor takes one line. A script goes to a file, shown
      // here and run in the same session, so its cd and variables stay.
      if (/[\x00-\x1f\x7f]/.test(command)) {
        const path = `/tmp/agent-${++script}.sh`;
        s.term.fs().writeFile(path, `${command}\n`);
        const shown = command.split("\n").map((l) => `\x1b[36m  ${printable(l.replace(/\t/g, "    "))}\x1b[0m`);
        printAbove(s, shown.join("\r\n"));
        line = `source ${path}`;
      }
      await type(line);
      if (signal.aborted) return "";
      s.captured = "";
      s.term.send("\r");
      await pump(s);
      if (s.exited) {
        controller.abort();
        return "";
      }
      let output = plain(s.captured);
      if (!s.atPrompt && !signal.aborted) {
        output += "\n[The program waited for input and was stopped.]";
        // Ctrl-C ends `read` and unfinished commands, the others less and vi.
        for (const keys of ["\x03", "q", "\x1b:q!\r"]) {
          if (s.atPrompt) break;
          s.term.send(keys);
          await pump(s);
        }
      } else {
        output = output.slice(0, output.length - plain(s.prompt).length);
      }
      return output.trim();
    }

    try {
      if (!s.atPrompt) throw new Error("finish or stop the running program first");
      s.term.send("\x15");
      await pump(s);
      printAbove(s, `\x1b[1;33m✦ agent\x1b[0m \x1b[1m${printable(task)}\x1b[0m`);
      await runAgent(
        {
          run,
          thinking: (on) => {
            if (s !== session || s.exited) return;
            xterm.write(on ? "\r\x1b[K\x1b[33m✦\x1b[0m \x1b[2mthinking…\x1b[0m" : `\r\x1b[K${s.prompt}`);
          },
          say: (text, tone) => {
            const color = { note: "\x1b[2m", answer: "\x1b[1m", error: "\x1b[31m" }[tone];
            const body = printable(text.replace(/\n+/g, " "));
            printAbove(s, `\x1b[33m✦\x1b[0m ${color}${body}\x1b[0m`);
          },
        },
        { task, cwd: s.cwd, model, signal },
      );
    } catch (err) {
      const text = signal.aborted ? "stopped" : err instanceof Error ? err.message : String(err);
      printAbove(s, `\x1b[33m✦\x1b[0m \x1b[31m${printable(text)}\x1b[0m`);
    } finally {
      if (agent === controller) agent = null;
    }
  }

  const observer = new ResizeObserver(() => fit.fit());
  observer.observe(mount);
  await settle();

  return {
    run(command) {
      if (agent || typedKey !== null || session.exited) return;
      // Ctrl-U clears whatever is half-typed on the prompt first.
      session.term.send(`\x15${command}\r`);
      void settle();
    },
    focus: () => xterm.focus(),
  };
}
