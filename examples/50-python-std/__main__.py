"""Example 50: a Python plugin on the desktop objects of the std library.

    python-std {
        path "/path/to/examples/50-python-std"
    }

The plugin is this directory: the session runs it with ``python3`` (its ``__main__.py``), and ``import gnoblin`` finds the
SDK the session installs, with no pip step. A file beside it (``layouts.py``) is an ordinary import.

- One workspace, ``main``, with a gap of 10 between tiles and 20 to the screen's edge, tiles its windows in equal
  columns with ``Columns``, a layout written in Python (``layouts.py``).
- ``Super+1`` to ``Super+4`` give the workspace a layout: the Python columns, then three of the library's own (a master
  and stack, a grid of two columns, a monocle).
- Every window gets rounded corners and a border through a style.
- A listener on the windows says where each one opens; the export ``python-std::layout`` answers the layout's name.

Every line it logs starts with ``python-std:``. Saving any file of the directory reloads the plugin.
"""

import os

import gnoblin
from gnoblin import Gnoblin, std

from layouts import FIRST, LAYOUTS

#: The name of the layout the workspace has now.
current = FIRST[0]


@gnoblin.export("python-std::layout")
def layout_name(g: Gnoblin) -> str:
    return current


def switch(workspace: std.Workspace, name: str, make):
    def press(g: Gnoblin, event: gnoblin.BindingEvent) -> bool:
        global current
        workspace.set_layout(make())
        current = name
        g.log(f"python-std: the layout is {name}")
        return True

    return press


@gnoblin.main
def plugin(g: Gnoblin) -> None:
    # A workspace outlives the generation that made it: a reload finds the one the plugin made before.
    workspaces = std.Workspaces.get()
    workspace = workspaces.by_id("main")
    if workspace is None:
        workspace = std.Workspace("main", name="Main")
        workspaces.add(workspace)
    workspace.set_gaps(std.Gaps(inner=10.0, outer=20.0))
    workspace.set_layout(FIRST[1]())
    std.FocusPolicy.get().start()

    style = std.ClientStyle.of_clients()
    style.set_corner_radius(std.CornerRadius(all=12.0))
    style.set_borders([std.Border(width=2.0, color="#3584e4")])

    keys = g.input().primary()
    for chord, (name, make) in LAYOUTS.items():
        keys.bind(chord, switch(workspace, name, make))

    def opened(g: Gnoblin, client: gnoblin.Client, *_) -> None:
        g.log(f"python-std: {client.app_id()} opened on {workspace.id()} (process {os.getpid()})")

    g.on_client_created(opened)
    g.log(f"python-std: running as process {os.getpid()} with the layout {current}")
