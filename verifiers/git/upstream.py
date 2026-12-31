#!/usr/bin/env python3
"""Run upstream git's own test suite against another `git`.

    upstream.py --source ~/git --git target/release/examples/git_host [t3*.sh ...]

`--source` is a built checkout of git (`make && make -C t`). Its tests are not
copied here, they are under the GPL: only names and counts leave that directory.

Each test script runs three times over the life of a result file:
  real   with the git of the checkout, to know which tests can pass here
  stub   with a git that does nothing and succeeds, to know which prove nothing
  ours   with the program given
`real` and `stub` are kept in the cache directory and run once per version.
A test counts when it passes with `real` and fails with `stub`.
"""

import argparse
import concurrent.futures
import fnmatch
import json
import os
import pathlib
import re
import signal
import subprocess
import sys
import tempfile
import time

LINE = re.compile(r"^(not ok|ok) (\d+)(.*)$")

# Scripts for programs and servers that are no part of a git client.
FOREIGN = [
    "t90*", "t91*", "t94*", "t95*", "t96*", "t97*", "t98*", "t9902*",
]


def wrapper(directory: pathlib.Path, kind: str, args) -> pathlib.Path:
    path = directory / kind
    path.mkdir(parents=True, exist_ok=True)
    source = args.source
    head = f'#!/bin/sh\ncase "$1" in --exec-path) echo {source}; exit 0;; esac\n'
    if kind == "real":
        body = f'exec {source}/git "$@"\n'
    elif kind == "stub":
        body = "exit 0\n"
    else:
        body = (
            f'GIT_HOST_ROOTS={directory}/trash GIT_HOST_READ={source}/t:{source}/templates '
            f'exec {args.git} "$@"\n'
        )
    (path / "git").write_text(head + body)
    (path / "git").chmod(0o755)
    return path


def run(script: str, kind: str, args, directory: pathlib.Path) -> dict:
    trash = directory / "trash" / kind
    trash.mkdir(parents=True, exist_ok=True)
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_TEST_INSTALLED=str(directory / kind), TEST_NO_MALLOC_CHECK="1", LC_ALL="C")
    started = time.time()
    command = ["sh", f"./{script}", f"--root={trash}", "--no-chain-lint"]
    if args.verbose:
        command.append("-v")
    process = subprocess.Popen(
        command,
        cwd=args.source / "t", env=env, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
    )
    timed_out = False
    try:
        output, _ = process.communicate(timeout=args.timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        os.killpg(process.pid, signal.SIGKILL)
        output, _ = process.communicate()
    text = output.decode("utf-8", "replace")
    if args.verbose:
        (directory / f"{script}.{kind}.log").write_text(text)
    passed, failed, skipped = [], [], []
    for line in text.splitlines():
        found = LINE.match(line)
        if not found:
            continue
        number, rest = int(found[2]), found[3]
        if "# skip" in rest or "# SKIP" in rest or "# TODO" in rest:
            skipped.append(number)
        else:
            (passed if found[1] == "ok" else failed).append(number)
    return {
        "passed": passed, "failed": failed, "skipped": skipped,
        "seconds": round(time.time() - started, 1), "timed_out": timed_out,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--source", type=pathlib.Path, required=True)
    parser.add_argument("--git", type=pathlib.Path, required=True)
    parser.add_argument("--work", type=pathlib.Path, help="scratch directory (default: a new one)")
    parser.add_argument("--cache", type=pathlib.Path, help="where results of real git are kept")
    parser.add_argument("--out", type=pathlib.Path, help="write the counts per script as JSON")
    parser.add_argument("--jobs", type=int, default=os.cpu_count())
    parser.add_argument("--timeout", type=int, default=120)
    parser.add_argument("--verbose", action="store_true", help="keep the log of each script in --work")
    parser.add_argument("--only", choices=["real", "stub", "ours"])
    parser.add_argument("scripts", nargs="*")
    args = parser.parse_args()
    args.source, args.git = args.source.resolve(), args.git.resolve()
    directory = (args.work or pathlib.Path(tempfile.mkdtemp(prefix="git-upstream-"))).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    cache_path = (args.cache or directory) / "reference.json"
    cache = json.loads(cache_path.read_text()) if cache_path.exists() else {}

    every = sorted(p.name for p in (args.source / "t").glob("t[0-9][0-9][0-9][0-9]-*.sh"))
    if args.scripts:
        scripts = [s for s in every if any(fnmatch.fnmatch(s, p) for p in args.scripts)]
    else:
        scripts = [s for s in every if not any(fnmatch.fnmatch(s, p) for p in FOREIGN)]
    kinds = [args.only] if args.only else ["real", "stub", "ours"]
    for kind in kinds:
        wrapper(directory, kind, args)
    jobs = [(s, k) for k in kinds for s in scripts if k == "ours" or k not in cache.get(s, {})]
    results: dict = {}
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        futures = {pool.submit(run, s, k, args, directory): (s, k) for s, k in jobs}
        for future in concurrent.futures.as_completed(futures):
            script, kind = futures[future]
            if kind == "ours":
                results[script] = future.result()
            else:
                cache.setdefault(script, {})[kind] = future.result()
                cache_path.write_text(json.dumps(cache))

    total = good = 0
    rows = {}
    for script in scripts:
        real = cache.get(script, {}).get("real")
        if not real or script not in results:
            continue
        stub = set(cache[script].get("stub", {}).get("passed", []))
        want = [n for n in real["passed"] if n not in stub]
        ours = results[script]
        have = set(ours["passed"])
        missing = [n for n in want if n not in have]
        total += len(want)
        good += len(want) - len(missing)
        rows[script] = {"tests": len(want), "passed": len(want) - len(missing), "failed": missing}
        if missing:
            late = " (timed out)" if ours["timed_out"] else ""
            print(f"{script}: {len(want) - len(missing)}/{len(want)}{late} failed {' '.join(map(str, missing[:40]))}")
    if total:
        print(f"TOTAL {good}/{total} = {100 * good / total:.1f}%")
    if args.out:
        args.out.write_text(json.dumps({"passed": good, "tests": total, "scripts": rows}, indent=1) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
