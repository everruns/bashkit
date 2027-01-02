#!/usr/bin/env python3
"""Matrix differential testing: one behaviour, every context, against real bash.

Each file in `matrices/` names a template and its axes. The runner expands the
cartesian product, runs every case through the bashkit CLI and through the
host bash (GNU coreutils on PATH), and compares what a script observes: exit
status, stdout, and whether anything reached stderr. Comparing a behaviour
across contexts (pipeline stage kinds, operand positions, readers) is what
finds whole bug classes, where single examples find one bug.

Decisions:
- Live, not recorded: the matrices are the source and bash is the oracle.
  `--emit DIR` turns every case where bashkit already matches into a
  bash-verified spec case, so CI's spec gate keeps it from regressing.
- stderr *text* is not compared: GNU wording and quotes depend on the locale
  (`'x'` in C, `‘x’` in UTF-8). Only whether stderr is empty is, which is what
  catches silent failures. Emitted spec cases merge stderr only when the
  message has no locale-dependent quotes.
- `gaps.txt` holds the most differing cases each matrix may have. A run fails
  when a matrix has more and says when the number lags behind a better score
  (`--update-gaps` rewrites it). Counting gaps, not matches, keeps the gate
  stable on a runner that lacks some tool: its cases are skipped, which can
  only lower the count.
- `@commands` as an axis value expands to the commands bashkit provides that
  `commands.txt` lists and the host has as a program. The list is pinned so a
  runner image with extra tools does not move the gate; covering a new command
  is a deliberate edit to it.
"""

import argparse
import concurrent.futures
import itertools
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
GAPS = HERE / "gaps.txt"
TIMEOUT = 30

# Host bash runs with bashkit's sandbox identity, as the bash-oracle does, so
# a difference is behaviour, not who the shell thinks it is.
BASE_ENV = {
    # pr prints file timestamps in the sandbox default timezone.
    "TZ": "UTC",
    "HOME": "/home/sandbox",
    "USER": "sandbox",
    "TERM": "dumb",
    "PATH": "/usr/local/bin:/usr/bin:/bin",
}


def default_binary() -> str:
    for profile in ("release", "debug"):
        path = ROOT / "target" / profile / "bashkit"
        if path.exists():
            return str(path)
    return "bashkit"


def discover_commands(binary: str) -> list[str]:
    """Commands bashkit provides that the host also ships as programs."""
    out = subprocess.run(
        [binary, "--no-stdin", "-c", "compgen -c; echo; compgen -b"],
        capture_output=True, text=True, timeout=TIMEOUT, stdin=subprocess.DEVNULL,
    ).stdout
    listed, shell_builtins = out.split("\n\n", 1) if "\n\n" in out else (out, "")
    skip = set(shell_builtins.split())
    covered = {
        line.strip() for line in (HERE / "commands.txt").read_text().splitlines()
        if line.strip() and not line.startswith("#")
    }
    return sorted(
        c for c in set(listed.split())
        if c not in skip and c in covered and re.fullmatch(r"[a-z0-9][a-z0-9_.+-]*", c)
        and shutil.which(c, path=BASE_ENV["PATH"])
    )


def expand(matrix: dict, commands: list[str]) -> list[tuple[str, str, dict]]:
    """(name, script, axis values) for every combination of the matrix's axes."""
    axes = matrix.get("axes", {})
    exclude = set(matrix.get("exclude_commands", []))
    names, values = [], []
    for axis, vals in axes.items():
        if vals == "@commands":
            vals = [c for c in commands if c not in exclude]
        names.append(axis)
        values.append(vals)
    args = matrix.get("command_args", {})
    cases = []
    for combo in itertools.product(*values):
        script, label = matrix["template"], []
        bound = dict(zip(names, combo))
        # Values may name other axes (`{body}` inside a context): expand
        # until nothing is left to substitute.
        for _ in range(4):
            for axis, value in bound.items():
                if axis == "cmd":
                    value = " ".join(filter(None, [value, args.get(value, "")]))
                script = script.replace("{" + axis + "}", value)
        for axis, value in bound.items():
            slug = re.sub(r"[^a-z0-9]+", "_", value.lower()).strip("_")[:40]
            label.append(f"{axis}{values[names.index(axis)].index(value)}_{slug}")
        cases.append(("__".join(label), script, bound))
    return cases


def run_bashkit(binary: str, script: str, *, fresh_dir: bool = True) -> subprocess.CompletedProcess:
    # The VFS starts in /home/user whatever the process cwd is; give every
    # case a fresh directory there.
    prelude = 'cd "$(mktemp -d)" || exit 99\n' if fresh_dir else ''
    try:
        return subprocess.run(
            [binary, "--no-stdin", "-c", prelude + script],
            capture_output=True, timeout=TIMEOUT, stdin=subprocess.DEVNULL,
        )
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess([], -1, b"<timeout>", b"<timeout>")


def host_bash(args: list[str], work: str, locale: str) -> subprocess.CompletedProcess:
    """Run bash, and end what the case leaves in the background: a job that
    still creates files makes the removal of `work` fail."""
    with subprocess.Popen(
        ["bash", *args], cwd=work, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        stdin=subprocess.DEVNULL, env=dict(BASE_ENV, LC_ALL=locale),
        start_new_session=True,
    ) as bash:
        try:
            out, err = bash.communicate(timeout=TIMEOUT)
            return subprocess.CompletedProcess(args, bash.returncode, out, err)
        except subprocess.TimeoutExpired:
            return subprocess.CompletedProcess(args, -1, b"<timeout>", b"<timeout>")
        finally:
            try:
                os.killpg(bash.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def case_dir() -> tempfile.TemporaryDirectory:
    # A killed process can finish one last write, and `setsid` leaves the group.
    return tempfile.TemporaryDirectory(ignore_cleanup_errors=True)


def run_bash(script: str, locale: str) -> subprocess.CompletedProcess:
    with case_dir() as work:
        # From a file, not `bash -c`: a fatal error (`set -u`) ends
        # `bash -c` with 127 but a script with 1, as bashkit does.
        path = pathlib.Path(work) / ".case.sh"
        path.write_text(script)
        return host_bash([str(path)], work, locale)


def same(kit, bash, compare: str = "exact") -> bool:
    """`exact`: status, stdout and whether stderr is empty. `shape`: status
    and whether stdout and stderr are empty (help and version text differ)."""
    out_same = (
        kit.stdout == bash.stdout
        if compare == "exact"
        else (kit.stdout == b"") == (bash.stdout == b"")
    )
    return (
        kit.returncode == bash.returncode
        and out_same
        and (kit.stderr == b"") == (bash.stderr == b"")
    )


# Bash itself can answer a case in two ways: in `cat <(echo a; echo b >&3)`
# nothing orders `cat` and the substitution. One unlucky host run must not
# read as a difference.
HOST_RETRIES = 4


def evaluate(binary, locale, case, compare="exact"):
    name, script, bound = case
    bash = run_bash(script, locale)
    if bash.returncode == 127 and b"command not found" in bash.stderr:
        return name, script, None, bash, bound  # host lacks a tool: not a case
    if bash.returncode == -1:
        return name, script, None, bash, bound  # the host tool hung: no oracle
    kit = run_bashkit(binary, script)
    for _ in range(HOST_RETRIES):
        if same(kit, bash, compare):
            break
        again = run_bash(script, locale)
        if same(kit, again, compare):
            bash = again
    return name, script, kit, bash, bound


FATAL_STATUS = "the host gate runs `bash -c`, where a fatal expansion error is 127; a script's is 1"


def fatal_status_differs(script: str, locale: str) -> bool:
    """Whether `bash -c`, which the host parity gate (`bash_comparison_tests`)
    runs, prints or returns something else than the script file recorded here."""
    recorded = run_bash(script, locale)
    with case_dir() as work:
        inline = host_bash(["-c", script], work, locale)
    if inline.returncode == -1:
        return False
    # Only the known difference is marked; any other must fail the gate. An EXIT
    # trap may print the status as well (`bye 1`).
    if recorded.returncode == 1 and inline.returncode == 127:
        return inline.stdout in (recorded.stdout, recorded.stdout.replace(b"bye 1\n", b"bye 127\n"))
    return recorded.stdout.replace(b"rc 1\n", b"rc 127\n") == inline.stdout != recorded.stdout


def spec_case(prefix: str, name: str, script: str, bash, locale: str, skip: list[str], binary: str, paused: bool = False) -> str | None:
    """A bash-verified spec case for a matching result, or None."""
    if any(re.search(p, script) for p in skip):
        return None  # output that varies run to run (timings)
    merged = f"{{ {script}\n}} 2>&1"
    quoted = any(q in bash.stderr for q in (b"'", "‘".encode(), b"`"))
    body, expect = script, bash.stdout
    # bashkit writes a builtin's stdout before its stderr, so a merged
    # expectation is only stable when the case prints at most one stdout
    # line (the template's status echo).
    if bash.stderr and not quoted and bash.stdout.count(b"\n") <= 1:
        merged_run = run_bash(merged, locale)
        # Record the message text only where bashkit already says it; the
        # wording gaps stay visible in a live run (`--wording`), not as red
        # spec cases.
        if run_bashkit(binary, merged).stdout == merged_run.stdout:
            body, expect = merged, merged_run.stdout
    if not expect or not expect.endswith(b"\n"):
        return None  # the spec format cannot express a missing final newline
    try:
        text = expect.decode()
    except UnicodeDecodeError:
        return None
    lines = [f"### {prefix}_{name}"[:120]]
    if paused:
        lines.append("### paused_time")
    lines.append(body)
    if bash.returncode:
        lines.append(f"### exit_code: {bash.returncode}")
    if fatal_status_differs(body, locale):
        lines.append(f"### bash_diff: {FATAL_STATUS}")
    lines += ["### expect", text.rstrip("\n"), "### end", ""]
    return "\n".join(lines)


def read_gaps() -> dict[str, int]:
    if not GAPS.exists():
        return {}
    pairs = (l.split() for l in GAPS.read_text().splitlines() if l and not l.startswith("#"))
    return {k: int(v) for k, v in pairs}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("matrices", nargs="*", help="matrix names (default: all)")
    ap.add_argument("--bashkit", default=default_binary())
    ap.add_argument("--locale", default="C.UTF-8")
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 2)
    ap.add_argument("--show", type=int, default=5, help="differences to print per matrix")
    ap.add_argument("--top", type=int, default=12, help="axis values to list by differences")
    ap.add_argument("--emit", type=pathlib.Path, help="write matching cases as spec files here")
    ap.add_argument("--update-gaps", action="store_true")
    ap.add_argument(
        "--wording", action="store_true",
        help="also list matching cases whose stderr text differs (not gated; for triage)",
    )
    opts = ap.parse_args()

    files = sorted((HERE / "matrices").glob("*.toml"))
    if opts.matrices:
        files = [f for f in files if f.stem in opts.matrices]
    commands = discover_commands(opts.bashkit)
    gaps, scores, failed = read_gaps(), {}, False

    with concurrent.futures.ThreadPoolExecutor(opts.jobs) as pool:
        for path in files:
            matrix = tomllib.loads(path.read_text())
            matrix.setdefault("name", path.stem)
            cases = [(n, (matrix.get("setup", "") + "\n" + s).strip(), b) for n, s, b in expand(matrix, commands)]
            compare = matrix.get("compare", "exact")
            results = list(pool.map(lambda c: evaluate(opts.bashkit, opts.locale, c, compare), cases))
            results = [r for r in results if r[2] is not None]
            matching = [r for r in results if same(r[2], r[3], compare)]
            print(f"== {path.stem}: {len(matching)}/{len(results)} match bash ({opts.locale})")
            differing = [r for r in results if not same(r[2], r[3], compare)]
            scores[path.stem] = len(differing)
            for axis in matrix.get("axes", {}):
                counts = {}
                for r in differing:
                    counts[r[4][axis]] = counts.get(r[4][axis], 0) + 1
                worst = sorted(counts.items(), key=lambda kv: -kv[1])[: opts.top]
                if worst and len(matrix["axes"]) > 1:
                    print(f"  by {axis}: " + ", ".join(f"{v!r}={n}" for v, n in worst))
            for name, script, kit, bash, _ in differing[: opts.show]:
                print(f"  - {name}\n    $ {script.splitlines()[-1]}")
                print(f"    bashkit: rc={kit.returncode} out={kit.stdout[:120]!r} err={kit.stderr[:120]!r}")
                print(f"    bash:    rc={bash.returncode} out={bash.stdout[:120]!r} err={bash.stderr[:120]!r}")
            if opts.wording:
                def wording(r):
                    merged = f"{{ {r[1]}\n}} 2>&1"
                    want = run_bash(merged, opts.locale).stdout
                    got = run_bashkit(opts.bashkit, merged).stdout
                    return r[0], r[1], got, want
                for name, script, got, want in pool.map(wording, [r for r in matching if r[3].stderr]):
                    if got != want:
                        print(f"  wording {name}\n    $ {script.splitlines()[-1]}")
                        print(f"    bashkit: {got[:160]!r}\n    bash:    {want[:160]!r}")
            allowed = gaps.get(path.stem)
            if allowed is not None and len(differing) > allowed:
                print(f"  FAIL: {len(differing)} differences, gaps.txt allows {allowed}")
                failed = True
            elif allowed is not None and len(differing) < allowed and not opts.update_gaps:
                print(f"  note: gaps.txt allows {allowed}; run with --update-gaps")
            if opts.emit and compare == "exact":
                # A large matrix commits every Nth case; CI still runs them all.
                sample = matching[:: matrix.get("emit_every", 1)]
                specs = [spec_case(matrix["name"].replace("-", "_"), n, s, b, opts.locale, matrix.get("emit_skip", []), opts.bashkit, matrix.get("emit_paused_time", False)) for n, s, _, b, _ in sample]
                header = (
                    f"# {matrix.get('description', path.stem)}\n"
                    f"# Generated by scripts/compat-matrix/run.py --emit from matrices/{path.name};\n"
                    "# expected output recorded from GNU bash. Regenerate, do not edit.\n\n"
                )
                opts.emit.mkdir(parents=True, exist_ok=True)
                (opts.emit / f"matrix-{path.stem}.test.sh").write_text(header + "\n".join(s for s in specs if s))

    if opts.update_gaps:
        GAPS.write_text("# <matrix> <most cases allowed to differ from bash>\n" + "".join(f"{k} {v}\n" for k, v in sorted({**gaps, **scores}.items())))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
