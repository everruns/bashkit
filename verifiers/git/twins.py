#!/usr/bin/env python3
"""Give the same random work to real git and to ours, and compare every step.

    twins.py --git-dir ~/git --ours target/release/examples/git_host [--seeds 0-99] [--steps 40]

Each seed makes one session: edits, commits, branches, merges, rebases, stashes
and questions about them, with options drawn at random. Both programs work on
real files in directories of their own. Output, errors, exit codes and in the
end all of the repository have to be the same, and real git's `fsck` has to
accept what ours wrote. The first difference ends a session, since what follows
from it says nothing new.

A session is repeatable: `--seeds 17 --show` prints it as a script.
"""

import argparse
import concurrent.futures
import contextlib
import json
import os
import pathlib
import random
import re
import shlex
import shutil
import subprocess
import sys
import tempfile

WORDS = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau".split()
NAMES = ["a.txt", "b.txt", "src/main.c", "src/util.c", "src/lib/deep.c", "docs/read me.md", "docs/ünï.txt", "run.sh", "data.bin"]
BRANCHES = ["topic", "fix/one", "wip", "release-1"]


class Session:
    """Writes the steps. It keeps a rough picture of the state, so that most
    steps make sense; a step that fails is as good a test as any."""

    def __init__(self, seed, steps):
        self.r = random.Random(seed)
        self.files = {}
        self.branches = ["main"]
        self.tags = []
        self.commits = 0
        self.busy = 0
        self.out = ["git init -q -b main ."]
        for key, value in {
            "merge.conflictStyle": ["merge", "diff3", "zdiff3", None, None],
            "diff.renames": ["copies", "false", None, None, None],
            "pull.rebase": ["true", None],
            "log.decorate": ["short", None, None],
            "status.showStash": ["true", None],
            "diff.mnemonicPrefix": ["true", None, None],
            "core.quotePath": ["false", None],
            "rebase.autoStash": ["true", None, None],
            "status.short": ["true", None, None, None],
        }.items():
            choice = self.r.choice(value)
            if choice:
                self.out.append(f"git config {key} {choice}")
        for _ in range(3):
            self.edit()
        self.out.append("git add -A")
        self.commit()
        while len(self.out) < steps:
            self.step()

    def one(self, *options):
        return self.r.choice(options)

    def some(self, options, most=2):
        picked = self.r.sample(options, self.r.randint(0, min(most, len(options))))
        return "".join(" " + p for p in picked)

    def content(self, lines):
        return "\n".join(f"{self.one(*WORDS)} {self.one(*WORDS)} {self.r.randint(0, 9)}" for _ in range(lines))

    def edit(self):
        r = self.r
        name = self.one(*NAMES)
        q = shlex.quote(name)
        kind = r.random()
        if name not in self.files or kind < 0.15:
            lines = r.choice([1, 3, 12, 30])
            end = r.choice(["\n", "\n", "\n", ""])
            head = f"mkdir -p {shlex.quote(os.path.dirname(name))} && " if "/" in name else ""
            body = "\\0\\1bin" if name == "data.bin" else ""
            self.out.append(f"{head}printf '{body}%s' {shlex.quote(self.content(lines) + end)} > {q}")
            self.files[name] = lines
        elif kind < 0.55:
            line = r.randint(1, max(1, self.files[name]))
            self.out.append(f"sed -i '{line}s/.*/{self.content(1)}/' {q}")
        elif kind < 0.75:
            line = r.randint(1, max(1, self.files[name]))
            self.out.append(f"sed -i '{line}a {self.content(1)}' {q}")
            self.files[name] += 1
        elif kind < 0.85:
            self.out.append(f"sed -i '{r.randint(1, max(1, self.files[name]))}d' {q}")
        elif kind < 0.9:
            self.out.append(f"chmod {self.one('+x', '-x')} {q}")
        elif kind < 0.95:
            self.out.append(f"rm -f {q}")
        else:
            self.out.append(f"printf '%s\\n' '{self.one('*.bin', 'docs/', '/a.txt', '*.c', '!src/')}' >> .gitignore")

    def rev(self):
        names = ["HEAD", "HEAD~1", "HEAD^", "HEAD~2", "@{1}", "main", "@"] + self.branches + self.tags
        return self.one(*names)

    def path(self):
        return shlex.quote(self.one(*NAMES, "src", "docs", "*.c", "."))

    def commit(self):
        self.commits += 1
        subject = f"{self.one('add', 'fix', 'drop', 'move')} {self.one(*WORDS)} {self.commits}"
        body = self.one("", "", f" -m '{self.content(2)}'", " -m 'Fixes: 12' -m 'Reviewed-by: A <a@b.c>'")
        self.out.append(f"git commit{self.some(['-a', '-q', '-s', '--allow-empty', '-v'], 2)} -m '{subject}'{body}")

    def step(self):
        r = self.r
        kind = r.random()
        if self.busy:
            self.busy -= 1
            if kind < 0.5:
                verb = self.one("--continue", "--abort", "--skip", "--quit")
                command = self.one("merge", "rebase", "cherry-pick", "revert")
                self.out.append(self.one("git status", "git diff", "git ls-files -u", "git add -A", f"git {command} {verb}"))
                return
        if kind < 0.25:
            for _ in range(r.randint(1, 3)):
                self.edit()
            if r.random() < 0.7:
                self.out.append(self.one("git add -A", "git add -A", f"git add {self.path()}", "git add -u", "git add -N ."))
        elif kind < 0.38:
            self.commit()
        elif kind < 0.62:
            self.question()
        else:
            self.move()

    def move(self):
        branch = self.one(*self.branches)
        fresh = self.one(*BRANCHES)
        kind = self.one("branch", "switch", "switch", "merge", "merge", "rebase", "pick", "revert", "reset", "stash", "tag", "restore", "mv", "rm", "amend", "clean", "delete", "gc")
        if kind == "branch":
            self.out.append(f"git {self.one('branch', 'switch -c', 'checkout -b')} {fresh}{self.one('', ' ' + self.rev())}")
            self.branches.append(fresh)
        elif kind == "switch":
            self.out.append(f"git {self.one('switch', 'checkout')}{self.some(['-q', '-m', '-f', '--detach'], 1)} {self.one(branch, branch, self.rev())}")
        elif kind == "merge":
            self.out.append(f"git merge{self.some(['--no-ff', '--ff-only', '--squash', '--no-commit', '-X ours', '-X theirs', '--stat', '-q', '--log'])} {self.one(branch, branch, self.rev())}")
            self.busy = 3
        elif kind == "rebase":
            self.out.append(f"git rebase{self.some(['-q', '--onto HEAD~1', '--keep-base', '-f', '--autosquash', '--stat', '-X theirs'], 1)} {self.one(branch, self.rev())}")
            self.busy = 3
        elif kind == "pick":
            self.out.append(f"git cherry-pick{self.some(['-x', '-n', '-s', '--allow-empty', '-m 1'], 1)} {self.rev()}{self.one('', '', ' ' + self.rev())}")
            self.busy = 3
        elif kind == "revert":
            self.out.append(f"git revert --no-edit{self.some(['-n', '-s', '-m 1'], 1)} {self.rev()}")
            self.busy = 3
        elif kind == "reset":
            self.out.append(self.one(f"git reset {self.one('--soft', '--mixed', '--hard', '--keep', '--merge', '-q', '')} {self.rev()}", f"git reset {self.one('', self.rev())} -- {self.path()}"))
        elif kind == "stash":
            self.out.append(f"git stash {self.one('', 'push -u', 'push -k', 'push -m note', 'list', 'show', 'show -p', 'pop', 'pop --index', 'apply', 'drop', 'push -- src', 'branch ' + fresh)}")
        elif kind == "tag":
            name = f"v{len(self.tags)}"
            self.out.append(f"git tag{self.one('', ' -a -m note', ' -f')} {name}{self.one('', ' ' + self.rev())}")
            self.tags.append(name)
        elif kind == "restore":
            self.out.append(self.one(f"git restore{self.some(['--staged', '--worktree', '--source=HEAD~1', '--source=main'])} {self.path()}", f"git checkout {self.one('', self.rev())} -- {self.path()}"))
        elif kind == "mv":
            self.out.append(f"git mv{self.some(['-v', '-f', '-n', '-k'], 1)} {shlex.quote(self.one(*NAMES))} {shlex.quote(self.one(*NAMES, 'moved.txt', 'docs'))}")
        elif kind == "rm":
            self.out.append(f"git rm{self.some(['--cached', '-f', '-r', '-q', '-n'])} {self.path()}")
        elif kind == "amend":
            self.out.append(f"git commit --amend{self.one(' --no-edit', ' --no-edit -a', ' -m again', ' --no-edit --reset-author')}")
        elif kind == "clean":
            self.out.append(f"git clean {self.one('-n', '-nd', '-fd', '-fdx', '-ndX')}")
        elif kind == "delete":
            self.out.append(f"git branch {self.one('-d', '-D', '-m', '-c')} {self.one(*self.branches)}{self.one('', '', ' ' + fresh)}")
        elif kind == "gc":
            self.out.append(self.one("git gc -q", "git repack -adq", "git pack-refs --all", "git prune", "git reflog expire --all"))

    def question(self):
        diff = ["--stat", "--numstat", "--shortstat", "--name-only", "--name-status", "--raw", "-p", "-U1", "-U0", "-M", "-C", "--word-diff", "-w", "-b", "--summary", "--patch-with-stat", "--check", "-R", "--full-index", "--abbrev=10", "--dirstat"[:0] or "--binary", "--color=always", "--color-words", "--function-context", "--minimal", "--no-prefix", "--diff-filter=AM", "--compact-summary", "--ignore-blank-lines"]
        log = ["--oneline", "--graph", "--all", "--stat", "-p", "--reverse", "-n 3", "--no-merges", "--merges", "--first-parent", "--decorate", "--name-status", "--topo-order", "--date-order", "--format=fuller", "--format='%h %an %s%d'", "--format='%H%n%b%-(trailers)'", "--date=iso", "--date=relative", "--abbrev-commit", "--parents", "--left-right", "--cc", "-m", "--simplify-by-decoration", "--grep=fix", "-i --grep=FIX", "--author=A", "-S alpha", "-G beta", "--boundary", "--follow", "--walk-reflogs", "--color=always", "--full-history", "--skip=1", "--source", "--raw"]
        kind = self.one("status", "status", "diff", "diff", "diff", "log", "log", "log", "show", "blame", "grep", "ls", "branch", "revs", "desc", "shortlog", "reflog", "tree")
        if kind == "status":
            self.out.append(f"git status{self.some(['-s', '-b', '--porcelain', '--porcelain=v2', '-u', '-uno', '-uall', '--ignored', '-v', '--long', '--show-stash', '-z', '--column'])}")
        elif kind == "diff":
            what = self.one("", "--cached", "HEAD", self.rev(), f"{self.rev()} {self.rev()}", f"{self.rev()}..{self.rev()}", f"{self.rev()}...{self.rev()}")
            self.out.append(f"git diff{self.some(diff, 3)} {what}{self.one('', '', ' -- ' + self.path())}")
        elif kind == "log":
            what = self.one("", "", self.rev(), f"{self.rev()}..{self.rev()}", f"{self.rev()}...{self.rev()}")
            self.out.append(f"git log{self.some(log, 3)} {what}{self.one('', '', ' -- ' + self.path())}")
        elif kind == "show":
            self.out.append(f"git show{self.some(diff, 2)} {self.one(self.rev(), self.rev() + ':' + self.one(*NAMES[:2]), self.rev() + '^{tree}')}")
        elif kind == "blame":
            self.out.append(f"git blame{self.some(['-s', '-l', '-w', '-e', '-n', '-f', '-M', '-C', '-L 1,2', '--porcelain', '-t', '--root'])} {self.one('', self.rev())} {self.one('', '-- ')}{shlex.quote(self.one(*NAMES))}")
        elif kind == "grep":
            self.out.append(f"git grep{self.some(['-n', '-i', '-l', '-c', '-w', '-v', '-h', '--cached', '-C1', '-A1', '-L', '-o', '--heading', '--break', '-p', '-q', '--untracked', '--column'])} {self.one(*WORDS)} {self.one('', self.rev())}")
        elif kind == "ls":
            self.out.append(f"git ls-files{self.some(['-s', '-m', '-d', '-o', '-c', '-t', '-z', '-u', '--exclude-standard', '--eol', '--full-name', '-v', '--directory'])}")
        elif kind == "branch":
            self.out.append(f"git branch{self.some(['-v', '-vv', '-a', '--list', '--merged', '--no-merged', '--sort=-committerdate', '--contains', '--show-current', '--column'])}")
        elif kind == "revs":
            self.out.append(self.one(f"git rev-parse{self.some(['--short', '--verify', '--abbrev-ref', '--symbolic-full-name'], 1)} {self.rev()}", f"git rev-list{self.some(['--count', '--objects', '--parents', '--all', '-n 2', '--children', '--timestamp', '--left-right', '--reverse'])} {self.rev()}", f"git merge-base{self.some(['--all', '--is-ancestor', '--octopus', '--independent'], 1)} {self.rev()} {self.rev()}", "git show-ref", "git show-ref --heads --abbrev", "git for-each-ref", "git for-each-ref --format='%(refname:short) %(objecttype) %(upstream) %(subject)' --sort=-refname", "git count-objects", "git fsck"))
        elif kind == "desc":
            self.out.append(f"git describe{self.some(['--tags', '--always', '--long', '--all', '--abbrev=4', '--dirty', '--contains', '--exact-match', '--first-parent'])}{self.one('', ' ' + self.rev())}")
        elif kind == "shortlog":
            self.out.append(f"git shortlog{self.some(['-s', '-n', '-e', '-c'])} {self.rev()}")
        elif kind == "reflog":
            self.out.append(f"git reflog{self.one('', ' show', ' ' + self.one(*self.branches), ' --date=iso', ' -n 3', ' HEAD@{1}')}")
        elif kind == "tree":
            self.out.append(self.one(f"git ls-tree{self.some(['-r', '-t', '-l', '--name-only', '-d', '--abbrev', '--full-tree'])} {self.rev()}", f"git cat-file {self.one('-p', '-t', '-s')} {self.rev()}", f"git diff-tree{self.some(['-r', '-p', '--stat', '--root', '-m', '-c', '--cc', '--name-status', '-s'])} {self.rev()}", f"git format-patch --stdout{self.some(['-s', '--stat', '-n', '-N', '--signoff', '--cover-letter', '--subject-prefix=X'])} {self.rev()}"))


AFTER = [
    "git rev-parse HEAD", "git symbolic-ref -q HEAD", "git for-each-ref", "git ls-files -s", "git status --porcelain=v2 --branch",
    "git reflog", "git stash list", "find . -path ./.git -prune -o -type f -print0 | sort -z | xargs -0 -r sha1sum",
]


class Twin:
    def __init__(self, kind, root, args):
        self.dir = root / kind / "w"
        self.bin = root / kind / "bin"
        self.dir.mkdir(parents=True, exist_ok=True)
        self.bin.mkdir()
        real = f'exec {args.git_dir}/git "$@"\n'
        ours = f'GIT_HOST_ROOTS={self.dir.parent} exec {args.ours} "$@"\n'
        (self.bin / "git").write_text("#!/bin/sh\n" + (real if kind == "real" else ours))
        (self.bin / "git").chmod(0o755)
        self.env = {
            "PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.dir.parent), "LC_ALL": "C.UTF-8", "TZ": "UTC",
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_TEMPLATE_DIR": "", "GIT_EDITOR": ":", "TERM": "dumb",
            "GIT_AUTHOR_NAME": "A U Thor", "GIT_AUTHOR_EMAIL": "author@example.com",
            "GIT_COMMITTER_NAME": "C O Mitter", "GIT_COMMITTER_EMAIL": "committer@example.com",
        }
        if kind == "real":
            self.env["GIT_EXEC_PATH"] = str(args.git_dir)

    def run(self, step, n, timeout):
        date = f"{1_700_000_000 + n * 60} +0200"
        env = dict(self.env, GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date, GIT_TEST_DATE_NOW=str(1_700_000_000 + n * 60))
        try:
            done = subprocess.run(["bash", "-c", step], cwd=self.dir, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            return ("", "", "timeout")
        here = str(self.dir.parent).encode()
        return tuple(x.replace(here, b"/w").decode("utf-8", "backslashreplace") for x in (done.stdout, done.stderr)) + (done.returncode,)


# Written differently on purpose, or by chance.
def calm(step, result):
    out, err, code = result
    if code == 129:
        err = err.split("usage:")[0].split("\n")[0]
    if "relative" in step or "reflog" in step or "stash" in step:
        out = re.sub(r"\d+ (second|minute|hour|day|week|month|year)s?(, \d+ months?)? ago", "AGO", out)
    if "count-objects" in step or " gc" in step or "repack" in step:
        out = ""
    return out, err, code


@contextlib.contextmanager
def directory(prefix, args):
    root = pathlib.Path(tempfile.mkdtemp(prefix=prefix, dir=args.work))
    try:
        yield root
    finally:
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)


def play(seed, args):
    session = Session(seed, args.steps).out
    result = {"seed": seed, "steps": 0, "same": 0}
    with directory(f"twins-{seed}-", args) as root:
        real, ours = Twin("real", root, args), Twin("ours", root, args)
        for n, step in enumerate(session + AFTER):
            result["steps"] += 1
            a, b = (calm(step, t.run(step, n, args.timeout)) for t in (real, ours))
            if a != b:
                result.update(step=step, n=n, real=a, ours=b, before=session[max(0, n - 6):n])
                break
            result["same"] += 1
        # Whatever ours wrote has to be sound for real git.
        check = subprocess.run([f"{args.git_dir}/git", "-C", str(ours.dir), "fsck", "--strict", "--no-dangling"], env=real.env, capture_output=True, text=True)
        result["sound"] = check.returncode == 0
        if check.returncode:
            result["fsck"] = (check.stdout + check.stderr)[:2000]
        result["whole"] = result["steps"] == result["same"]
    return result


def numbers(text):
    first, _, last = text.partition("-")
    return range(int(first), int(last or first) + 1)


def main(play=play, doc=__doc__):
    parser = argparse.ArgumentParser(description=doc, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--git-dir", type=pathlib.Path, required=True, help="build tree of upstream git")
    parser.add_argument("--ours", type=pathlib.Path, required=True)
    parser.add_argument("--seeds", type=numbers, default=range(100))
    parser.add_argument("--steps", type=int, default=40)
    parser.add_argument("--jobs", type=int, default=os.cpu_count())
    parser.add_argument("--timeout", type=int, default=20)
    parser.add_argument("--work", type=pathlib.Path)
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--show", action="store_true", help="print the sessions, run nothing")
    parser.add_argument("--json", type=pathlib.Path)
    parser.add_argument("--quiet", action="store_true")
    args = parser.parse_args()
    if args.show:
        for seed in args.seeds:
            print("\n".join(Session(seed, args.steps).out))
        return 0
    args.git_dir, args.ours = args.git_dir.resolve(), args.ours.resolve()
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda s: play(s, args), args.seeds))
    for r in results:
        if "step" in r and not args.quiet:
            print(f"--- seed {r['seed']} step {r['n']}: {r['step']}")
            for name, a, b in zip(("out", "err", "code"), r["real"], r["ours"]):
                if a != b and name == "code":
                    print(f"  code {a} {b}")
                elif a != b:
                    import difflib
                    lines = difflib.unified_diff(a.split("\n"), b.split("\n"), "real", "ours", n=1, lineterm="")
                    print("\n".join("  " + l[:160] for l in list(lines)[2:16]))
        if not r["sound"]:
            print(f"--- seed {r['seed']}: fsck says {r['fsck']}")
    steps, same = sum(r["steps"] for r in results), sum(r["same"] for r in results)
    whole = sum(r["whole"] for r in results)
    print(f"{whole} of {len(results)} sessions are the same to the end, {same} of {steps} steps; {sum(not r['sound'] for r in results)} unsound")
    if args.json:
        args.json.write_text(json.dumps(results, indent=1) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
