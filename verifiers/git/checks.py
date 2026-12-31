"""The checks. Each runs one of the scripts here, or tests of the crate, and
turns what it prints into evidence. The scripts work on their own, too.

Decisions:
- Likeness is measured beside real git (L2), never against what we believe it
  does. The recorded corpus alone (L1) is worth 0.6.
- A share is taken over everything tried, with nothing taken out by hand:
  what we leave out on purpose costs points, and the target allows for it.
- A program that does nothing has to score about 0. `upstream.py` counts only
  tests that such a program fails; the others compare all of the output.
"""

import json
import math
import os
import pathlib
import shutil
import subprocess

from engine import checks as E
from engine import runners as R

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
VERSION = "2.98.0"


class Missing(Exception):
    """Something this check needs is not on this machine."""


def place(ctx):
    return pathlib.Path(ctx.evidence)


def output(cmd, **kw):
    return subprocess.run([str(c) for c in cmd], capture_output=True, text=True, **kw).stdout.strip()


def source(ctx):
    """The built checkout of upstream git, at the version we follow."""
    path = ctx.git_source
    if not (path / "git").exists():
        raise Missing(f"no built git in {path}: git clone --branch v{VERSION} https://github.com/git/git, make, then --git-source")
    have = output([path / "git", "version"], env={**os.environ, "GIT_EXEC_PATH": str(path)}).split()
    if VERSION not in have:
        raise Missing(f"{path} is {' '.join(have)}, not {VERSION}")
    return path


def program(ctx):
    """Ours as a program of the host, built once per run."""
    if ctx.built.get("program") is None:
        log = place(ctx) / "build.log"
        env = {**os.environ, "CARGO_PROFILE_RELEASE_LTO": "off", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16"}
        target = ctx.target or REPO / "target"
        _, code = R.run_logged(["cargo", "build", "--release", "-q", "-p", "bashkit-git", "--example", "git_host", "--target-dir", str(target)], log, cwd=REPO, env=env)
        if code:
            raise RuntimeError(f"the build failed, see {log}")
        # A copy: a build that goes on meanwhile must not change it.
        ctx.built["program"] = shutil.copy2(target / "release/examples/git_host", place(ctx) / "git_host")
    return ctx.built["program"]


def script(ctx, name, *args):
    """Run one of our scripts, give what it wrote to its JSON file."""
    out = place(ctx) / f"{name}.json"
    flag = "--out" if name == "upstream" else "--json"
    _, code = R.run_logged(["python3", str(HERE / f"{name}.py"), *map(str, args), flag, str(out)], place(ctx) / f"{name}.log", cwd=REPO)
    if not out.exists():
        raise RuntimeError(f"{name}.py ended with {code}, see {name}.log")
    return json.loads(out.read_text())


def tests(ctx, *files):
    text, code, _ = R.cargo_test("bashkit-git", files, log=place(ctx) / "tests.log")
    found = R.cargo_files(text, files)
    if set(found) != set(files):
        raise RuntimeError(f"cargo test ended with {code} before all of {', '.join(files)} ran, see tests.log")
    passed, failed = (sum(f[n] for f in found.values()) for n in (0, 1))
    return passed, passed + failed


def corpus(ctx):
    out = E.Output()
    good, every = tests(ctx, "corpus")
    out.add("C1", "L1", 1.0 if good == every else 0.0, note=f"{good} of {every} runs, one for each kind of file system")
    return out


def corpus_again(ctx):
    """The recording is what this very git prints, and ours prints the same."""
    out = E.Output()
    _, stale = R.run_logged(["python3", str(HERE / "record.py"), "--git", str(source(ctx)), "--check"], place(ctx) / "record.log", cwd=REPO)
    good, every = tests(ctx, "corpus")
    out.add("C1", "L2", 1.0 if good == every and not stale else 0.0, note="recorded anew and compared" if not stale else "the recording is out of date, see record.log")
    return out


def sessions(ctx, name, point):
    out = E.Output()
    rows = script(ctx, name, "--git-dir", source(ctx), "--ours", program(ctx), "--seeds", ctx.seeds, "--quiet")
    whole, bad = sum(r["whole"] for r in rows), sum(not r["sound"] for r in rows)
    steps, same = sum(r["steps"] for r in rows), sum(r["same"] for r in rows)
    out.add(point, "L2", whole / len(rows), note=f"{whole} of {len(rows)} sessions, {same} of {steps} steps")
    ctx.unsound[name] = (bad, len(rows))
    if set(ctx.unsound) == {"twins", "handover"}:
        out.add("S1", "L2", sum(b for b, _ in ctx.unsound.values()), note=f"of {sum(n for _, n in ctx.unsound.values())} repositories")
    return out


def upstream(ctx):
    out = E.Output()
    cache = pathlib.Path(ctx.cache)
    cache.mkdir(parents=True, exist_ok=True)
    # The logs of a script are large: they stay out of the evidence.
    found = script(ctx, "upstream", "--source", source(ctx), "--git", program(ctx), "--cache", cache, "--work", cache / "work")
    out.add("C3", "L2", found["passed"] / found["tests"], note=f"{found['passed']:,} of {found['tests']:,} tests in {len(found['scripts'])} scripts")
    return out


def options(ctx):
    out = E.Output()
    found = script(ctx, "options", "--git-dir", source(ctx), "--ours", program(ctx), "--quiet")
    out.add("C4", "L2", found["share"], note=f"{found['known']:,} of {found['options']:,}")
    return out


def hostile(ctx):
    out = E.Output()
    good, every = tests(ctx, "hostile", "limits")
    out.add("S2", "L2", good / every, note=f"{good} of {every} tests")
    return out


def http(ctx):
    out = E.Output()
    good, every = tests(ctx, "http")
    out.add("E1", "L2", good / every, note=f"{good} of {every} tests against real git's server")
    return out


def live(ctx):
    out = E.Output()
    found = script(ctx, "live", "--git-dir", source(ctx), "--ours", program(ctx))
    good, every = found["passed"], len(found["checks"])
    note = f"{good} of {every} checks on public repositories"
    # "URL BRANCH", and "--overwrite" when that branch may exist.
    if place_to_push := os.environ.get("GIT_ROUNDTRIP", "").split():
        url, branch, *more = place_to_push
        found = script(ctx, "roundtrip", "--git-dir", source(ctx), "--ours", program(ctx), "--url", url, "--branch", branch, *more)
        good, every = good + found["passed"], every + len(found["checks"])
        note += f", {found['passed']} of {len(found['checks'])} on work pushed to {url}"
    out.add("E1", "L3", good / every, note=note)
    return out


def folders(ctx):
    out = E.Output()
    good, every = tests(ctx, "folders", "host")
    out.add("E2", "L2", good / every, note=f"{good} of {every} tests")
    return out


def bench(ctx, name, *args):
    path = place(ctx) / f"{name}.json"
    _, code = R.run_logged(["cargo", "bench", "-q", "-p", "bashkit-git", *(["--target-dir", str(ctx.target)] if ctx.target else []), "--bench", "git", "--",
                            "--real", str(source(ctx) / "git"), "--json", str(path), *args], place(ctx) / f"{name}.log", cwd=REPO,
                           env={**os.environ, "GIT_EXEC_PATH": str(source(ctx))})
    if not path.exists():
        raise RuntimeError(f"the benchmark ended with {code}, see {name}.log")
    return json.loads(path.read_text())


def speed(ctx):
    out = E.Output()
    steps = bench(ctx, "speed")["steps"]
    failed = [s["name"] for s in steps if s["error"] or not s["real_ms"]]
    ratios = {s["name"]: s["ours_ms"] / s["real_ms"] for s in steps if s["name"] not in failed}
    mean = math.exp(sum(map(math.log, ratios.values())) / len(ratios))
    worst = sorted(ratios, key=ratios.get)[-3:]
    note = f"{len(ratios)} commands, slowest beside git: " + ", ".join(f"{n} {ratios[n]:.1f}" for n in reversed(worst))
    if failed:
        out.notes.append("speed: failed: " + ", ".join(failed))
    out.add("P1", "L2", mean if not failed else mean * 10, note=note)
    return out


def big(ctx):
    out = E.Output()
    if not ctx.big_repo:
        raise Missing("--big-repo PATH: a clone of a very large repository, such as Linux")
    goal = ctx.cfg.goal["speed"]["big_ratio"]
    steps = bench(ctx, "big", "--repo", ctx.big_repo, "--big")["steps"]
    good = [s for s in steps if not s["error"] and (s["ours_ms"] <= 1000 or s["real_ms"] and s["ours_ms"] <= goal * s["real_ms"])]
    slow = [s["name"] for s in steps if s not in good]
    out.add("P2", "L2", len(good) / len(steps), note=f"{len(good)} of {len(steps)} commands" + (f", too slow: {', '.join(slow)}" if slow else ""))
    return out


def drift(ctx):
    out = E.Output()
    found = script_print(ctx, "drift", "--source", source(ctx), "--to", f"v{VERSION}", "--json")
    names = found["unknown"] + found["gone"] + found["ours_unnamed"] + found["ours_gone"]
    out.add("U1", "L2", found["share"] if not names else min(found["share"], 0.99), note=f"{found['sources']} files" + (f", to sort out: {' '.join(names[:5])}" if names else ""))
    return out


def script_print(ctx, name, *args):
    text, _ = R.run_logged(["python3", str(HERE / f"{name}.py"), *map(str, args)], place(ctx) / f"{name}.log", cwd=REPO)
    return R.last_json(text)


def coverage(ctx):
    out = E.Output()
    path = place(ctx) / "coverage.json"
    _, code = R.run_logged(["cargo", "llvm-cov", "-p", "bashkit-git", "--lib", "--tests", "--json", "--summary-only", "--output-path", str(path)],
                           place(ctx) / "coverage.log", cwd=REPO, env={**os.environ, **R.CARGO_ENV})
    if code:
        raise RuntimeError("cargo llvm-cov failed, see coverage.log")
    files = [f for f in json.loads(path.read_text())["data"][0]["files"] if "/contrib/git/src/" in f["filename"]]
    lines, hit = (sum(f["summary"]["lines"][k] for f in files) for k in ("count", "covered"))
    least = sorted(files, key=lambda f: f["summary"]["lines"]["percent"])[:4]
    note = f"{hit:,} of {lines:,} lines, least: " + ", ".join(f"{pathlib.Path(f['filename']).name} {f['summary']['lines']['percent']:.0f}%" for f in least)
    out.add("T1", "L2", hit / lines, note=note)
    return out


CHECKS = [
    E.Check("corpus", "L1", ["C1"], 1, "cargo test -p bashkit-git --test corpus", corpus, needs=("cargo",)),
    E.Check("drift", "L2", ["U1"], 0.1, "verifiers/git/drift.py", drift, needs=("git",)),
    E.Check("corpus_again", "L2", ["C1"], 1, "verifiers/git/record.py --check", corpus_again, needs=("cargo", "unshare")),
    E.Check("hostile", "L2", ["S2"], 1, "cargo test -p bashkit-git --test hostile --test limits", hostile, needs=("cargo", "git")),
    E.Check("folders", "L2", ["E2"], 1, "cargo test -p bashkit-git --test folders --test host", folders, needs=("cargo", "git")),
    E.Check("http", "L2", ["E1"], 1, "cargo test -p bashkit-git --test http", http, needs=("cargo", "git")),
    E.Check("options", "L2", ["C4"], 1, "verifiers/git/options.py", options, needs=("cargo",)),
    E.Check("twins", "L2", ["C2", "S1"], 1, "verifiers/git/twins.py", lambda c: sessions(c, "twins", "C2"), needs=("cargo",)),
    E.Check("handover", "L2", ["H1", "S1"], 1, "verifiers/git/handover.py", lambda c: sessions(c, "handover", "H1"), needs=("cargo",)),
    E.Check("speed", "L2", ["P1"], 4, "cargo bench -p bashkit-git", speed, needs=("cargo",)),
    E.Check("coverage", "L2", ["T1"], 6, "cargo llvm-cov -p bashkit-git", coverage, needs=("cargo", "cargo-llvm-cov")),
    E.Check("upstream", "L2", ["C3"], 25, "verifiers/git/upstream.py", upstream, needs=("cargo", "prove")),
    E.Check("big", "L2", ["P2"], 8, "cargo bench -p bashkit-git -- --big --repo PATH", big, needs=("cargo",)),
    E.Check("live", "L3", ["E1"], 1, "verifiers/git/live.py", live, needs=("cargo", "curl", "git")),
]
