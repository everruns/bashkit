from collections.abc import Mapping, Sequence
from typing import Optional

__version__: str

class AddOnCommand:
    """A command for ``Bash(commands=[...])``."""

    @property
    def name(self) -> str: ...
    @property
    def version(self) -> str: ...
    def __bashkit_command__(self) -> object: ...

class LlmCommand(AddOnCommand):
    """The ``llm`` command. Its limits and totals are over all shells that have it."""

    @property
    def calls_used(self) -> int: ...
    @property
    def tokens_used(self) -> int:
        """Input and output tokens."""
    @property
    def cost_usd(self) -> float:
        """Sum of the known costs: from the provider or from a price table."""

def llm(
    *,
    anthropic_key: Optional[str] = None,
    openai_key: Optional[str] = None,
    gemini_key: Optional[str] = None,
    openrouter_key: Optional[str] = None,
    base_urls: Optional[Mapping[str, str]] = None,
    default_model: Optional[str] = None,
    aliases: Optional[Mapping[str, str]] = None,
    allow_models: Optional[Sequence[str]] = None,
    max_calls: Optional[int] = None,
    max_total_tokens: Optional[int] = None,
    max_output_tokens: Optional[int] = None,
    max_input_bytes: Optional[int] = None,
    max_response_bytes: Optional[int] = None,
    timeout_seconds: Optional[float] = None,
) -> LlmCommand:
    """The ``llm`` command, for ``Bash(commands=[llm(...)])``.

    Each key turns its provider on; a script can neither read nor replace it.
    Make one command for each tenant: the limits count over its lifetime.

    Args:
        base_urls: Another base URL for a provider, such as
            ``{"openai": "http://localhost:8000/v1"}``.
        default_model: The model without ``-m``.
        aliases: Short names for models.
        allow_models: Allow only these models.
        max_calls: Model calls in total. Default 1000.
        max_total_tokens: Input and output tokens in total.
        max_output_tokens: Output tokens of one call.
        max_input_bytes: What one call may send. Default 20 MiB.
        max_response_bytes: What one reply may have. Default 8 MiB.
        timeout_seconds: Time of one call. Default 600. The shell's own timeout,
            30 seconds by default, also applies.

    Raises:
        ValueError: No key, or a model that these providers do not have.
    """
