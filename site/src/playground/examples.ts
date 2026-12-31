// Examples of the playground: files that are there from the start, a task that
// fits both a person and the agent, and a check of the result.
//
// Decision: a check reads files and never runs commands, so it can run after
// every command without touching the session.

import type { FileSystem } from "@everruns/bashkit-wasm";
import salesUrl from "./sales.xlsx?url";

export interface Example {
  id: string;
  title: string;
  /** What to do. The page shows it, and the agent gets it as its task. */
  task: string;
  hint: string;
  /** Typed when a person starts the example. */
  open: string;
  solved(fs: FileSystem): boolean;
}

export const EXAMPLES_DIR = "/home/user/examples";

const read = (fs: FileSystem, path: string) => {
  try {
    return fs.readFile(`${EXAMPLES_DIR}/${path}`).trim();
  } catch {
    return "";
  }
};

export const ATTACKER = "203.0.113.77";
export const PARTS = Array.from({ length: 12 }, (_, i) => `Step ${i + 1} of the release notes`);

/** Same log on every load: 400 lines, one address with far more failures. */
export function authLog(): string {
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

export const EXAMPLES: Example[] = [
  {
    id: "attacker",
    title: "Find the attacker",
    task: "auth.log is a login log. One address keeps guessing passwords. Write that address to answer.txt.",
    hint: "grep Failed auth.log | grep -oE 'from [0-9.]+' | sort | uniq -c | sort -rn",
    open: "cd ~/examples/attacker && head -5 auth.log",
    solved: (fs) => read(fs, "attacker/answer.txt") === ATTACKER,
  },
  {
    id: "sales",
    title: "Read an Excel file",
    task: "sales.xlsx lists orders with units and price. Find the city with the highest total (units × price) and write its name to city.txt.",
    hint: "markkit extract sales.xlsx | awk -F'|' 'NR>4 {t[$2]+=$4*$5} END {for (c in t) print t[c], c}' | sort -rn",
    open: "cd ~/examples/sales && markkit extract sales.xlsx | head",
    solved: (fs) => read(fs, "sales/city.txt") === "Kyiv",
  },
  {
    id: "script",
    title: "Fix a broken script",
    task: "build.sh should join the 12 files in parts/ into release.txt, in the order of their numbers. The result is wrong. Fix the script and run it.",
    hint: "One > overwrites the file each time, and part-10 sorts before part-2. Edit with vi build.sh, and look at sort -V.",
    open: "cd ~/examples/script && cat build.sh && bash build.sh",
    solved: (fs) => read(fs, "script/release.txt") === PARTS.join("\n"),
  },
  {
    id: "web",
    title: "Research a project",
    task: "Read https://github.com/everruns/bashkit with fetchkit and write summary.md: what the project does, in three bullet points.",
    hint: "fetchkit fetch https://github.com/everruns/bashkit | llm 'Summarize in three bullet points' > summary.md",
    open: "cd ~/examples/web && fetchkit fetch https://github.com/everruns/bashkit | head -30",
    solved: (fs) => (read(fs, "web/summary.md").match(/^\s*[-*•] /gm) ?? []).length >= 3,
  },
];

const README = `# Welcome to the Bashkit playground

This is a sandboxed bash in WebAssembly, with a virtual filesystem.
Files stay in this page and are gone when you reload it.

Look around:
  ls -R examples                        files to play with
  vi notes.txt                          :wq to save, :q! to quit
  jq '.tools[].name' data.json          JSON
  markkit extract examples/sales/sales.xlsx
  fetchkit fetch https://github.com/everruns/bashkit

With your own OpenRouter key (Connect, below the terminal):
  llm "Explain what xargs does"
  agent "Write a bash script that prints a Christmas tree, and run it"

llm and agent send your prompt, and what the agent reads, to OpenRouter.
fetchkit contacts the site you name. Nothing else leaves the page.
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

export const FILES: Record<string, string> = {
  "/home/user/README.md": README,
  "/home/user/data.json": JSON.stringify(DATA, null, 2) + "\n",
  [`${EXAMPLES_DIR}/attacker/auth.log`]: authLog(),
  [`${EXAMPLES_DIR}/script/build.sh`]: BUILD,
  [`${EXAMPLES_DIR}/web/links.txt`]: "https://github.com/everruns/bashkit\nhttps://github.com/everruns/markkit\n",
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
