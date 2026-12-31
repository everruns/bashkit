import { createRequire } from "node:module";

const native = createRequire(import.meta.url)("./native.cjs");

export const llm = (options) => {
  const metered = native.createLlm(JSON.stringify(options ?? {}));
  return Object.freeze({
    name: "llm",
    external: native.createCommand(metered),
    get callsUsed() {
      return native.usage(metered).calls;
    },
    get tokensUsed() {
      return native.usage(metered).tokens;
    },
    get costUsd() {
      return native.usage(metered).costUsd;
    },
  });
};
