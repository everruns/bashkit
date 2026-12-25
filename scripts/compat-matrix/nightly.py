#!/usr/bin/env python3
"""Explore bounded combinations of known shell behaviours on the nightly runner."""
import argparse
import itertools
import os
import random
import re
import statistics
import time

from run import default_binary, run_bash, run_bashkit, same

# Only these fixed templates, integer sizes and wrappers run in host bash.
# Keep outputs small even at the largest boundary.
CASES = {
    "trap": "trap 'echo bye' EXIT; x=$(echo {n}); echo \"[$x]\"",
    "stdin": 'f() {{ echo "$1"; }}; seq 1 {n} | while read -r n; do f "$n" | cat; done',
    "entries": "mapfile -t a < <(seq 1 {n}); a+=(x); echo ${{#a[@]}}",
    "append": "a=(); for ((i=0;i<{n};i++)); do a+=(x); done; echo ${{#a[@]}}",
    "redirect": "head -c 1000000 /dev/zero > f; p=\"cat $(printf 'f %.0s' {{1..{n}}})\"; {{ $p; true; }} > /dev/null; echo $?",
}
WRAPS = ("( %s )", "{ %s; } | cat", 'x=$(%s); echo "$x"', "{ %s; } > r%d; cat r%d")
SIZES = {
    "trap": (1, 10),
    "stdin": (1, 2, 5, 20),
    "entries": (1, 99999, 100000, 100001),
    "append": (1, 32, 256, 1024),
    "redirect": (1, 8, 16, 20),
}


def render(case, size, wraps):
    body = CASES[case].format(n=size)
    for level, fmt in enumerate(wraps):
        body = fmt.replace("%d", str(level)) % body
    return body


def difference(binary, script, locale):
    want = run_bash(script, locale)
    # The mktemp command substitution consumes the first subshell ID,
    # hiding EXIT trap inheritance bugs. Each launch already has a fresh VFS.
    got = run_bashkit(binary, script, fresh_dir=False)
    if want.returncode == -1 or got.returncode == -1:
        return "timeout"
    if same(got, want):
        return None
    if got.returncode > 0 and re.search(rb'limit exceeded|exceeds .*limit', got.stderr, re.I):
        # A limit is valid unless a trailing no-op alone triggers it.
        # Compare the same payload with the same wrappers and redirect.
        if "{ $p; true; }" in script:
            control = script.replace("{ $p; true; }", "{ $p; }")
            if same(run_bashkit(binary, control, fresh_dir=False), run_bash(control, locale)):
                return "inconsistent limit"
        return None
    if got.returncode != want.returncode:
        return "status"
    return "output" if got.stdout != want.stdout else "diagnostic"


def reduce_case(binary, case, size, wraps, locale, reason):
    # Breadth first over every subset of at most three wrappers. Then try
    # smaller boundary sizes, retaining the original kind of mismatch.
    for depth in range(len(wraps) + 1):
        for subset in itertools.combinations(wraps, depth):
            for n in SIZES[case]:
                if n > size:
                    break
                script = render(case, n, subset)
                if difference(binary, script, locale) == reason:
                    return script
    return render(case, size, wraps)


def elapsed(binary, n):
    samples = []
    for _ in range(3):
        start = time.monotonic()
        result = run_bashkit(binary, render("append", n, ()))
        if result.returncode or result.stdout.strip() != str(n).encode():
            return None
        samples.append(time.monotonic() - start)
    return statistics.median(samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bashkit", default=default_binary())
    parser.add_argument("--seed", type=int, default=int(time.time()))
    parser.add_argument("--samples", type=int, default=48)
    args = parser.parse_args()
    rng = random.Random(args.seed)
    print(f"## Bash differential search (seed {args.seed})")
    print(f"Replay with `python3 scripts/compat-matrix/nightly.py --seed {args.seed} --samples {args.samples}`")
    cases = [("trap", 1, (WRAPS[1],)), ("stdin", 5, ()), ("entries", 100000, ()),
             ("redirect", 20, ())]
    for _ in range(args.samples):
        case = rng.choice(list(CASES))
        cases.append((case, rng.choice(SIZES[case]), rng.choices(WRAPS, k=rng.randrange(4))))
    groups = {}
    for locale in ("C", "C.UTF-8"):
        os.environ["LC_ALL"] = locale
        for case, size, wraps in cases:
            script = render(case, size, wraps)
            reason = difference(args.bashkit, script, locale)
            if reason:
                key = (case, locale, reason)
                if key not in groups:
                    groups[key] = reduce_case(args.bashkit, case, size, wraps, locale, reason)
    print(f"\n{2 * len(cases)} comparisons, {len(groups)} mismatch groups")
    for (case, locale, reason), script in groups.items():
        print(f"\n### {case} ({locale}, {reason})\n\n```bash\n{script}\n```")
    small, large = (elapsed(args.bashkit, n) for n in (2000, 8000))
    if small and large:
        print(f"\nArray append, 2,000 to 8,000 entries, {small:.3f}s to {large:.3f}s")
        if large > 9 * small:
            print("**Investigate superlinear append cost**")
    else:
        print("Array timing failed. Check the append result and execution limits.")


if __name__ == "__main__":
    main()
