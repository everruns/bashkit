// Model access with the visitor's own OpenRouter key.
//
// Decisions:
// - The site has no key and no proxy: requests go from the page straight to
//   OpenRouter, and the visitor pays.
// - The key never enters the sandbox. Scripts, files and the agent cannot read
//   it, because only the host callbacks below use it.
// - It lives in sessionStorage: it survives a reload, not a closed tab.
// - "Connect" is OpenRouter's OAuth flow with PKCE. The code in the return URL
//   is useless without the verifier, which stays in this tab. The key it asks
//   for has a small credit limit and expires; the visitor can change both.

const API = "https://openrouter.ai/api/v1";
const KEY = "bashkit.playground.openrouter-key";
const PENDING = "bashkit.playground.openrouter-login";

export const DEFAULT_MODEL = "openai/gpt-6-luna";

/** Suggestions for the model picker; any OpenRouter model id works. */
export const MODELS = [
  { id: "openai/gpt-6-luna", label: "GPT-6 Luna" },
  { id: "anthropic/claude-haiku-5.5", label: "Claude Haiku 5.5" },
  { id: "z-ai/glm-5.3:free", label: "GLM 5.3 (free)" },
];

export interface ToolCall {
  id: string;
  type: "function";
  function: { name: string; arguments: string };
}

export interface Message {
  role: "system" | "user" | "assistant" | "tool";
  content?: string | null;
  tool_calls?: ToolCall[];
  tool_call_id?: string;
}

export interface Reply {
  message: Message;
  /** US dollars, when OpenRouter reports it. */
  cost: number;
}

export const apiKey = () => sessionStorage.getItem(KEY);
export const setApiKey = (key: string) => sessionStorage.setItem(KEY, key.trim());
export const forgetApiKey = () => sessionStorage.removeItem(KEY);

/** Accept llm-style names: `claude-haiku-5.5` is `anthropic/claude-haiku-5.5`. */
export function modelId(name: string): string {
  if (name.includes("/")) return name;
  if (name.startsWith("claude-")) return `anthropic/${name}`;
  if (name.startsWith("gpt-")) return `openai/${name}`;
  if (name.startsWith("gemini-")) return `google/${name}`;
  return name;
}

export async function chat(
  request: { model: string; messages: Message[]; tools?: unknown[] },
  signal?: AbortSignal,
): Promise<Reply> {
  const key = apiKey();
  if (!key) throw new Error("no model connected. Use the Connect button below the terminal");
  const response = await fetch(`${API}/chat/completions`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${key}`,
      "content-type": "application/json",
      "x-title": "Bashkit playground",
    },
    body: JSON.stringify({ ...request, max_tokens: 4096 }),
    signal,
  });
  const body = await response.json().catch(() => null);
  const choice = body?.choices?.[0];
  if (!response.ok || !choice?.message) {
    if (response.status === 401) throw new Error("OpenRouter refused the key");
    if (response.status === 402) throw new Error("the OpenRouter key has no credits left");
    if (response.status === 429) {
      throw new Error(`${request.model} is busy, which free models often are. Try again or pick another model`);
    }
    throw new Error(body?.error?.message ?? `OpenRouter answered with status ${response.status}`);
  }
  return { message: choice.message, cost: Number(body.usage?.cost) || 0 };
}

const base64url = (bytes: Uint8Array) =>
  btoa(String.fromCharCode(...bytes))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

/** Leave for OpenRouter's consent page. `task` is restored on return. */
export async function connect(task: string): Promise<void> {
  const verifier = base64url(crypto.getRandomValues(new Uint8Array(32)));
  const state = base64url(crypto.getRandomValues(new Uint8Array(16)));
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  sessionStorage.setItem(PENDING, JSON.stringify({ verifier, state, task }));
  const url = new URL("https://openrouter.ai/auth");
  url.search = new URLSearchParams({
    callback_url: `${location.origin}/playground/`,
    code_challenge: base64url(new Uint8Array(digest)),
    code_challenge_method: "S256",
    state,
    key_label: "Bashkit playground",
    limit: "1",
    expiration: "1-day",
  }).toString();
  location.assign(url);
}

/** Finish the login after OpenRouter sent the visitor back. */
export async function finishConnect(): Promise<{ task: string; error?: string } | null> {
  const params = new URLSearchParams(location.search);
  const saved = sessionStorage.getItem(PENDING);
  sessionStorage.removeItem(PENDING);
  const code = params.get("code");
  if (!code) return null;
  history.replaceState(null, "", location.pathname);
  const pending = saved ? JSON.parse(saved) : null;
  // Someone else's code would connect the visitor to an account not their own.
  if (!pending || pending.state !== params.get("state")) {
    return { task: "", error: "That login did not start in this tab. Connect again." };
  }
  try {
    const response = await fetch(`${API}/auth/keys`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        code,
        code_verifier: pending.verifier,
        code_challenge_method: "S256",
      }),
    });
    const { key } = await response.json();
    if (!response.ok || typeof key !== "string") throw new Error(`status ${response.status}`);
    setApiKey(key);
    return { task: pending.task };
  } catch (err) {
    return { task: pending.task, error: `OpenRouter did not return a key (${String(err)}).` };
  }
}
