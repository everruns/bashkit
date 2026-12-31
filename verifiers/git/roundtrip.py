#!/usr/bin/env python3
"""Work on a real server together with real git: change, commit, push, merge, rebase.

    roundtrip.py --git-dir ~/git --ours target/release/examples/git_host \\
        --url https://github.com/OWNER/REPOSITORY --branch NAME

Two clones share a new branch of the repository, one worked on by our git and
one by real git. After each push the other side fetches it, and real git checks
the objects and does each of our merges again, which has to give the same files.
The branch must not exist yet, and is deleted at the end. With `--overwrite` it
may exist, loses what it has, and stays: for accounts that may not delete one.
Needs an account that may push; a credential in the URL or a proxy brings it.
"""

import argparse
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time


class Side:
    def __init__(self, name, program, root, env):
        self.name, self.program, self.env = name, program, env
        self.dir = root / name

    def run(self, *words, cwd=None):
        done = subprocess.run([self.program, *words], cwd=cwd or self.dir, env=self.env, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, errors="replace", timeout=600)
        return done.returncode, done.stdout.rstrip("\n"), done.stderr

    def ok(self, *words, cwd=None):
        code, out, err = self.run(*words, cwd=cwd)
        if code:
            raise RuntimeError(f"{self.name}: git {' '.join(words)}: exit {code}\n{out}\n{err}")
        return out

    def commit(self, name, text, message):
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        self.ok("add", name)
        self.ok("commit", "-q", "-m", message)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--git-dir", type=pathlib.Path, required=True)
    ap.add_argument("--ours", type=pathlib.Path, required=True)
    ap.add_argument("--url", required=True)
    ap.add_argument("--branch", required=True)
    ap.add_argument("--overwrite", action="store_true")
    ap.add_argument("--json", type=pathlib.Path)
    args = ap.parse_args()
    source, branch, checks = args.git_dir.resolve(), args.branch, []
    remote = f"origin/{branch}"

    def check(what, ok, why=""):
        checks.append({"what": what, "ok": bool(ok)})
        print(f"{'ok  ' if ok else 'FAIL'} {what} {'' if ok else str(why)[-600:]}", flush=True)

    with tempfile.TemporaryDirectory(prefix="roundtrip-") as tmp:
        root = pathlib.Path(tmp).resolve()
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_") or k.startswith("GIT_SSL")}
        env.update(HOME=str(root), GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0", GIT_EDITOR="true")
        for who in ("AUTHOR", "COMMITTER"):
            env[f"GIT_{who}_NAME"] = os.environ.get("GIT_USER_NAME", "Round Trip")
            env[f"GIT_{who}_EMAIL"] = os.environ.get("GIT_USER_EMAIL", "roundtrip@example.com")
        # A build of git without libcurl cannot reach a server.
        real_env = dict(env)
        program = "git"
        if (source / "git-remote-https").exists():
            program, real_env["GIT_EXEC_PATH"] = str(source / "git"), str(source)
        real = Side("real", program, root, real_env)
        host = "/".join(args.url.split("/")[:3])
        ours = Side("ours", str(args.ours.resolve()), root, {**env, "GIT_HOST_ROOTS": str(root), "GIT_HOST_NETWORK": host})

        heads = real.ok("ls-remote", "--symref", args.url, "HEAD", cwd=root)
        if heads.startswith(f"ref: refs/heads/{branch}\t"):
            print(f"{branch} is the main branch of {args.url}")
            return 1
        if not args.overwrite and real.ok("ls-remote", args.url, f"refs/heads/{branch}", cwd=root):
            print(f"{branch} exists in {args.url}; this needs a new branch")
            return 1
        started = time.time()

        def arrived(what):
            """Real git gets what we pushed, and finds nothing wrong with it."""
            real.ok("fetch", "-q")
            mine, theirs = ours.ok("rev-parse", "HEAD"), real.ok("rev-parse", remote)
            fsck = real.run("fsck", "--strict", "--no-dangling", cwd=ours.dir)
            check(f"{what}: real git has it", mine == theirs, f"{mine} {theirs}")
            check(f"{what}: fsck", fsck[0] == 0 and not fsck[1], fsck)
            real.ok("reset", "-q", "--hard", remote)

        def merged_alike(what):
            """Real git makes the same files of the two parents of our merge."""
            tree = real.run("merge-tree", "--write-tree", "HEAD^1", "HEAD^2", cwd=ours.dir)[1]
            check(f"{what}: the same files as real git's merge", tree == ours.ok("rev-parse", "HEAD^{tree}"), tree)

        def subjects(side, span):
            return side.ok("log", "--format=%s", span).split("\n")

        pushed = False
        try:
            ours.ok("clone", "-q", args.url, "ours", cwd=root)
            real.ok("clone", "-q", args.url, "real", cwd=root)
            base = ours.ok("rev-parse", "HEAD")
            lines = [f"line {n}" for n in range(1, 41)]

            def text(**changes):
                for at, line in changes.items():
                    lines[int(at[1:]) - 1] = line
                return "\n".join(lines) + "\n"

            ours.ok("checkout", "-q", "-b", branch)
            ours.commit("roundtrip/a.txt", text(), "ours: start")
            pushed = True
            ours.ok("push", "-q", "-u", *(["--force"] if args.overwrite else []), "origin", branch)
            real.ok("fetch", "-q")
            real.ok("checkout", "-q", "-B", branch, "--track", remote)
            arrived("push of a new branch")

            before = list(lines)
            real.commit("roundtrip/a.txt", text(l5="real 5"), "real: line 5")
            real.ok("push", "-q")
            theirs, lines[:] = list(lines), before
            ours.commit("roundtrip/a.txt", text(l30="ours 30"), "ours: line 30")
            refused = ours.run("push")
            check("push is refused while the server has more", refused[0] == 1 and "[rejected]" in refused[2] and "fetch first" in refused[2], refused)
            ours.ok("pull", "-q", "--no-rebase", "--no-edit")
            lines[4] = theirs[4]
            check("pull merges both changes", (ours.dir / "roundtrip/a.txt").read_text() == text(), ours.ok("diff", "HEAD^1"))
            merged_alike("pull")
            ours.ok("push", "-q")
            arrived("push of a merge")

            real.commit("roundtrip/b.txt", "real\n", "real: b")
            real.ok("push", "-q")
            ours.commit("roundtrip/c.txt", "ours\n", "ours: c")
            ours.commit("roundtrip/a.txt", text(l12="ours 12"), "ours: line 12")
            ours.ok("pull", "-q", "--rebase")
            check("pull --rebase puts our commits on top", subjects(ours, "HEAD~3..") == ["ours: line 12", "ours: c", "real: b"], subjects(ours, "HEAD~3.."))
            ours.ok("push", "-q")
            arrived("push after a rebase")

            real.commit("roundtrip/a.txt", "\n".join(lines).replace("line 20", "real 20") + "\n", "real: line 20")
            real.ok("push", "-q")
            ours.commit("roundtrip/a.txt", text(l20="ours 20"), "ours: line 20")
            stopped = ours.run("pull", "--no-rebase", "--no-edit")
            status = ours.ok("status", "--short")
            check("a conflict stops the pull", stopped[0] == 1 and "CONFLICT (content)" in stopped[1] and status == "UU roundtrip/a.txt", (stopped, status))
            check("real git sees the same conflict", real.ok("status", "--short", cwd=ours.dir) == status and real.ok("diff", cwd=ours.dir) == ours.ok("diff"))
            (ours.dir / "roundtrip/a.txt").write_text(text(l20="both 20"))
            ours.ok("add", "roundtrip/a.txt")
            ours.ok("commit", "-q", "--no-edit")
            ours.ok("push", "-q")
            arrived("push of a solved conflict")

            ours.ok("checkout", "-q", "-b", "topic", "HEAD^1")
            ours.commit("roundtrip/topic.txt", "topic\n", "topic: file")
            topic = (ours.dir / "roundtrip/a.txt").read_text().replace("ours 20", "topic 20")
            ours.commit("roundtrip/a.txt", topic, "topic: line 20")
            stopped = ours.run("rebase", branch)
            check("a conflict stops the rebase", stopped[0] == 1 and "CONFLICT (content)" in stopped[1], stopped)
            (ours.dir / "roundtrip/a.txt").write_text(text(l20="topic 20"))
            ours.ok("add", "roundtrip/a.txt")
            ours.ok("rebase", "--continue")
            check("rebase --continue ends it", subjects(ours, f"{branch}..") == ["topic: line 20", "topic: file"], subjects(ours, f"{branch}.."))
            ours.ok("checkout", "-q", branch)
            ours.ok("merge", "-q", "--no-ff", "-m", "merge topic", "topic")
            merged_alike("merge --no-ff")
            ours.ok("push", "-q")
            arrived("push of a merged topic")

            ours.ok("revert", "--no-edit", "-m", "1", "HEAD")
            ours.ok("cherry-pick", "topic")
            ours.ok("push", "-q")
            arrived("push of a revert and a cherry-pick")

            ours.ok("commit", "-q", "--amend", "-m", "topic: again")
            refused = ours.run("push")
            check("push of a changed commit is refused", refused[0] == 1 and "non-fast-forward" in refused[2], refused)
            ours.ok("push", "-q", "--force-with-lease")
            arrived("push --force-with-lease")
            real.commit("roundtrip/b.txt", "real again\n", "real: b again")
            real.ok("push", "-q")
            ours.ok("commit", "-q", "--amend", "-m", "topic: once more")
            refused = ours.run("push", "--force-with-lease")
            check("the lease keeps what others pushed", refused[0] == 1 and "stale info" in refused[2], refused)
            ours.ok("fetch", "-q")
            ours.ok("reset", "-q", "--hard", "@{u}")

            ours.ok("clone", "-q", "--depth", "1", "--branch", branch, args.url, "shallow", cwd=root)
            whole, ours.dir = ours.dir, root / "shallow"
            ours.commit("roundtrip/d.txt", "from a shallow clone\n", "ours: shallow")
            ours.ok("push", "-q")
            arrived("push from a shallow clone")
            ours.dir = whole
            ours.ok("pull", "-q")
            check("pull moves forward", ours.ok("rev-parse", "HEAD") == real.ok("rev-parse", "HEAD"))
            look = ("log", "--graph", "--format=%H %P %an %s", f"{base}..")
            check("log --graph is that of real git", ours.ok(*look) == real.ok(*look))

            if not args.overwrite:
                ours.ok("push", "-q", "origin", f":{branch}")
                check("push deletes the branch", not real.ok("ls-remote", args.url, f"refs/heads/{branch}"))
        except RuntimeError as error:
            check("every step works", False, error)
        finally:
            # Only the branch that this run made, which it saw missing before.
            if pushed and not args.overwrite and real.run("ls-remote", "--exit-code", args.url, f"refs/heads/{branch}", cwd=root)[0] == 0:
                print("deleting the branch:", real.run("push", "-q", args.url, f":refs/heads/{branch}")[2].strip() or "done")
    good = sum(c["ok"] for c in checks)
    print(f"{good} of {len(checks)} checks in {time.time() - started:.0f} s")
    if args.json:
        args.json.write_text(json.dumps({"passed": good, "checks": checks}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
