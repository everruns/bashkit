#!/usr/bin/env python3
"""Record what git itself does with the scripts of the corpus.

    record.py --git DIR [--check] [NAME...]

DIR is a build tree of upstream git at the release that contrib/git follows.
Each script runs with bash in a private /w, which needs Linux and the right to
make mount namespaces. --check compares and writes nothing.
"""

import argparse
import concurrent.futures
import os
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
CORPUS = ROOT / "contrib/git/tests/corpus"
DRIVER = r"""
set +e
mount -t tmpfs none /w || exit 99
source "$1" || exit 98
shift
for step in "$@"; do
  eval "$(cat "$step")" >"$step.1" 2>"$step.2" </dev/null
  echo $? >"$step.c"
done
"""


def steps(text):
    found = [s.strip("\n") for s in text.split("\n\n")]
    return [s for s in found if any(l and not l.startswith("#") for l in s.split("\n"))]


def show(step, stdout, stderr, code):
    out = []
    for n, line in enumerate(step.split("\n")):
        out.append(("$ " if n == 0 else "> ") + line + "\n")
    for mark, data in (("| ", stdout), ("! ", stderr)):
        # The help texts are upstream's, and ours are not the same.
        data = re.sub(rb"(?ms)^usage: git.*", b"usage: git ...\n", data)
        for line in data.split(b"\n")[:-1] if data.endswith(b"\n") else data.split(b"\n") if data else []:
            out.append(mark + escape(line) + "\n")
        if data and not data.endswith(b"\n"):
            out[-1] = out[-1][:-1] + "\\\n"
    if code:
        out.append(f"= {code}\n")
    return "".join(out) + "\n"


def escape(line):
    out = []
    for c in line.decode("utf-8", "surrogateescape"):
        n = ord(c)
        if 0xDC80 <= n <= 0xDCFF:
            out.append(f"\\x{n - 0xDC00:02x}")
        elif c != "\t" and (n < 32 or 127 <= n < 160):
            out.append(f"\\x{n:02x}")
        else:
            out.append(c)
    return "".join(out)


def record(git, path, scratch):
    todo = steps(path.read_text()) + steps((CORPUS / "epilogue.sh").read_text())
    work = scratch / path.stem
    work.mkdir(parents=True, exist_ok=True)
    files = []
    for n, step in enumerate(todo):
        file = work / f"{n:04}"
        file.write_text(step + "\n")
        files.append(str(file))
    env = {
        "PATH": f"{git / 'bin-wrappers'}:/usr/bin:/bin",
        "HOME": "/w/home",
        "USER": "tester",
        "GIT_EXEC_PATH": str(git),
        "PATH": f"{scratch}/bin:/usr/bin:/bin",
        # `init` looks for templates of an installation.
        "GIT_TEMPLATE_DIR": "",
    }
    command = ["unshare", "-m", "bash", "-c", DRIVER, "bash", str(CORPUS / "prologue.sh"), *files]
    done = subprocess.run(command, env=env, capture_output=True, timeout=120)
    if done.returncode in (98, 99):
        raise SystemExit(done.stderr.decode())
    return "".join(
        show(step, pathlib.Path(f + ".1").read_bytes(), pathlib.Path(f + ".2").read_bytes(), int(pathlib.Path(f + ".c").read_text()))
        for step, f in zip(todo, files)
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", type=pathlib.Path, required=True)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("names", nargs="*")
    args = parser.parse_args()
    import tempfile

    os.makedirs("/w", exist_ok=True)
    wrong = []
    with tempfile.TemporaryDirectory() as scratch:
        scratch = pathlib.Path(scratch)
        (scratch / "bin").mkdir()
        (scratch / "bin/git").symlink_to(args.git.resolve() / "git")
        paths = sorted(p for p in CORPUS.glob("*.sh") if p.stem not in ("prologue", "epilogue"))
        if args.names:
            paths = [p for p in paths if any(p.stem.startswith(n) for n in args.names)]
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            for path, text in zip(paths, pool.map(lambda p: record(args.git.resolve(), p, scratch), paths)):
                out = path.with_suffix(".out")
                if not out.exists() or out.read_text() != text:
                    wrong.append(path.stem)
                    if not args.check:
                        out.write_text(text)
    print(f"{len(paths)} scripts, {len(wrong)} changed: {' '.join(wrong)}")
    return 1 if args.check and wrong else 0


if __name__ == "__main__":
    sys.exit(main())
