__version__: str

class AddOnCommand:
    """A command for ``Bash(commands=[...])``."""

    @property
    def name(self) -> str: ...
    @property
    def version(self) -> str: ...
    def __bashkit_command__(self) -> object: ...

def markkit() -> AddOnCommand:
    """The ``mk`` command, for ``Bash(commands=[markkit()])``."""
