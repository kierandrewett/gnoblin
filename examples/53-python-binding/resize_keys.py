"""Example 53: an input binding whose whole logic is Python, resize with keys.

    resize-keys {
        path "/path/to/examples/53-python-binding/resize_keys.py"
    }

``Super+r`` starts resizing the window that has the keyboard (or the first window when none has it). While it resizes,
the arrow keys make the window 50 pixels wider (``Right``), narrower (``Left``), taller (``Down``) or shorter (``Up``),
``Return`` keeps the new size and ``Escape`` puts the old one back. Either ends the resize.

The arrows, ``Return`` and ``Escape`` are bound only while a resize runs, and unbound when it ends: outside a resize
they reach the windows as ever. The state is a small machine of two states, ``idle`` and ``resizing``, kept in this
file.

Every line it logs starts with ``resize-keys:``.
"""

import gnoblin
from gnoblin import Binding, Client, Gnoblin, Rect

#: How many pixels one press of an arrow changes the size by.
STEP = 50.0
#: What each arrow does to the width and the height.
ARROWS = {"Right": (STEP, 0.0), "Left": (-STEP, 0.0), "Down": (0.0, STEP), "Up": (0.0, -STEP)}


class Resize:
    """The machine: ``idle`` until ``Super+r``, then ``resizing`` one window until ``Return`` or ``Escape``."""

    def __init__(self) -> None:
        self.window: Client | None = None
        self.before: Rect | None = None
        self.keys: list[Binding] = []

    @property
    def state(self) -> str:
        return "idle" if self.window is None else "resizing"

    def start(self, g: Gnoblin, event: gnoblin.BindingEvent) -> bool:
        if self.window is not None:
            return True
        clients = g.clients().to_list()
        window = next((client for client in clients if client.focused()), clients[0] if clients else None)
        if window is None or window.bounds() is None:
            g.log("resize-keys: no window to resize")
            return True
        self.window, self.before = window, window.bounds()
        context = g.input().primary()
        for key, (dw, dh) in ARROWS.items():
            self.keys.append(context.bind(key, self.grow(dw, dh)))
        self.keys.append(context.bind("Return", self.end(keep=True)))
        self.keys.append(context.bind("Escape", self.end(keep=False)))
        g.log(f"resize-keys: resizing {window.app_id()} from {size(self.before)}")
        return True

    def grow(self, dw: float, dh: float):
        def press(g: Gnoblin, event: gnoblin.BindingEvent) -> bool:
            if self.window is None or (now := self.window.bounds()) is None:
                return False
            now = Rect(x=now.x, y=now.y, width=max(now.width + dw, STEP), height=max(now.height + dh, STEP))
            self.window.set_bounds(now)
            g.log(f"resize-keys: {self.window.app_id()} is {size(now)}")
            return True

        return press

    def end(self, keep: bool):
        def press(g: Gnoblin, event: gnoblin.BindingEvent) -> bool:
            if self.window is None:
                return False
            if not keep and self.before is not None:
                self.window.set_bounds(self.before)
            kept = self.window.bounds()
            for binding in self.keys:
                binding.unbind()
            self.window, self.before, self.keys = None, None, []
            g.log(f"resize-keys: {'kept' if keep else 'put back'} {size(kept)}, {self.state}")
            return True

        return press


def size(rect: Rect | None) -> str:
    return "nothing" if rect is None else f"{rect.width:.0f}x{rect.height:.0f}"


@gnoblin.export("resize-keys::state")
def state(g: Gnoblin) -> str:
    return machine.state


machine = Resize()


@gnoblin.main
def plugin(g: Gnoblin) -> None:
    g.input().primary().bind("Super+r", machine.start)
    g.log(f"resize-keys: {machine.state}, Super+r resizes")
