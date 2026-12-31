"""The ``llm`` command for bashkit: language models in shell scripts.

    from bashkit import Bash
    from bashkit_llm import llm

    bash = Bash(commands=[llm(anthropic_key=key, max_calls=50)], timeout_seconds=300)
"""

from ._native import AddOnCommand, LlmCommand, __version__, llm

__all__ = ["AddOnCommand", "LlmCommand", "__version__", "llm"]
