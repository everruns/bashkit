#!/usr/bin/env python3
"""Real git and another `git` take turns in one repository.

    handover.py --git-dir ~/git --ours target/release/examples/git_host --seeds 0-99

Plays the random sessions of twins.py twice: with real git alone, and with a
program chosen at random for each step. Whatever one of the two leaves behind
(index, packs, reflogs, a merge or rebase that stopped half-way) the other
one has to go on from.
"""

import random
import subprocess
import sys

import twins


def play(seed, args):
    session = twins.Session(seed, args.steps).out
    with twins.directory(f"handover-{seed}-", args) as root:
        real, mixed = twins.Twin("real", root, args), twins.Twin("ours", root, args)
        # The same directory, seen by real git.
        guest = twins.Twin("real", root / "guest", args)
        guest.dir = mixed.dir
        rng = random.Random(seed)
        result = {"seed": seed, "steps": 0, "same": 0}
        order = []
        for n, step in enumerate(session + twins.AFTER):
            result["steps"] += 1
            who = rng.choice((mixed, guest)) if n < len(session) else guest
            order.append(("ours  " if who is mixed else "real  ") + step)
            a, b = twins.calm(step, real.run(step, n, args.timeout)), twins.calm(step, who.run(step, n, args.timeout))
            if a != b:
                result.update(step=step, n=n, real=a, ours=b, before=order[-8:])
                break
            result["same"] += 1
        check = subprocess.run([f"{args.git_dir}/git", "-C", str(mixed.dir), "fsck", "--strict", "--no-dangling"], env=real.env, capture_output=True, text=True)
        result["sound"] = check.returncode == 0
        if check.returncode:
            result["fsck"] = (check.stdout + check.stderr)[:2000]
        result["whole"] = result["steps"] == result["same"]
    return result


if __name__ == "__main__":
    sys.exit(twins.main(play, __doc__))
