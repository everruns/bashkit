import { createRequire } from "node:module";

const { createCommand } = createRequire(import.meta.url)("./native.cjs");

export const markkit = () =>
  Object.freeze({ name: "markkit", external: createCommand() });
