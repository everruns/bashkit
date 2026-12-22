// `timeoutMs` is also the limit of each embedded Python and TypeScript run.
import test from "ava";
import { Bash } from "../wrapper.js";

for (const [language, script] of [
  ["python", "python3 -c 'while True: pass'"],
  ["typescript", "ts -c 'for (;;) {}'"],
] as const) {
  test(`timeoutMs replaces the ${language} run limit`, async (t) => {
    // The hardened profile stops each run at 10 s.
    const bash = new Bash({
      profile: "Hardened",
      timeoutMs: 11_000,
      python: true,
      typescript: true,
      env: { BASHKIT_ALLOW_INPROCESS_PYTHON: "1" },
    });
    const start = Date.now();
    await bash.execute(script).catch(() => undefined);
    const elapsed = Date.now() - start;
    t.true(elapsed > 10_500, `stopped after ${elapsed} ms`);
  });
}
