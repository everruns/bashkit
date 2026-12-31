# Verifiers

A verifier is a program that says how good something is: a score from 0 to 100, from
points that it measures itself. Tests in CI say whether something broke. A verifier
says how far it is from the goal, and is run by hand, before a release or while
somebody works on the score.

| Verifier | Question |
|---|---|
| [`git`](git/README.md) | How close is `contrib/git` to real git? |

`lib/` is the engine that they share. It comes from
[everruns](https://github.com/everruns/everruns), where it was made.

```bash
verifiers/git/verify --help
cd verifiers/lib && python3 -m unittest discover -s tests -t .
```

Rules:

- The goal of a verifier (`goal.toml`) belongs to the owner. Work on the score never
  edits it: a result under another goal does not count.
- A point is measured, or it earns nothing. Nobody writes a result by hand.
- `--record` adds a run to `results.jsonl`, only from a clean checkout.
