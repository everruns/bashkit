import { createRequire } from "node:module";

const { createCommand } = createRequire(import.meta.url)("./native.cjs");

const bytes = (name, value) => {
  if (value !== undefined && !(Number.isSafeInteger(value) && value >= 0))
    throw new TypeError(`git: ${name} must be a non-negative integer`);
  return value;
};

export const git = (options = {}) => {
  const { author, maxObjectBytes, cacheBytes, ...rest } = options;
  const [unknown] = Object.keys(rest);
  if (unknown !== undefined) throw new TypeError(`git: unknown option ${unknown}`);
  if (author !== undefined && [author?.name, author?.email].some((part) => typeof part !== "string"))
    throw new TypeError("git: author needs a name and an email, both strings");
  const external = createCommand(
    author,
    bytes("maxObjectBytes", maxObjectBytes),
    bytes("cacheBytes", cacheBytes),
  );
  return Object.freeze({ name: "git", external });
};
