"""A Python program plugin on asyncio, run in a real headless session by `just sdk-session-smoke`: its entry awaits, a timer of
the loop runs after the plugin is ready, and an `async def` listener would run as a task of the same loop."""

import asyncio
import os

import gnoblin


@gnoblin.export("py-async-smoke::count")
def count(g: gnoblin.Gnoblin, *args: object) -> int:
    return len(args)


@gnoblin.main
async def plugin(g: gnoblin.Gnoblin) -> None:
    await asyncio.sleep(0)
    g.log(f"py-async-smoke: running as process {os.getpid()}")
    asyncio.get_running_loop().call_later(0.2, lambda: g.log("py-async-smoke: a timer of the loop ran"))
