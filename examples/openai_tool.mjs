#!/usr/bin/env node
/**
 * Bashkit as an OpenAI function-calling tool.
 *
 * Uses the official `openai` package with the Responses API to wire
 * BashTool as a function the model can call. The model decides when
 * to execute bash commands, and results are fed back for the next turn.
 *
 * Prerequisites:
 *   pnpm add openai
 *   export OPENAI_API_KEY=sk-...
 *
 * Run:
 *   node examples/openai_tool.mjs
 */

import OpenAI from "openai";
import { BashTool } from "@everruns/bashkit";

// ─── Setup ───────────────────────────────────────────────────────────

// OPENAI_BASE_URL (read by the SDK) and OPENAI_MODEL point the example at
// any OpenAI-compatible Responses endpoint (CI uses OpenRouter).
const openai = new OpenAI();
const DEFAULT_MODEL = "gpt-5.4";
const MODEL = process.env.OPENAI_MODEL ?? DEFAULT_MODEL;
const bashTool = new BashTool({ username: "agent", hostname: "sandbox" });

// Define the tool for OpenAI Responses API
const tools = [
  {
    type: "function",
    name: "bash",
    description: bashTool.shortDescription,
    parameters: {
      type: "object",
      properties: {
        commands: {
          type: "string",
          description:
            "Bash commands to execute in a sandboxed virtual environment",
        },
      },
      required: ["commands"],
      additionalProperties: false,
    },
    strict: true,
  },
];

// ─── Tool execution handler ──────────────────────────────────────────

function executeTool(name, args) {
  if (name !== "bash") {
    return JSON.stringify({ error: `Unknown tool: ${name}` });
  }
  const result = bashTool.executeSync(args.commands);
  return JSON.stringify({
    stdout: result.stdout,
    stderr: result.stderr,
    exit_code: result.exitCode,
  });
}

// ─── Agent loop ──────────────────────────────────────────────────────

async function runAgent(userMessage) {
  console.log(`\nUser: ${userMessage}\n`);

  const instructions = [
    "You have access to a sandboxed bash interpreter.",
    "Use the bash tool to run commands when needed.",
    bashTool.systemPrompt(),
  ].join("\n");

  // Carry the whole conversation instead of `previous_response_id`, so the
  // loop also works on stateless OpenAI-compatible endpoints (OpenRouter).
  const input = [{ role: "user", content: userMessage }];

  // Loop until the model produces a final text response
  for (let step = 0; step < 10; step++) {
    const response = await openai.responses.create({
      model: MODEL,
      // gpt-5.4 accepts reasoning "none"; other models may require reasoning.
      ...(MODEL === DEFAULT_MODEL && { reasoning: { effort: "none" } }),
      instructions,
      input,
      tools,
    });

    // Collect function calls from output
    const functionCalls = response.output.filter(
      (item) => item.type === "function_call"
    );

    // If no tool calls, find the text output
    if (functionCalls.length === 0) {
      const textOutput = response.output.find(
        (item) => item.type === "message"
      );
      const text =
        textOutput?.content
          ?.filter((c) => c.type === "output_text")
          .map((c) => c.text)
          .join("") ?? "(no response)";
      console.log(`Assistant: ${text}\n`);
      return text;
    }

    // Echo the model's output, then append each tool result
    input.push(...response.output);
    for (const call of functionCalls) {
      const args = JSON.parse(call.arguments);
      console.log(`  [tool] ${call.name}: ${args.commands}`);

      const result = executeTool(call.name, args);
      const parsed = JSON.parse(result);
      if (parsed.stdout) console.log(`  [out]  ${parsed.stdout.trim()}`);
      if (parsed.stderr) console.log(`  [err]  ${parsed.stderr.trim()}`);

      input.push({
        type: "function_call_output",
        call_id: call.call_id,
        output: result,
      });
    }
  }

  console.log("(max steps reached)");
}

// ─── Main ────────────────────────────────────────────────────────────

async function main() {
  console.log("Bashkit + OpenAI Function Calling Example");
  console.log("=========================================");

  await runAgent(
    "Create a file /tmp/greeting.txt with 'Hello World', then count the words in it."
  );
}

function shouldSkipOpenAiExample(err) {
  const details = JSON.stringify(
    err,
    Object.getOwnPropertyNames(err ?? {}),
    2
  ).toLowerCase();
  const message = `${err?.message ?? ""}\n${details}`;
  return (
    message.includes("api key") ||
    message.includes("openai") ||
    message.includes("insufficient_quota") ||
    message.includes("rate limit") ||
    message.includes("maxretriesexceeded") ||
    err?.status === 429 ||
    err?.statusCode === 429 ||
    err?.code === "insufficient_quota" ||
    err?.type === "insufficient_quota" ||
    err?.lastError?.status === 429 ||
    err?.lastError?.statusCode === 429 ||
    err?.lastError?.code === "insufficient_quota" ||
    err?.lastError?.type === "insufficient_quota"
  );
}

main().catch((err) => {
  if (shouldSkipOpenAiExample(err)) {
    console.error(
      "Skipping example: OpenAI credentials are missing or the project is out of quota."
    );
    process.exit(0);
  }
  throw err;
});
