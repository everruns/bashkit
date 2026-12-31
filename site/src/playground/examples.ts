// Files that are in the sandbox from the start, and the commands under the
// terminal.
//
// Decision: an example is a directory with a TASK.md and a check.sh, so a person
// and the agent work on it with nothing but the shell. The checks compare
// hashes, so that reading them does not give the answer away.

import type { FileSystem } from "@everruns/bashkit-wasm";
import salesUrl from "./sales.xlsx?url";

const EXAMPLES_DIR = "/home/user/examples";

const open = (id: string) => `cd ~/examples/${id} && cat TASK.md`;

/** Typed into the terminal by the buttons below it. */
export const EXAMPLES = [
  { title: "Find the attacker", command: open("attacker") },
  { title: "Read an Excel file", command: open("sales") },
  { title: "Fix a broken script", command: open("script") },
  { title: "Research a project", command: open("web") },
];

const task = (text: string, hint: string) => `${text}

Check your result:   bash check.sh
Or let a model try:  agent "solve TASK.md"
Hint:                ${hint}
`;

const check = (file: string, hash: string) => `#!/bin/bash
# Compares ${file} with the hash of the right answer
if [ "$(cat ${file} 2>/dev/null | sha256sum | cut -d' ' -f1)" = ${hash} ]; then
  echo "Solved"
else
  echo "Not yet"
  exit 1
fi
`;

const ATTACKER = "203.0.113.77";
const PARTS = Array.from({ length: 12 }, (_, i) => `Step ${i + 1} of the release notes`);

/** Same log on every load: 400 lines, one address with far more failures. */
function authLog(): string {
  const users = ["olena", "sam", "priya", "deploy", "root", "admin"];
  const homes = ["198.51.100.4", "198.51.100.23", "192.0.2.15", "192.0.2.80", "203.0.113.7"];
  let seed = 42;
  const next = (n: number) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return Math.floor((seed / 2147483648) * n);
  };
  const lines: string[] = [];
  for (let i = 0; i < 400; i++) {
    const second = i * 37;
    const time = [Math.floor(second / 3600) + 3, Math.floor(second / 60) % 60, second % 60]
      .map((n) => String(n).padStart(2, "0"))
      .join(":");
    const roll = next(100);
    const attack = roll < 22;
    const result = attack || roll < 38 ? "Failed" : "Accepted";
    const ip = attack ? ATTACKER : homes[next(homes.length)];
    const user = users[next(users.length)];
    lines.push(`Dec 31 ${time} web1 sshd[${2000 + i}]: ${result} password for ${user} from ${ip} port ${40000 + next(20000)} ssh2`);
  }
  return lines.join("\n") + "\n";
}

const README = `# Welcome to the Bashkit playground

This is a sandboxed bash in WebAssembly, with a virtual filesystem.
Files stay in this page and are gone when you reload it.

Look around:
  cd examples/attacker && cat TASK.md   a small task, there are four
  vi notes.txt                          :wq to save, :q! to quit
  jq '.tools[].name' data.json          JSON
  markkit extract examples/sales/sales.xlsx
  fetchkit fetch https://github.com/everruns/bashkit

With your own key from https://openrouter.ai/keys:
  llm keys set openrouter              asks for the key
  llm "Explain what xargs does"
  agent "Write a bash script that prints a Christmas tree, and run it"

llm and agent send your prompt, and what the agent reads, to OpenRouter.
fetchkit contacts the site you name. Nothing else you type leaves the page.
The key stays in this tab, and commands cannot read it.

Use this sandbox in your app: https://bashkit.sh/docs/start-browser/
`;

const DATA = {
  tools: [
    { name: "grep", stars: 5 },
    { name: "awk", stars: 4 },
    { name: "sed", stars: 3 },
    { name: "jq", stars: 5 },
    { name: "ed", stars: 1 },
  ],
};

const BUILD = `#!/bin/bash
# Joins the release notes in parts/ into release.txt
for part in parts/part-*.txt; do
  cat "$part" > release.txt
done
echo "release.txt has $(wc -l < release.txt) lines, expected 12"
`;

const CHECK_SUMMARY = `#!/bin/bash
# Counts the bullet points in summary.md
if [ "$(cat summary.md 2>/dev/null | grep -c '^[*-] ')" -ge 3 ]; then
  echo "Solved"
else
  echo "Not yet"
  exit 1
fi
`;

const example = (id: string, text: string, hint: string, script: string) => ({
  [`${EXAMPLES_DIR}/${id}/TASK.md`]: task(text, hint),
  [`${EXAMPLES_DIR}/${id}/check.sh`]: script,
});

export const FILES: Record<string, string> = {
  "/home/user/README.md": README,
  "/home/user/data.json": JSON.stringify(DATA, null, 2) + "\n",
  [`${EXAMPLES_DIR}/attacker/auth.log`]: authLog(),
  [`${EXAMPLES_DIR}/script/build.sh`]: BUILD,
  ...example(
    "attacker",
    "auth.log is a login log. One address keeps guessing passwords. Write that address to answer.txt.",
    "grep, sort and uniq -c",
    check("answer.txt", "c98c9ae964f6087e168e6ce249ece7d71257b855f39986de496b0a93087af937"),
  ),
  ...example(
    "sales",
    "sales.xlsx lists orders with units and price. Write the city with the highest total (units x price) to city.txt.",
    "markkit extract sales.xlsx",
    check("city.txt", "9bd330ba246d9b9660c6fd2c4a5cd612566b2cfffae93807abf9cf022e3a3903"),
  ),
  ...example(
    "script",
    "build.sh should join the 12 files in parts/ into release.txt, in the order of their numbers. The result is wrong. Fix the script and run it.",
    "vi build.sh, and sort -V",
    check("release.txt", "999e7b7bbc865de77546933cf18025ae08693779c2a38512f01f596189643ab2"),
  ),
  ...example(
    "web",
    "Read https://github.com/everruns/bashkit and write summary.md: what the project does, in three bullet points.",
    "fetchkit fetch URL, and llm if you have a key",
    CHECK_SUMMARY,
  ),
  ...Object.fromEntries(
    PARTS.map((text, i) => [`${EXAMPLES_DIR}/script/parts/part-${i + 1}.txt`, `${text}\n`]),
  ),
};

/** Binary files cannot go through the constructor's `files`. */
export async function addBinaryFiles(fs: FileSystem): Promise<void> {
  const response = await fetch(salesUrl);
  if (!response.ok) return;
  const bytes = new Uint8Array(await response.arrayBuffer());
  fs.mkdir(`${EXAMPLES_DIR}/sales`);
  fs.writeFileBytes(`${EXAMPLES_DIR}/sales/sales.xlsx`, bytes);
}
