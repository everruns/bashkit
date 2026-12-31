#!/usr/bin/env python3
"""Which options of real git another `git` knows.

    options.py --git-dir ~/git --ours target/release/examples/git_host

Real git lists the options of a command with `--git-completion-helper-all`.
Each is tried on ours, in a repository made for it. Only being refused counts
as missing: unknown, or known and said to be left out. Whether an option does
the right thing is the work of the other checks. Commands that do not exist
count as one missing option each.
"""

import argparse
import collections
import concurrent.futures
import json
import os
import pathlib
import subprocess
import sys
import tempfile

GROUPS = ("mainporcelain", "ancillary", "plumbing", "purehelpers")
# Programs with windows, servers, and other programs.
FOREIGN = {"gitk", "gitweb", "git-gui", "git-citool", "git-instaweb", "git-difftool", "git-mergetool", "git-mergetool--lib", "git-cvsserver",
           "git-bugreport", "git-diagnose", "git-credential", "git-credential-cache", "git-credential-store", "git-sh-i18n", "git-sh-setup",
           "scalar", "git-maintenance", "git-submodule", "git-for-each-repo"}
MISSING = ("unknown option", "unknown switch", "unrecognized argument", "unrecognized option", "not supported", "unsupported", "is not a git command",
           "invalid option")
NONSENSE = "--not-an-option"


def commands(source):
    listed = (source / "command-list.txt").read_text().split("### command list", 1)[1]
    for line in listed.splitlines()[1:]:
        if line and not line.startswith("#"):
            name, group, *_ = line.split()
            if group.startswith(GROUPS) and name not in FOREIGN:
                yield name.removeprefix("git-")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--git-dir", type=pathlib.Path, required=True)
    ap.add_argument("--ours", type=pathlib.Path, required=True)
    ap.add_argument("--json", type=pathlib.Path)
    ap.add_argument("--quiet", action="store_true")
    args = ap.parse_args()
    source = args.git_dir.resolve()
    real, ours = str(source / "git"), str(args.ours.resolve())
    with tempfile.TemporaryDirectory(prefix="options-") as root:
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(HOME=root, GIT_EXEC_PATH=str(source), GIT_CONFIG_NOSYSTEM="1", GIT_HOST_ROOTS=root, GIT_EDITOR="true", GIT_TERMINAL_PROMPT="0",
                   GIT_AUTHOR_NAME="a", GIT_AUTHOR_EMAIL="a@example.com", GIT_COMMITTER_NAME="a", GIT_COMMITTER_EMAIL="a@example.com")

        def call(git, *words, cwd=root):
            try:
                done = subprocess.run([git, *words], cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=10)
                return done.stdout, done.stderr
            except subprocess.TimeoutExpired:
                return "", ""

        def probe(work):
            name, option = work
            with tempfile.TemporaryDirectory(dir=root) as repo:
                call(real, "init", "-q", cwd=repo)
                words = [name] + ([option + "1" if option.endswith("=") else option] if option else [])
                _, err = call(ours, *words, cwd=repo)
                first = err.split("\n", 1)[0].lower()
                missing = any(m in first for m in (MISSING if option else ("is not a git command",)))
                # Real git may refuse the made-up value in the same words.
                if missing and option and option != NONSENSE:
                    missing = call(real, *words, cwd=repo)[1].split("\n", 1)[0].lower() != first
            return name, option, not missing

        call(real, "init", "-q")
        tries = []
        for name in commands(source):
            listed = [w for w in call(real, name, "--git-completion-helper-all")[0].split() if w.startswith("--") and w != "--"]
            tries += [(name, o) for o in listed] or [(name, "")]
        with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
            # A command that is not there is one thing to do, not fifty.
            there = {n: ok for n, _, ok in pool.map(probe, sorted({(n, "") for n, _ in tries}))}
            tries = [t for t in tries if there[t[0]]] + [(n, "") for n, ok in there.items() if not ok]
            results = list(pool.map(probe, tries))
            # One that takes everything knows nothing.
            takes = {n for n, _, ok in pool.map(probe, sorted({(n, NONSENSE) for n, o, _ in results if o})) if ok}
            results = [(n, o, ok and (not o or n not in takes)) for n, o, ok in results]
    missing = collections.defaultdict(list)
    for name, option, ok in results:
        if not ok:
            missing[name].append(option)
    known = sum(ok for *_, ok in results)
    out = {"share": known / len(results), "known": known, "options": len(results), "missing": dict(sorted(missing.items()))}
    if args.json:
        args.json.write_text(json.dumps(out, indent=1))
    if not args.quiet:
        for name, options in out["missing"].items():
            print(f"{name:20}{' '.join(options) or '(no such command)'}")
    print(f"{known} of {len(results)} options and commands are known ({out['share']:.1%})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
