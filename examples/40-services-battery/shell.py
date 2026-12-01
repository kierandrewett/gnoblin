"""Example 40 in Python: the battery, from the services library (libgnoblin-services), through the classes generated from its catalog.

    gnoblin ./shell.py

Logs what the battery reads when the shell starts and again each time it changes. Every line starts with ``battery``, as the Rust and
TypeScript shells of the same example spell it.
"""

from gnoblin import gnoblin
from gnoblin.services.power import Power

power = Power.get()


def show(why):
    state = power.state.name.lower().replace("_", "-")
    gnoblin.log(
        f"battery {why}: available={str(power.available).lower()} reason={power.reason} on_battery={str(power.on_battery).lower()}"
        f" percentage={power.percentage:g} state={state} time_left={power.time_left:g}"
    )


show("read")
power.on("changed", lambda: show("changed"))
