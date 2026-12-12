"""A Python program plugin, run in a real headless session by `just sdk-session-smoke`: it says it runs and answers an export."""

import os

import gnoblin


@gnoblin.export("py-smoke::count")
def count(g: gnoblin.Gnoblin, *args: object) -> int:
    return len(args)


@gnoblin.main
def plugin(g: gnoblin.Gnoblin) -> None:
    g.log(f"py-smoke: running as process {os.getpid()}")
