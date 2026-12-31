"""The ``fetchkit`` command for bashkit: URLs to Markdown.

    from bashkit import Bash
    from bashkit_fetchkit import fetchkit

    bash = Bash(commands=[fetchkit()])
"""

from ._native import AddOnCommand, __version__, fetchkit

__all__ = ["AddOnCommand", "__version__", "fetchkit"]
