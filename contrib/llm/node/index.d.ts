export interface LlmOptions {
  /** Each key turns its provider on. A script can neither read nor replace it. */
  anthropicKey?: string;
  openaiKey?: string;
  geminiKey?: string;
  openrouterKey?: string;
  /** Another base URL for a provider: `{ openai: "http://localhost:8000/v1" }`. */
  baseUrls?: Partial<
    Record<"anthropic" | "openai" | "gemini" | "openrouter", string>
  >;
  /** The model without `-m`. */
  defaultModel?: string;
  /** Short names for models. */
  aliases?: Record<string, string>;
  /** Allow only these models. */
  allowModels?: string[];
  /** Model calls in total. Default 1000. */
  maxCalls?: number;
  /** Input and output tokens in total. */
  maxTotalTokens?: number;
  /** Output tokens of one call. */
  maxOutputTokens?: number;
  /** What one call may send. Default 20 MiB. */
  maxInputBytes?: number;
  /** What one reply may have. Default 8 MiB. */
  maxResponseBytes?: number;
  /**
   * Time of one call. Default 600. The shell's own `timeoutMs`, 30 seconds by
   * default, also applies.
   */
  timeoutSeconds?: number;
}

/** A command for `new Bash({ commands: [...] })`. */
export interface LlmCommand {
  readonly name: string;
  /** Native handle. */
  readonly external: unknown;
  /** Totals over all shells that have this command. */
  readonly callsUsed: number;
  readonly tokensUsed: number;
  /** Sum of the known costs: from the provider or from a price table. */
  readonly costUsd: number;
}

/**
 * The `llm` command, for `new Bash({ commands: [llm({ anthropicKey })] })`.
 *
 * Make one command for each tenant: the limits count over its lifetime. Throws
 * without a key, or for a model that these providers do not have.
 */
export declare function llm(options: LlmOptions): LlmCommand;
