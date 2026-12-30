import { createRequire } from "node:module";

const { NativeLlm } = createRequire(import.meta.url)("./native.cjs");

export const llm = (options) => {
  const native = new NativeLlm(JSON.stringify(options ?? {}));
  return Object.freeze({
    name: "llm",
    external: native.createCommand(),
    get callsUsed() {
      return native.callsUsed;
    },
    get tokensUsed() {
      return native.tokensUsed;
    },
    get costUsd() {
      return native.costUsd;
    },
  });
};
