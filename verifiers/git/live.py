#!/usr/bin/env python3
"""Clone public repositories from the internet, and look at them with real git.

    live.py --git-dir ~/git --ours target/release/examples/git_host [URL...]
"""

import argparse
import json
import pathlib
import subprocess
import sys
import tempfile
import os

URLS = ["https://github.com/everruns/markkit", "https://gitlab.com/gitlab-org/api/client-go.git"]
# What both have to say the same about the clones.
LOOKS = ["rev-parse HEAD", "for-each-ref", "status --short --branch", "log --oneline -50", "ls-files -s", "config --get-regexp ^(branch|remote)"]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--git-dir", type=pathlib.Path, required=True)
    ap.add_argument("--ours", type=pathlib.Path, required=True)
    ap.add_argument("--json", type=pathlib.Path)
    ap.add_argument("urls", nargs="*", default=URLS)
    args = ap.parse_args()
    source, checks = args.git_dir.resolve(), []
    for url in args.urls:
        with tempfile.TemporaryDirectory(prefix="live-") as root:
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_") or k.startswith("GIT_SSL")}
            env.update(HOME=root, GIT_EXEC_PATH=str(source), GIT_CONFIG_NOSYSTEM="1", GIT_HOST_ROOTS=root, GIT_HOST_NETWORK="/".join(url.split("/")[:3]), GIT_TERMINAL_PROMPT="0")
            real, ours = str(source / "git"), str(args.ours.resolve())

            def call(git, *words, cwd=root):
                own = {k: v for k, v in env.items() if git != "git" or k != "GIT_EXEC_PATH"}
                done = subprocess.run([git, *words], cwd=cwd, env=own, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=600)
                return done.returncode, done.stdout, done.stderr

            # A build of git without libcurl cannot clone from the internet.
            cloner = real if (source / "git-remote-https").exists() else "git"

            def check(what, ok, why=""):
                checks.append({"url": url, "what": what, "ok": bool(ok)})
                print(f"{'ok  ' if ok else 'FAIL'} {url}: {what} {'' if ok else why[-400:]}")

            for kind, options in (("whole", []), ("shallow", ["--depth", "1"])):
                a = call(cloner, "clone", "-q", *options, url, f"real-{kind}")
                if a[0]:
                    print(f"real git cannot clone {url}: {a[2]}")
                    return 1
                b = call(ours, "clone", "-q", *options, url, f"ours-{kind}")
                check(f"{kind} clone", b[0] == 0, b[2])
                if b[0]:
                    continue
                check(f"{kind}: fsck", (c := call(real, "fsck", "--strict", "--no-dangling", cwd=f"{root}/ours-{kind}"))[0] == call(real, "fsck", "--strict", "--no-dangling", cwd=f"{root}/real-{kind}")[0], c[2])
                same = [look for look in LOOKS if call(real, *look.split(), cwd=f"{root}/real-{kind}") != call(real, *look.split(), cwd=f"{root}/ours-{kind}")]
                check(f"{kind}: the same as real git's clone", not same, str(same))
                c = call(ours, "fetch", cwd=f"{root}/ours-{kind}")
                check(f"{kind}: fetch", c[0] == 0, c[2])
            d = call(ours, "fetch", "-q", "--unshallow", cwd=f"{root}/ours-shallow")
            check("unshallow", d[0] == 0 and call(real, "rev-list", "--count", "HEAD", cwd=f"{root}/ours-shallow") == call(real, "rev-list", "--count", "HEAD", cwd=f"{root}/real-whole"), d[2])
    good = sum(c["ok"] for c in checks)
    print(f"{good} of {len(checks)} checks")
    if args.json:
        args.json.write_text(json.dumps({"passed": good, "checks": checks}, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
