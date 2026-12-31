"""How close bashkit's git is to real git. README.md has the points."""

import os
import pathlib

import checks as K
from engine.hooks import Hooks


class GitVerifier(Hooks):
    dirty_paths = ("contrib/git", "crates/bashkit/src", "verifiers/git")
    default_levels = ("L1", "L2")

    def checks(self):
        return K.CHECKS

    def add_args(self, ap):
        home = pathlib.Path.home()
        ap.add_argument("--git-source", type=pathlib.Path, default=pathlib.Path(os.environ.get("GIT_SOURCE", home / "git")),
                        help=f"a built checkout of git v{K.VERSION} (default: $GIT_SOURCE or ~/git)")
        ap.add_argument("--big-repo", help="a clone of a very large repository, for P2")
        ap.add_argument("--seeds", default="0-249", help="random sessions to play (default: 0-249)")
        ap.add_argument("--target", type=pathlib.Path, help="cargo's target directory for release builds")
        ap.add_argument("--cache", type=pathlib.Path, default=home / ".cache/bashkit-git-verifier", help="what real git does with its own tests")

    def context(self, cfg, args):
        return {"git_source": args.git_source.expanduser().resolve(), "big_repo": args.big_repo, "seeds": args.seeds, "target": args.target,
                "cache": args.cache, "built": {}, "unsound": {}}


VERIFIER = GitVerifier()
