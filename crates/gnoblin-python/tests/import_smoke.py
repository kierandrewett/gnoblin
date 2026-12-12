"""The module outside a plugin: its classes load, and every call into the session fails with `not running as a plugin`.

Run by `just python-sdk-smoke` with the module installed. The module needs no Gnoblin library: it reaches the session over the
bridge, which a process started by hand does not have.
"""

import gnoblin

assert gnoblin.Client.__module__ == "gnoblin", gnoblin.Client.__module__
assert gnoblin.std.Workspace.__module__ == "gnoblin.std", gnoblin.std.Workspace.__module__
assert gnoblin.services.Power.__module__ == "gnoblin.services", gnoblin.services.Power.__module__
assert gnoblin.std.SplitAxis.HORIZONTAL != gnoblin.std.SplitAxis.VERTICAL

# A record is a value of its own: it needs no session.
gaps = gnoblin.std.Gaps(inner=4.0)
assert (gaps.inner, gaps.outer) == (4.0, 0.0), (gaps.inner, gaps.outer)


async def entry(g: gnoblin.Gnoblin) -> None:
    raise AssertionError("an entry function never runs outside a plugin")


for call in (
    lambda: gnoblin.std.Workspace("main"),
    lambda: gnoblin.main(lambda g: None),
    # An `async def` entry starts an asyncio loop first, and closes it when the start fails.
    lambda: gnoblin.main(entry),
):
    try:
        call()
    except gnoblin.Error as error:
        assert error.code == "unavailable", error.code
        assert "not running as a plugin" in str(error), str(error)
        failure = error
    else:
        raise AssertionError("a call into the session succeeded outside a plugin")

print(f"gnoblin: {gnoblin.std.Workspace} loads; a call outside a plugin fails: {failure}")
