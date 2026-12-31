"""The ``git`` command for bashkit: real repositories in the virtual filesystem.

from bashkit import Bash
from bashkit_git import git

bash = Bash(commands=[git(author=("Agent", "agent@example.com"))])
"""

from ._native import AddOnCommand, __version__, git

__all__ = ["AddOnCommand", "__version__", "git"]
