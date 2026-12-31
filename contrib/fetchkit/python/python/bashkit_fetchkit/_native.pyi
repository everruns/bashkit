__version__: str

class AddOnCommand:
    """A command for ``Bash(commands=[...])``."""

    @property
    def name(self) -> str: ...
    @property
    def version(self) -> str: ...
    def __bashkit_command__(self) -> object: ...

def fetchkit() -> AddOnCommand:
    """The ``fetchkit`` command, for ``Bash(commands=[fetchkit()])``."""
