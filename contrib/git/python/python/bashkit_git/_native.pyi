__version__: str

class AddOnCommand:
    """A command for ``Bash(commands=[...])``."""

    @property
    def name(self) -> str: ...
    @property
    def version(self) -> str: ...
    def __bashkit_command__(self) -> object: ...

def git(
    *,
    author: tuple[str, str] | None = None,
    max_object_bytes: int | None = None,
    cache_bytes: int | None = None,
) -> AddOnCommand:
    """The ``git`` command, for ``Bash(commands=[git()])``.

    Args:
        author: Name and email for commits when neither the configuration nor the
            environment of the script has them. Without it, a script sets them.
        max_object_bytes: Largest file that is read into memory or stored.
            Default 16 MiB.
        cache_bytes: Memory for objects that a command may need again. Default
            6 MiB. The shell's memory limit counts it.
    """
