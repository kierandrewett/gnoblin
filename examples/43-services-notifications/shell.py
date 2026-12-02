"""Example 43 in Python: the shell side of the notification daemon, from the services library (libgnoblin-services).

    gnoblin ./shell.py

Serves notifications, so Gnoblin owns org.freedesktop.Notifications for the session, and logs what the library reads when the shell
starts and what it is told after: notifications that arrive, are sent again under their id, or close. Binds ``Super+s`` to serve again,
``Super+Return`` to choose the first action of the newest notification, ``Super+d`` to dismiss it and ``Super+r`` to reply to it. Every
line starts with ``notifications``, as the Rust and TypeScript shells of the same example spell it.
"""

from gnoblin import Gnoblin, gnoblin
from gnoblin.services.notifications import Notifications, ServerOptions

notifications = Notifications.get()


def flag(value):
    return str(value).lower()


def describe(notification):
    return f"{notification.app_name}:{notification.summary}:{'+'.join(action.key for action in notification.actions)}"


def show_notifications(why):
    gnoblin.log(
        f"notifications {why}: available={flag(notifications.available)} reason={notifications.reason}"
        f" serving={flag(notifications.serving)} owner={notifications.owner}"
        f" open={','.join(describe(notification) for notification in notifications.open)}"
    )


def settled(name, operation):
    """Logs how an operation settled."""
    operation.then(lambda: gnoblin.log(f"notifications {name}: ok"))
    operation.catch(lambda error, code: gnoblin.log(f"notifications {name}: {code} {error}"))


def newest():
    """The notification that arrived last."""
    open_notifications = notifications.open
    return open_notifications[-1] if open_notifications else None


def serve():
    settled("serve", notifications.serve(ServerOptions(actions=True, inline_reply=True)))


def watch(notification):
    notification.on("summary_changed", lambda summary: gnoblin.log(f"notifications summary: {summary}"))


def serve_again(event):
    serve()
    return True


def choose_action(event):
    notification = newest()
    if notification is not None and notification.actions:
        key = notification.actions[0].key
        settled(f"invoke {notification.summary} {key}", notification.invoke(key))
    return True


def dismiss(event):
    notification = newest()
    if notification is not None:
        settled(f"dismiss {notification.summary}", notification.dismiss())
    return True


def reply(event):
    notification = newest()
    if notification is not None:
        settled(f"reply {notification.summary}", notification.reply("ok"))
    return True


def added(notification):
    watch(notification)
    gnoblin.log(f"notifications added: {describe(notification)}")


context = Gnoblin.get().input.primary
context.bind("Super+s", serve_again)
context.bind("Super+Return", choose_action)
context.bind("Super+d", dismiss)
context.bind("Super+r", reply)

for name in ("available_changed", "serving_changed", "owner_changed"):
    notifications.on(name, lambda value: show_notifications("changed"))


def agent_appeared(available):
    """The services role may start after the shell: serve again when the agent appears."""
    if available and not notifications.serving:
        serve()


notifications.on("available_changed", agent_appeared)
notifications.on("added", added)
notifications.on("replaced", lambda notification: gnoblin.log(f"notifications replaced: {describe(notification)}"))
notifications.on(
    "closed", lambda notification, reason: gnoblin.log(f"notifications closed: {notification.summary} {reason.name.lower()}")
)
for notification in notifications.open:
    watch(notification)
show_notifications("read")
serve()
