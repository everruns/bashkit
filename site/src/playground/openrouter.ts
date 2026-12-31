// Model access with the visitor's own OpenRouter key.
//
// Decisions:
// - The site has no key and no proxy: requests go from the page straight to
//   OpenRouter, and the visitor pays.
// - The key never enters the sandbox. Scripts, files and the agent cannot read
//   it, because only the host callbacks below use it.
// - It lives in sessionStorage: it survives a reload, not a closed tab.

const API = "https://openrouter.ai/api/v1";
const KEY = "bashkit.playground.openrouter-key";

export const DEFAULT_MODEL = "openai/gpt-6-luna";

/** Shown by `llm models`; any OpenRouter model id works. */
export const MODELS = [
  "openai/gpt-6-luna",
  "anthropic/claude-haiku-5.5",
  "z-ai/glm-5.3:free",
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
export const setApiKey = (key: string) => sessionStorage.setItem(KEY, key);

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
  if (!key) throw new Error("no model connected. Get a key at https://openrouter.ai/keys, then run: llm keys set openrouter");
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
