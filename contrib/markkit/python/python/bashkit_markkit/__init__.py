"""The ``markkit`` command for bashkit: documents to Markdown.

    from bashkit import Bash
    from bashkit_markkit import markkit

    bash = Bash(commands=[markkit()])
"""

from ._native import AddOnCommand, __version__, markkit

__all__ = ["AddOnCommand", "__version__", "markkit"]
