#!/usr/bin/env python3
"""Compare the map contrib/git/upstream.toml with a version of real git.

    drift.py --source ~/git                      the version last reviewed
    drift.py --source ~/git --to v2.99.0         what changed since
    drift.py --source ~/git --to v2.99.0 --accept   after the review

For each of our files whose upstream side changed, prints the files, and the
commits where the history is there (`git fetch --unshallow`). Also prints
files that no list names, and entries for files that are gone. The exit code
is 1 when something needs a look.
"""

import argparse
import json
import pathlib
import subprocess
import sys
import tomllib

REPO = pathlib.Path(__file__).resolve().parents[2]
CRATE = REPO / "contrib/git"


def git(source, *args):
    done = subprocess.run(["git", "-C", source, *args], capture_output=True, text=True)
    if done.returncode:
        raise SystemExit(f"git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout


def tree(source, rev):
    """{path: blob} of the files that matter."""
    out = {}
    for line in git(source, "ls-tree", "-r", rev).splitlines():
        head, path = line.split("\t", 1)
        out[path] = head.split()[2]
    return out


def is_source(path):
    folder, _, name = path.rpartition("/")
    if folder in ("", "builtin", "refs", "xdiff", "ewah", "negotiator"):
        return name.endswith((".c", ".sh", ".perl")) and not name.startswith("generate-") and name not in (
            "ci.sh", "check-builtins.sh", "check_bindir")
    return False


def load():
    with open(CRATE / "upstream.toml", "rb") as f:
        return tomllib.load(f)


def parts(plan, files):
    """[(ours, theirs)] with the manual page of each builtin added."""
    out = []
    for part in plan["part"]:
        theirs = list(part["theirs"])
        for path in part["theirs"]:
            if path.startswith("builtin/"):
                page = f"Documentation/git-{path[8:-2]}.adoc"
                if page in files and page not in theirs:
                    theirs.append(page)
        out.append((part["ours"], theirs))
    return out


def look(source, rev, lock):
    """What differs between the map, the reviewed version and `rev`."""
    plan, files = load(), tree(source, rev)
    known = {p for part in plan["part"] for p in part["theirs"]} | {p for l in plan["left_out"] for p in l["files"]}
    sources = {p for p in files if is_source(p)}
    mapped = parts(plan, files)
    changed = []
    for ours, theirs in mapped:
        new = [p for p in theirs if p in files and lock.get("files", {}).get(p) != files[p]]
        if new:
            changed.append((ours, new))
    src = CRATE / "src"
    own = {str(p.relative_to(CRATE)) for p in src.rglob("*.rs")}
    named = {p for part in plan["part"] for p in part["ours"]}
    stale = {p for _, new in changed for p in new}
    good = [p for p in sources if p in known and p not in stale]
    return {
        "files": files, "mapped": mapped, "changed": changed,
        "unknown": sorted(sources - known), "gone": sorted(p for p in known if p not in files),
        "ours_unnamed": sorted(own - named), "ours_gone": sorted(named - own),
        "sources": len(sources), "share": len(good) / max(1, len(sources)),
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--source", required=True, help="a clone of git")
    ap.add_argument("--to", help="tag or commit (default: the one last reviewed)")
    ap.add_argument("--accept", action="store_true", help="write upstream.lock: this version is reviewed")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args()
    path = CRATE / "upstream.lock"
    lock = json.loads(path.read_text()) if path.exists() else {}
    rev = args.to or lock.get("commit") or "HEAD"
    found = look(args.source, rev, lock)
    if args.accept:
        ids = {p: found["files"][p] for _, theirs in found["mapped"] for p in theirs if p in found["files"]}
        lock = {"version": args.to or rev, "commit": git(args.source, "rev-parse", f"{rev}^{{commit}}").strip(), "files": dict(sorted(ids.items()))}
        path.write_text(json.dumps(lock, indent=1) + "\n")
        found = look(args.source, rev, lock)
    if args.json:
        print(json.dumps({k: v for k, v in found.items() if k not in ("files", "mapped")}, indent=1))
    else:
        print(f"{rev}, reviewed: {lock.get('version', 'never')}. {found['share']:.1%} of {found['sources']} source files are accounted for.")
        for ours, new in found["changed"]:
            print(f"\n{', '.join(ours)}")
            for p in new:
                print(f"    {p}" + ("" if p in lock.get("files", {}) else "  (new)"))
                if lock.get("commit") and p in lock["files"]:
                    span = f"{lock['commit']}..{rev}"
                    done = subprocess.run(["git", "-C", args.source, "log", "--oneline", "--no-merges", "-20", span, "--", p], capture_output=True, text=True)
                    print("".join(f"        {l}\n" for l in done.stdout.splitlines()), end="")
        for title, key in (("In git, but in no list", "unknown"), ("In a list, but no longer in git", "gone"),
                           ("Ours, but in no list", "ours_unnamed"), ("In a list, but no longer ours", "ours_gone")):
            if found[key]:
                print(f"\n{title}: {' '.join(found[key])}")
    return int(any(found[k] for k in ("changed", "unknown", "gone", "ours_unnamed", "ours_gone")))


if __name__ == "__main__":
    sys.exit(main())
