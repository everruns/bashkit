#!/usr/bin/env python3
"""Nightly differential search: random behaviour, nested contexts and size.

The matrices compare combinations somebody wrote down. This looks for the ones
nobody did: it draws a behaviour, up to four nested contexts and an input size
from `search.toml`, runs the script in bashkit and in the host bash, and reduces
every mismatch to its smallest script. #3199-#3203 were all of this kind.

Decisions:
- A case is a value (contexts, behaviour, size), not text, so reducing one means
  dropping a context or lowering the size and asking again.
- Four ways to be wrong. `output`: status, stdout or stderr emptiness differs.
  `limit`: bashkit reports a limit that the bare behaviour at the same size
  does not meet, so the context costs what it should not (#3203). `growth`:
  four times the steps take far more than four times as long, and not in bash.
  `hang`: no answer in time. A limit the bare behaviour meets too is fine.
- Findings are grouped by kind and behaviour, so one cause seen through many
  contexts is one entry with its smallest script.
- It reports and never gates: the run is random, a PR must not turn red for it.
  A fixed finding belongs in a matrix, which does gate.
"""

import argparse
import concurrent.futures
import dataclasses
import json
import os
import pathlib
import random
import re
import shlex
import subprocess
import sys
import threading
import time
import tomllib

import run as matrix

HERE = pathlib.Path(__file__).resolve().parent
# Bash loops forever in some drawn cases (`exec < f` inside `while ... < f`).
matrix.TIMEOUT = 8
LOCALES = ("C.UTF-8", "C")
# The search is about data, not about the quotas on commands a host can raise.
FLAGS = [
    "--no-stdin", "--timeout", "60", "--max-commands", "100000000",
    "--max-loop-iterations", "100000000", "--max-total-loop-iterations", "100000000",
]
GROWTH_RATIO = 9.0
GROWTH_MIN_SECONDS = 0.5
KINDS = {
    "output": "different result",
    "limit": "limit met only because of the context",
    "growth": "cost grows faster than the input",
    "hang": "no answer in time",
}


@dataclasses.dataclass(frozen=True)
class Case:
    """`family` is `behaviours`, `volume` or `growth`."""

    family: str
    behaviour: str
    contexts: tuple[str, ...] = ()
    size: int = 0
    locale: str = LOCALES[0]


@dataclasses.dataclass
class Finding:
    kind: str
    case: Case
    script: str
    bashkit: str
    bash: str
    drawn: str


class Space:
    """What can be drawn, and how a case becomes a script."""

    def __init__(self, spec: dict):
        self.sizes = sorted(spec["sizes"])
        self.max_depth = spec["max_depth"]
        self.contexts, self.pipes = {}, {}
        for name, value in spec["contexts"].items():
            value = value if isinstance(value, dict) else {"text": value}
            self.contexts[name] = value["text"]
            self.pipes[name] = value.get("pipes", True)
        self.behaviours = {
            name: value if isinstance(value, dict) else {"text": value}
            for name, value in spec["behaviours"].items()
        }
        self.volume = spec["volume"]
        self.growth = {k: v for k, v in spec["growth"].items() if k != "steps"}
        self.steps = spec["growth"]["steps"]

    def sizes_of(self, case: Case) -> list[int]:
        """Every size the behaviour may take, smallest first."""
        if case.family == "volume":
            return sorted(self.volume["megabytes"])
        if case.family == "growth":
            return [self.steps[0]]
        spec = self.behaviours[case.behaviour]
        if not spec.get("sized"):
            return [0]
        return [s for s in self.sizes if s <= spec.get("max", self.sizes[-1])]

    def draw(self, rng: random.Random) -> Case:
        roll = rng.random()
        names = list(self.contexts)
        if roll < 0.01:
            family, behaviour = "growth", rng.choice(list(self.growth))
        elif roll < 0.04:
            family, behaviour = "volume", "volume"
            names = [n for n in names if self.pipes[n] and n not in self.volume["avoid"]]
        else:
            family, behaviour = "behaviours", rng.choice(list(self.behaviours))
            avoid = self.behaviours[behaviour].get("avoid", [])
            names = [n for n in names if n not in avoid]
        # Growth is about the loop; one context around it is enough.
        depth = rng.randint(0, 1 if family == "growth" else self.max_depth)
        case = Case(family, behaviour, tuple(rng.choices(names, k=depth)))
        size = rng.choice(self.sizes_of(case))
        locale = rng.choice(LOCALES)
        return dataclasses.replace(case, size=size, locale=locale)

    def script(self, case: Case, size: int | None = None) -> str:
        size = case.size if size is None else size
        source = {
            "behaviours": lambda: self.behaviours[case.behaviour]["text"],
            "volume": lambda: self.volume["text"],
            "growth": lambda: self.growth[case.behaviour],
        }[case.family]()
        body = source.replace("{n}", str(size))
        for depth in range(len(case.contexts), 0, -1):
            text = self.contexts[case.contexts[depth - 1]].replace("{d}", str(depth))
            quoted = shlex.quote(body)
            # One pass: a body may itself contain the placeholder's text.
            before, mark, after = text.partition("{qbody}")
            if mark:
                body = before + quoted + after
            else:
                before, _, after = text.partition("{body}")
                body = before + body + after
        return f"{{\n{body}\n}} | wc -c" if case.family == "volume" else body


class Runner:
    def __init__(self, binary: str, space: Space, timeout: float = 10):
        self.binary, self.space, self.timeout = binary, space, timeout
        self.bare: dict[tuple, bool] = {}
        self.lock = threading.Lock()

    def bashkit(self, script: str):
        # Every launch has a file system of its own. No `cd "$(mktemp -d)"`: a
        # `$( )` before the script takes the first subshell id and hides #3199.
        try:
            return subprocess.run(
                [self.binary, *FLAGS, "-c", script],
                capture_output=True, timeout=self.timeout, stdin=subprocess.DEVNULL,
            )
        except subprocess.TimeoutExpired:
            return None

    @staticmethod
    def limited(result) -> bool:
        return b"limit" in result.stderr or b"budget exhausted" in result.stderr

    def bare_is_limited(self, case: Case) -> bool:
        """Whether the behaviour alone meets a limit at this size."""
        key = (case.family, case.behaviour, case.size)
        with self.lock:
            if key in self.bare:
                return self.bare[key]
        result = self.bashkit(self.space.script(dataclasses.replace(case, contexts=())))
        answer = result is None or self.limited(result)
        with self.lock:
            self.bare[key] = answer
        return answer

    def seconds(self, run, script: str) -> float:
        start = time.monotonic()
        run(script)
        return time.monotonic() - start

    def growth(self, case: Case):
        small, large = (self.space.script(case, n) for n in self.space.steps)
        times = []
        # Other cases run beside this one: believe only what repeats.
        for _ in range(3):
            fast, slow = self.seconds(self.bashkit, small), self.seconds(self.bashkit, large)
            times.append((fast, slow))
            fast, slow = min(t[0] for t in times), min(t[1] for t in times)
            if slow < GROWTH_MIN_SECONDS or slow < fast * GROWTH_RATIO:
                return None
        host = lambda script: matrix.run_bash(script, case.locale)
        if self.seconds(host, large) > max(self.seconds(host, small), 0.02) * GROWTH_RATIO:
            return None  # bash is quadratic here too
        a, b = self.space.steps
        return "growth", f"{a} steps {fast:.2f} s, {b} steps {slow:.2f} s", "in proportion"

    def judge(self, case: Case):
        """(kind, what bashkit did, what bash did), or None when they agree."""
        if case.family == "growth":
            return self.growth(case)
        script = self.space.script(case)
        bash = matrix.run_bash(script, case.locale)
        if bash.returncode == -1 or (bash.returncode == 127 and b"command not found" in bash.stderr):
            return None  # no oracle
        if b"${COPROC[0]}" in bash.stderr and b"Bad file descriptor" in bash.stderr:
            return None  # bash closed the pipe of a coproc that was already done
        kit = self.bashkit(script)
        if kit is None:
            return "hang", f"nothing after {self.timeout:.0f} s", show(bash)
        if matrix.same(kit, bash):
            return None
        if self.limited(kit):
            if self.bare_is_limited(case):
                return None
            if b"session command limit" in kit.stderr or b"total commands)" in kit.stderr:
                return None  # nested loops multiply the work, as they should
            return "limit", show(kit), show(bash)
        return "output", show(kit), show(bash)

    def shrink(self, case: Case, kind: str) -> Case:
        """The smallest case that is still wrong in the same way."""
        def smaller(case: Case):
            for i in range(len(case.contexts)):
                yield dataclasses.replace(case, contexts=case.contexts[:i] + case.contexts[i + 1:])
            for size in self.space.sizes_of(case):
                if size < case.size:
                    yield dataclasses.replace(case, size=size)
            if case.locale != LOCALES[0]:
                yield dataclasses.replace(case, locale=LOCALES[0])

        found = True
        while found:
            found = False
            for candidate in smaller(case):
                verdict = self.judge(candidate)
                if verdict and verdict[0] == kind:
                    case, found = candidate, True
                    break
        return case


def show(result) -> str:
    err = "" if result.stderr == b"" else f", stderr {clip(result.stderr)}"
    return f"status {result.returncode}, stdout {clip(result.stdout)}{err}"


def clip(data: bytes, limit: int = 160) -> str:
    text = data.decode("utf-8", "replace")
    return repr(text if len(text) <= limit else text[: limit // 2] + "..." + text[-limit // 2:])


def names(value: str | list[str]) -> list[str]:
    return [value] if isinstance(value, str) else value


def is_known(case: Case, kind: str, known: list[dict], bash: str = "") -> bool:
    """`contexts` is searched in the nesting, written as `outer > inner`."""
    nesting = " > ".join(case.contexts)
    return any(
        case.behaviour in names(entry.get("behaviour", case.behaviour))
        and entry.get("kind", kind) == kind
        and re.search(entry["contexts"], nesting)
        and re.search(entry.get("bash", ""), bash)
        for entry in known
    )


def group(findings: list[Finding]) -> list[list[Finding]]:
    """One list per cause (kind and behaviour), smallest case first."""
    groups: dict[tuple, dict[Case, Finding]] = {}
    for f in findings:
        groups.setdefault((f.kind, f.case.behaviour), {}).setdefault(f.case, f)
    ordered = [
        sorted(g.values(), key=lambda f: (len(f.case.contexts), f.case.size, f.script))
        for g in groups.values()
    ]
    return sorted(ordered, key=lambda g: (list(KINDS).index(g[0].kind), -len(g), g[0].case.behaviour))


def report(groups: list[list[Finding]], ran: int, seed: str) -> str:
    lines = [f"{ran} random scripts compared with bash (seed `{seed}`), {len(groups)} findings.", ""]
    for found in groups:
        first = found[0]
        fence = "`" * 4
        lines += [
            f"### {first.case.behaviour}: {KINDS[first.kind]}", "",
            f"{fence}bash", first.script, fence, "",
            f"- bash: {first.bash}", f"- bashkit: {first.bashkit}",
        ]
        if first.case.locale != LOCALES[0]:
            lines.append(f"- only with `LC_ALL={first.case.locale}`")
        if others := [" > ".join(f.case.contexts) or "no context" for f in found[1:6]]:
            lines.append(f"- also in {len(found) - 1} other contexts: {'; '.join(others)}")
        lines += [f"- replay: `python3 scripts/compat-matrix/search.py --replay {first.drawn}`", ""]
    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--bashkit", default=matrix.default_binary())
    ap.add_argument("--minutes", type=float, default=1.0)
    ap.add_argument("--cases", type=int, help="stop after this many instead of by time")
    ap.add_argument("--seed", default=str(int(time.time())))
    ap.add_argument("--jobs", type=int, default=os.cpu_count() or 2)
    ap.add_argument("--replay", metavar="SEED:N", help="run one drawn case and reduce it")
    ap.add_argument("--report", type=pathlib.Path, help="write the findings as Markdown")
    ap.add_argument("--json", type=pathlib.Path, help="write the findings as JSON")
    opts = ap.parse_args()

    space = Space(tomllib.loads((HERE / "search.toml").read_text()))
    ran = 0
    known = tomllib.loads((HERE / "known.toml").read_text())["known"]
    runner = Runner(opts.bashkit, space)
    if runner.bashkit("echo ok").stdout != b"ok\n":
        sys.exit(f"{opts.bashkit} does not run")

    deadline = float("inf")

    def one(drawn: str) -> Finding | None:
        nonlocal ran
        if time.monotonic() > deadline:
            return None
        ran += 1
        case = space.draw(random.Random(drawn))
        verdict = runner.judge(case)
        if not verdict:
            return None
        small = runner.shrink(case, verdict[0])
        # The reduced case speaks for itself; one that stopped failing (a
        # timing, a race) is not worth a report.
        verdict = runner.judge(small)
        if not verdict or is_known(small, verdict[0], known, verdict[2]):
            return None
        return Finding(verdict[0], small, space.script(small), verdict[1], verdict[2], drawn)

    if opts.replay:
        print(space.script(space.draw(random.Random(opts.replay))), "\n")
        found = one(opts.replay)
        print(report([[found]], 1, opts.replay) if found else "matches bash, or known")
        return 0

    findings, first = [], 0
    if opts.cases is None:
        deadline = time.monotonic() + opts.minutes * 60
    with concurrent.futures.ThreadPoolExecutor(opts.jobs) as pool:
        while time.monotonic() < deadline and first < (opts.cases or float("inf")):
            batch = opts.jobs * 32
            if opts.cases is not None:
                batch = min(batch, opts.cases - first)
            drawn = [f"{opts.seed}:{i}" for i in range(first, first + batch)]
            findings += [f for f in pool.map(one, drawn) if f]
            first += batch
    groups = group(findings)
    text = report(groups, ran, opts.seed)
    print(text)
    if opts.report:
        opts.report.write_text(text)
    if opts.json:
        opts.json.write_text(json.dumps([[dataclasses.asdict(f) for f in g] for g in groups], indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
