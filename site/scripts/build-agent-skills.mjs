// Pack skills/bashkit into the Agent Skills archive and its discovery index.
// Decision: both files are generated at every build and not committed, so the
// published skill can't fall behind the one in the repository. The archive is
// reproducible: sorted paths, no owner, no time.
import { createHash } from "node:crypto";
import { mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const siteDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const skillDir = path.resolve(siteDir, "../skills/bashkit");
const outputDir = path.join(siteDir, "public/.well-known/agent-skills");

function tarHeader(name, size) {
  if (Buffer.byteLength(name) > 100) throw new Error(`Path too long for the archive: ${name}`);
  const header = Buffer.alloc(512);
  const octal = (value, length) => `${value.toString(8).padStart(length - 1, "0")}\0`;
  header.write(name, 0);
  header.write(octal(0o644, 8), 100);
  header.write(octal(0, 8), 108);
  header.write(octal(0, 8), 116);
  header.write(octal(size, 12), 124);
  header.write(octal(0, 12), 136);
  header.write(" ".repeat(8), 148);
  header.write("0", 156);
  header.write("ustar\0" + "00", 257);
  const checksum = header.reduce((sum, byte) => sum + byte, 0);
  header.write(`${checksum.toString(8).padStart(6, "0")}\0 `, 148);
  return header;
}

const entries = await readdir(skillDir, { recursive: true, withFileTypes: true });
const files = entries
  .filter((entry) => entry.isFile())
  .map((entry) => path.relative(skillDir, path.join(entry.parentPath, entry.name)).split(path.sep).join("/"))
  .sort();

const blocks = [];
for (const file of files) {
  const content = await readFile(path.join(skillDir, file));
  blocks.push(tarHeader(file, content.length), content, Buffer.alloc((512 - (content.length % 512)) % 512));
}
blocks.push(Buffer.alloc(1024));
const archive = gzipSync(Buffer.concat(blocks), { level: 9 });

const skill = await readFile(path.join(skillDir, "SKILL.md"), "utf8");
const field = (name) => {
  const value = skill.match(new RegExp(`^${name}: (.+)$`, "m"))?.[1];
  if (!value) throw new Error(`skills/bashkit/SKILL.md has no ${name}`);
  return value.trim();
};

const index = {
  $schema: "https://schemas.agentskills.io/discovery/0.2.0/schema.json",
  skills: [
    {
      name: field("name"),
      type: "archive",
      description: field("description"),
      url: "/.well-known/agent-skills/bashkit.tar.gz",
      digest: `sha256:${createHash("sha256").update(archive).digest("hex")}`,
    },
  ],
};

await mkdir(outputDir, { recursive: true });
await writeFile(path.join(outputDir, "bashkit.tar.gz"), archive);
await writeFile(path.join(outputDir, "index.json"), `${JSON.stringify(index, null, 2)}\n`);
console.log(`Packed ${files.length} skill files.`);
