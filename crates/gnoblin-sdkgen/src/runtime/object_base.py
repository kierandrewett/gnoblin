"""The runtime the generated object classes share: the native module, the handle of a library object and the checks of values that go in."""

from __future__ import annotations

import dataclasses
import enum
import functools
import re
import weakref
from typing import Any, Callable

import _gnoblin_objects as native
from gnoblin.errors import GnoblinError

_classes: dict[tuple[str, str], type] = {}
_naming = False


def _identity(obj: Any) -> str | None:
    """The `id` of `obj` as text, when it has one that can be read: a failed read of it names nothing and is not another failure."""
    global _naming
    if _naming or obj is None:
        return None
    _naming = True
    try:
        ident = getattr(obj, "id", None)
        return str(ident) if isinstance(ident, (str, int)) and not isinstance(ident, bool) else None
    except Exception:
        return None
    finally:
        _naming = False


# The library words a refusal with the names of the catalog: a member is `class.member` and a parameter or a field of a record is its
# own name. A script spells them as the generated class does, so the member that knows both (its `spell` table,
# `(class, {member: (spelling, {name: spelling})})`) writes the script's spelling in their place.
_LABEL = re.compile(
    r"`([a-z][a-z0-9_]*)\.([a-z][a-z0-9_]*)`((?:\[\d+\]|\.[a-z][a-z0-9_]*)*)(?:: `([a-z][a-z0-9_]*)`((?:\[\d+\]|\.[a-z][a-z0-9_]*)*))?"
)
_TARGET = re.compile(r"^([A-Za-z0-9_]+)(#[^.:\s]*)?\.([a-z][a-z0-9_]*)(?=:|\(|$)")
_STEP = re.compile(r"\.([a-z][a-z0-9_]*)")


def _respell(message: str, class_name: str, spell: tuple[str, dict[str, Any]], shown: str | None = None) -> str:
    """`message` with the catalog's names of the members of the class `spell` describes written as the class `class_name` spells them: the
    label of the member (`class.member`, then a record's fields or a list's indexes, then the parameter a refusal names) and a site the
    library names (`Class#id.member`), first in its own words or as the whole of `message`. A name `spell` does not know is left as it is.
    Both are written with the class a script reaches the member on, `shown`, which for a member an augment adds is the class it adds it to
    (`Gnoblin`)."""
    schema, members = spell
    shown = shown or class_name

    def path(steps: str, names: dict[str, str]) -> str:
        return _STEP.sub(lambda step: "." + names.get(step.group(1), step.group(1)), steps)

    def label(found: re.Match[str]) -> str:
        owner, name, steps, parameter, parameter_steps = found.groups()
        entry = members.get(name) if owner == schema else None
        if entry is None:
            return found.group(0)
        spelling, names = entry
        text = f"`{shown}.{spelling}`{path(steps, names)}"
        if parameter is not None:
            text += f": `{names.get(parameter, parameter)}`{path(parameter_steps, names)}"
        return text

    def target(found: re.Match[str]) -> str:
        owner, ident, name = found.groups()
        entry = members.get(name) if owner == class_name else None
        return found.group(0) if entry is None else f"{shown}{ident or ''}.{entry[0]}"

    return _TARGET.sub(target, _LABEL.sub(label, message), count=1)


def _site(text: str) -> str:
    """The site `text` names, as it is compared with a target: a library may spell the member as the script it was written for did
    (`gnoblin.requestTransition` for `Gnoblin.request_transition`), so letter case, `_` and the `()` of a call are not compared."""
    return text.removesuffix("()").replace("_", "").lower()


def _target(obj: Any, shown: str, member: str) -> str:
    """The target of a call of `member` on `obj` as the script reaches it on the class `shown`: `Class#id.member` when `obj` has an `id`
    that can be read, and `Class.member` otherwise (no object, or none with an id). The one place a script names the site of a refusal;
    the Rust client's is `gnoblin_object::site`."""
    ident = _identity(obj)
    return f"{shown}.{member}" if ident is None else f"{shown}#{ident}.{member}"


def _place(target: str, lead: str | None, words: str) -> str:
    """The words of a refusal at `target`. The site the library named, `lead` (or, when it reported none, the lead of its own words), is
    dropped when it is `target` in another spelling, and kept first when it is another site."""
    if lead is not None:
        return words if _site(lead) == _site(target) else f"{lead}: {words}"
    first, colon, rest = words.partition(": ")
    return rest if colon and first and _site(first) == _site(target) else words


def _named(
    error: GnoblinError,
    obj: Any,
    class_name: str,
    member: str,
    spell: tuple[str, dict[str, Any]] | None = None,
    shown: str | None = None,
) -> GnoblinError:
    """`error` with the target `_target` gives and the message that begins with it. The native module gives a library's failure its
    `words` and the site the library named, `lead`. The names of the catalog in them are written as the class spells them when the member
    gives its `spell` table. `Class` is `shown`, the class a script reaches the member on, when it is given."""
    if getattr(error, "target", None) is not None:
        return error
    target = _target(obj, shown or class_name, member)

    def spelled(text: str) -> str:
        return text if spell is None else _respell(text, class_name, spell, shown)

    words = getattr(error, "words", None)
    lead = getattr(error, "lead", None)
    words = spelled(words if isinstance(words, str) else str(error))
    lead = spelled(lead) if isinstance(lead, str) else None
    error.target = target
    error.args = (f"{target}: {_place(target, lead, words)}",)
    return error


# A value on its way in is checked here before it reaches the library (a record's type, a variant of a family). A refusal of a value
# inside a list or a record names the same target and path as the library's own refusals: the member's target, the parameter of a
# method, and the `[index]` and `.field` steps down to the value (`ClientStyle.shadows[0]: ...`, `` Probe.total: `points`[1]: ... ``).
# The steps are added as the refusal leaves each list, record and argument on the way out (`each`, `step`, `arg`), and the member puts
# the target first (`named`). A value the call was given directly is refused in its own words, which name its class.
_PATH = "_gnoblin_path"


def refuse(words: str) -> TypeError:
    """A refusal of a value on its way in: a `TypeError` with `words`, which a member puts after its target and the path to the value
    when the value was inside a list or a record. The path is `[parameter, steps, words]`."""
    error = TypeError(words)
    setattr(error, _PATH, [None, "", words])
    return error


def _within(error: BaseException, step: str) -> None:
    """Puts `step` before the path `error` names, when it is a refusal of a value on its way in."""
    path = getattr(error, _PATH, None)
    if path is not None:
        path[1] = step + path[1]


def each(items: Any, encode: Callable[[Any], Any]) -> list[Any]:
    """The items of a list on their way in, each written by `encode`: a refusal of one names its index."""
    written = []
    for index, item in enumerate(items):
        try:
            written.append(encode(item))
        except TypeError as error:
            _within(error, f"[{index}]")
            raise
    return written


def step(name: str, encode: Callable[[], Any]) -> Any:
    """The field `name` of a record on its way in, written by `encode`: a refusal inside it names the field."""
    try:
        return encode()
    except TypeError as error:
        _within(error, f".{name}")
        raise


def arg(name: str, encode: Callable[[], Any]) -> Any:
    """The argument `name` of a method on its way in, written by `encode`: a refusal inside it names the parameter."""
    try:
        return encode()
    except TypeError as error:
        path = getattr(error, _PATH, None)
        if path is not None:
            path[0] = name
        raise


def named(
    class_name: str | None,
    member: str,
    static: bool = False,
    spell: tuple[str, dict[str, Any]] | None = None,
    shown: str | None = None,
) -> Callable[[Callable[..., Any]], Callable[..., Any]]:
    """Makes a failure of the library in the decorated member a `GnoblinError` that names `class_name` (the class of the object when it is
    none), the object and `member`. A bad argument is a `TypeError` (a `RangeError` for a number out of range), and is left as it is but
    for the names of the catalog in its words, which are written as the class spells them when the member gives its `spell` table; a
    refusal of a value inside a list or a record names the target and the path to it (`refuse`). `shown` is the class a script reaches
    the member on when it is not `class_name`: a member an augment adds is on the class it adds it to (`Gnoblin`), and a refusal names
    that one."""

    def wrap(fn: Callable[..., Any]) -> Callable[..., Any]:
        @functools.wraps(fn)
        def run(*args: Any, **kwargs: Any) -> Any:
            try:
                return fn(*args, **kwargs)
            except GnoblinError as error:
                obj = None if static or not args else args[0]
                raise _named(error, obj, class_name or type(obj).__name__, member, spell, shown) from None
            except TypeError as error:
                obj = None if static or not args else args[0]
                owner = class_name or type(obj).__name__
                path = getattr(error, _PATH, None)
                if path is not None and path[1]:
                    param = "" if path[0] is None else f": `{path[0]}`"
                    error.args = (f"{_target(obj, shown or owner, member)}{param}{path[1]}: {path[2]}",)
                    setattr(error, _PATH, None)
                elif spell is not None and error.args and isinstance(error.args[0], str):
                    error.args = (_respell(error.args[0], owner, spell, shown), *error.args[1:])
                raise

        return run

    return wrap


def open(namespace: str) -> Any:
    """The namespace the library serves. Raises ImportError when the library is not installed."""
    return native.open(namespace)


def ids(namespace: Any, name: str, names: list[str]) -> Callable[[], list[int]]:
    """The ids of the class `name` and its members `names` (`p:text`, `m:insert`, `s:changed`), asked of the library when first used."""
    found: list[int] | None = None

    def lookup() -> list[int]:
        nonlocal found
        if found is None:
            found = namespace.ids(name, names)
        return found

    return lookup


def same(value: Any) -> Any:
    return value


def opt(value: Any, convert: Callable[[Any], Any]) -> Any:
    return None if value is None else convert(value)


def need(value: Any, what: str) -> Any:
    if value is None:
        raise TypeError(f"{what} is required")
    return value


def always(value: Any, what: str) -> Any:
    """`value` of the property `what`, which the catalog says always has an object: a none answer is the library's fault."""
    if value is None:
        raise GnoblinError(f"{what} has no object, but the catalog says the library always has one")
    return value


def enum_(cls: type[enum.IntEnum], value: Any) -> Any:
    """`value` as a member of `cls`: a member, or the name the catalog gives it (`"follow-mouse"`)."""
    if isinstance(value, cls):
        return value
    if isinstance(value, str):
        member = cls.__members__.get(value.upper().replace("-", "_"))
        if member is not None:
            return member
    names = ", ".join(member.name.lower() for member in cls)
    raise TypeError(f"{value!r} is not a value of {cls.__name__} ({names})")


class Listener:
    """A listener of an object's signal or property. It lasts until it is stopped or the generation ends, not until it is collected."""

    __slots__ = ("_namespace", "_registration")

    def __init__(self, namespace: Any, registration: int) -> None:
        self._namespace = namespace
        self._registration = registration

    def stop(self) -> None:
        """Stops hearing. A second call does nothing."""
        registration, self._registration = self._registration, 0
        if registration:
            try:
                self._namespace.unlisten(registration)
            except GnoblinError as error:
                raise _named(error, None, "Listener", "stop") from None


@dataclasses.dataclass
class Timing:
    """How a property is written over a time."""

    seconds: float
    delay: float = 0.0
    tween: int = 0
    samples: list[float] = dataclasses.field(default_factory=list)


def timing(value: Timing) -> tuple[float, float, int, list[float]]:
    if not isinstance(value, Timing):
        raise TypeError(f"expected a Timing, got {type(value).__name__}")
    return (float(value.seconds), float(value.delay), int(value.tween), list(value.samples))


def register(namespace: str, name: str, cls: type) -> None:
    """Remembers the class a library object of the name `name` is read as."""
    _classes[(namespace, name)] = cls


# One library object is one script object: each object the script holds is filed under the identity of its handle (`handle.key`, the
# namespace and the handle), so an object handed over twice is the same Python object both times and `is`, `==`, `in` and a dict key work
# on it. The second delivery's handle is dropped, which releases its reference, since the script object holds one already.
_live: weakref.WeakValueDictionary[Any, Any] = weakref.WeakValueDictionary()


def _remember(handle: Any, instance: Any) -> Any:
    try:
        _live[handle.key] = instance
    except TypeError:
        # A class with no weak reference slot (an implemented interface) is not filed: the script made it and holds it already.
        pass
    return instance


def wrap(namespace: str, handle: Any, fallback: type) -> Any:
    """The script object that holds the library object of `handle`: the one there is, or a new instance of the class the library says it
    is (of `fallback` when the script has no such class)."""
    found = _live.get(handle.key)
    if found is not None:
        return found
    cls = _classes.get((namespace, handle.class_name), fallback)
    return _remember(handle, cls._wrap(handle))


class _Held:
    """What an object the library made and a script object the library calls through have in common: the handle the library knows it by."""

    __slots__ = ()

    @classmethod
    def _wrap(cls, handle: Any) -> Any:
        instance = object.__new__(cls)
        instance._h = handle
        return instance


class Implementor(_Held):
    """The base of the generated interface classes: an object the library calls through, once it has been given to a call."""

    _h: Any = None


def defines(obj: Any, name: str, label: str) -> bool:
    """Whether a script object answers the method `name` of the interface `label`: it does with a callable, and an object that holds anything else there is refused."""
    member = getattr(obj, name, None)
    if callable(member):
        return True
    if member is not None:
        raise TypeError(f"{label}.{name}: expected a callable, got {type(member).__name__}")
    return False


def ref(value: Any, implement: Callable[[Any], Any] | None = None) -> Any:
    """An object on its way in: a library object, or a script object that implements an interface (`implement` makes the library's side)."""
    handle = getattr(value, "_h", None)
    if handle is None:
        if implement is None or not isinstance(value, Implementor):
            raise TypeError(f"expected an object the library made, got {type(value).__name__}")
        handle = implement(value)
        value._h = handle
    return handle


def ref_to(value: Any, cls: type, what: str) -> Any:
    """An object of another namespace's class on its way in. The wire carries no namespace and the two libraries issue the same handle numbers, so a value that is not an instance of `cls` is refused here, before the library could mistake it for one of its own."""
    if not isinstance(value, cls):
        raise TypeError(f"expected {what}, got {type(value).__name__}")
    return ref(value)


_extra_finders: dict[type, dict[str, tuple[str, type]]] = {}


def augment_find(target: type, kind: str, method: str, query: type) -> None:
    """Adds the kind `kind` to the `find` of the core class `target`: its objects are listed by the method `method`, which a library above added, filtered by the record class `query`. A kind the class has of its own is never replaced."""
    _extra_finders.setdefault(target, {})[kind] = (method, query)


def find(service: Any, label: str, finders: dict[str, tuple[str, type]], kind: Any, filter: Any = None) -> list[Any]:
    """`find(kind, filter)` of a service: the objects of one kind that match `filter`: a query, a dict of field values, or a function that keeps an object when it returns a true value."""
    extra: dict[str, tuple[str, type]] = {}
    for cls in reversed(type(service).__mro__):
        extra.update(_extra_finders.get(cls, {}))
    finders = {**extra, **finders}
    entry = finders.get(kind) if isinstance(kind, str) else None
    if entry is None:
        raise TypeError(f"{label}.find: no kind {kind!r}; the kinds that work are {', '.join(finders)}")
    method, query = entry
    if filter is not None and not isinstance(filter, query):
        if callable(filter):
            return [found for found in getattr(service, method)() if filter(found)]
        if not isinstance(filter, dict):
            raise TypeError(f"{label}.find({kind!r}): the filter is a {query.__name__}, a dict of fields or a function, not {type(filter).__name__}")
        known = [field.name for field in dataclasses.fields(query)]
        for key in filter:
            if key not in known:
                raise TypeError(f"{label}.find({kind!r}): no field {key!r} (known: {', '.join(known)})")
        filter = query(**filter)
    return getattr(service, method)(filter)


def callback(fn: Callable[..., Any], decoders: tuple[Callable[[Any], Any], ...], encode: Callable[[Any], Any]) -> Callable[[int, list[Any]], Any]:
    """A function the library calls: `decoders` read its arguments and `encode` writes what it answers."""
    if not callable(fn):
        raise TypeError(f"expected a callable, got {type(fn).__name__}")

    def run(member: int, args: list[Any]) -> Any:
        return encode(fn(*[decode(arg) for decode, arg in zip(decoders, args)]))

    return run


class Object(_Held):
    """A library object a script holds. It is released when the script's last reference goes."""

    __slots__ = ("_h", "__weakref__")

    _IDS: Callable[[], list[int]]
    _EVENTS: dict[str, tuple[int, tuple[Callable[[Any], Any], ...]]]
    _NS: Any

    def __init__(self, handle: Any) -> None:
        self._h = handle
        _remember(handle, self)

    @named(None, "destroy")
    def destroy(self) -> None:
        """Ends the object and its children, whoever else holds it."""
        self._h.destroy()

    def on(self, event: str, handler: Callable[..., Any] | None = None) -> Any:
        """Calls `handler` each time `event` happens, until the returned listener is stopped. Without a handler it is a decorator."""
        spec = self._EVENTS.get(event)
        if spec is None:
            raise TypeError(f"no event {event!r}; the events are {', '.join(self._EVENTS)}")
        at, decoders = spec

        def attach(fn: Callable[..., Any]) -> Listener:
            if not callable(fn):
                raise TypeError(f"expected a callable, got {type(fn).__name__}")

            def run(member: int, args: list[Any]) -> None:
                fn(*[decode(arg) for decode, arg in zip(decoders, args)])

            try:
                return Listener(self._NS, self._h.listen(self._IDS()[at], run))
            except GnoblinError as error:
                raise _named(error, self, type(self).__name__, event) from None

        if handler is not None:
            return attach(handler)

        def decorator(fn: Callable[..., Any]) -> Callable[..., Any]:
            attach(fn)
            return fn

        return decorator

    def __repr__(self) -> str:
        return f"<{type(self).__name__} {self._h!r}>"


_augmented: set[tuple[type, str]] = set()


def _augmentable(target: type, name: str) -> None:
    """Refuses a member the class has of its own; a library that is loaded again replaces what it added before."""
    if hasattr(target, name) and (target, name) not in _augmented:
        raise TypeError(f"{target.__name__} has a member {name!r} of its own: a library cannot add one of the same name")
    _augmented.add((target, name))


def augment_property(
    target: type, name: str, read: Callable[[Any], Any], write: Callable[[Any, Any], None] | None = None
) -> None:
    """Adds the property `name` to the core class `target`, which reads `read(obj)` for the object it is read on. With `write`, an
    assignment calls `write(obj, value)`; without it the property is read-only."""
    _augmentable(target, name)
    setter = None if write is None else lambda self, value: write(self, value)
    setattr(target, name, property(lambda self: read(self), setter))


def augment_method(target: type, name: str, run: Callable[..., Any]) -> None:
    """Adds the method `name` to the core class `target`, which calls `run(obj, *args, **kwargs)` for the object it is called on."""
    _augmentable(target, name)

    def method(self: Any, *args: Any, **kwargs: Any) -> Any:
        return run(self, *args, **kwargs)

    method.__name__ = name
    setattr(target, name, method)


def assign(obj: Any, label: str, props: Any, options: Any, request: Callable[[Callable[[], None], Any], Any]) -> Any:
    """`set(props, options)` of an object: writes each property `props` names in one transition, which `request(work, options)` commits.
    Every key must be a writable property of the object, or nothing is written."""
    if not isinstance(props, dict):
        raise TypeError(f"{label}.set: expects a dict of properties")
    for key in props:
        found = getattr(type(obj), key, None) if isinstance(key, str) else None
        if not isinstance(found, property) or found.fset is None:
            raise TypeError(f"{label}.set: {key} is not a writable property")

    def work() -> None:
        for key, value in props.items():
            setattr(obj, key, value)

    return request(work, options)
