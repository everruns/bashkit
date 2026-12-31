import { createRequire } from "node:module";

const { createCommand } = createRequire(import.meta.url)("./native.cjs");

export const fetchkit = () =>
  Object.freeze({ name: "fetchkit", external: createCommand() });
