// The runtime the generated object classes share: the native layer, the handle of a library object and the encoding of the values that
// need a mark when they go in.
const native = globalThis.__gnoblinObjects;
if (native === undefined) {
  throw new Error(
    "the object classes need the JavaScript runtime library (libgnoblin-runtime-js): this shell host has no `__gnoblinObjects`",
  );
}

export { native };

/** The slot a library object is held in, on the object. */
export const HANDLE = Symbol("gnoblin.handle");

// A script's reference to a library object ends when the script's object is collected. The object holds a native guard of its slot
// (`native.guard`), a value of the engine's own whose finaliser runs as the object is freed: it files the slot for release and runs no
// script. The engine lets go of the slot at the next frame, so a script object that is made and dropped queues no promise job, and a
// shell that does this on every event still comes to rest. (A `FinalizationRegistry` is not an option: the engine runs each of its
// callbacks as a promise job, and a job left at the end of a frame is a frame due at once.)
//
// One library object is one script object: `live` maps the identity of each object the script holds (`native.key`) to its script object,
// so an object handed over twice is the same script object both times and `===`, `indexOf` and a `Map` key work on it. The second
// delivery's reference is released at once, since the script object already holds one. The entry of an object that was collected is
// dropped when its identity is next handed over, or when the map has doubled since it was last swept.
const live = new Map();
const GUARD = Symbol("gnoblin.guard");
let sweepAt = 256;

/** Drops the entries of `live` whose script object was collected. */
function sweep() {
  for (const [key, ref] of live) {
    if (ref.deref() === undefined) {
      live.delete(key);
    }
  }
  sweepAt = Math.max(256, live.size * 2);
}

/** The script object that already holds the object of `slot`, which then lets `slot` go; or none, with the key to file it under. */
function held(slot) {
  const key = native.key(slot);
  const found = live.get(key)?.deref();
  if (found !== undefined) {
    native.release(slot);
  } else {
    live.delete(key);
  }
  return { found, key };
}

/** Makes `instance` hold `slot` filed under `key`, and drop it when the instance is collected. */
function hold(instance, slot, key) {
  if (live.size >= sweepAt) {
    sweep();
  }
  live.set(key, new WeakRef(instance));
  instance[HANDLE] = slot;
  instance[GUARD] = native.guard(slot);
  return instance;
}

const classes = new Map();

/**
 * What a failed call on a library object throws: `code` says why (`not_found`, `read_only`, ...) and `target` names the object and
 * member, as in `Client#7.x`. The message begins with the target. A bad argument is not one of these: it is a `TypeError` or a
 * `RangeError`, because it is the script's own mistake and no state is involved.
 *
 * It is one class with the `GnoblinError` of the TypeScript library (`gnoblin-core/errors`), which a shell that imports both has: the
 * module that loads first makes it under a key of the symbol registry and the other takes that one, so `instanceof` holds whichever
 * module the shell imported it from.
 */
export const GnoblinError = (globalThis[Symbol.for("gnoblin.GnoblinError")] ??= class GnoblinError extends Error {
  constructor(code, target, message) {
    super(`${target}: ${message}`);
    this.name = "GnoblinError";
    this.code = code;
    this.target = target;
  }
});

let naming = false;

/** The `id` of `self` as text, when it has one that can be read: a failed read of it names nothing and is not another failure. */
function identity(self) {
  if (naming || self === undefined || self === null) {
    return undefined;
  }
  naming = true;
  try {
    const id = self.id;
    return typeof id === "string" || typeof id === "number" ? String(id) : undefined;
  } catch {
    return undefined;
  } finally {
    naming = false;
  }
}

// The library words a refusal with the names of the catalog: a member is `class.member` and a parameter or a field of a record is its
// own name, all in snake_case. A script spells them as the generated class does, so the call site that knows both (its `spell` table,
// `[class, { member: [spelling, { name: spelling }] }]`) writes the script's spelling in their place.
const LABEL =
  /`([a-z][a-z0-9_]*)\.([a-z][a-z0-9_]*)`((?:\[\d+\]|\.[a-z][a-z0-9_]*)*)(?:: `([a-z][a-z0-9_]*)`((?:\[\d+\]|\.[a-z][a-z0-9_]*)*))?/g;
const TARGET = /^([A-Za-z0-9_]+)(#[^.:\s]*)?\.([a-z][a-z0-9_]*)(?=:|\(|$)/;

/** What `map` holds under `key` as its own entry, or none. */
function own(map, key) {
  return map !== undefined && Object.prototype.hasOwnProperty.call(map, key) ? map[key] : undefined;
}

/** `path` (`.field` and `[index]` steps) with each field spelled as `names` spells it. */
function respellPath(path, names) {
  return path.replace(/\.([a-z][a-z0-9_]*)/g, (_, field) => `.${own(names, field) ?? field}`);
}

/**
 * `message` with the catalog's names of the members of the class `spell` describes written as the class `className` spells them: the
 * label of the member (`class.member`, then a record's fields or a list's indexes, then the parameter a refusal names) and a site the
 * library names (`Class#id.member`), first in its own words or as the whole of `message`. A name `spell` does not know is left as it
 * is. Both are written with the class a script reaches the member on, `shown`, which for a member an augment adds is the class it adds
 * it to (`Gnoblin`).
 */
function respell(message, className, spell, shown = className) {
  const [schema, members] = spell;
  const labelled = message.replace(LABEL, (whole, owner, name, path, parameter, parameterPath) => {
    const entry = owner === schema ? own(members, name) : undefined;
    if (entry === undefined) {
      return whole;
    }
    const [spelling, names] = entry;
    const label = `\`${shown}.${spelling}\`${respellPath(path, names)}`;
    return parameter === undefined ? label : `${label}: \`${own(names, parameter) ?? parameter}\`${respellPath(parameterPath, names)}`;
  });
  return labelled.replace(TARGET, (whole, owner, id, name) => {
    const entry = owner === className ? own(members, name) : undefined;
    return entry === undefined ? whole : `${shown}${id ?? ""}.${entry[0]}`;
  });
}

/**
 * The site `text` names, as it is compared with a target: a library may spell the member as the script it was written for did
 * (`gnoblin.requestTransition` for `Gnoblin.request_transition`), so letter case, `_` and the `()` of a call are not compared.
 */
function site(text) {
  return text.replace(/\(\)$/, "").replace(/_/g, "").toLowerCase();
}

/**
 * The target of a call of `member` on `self` as the script reaches it on the class `shown`: `Class#id.member` when `self` has an `id`
 * that can be read, and `Class.member` otherwise (no object, or none with an id). The one place a script names the site of a refusal;
 * the Rust client's is `gnoblin_object::site`.
 */
export function at(self, shown, member) {
  const id = identity(self);
  return id === undefined ? `${shown}.${member}` : `${shown}#${id}.${member}`;
}

/**
 * The words of a refusal at `target`. The site the library named, `lead` (or, when it reported none, the lead of its own words), is
 * dropped when it is `target` in another spelling, and kept first when it is another site.
 */
function place(target, lead, words) {
  if (lead !== undefined) {
    return site(lead) === site(target) ? words : `${lead}: ${words}`;
  }
  const colon = words.indexOf(": ");
  return colon > 0 && site(words.slice(0, colon)) === site(target) ? words.slice(colon + 2) : words;
}

/** Whether `error` is the failure of a library call that has a code: the native layer's `Error` with `code`, `abi` and `words`. */
function failed(error) {
  return error instanceof Error && typeof error.code === "string" && typeof error.abi === "number";
}

/**
 * The error to throw for what a call of `member` of `className` threw. The native layer chose the class from the kind the library
 * reported: a `TypeError` or a `RangeError` for a bad argument, and for a failure that has a code an `Error` with its `code`, the `abi`
 * integer, its `words` and the site the library named, `lead`. The call site, which knows the class, the object and the member, makes
 * the last a `GnoblinError` with the target [`at`] gives. A refusal of a value this runtime made before the call reached the library
 * ([`refuse`]) names the same target and the path to the value. Anything else is returned as it is: a bad argument of the library, or an
 * error the script's own code threw. Whichever it is, the names of the catalog in its words are written as the class spells them when
 * the call site gives its `spell` table. `shown` is the class the script reaches the member on, when it is not `className`: a member an
 * augment adds is on the class it adds it to (`Gnoblin`), and the target and the words name that one.
 */
export function raise(error, self, className, member, spell, shown = className) {
  const spelled = (text) => (spell === undefined ? text : respell(text, className, spell, shown));
  if (!failed(error)) {
    const path = error?.[PATH];
    if (path !== undefined && path.steps !== "") {
      const param = path.param === undefined ? "" : `: \`${path.param}\``;
      error.message = `${at(self, shown, member)}${param}${path.steps}: ${path.words}`;
      error[PATH] = undefined;
    } else if (error instanceof TypeError || error instanceof RangeError) {
      const message = spelled(error.message);
      if (message !== error.message) {
        error.message = message;
      }
    }
    return error;
  }
  const target = at(self, shown, member);
  const lead = typeof error.lead === "string" ? spelled(error.lead) : undefined;
  return new GnoblinError(error.code, target, place(target, lead, spelled(error.words ?? error.message)));
}

// A value on its way in is checked here before it reaches the library (a record's fields, a variant of a family). A refusal of a value
// inside a list or a record names the same target and path as the library's own refusals: the call site's target, the parameter of a
// method, and the `[index]` and `.field` steps down to the value (`ClientStyle.shadows[0]: ...`, `` Probe.total: `points`[1]: ... ``).
// The steps are added as the refusal leaves each list, record and argument on the way out (`each`, `step`, `arg`), and the call site
// puts the target first (`raise`). A value the call was given directly is refused in its own words, which name its class.
const PATH = Symbol("gnoblin.path");

/**
 * A refusal of a value on its way in: a `TypeError` that says `alone`, and `words` (the same unless given) after the target and the
 * path when the value was inside a list or a record a call was given.
 */
export function refuse(alone, words = alone) {
  const error = new TypeError(alone);
  error[PATH] = { param: undefined, steps: "", words };
  return error;
}

/** `error` with `step` before the path it names, when it is a refusal of a value on its way in. */
function within(error, step) {
  const path = error?.[PATH];
  if (path !== undefined) {
    path.steps = `${step}${path.steps}`;
  }
  return error;
}

/** The items of `list` on their way in, each written by `encode`: a refusal of one names its index. */
export function each(list, encode) {
  return list.map((item, index) => {
    try {
      return encode(item);
    } catch (error) {
      throw within(error, `[${index}]`);
    }
  });
}

/** The field `name` of a record on its way in, written by `encode`: a refusal inside it names the field. */
export function step(name, encode) {
  try {
    return encode();
  } catch (error) {
    throw within(error, `.${name}`);
  }
}

/** The argument `name` of a method on its way in, written by `encode`: a refusal inside it names the parameter. */
export function arg(name, encode) {
  try {
    return encode();
  } catch (error) {
    const path = error?.[PATH];
    if (path !== undefined) {
      path.param = name;
    }
    throw error;
  }
}

/** Opens the namespace the library serves, once for this generation. Throws when the library is not installed. */
export function open(namespace) {
  return native.open(namespace);
}

/** The ids of the class `name` and its members `names` (`p:text`, `m:insert`, `s:changed`), asked of the library the first time they are used. */
export function ids(namespace, name, names) {
  let found;
  return () => (found ??= native.ids(namespace, name, names));
}

/**
 * Makes `instance` hold `slot`, and drop it when the instance is collected. When a script object holds that library object already, that
 * one is answered and `slot` is let go.
 */
export function adopt(instance, slot) {
  const { found, key } = held(slot);
  return found ?? hold(instance, slot, key);
}

/** Remembers the class a library object of the name `name` is read as. */
export function register(namespace, name, constructor) {
  classes.set(`${namespace}/${name}`, constructor);
}

/** An instance of the class the library says `slot` is, or of `fallback` when the script has no such class. */
export function wrap(namespace, slot, fallback) {
  const { found, key } = held(slot);
  if (found !== undefined) {
    return found;
  }
  let name;
  try {
    name = native.classOf(slot);
  } catch (error) {
    throw raise(error, undefined, fallback.name, "classOf");
  }
  const constructor = classes.get(`${namespace}/${name}`) ?? fallback;
  return hold(Object.create(constructor.prototype), slot, key);
}

export const same = (value) => value;
export const opt = (value, convert) => (value === undefined || value === null ? undefined : convert(value));

export function need(value, what) {
  if (value === undefined || value === null) {
    throw new TypeError(`${what} is required`);
  }
  return value;
}

/** Whether a script object answers the method `name` of the interface `label`: it does with a function, and an object that holds anything else there is refused. */
export function defines(object, name, label) {
  const member = object[name];
  if (typeof member === "function") {
    return true;
  }
  if (member !== undefined && member !== null) {
    throw new TypeError(`${label}.${name}: expected a function, got ${typeof member}`);
  }
  return false;
}

/**
 * Checks the option bag of a value class: an object, and no field the class lacks. `refused` maps a name that is not a field to the reason
 * the class refuses it, which is said in place of the list of fields. A refusal names the target and path of the value when a call
 * site does ([`refuse`]).
 */
export function fields(init, label, known, refused) {
  if (init === null || typeof init !== "object" || Array.isArray(init)) {
    throw refuse(`${label}: expects an object of fields`, `${label} expects an object of fields`);
  }
  for (const key of Object.keys(init)) {
    if (!known.includes(key)) {
      if (refused !== undefined && Object.hasOwn(refused, key)) {
        throw refuse(`${label}.${key} is not a field: ${refused[key]}`);
      }
      const list = known.join(", ");
      throw refuse(`${label}: no field "${key}" (known: ${list})`, `${label} has no field "${key}" (known: ${list})`);
    }
  }
}

/**
 * `find(kind, filter)` of a service: the objects of one kind that match `filter`, a table of field values or a predicate. `finders`
 * maps each kind the service knows to the method that lists it and a function that answers the class of its filter, so a kind it does
 * not know is refused with the kinds that work, and so is a table with a field the class lacks.
 */
export function find(self, label, finders, kind, filter) {
  const entry = typeof kind === "string" && Object.hasOwn(finders, kind) ? finders[kind] : undefined;
  if (entry === undefined) {
    throw new TypeError(
      `${label}.find: no kind ${JSON.stringify(kind)}; the kinds that work are ${Object.keys(finders).join(", ")}`,
    );
  }
  const [method, queryClass] = entry;
  if (typeof filter === "function") {
    return self[method]().filter((found) => filter(found));
  }
  if (filter !== undefined && filter !== null && typeof filter === "object" && !(filter instanceof queryClass())) {
    const Query = queryClass();
    filter = new Query(filter);
  }
  return self[method](filter);
}

/** A record on its way in: its fields, in the catalog's order. */
export const rec = (fields) => ({ $t: 1, $v: fields });

/** A member of an enum on its way in, from its name. */
export function enm(values, value, what) {
  const at = typeof value === "string" ? values.indexOf(value) : -1;
  if (at < 0) {
    throw new TypeError(`${JSON.stringify(value)} is not a value of ${what} (${values.join(", ")})`);
  }
  return { $t: 2, $v: at + 1 };
}

/** Bytes on their way in. */
export const bytes = (value) => ({ $t: 4, $v: Array.from(value) });

/** An object on its way in: a library object, or a script object that implements an interface (`implement` makes the library's side). */
export function ref(value, implement) {
  if (value === null || typeof value !== "object") {
    throw new TypeError(`expected an object, got ${value === null ? "null" : typeof value}`);
  }
  let slot = value[HANDLE];
  if (slot === undefined) {
    if (implement === undefined) {
      throw new TypeError("expected an object the library made");
    }
    slot = adopt(value, implement(value))[HANDLE];
  }
  return { $t: 3, $v: slot };
}

/**
 * An object of another namespace's class on its way in. The wire carries no namespace and the two libraries issue the same handle
 * numbers, so a value that is not an instance of `Class` is refused here, before the library could mistake it for one of its own.
 */
export function refTo(value, Class, what) {
  if (!(value instanceof Class)) {
    const got = value === null ? "null" : typeof value === "object" ? (value.constructor?.name ?? "an object") : typeof value;
    throw new TypeError(`expected ${what}, got ${got}`);
  }
  return ref(value);
}

/** A function the library calls: `decoders` read its arguments and `encode` writes what it answers. */
export function callback(fn, decoders, encode) {
  if (typeof fn !== "function") {
    throw new TypeError(`expected a function, got ${typeof fn}`);
  }
  return (member, args) => encode(fn(...args.map((arg, at) => decoders[at](arg))));
}

/**
 * What a function the library calls for nothing (a callback that answers nothing) hands back. The library does not wait for a Promise,
 * so a callback that returns one is refused with its own words instead of the library's "an object it cannot take".
 */
export function done(value) {
  if (value !== null && (typeof value === "object" || typeof value === "function") && typeof value.then === "function") {
    throw new TypeError(
      "the callback returned a Promise; it runs once and synchronously, so it cannot be async or await",
    );
  }
  return undefined;
}

/** A listener of an object's signal or property. It lasts until it is stopped or the generation ends, not until it is collected. */
export class Listener {
  #namespace;
  #registration;

  constructor(namespace, registration) {
    this.#namespace = namespace;
    this.#registration = registration;
  }

  /** Stops hearing. A second call does nothing. */
  stop() {
    if (this.#registration !== 0) {
      const registration = this.#registration;
      this.#registration = 0;
      try {
        native.unlisten(this.#namespace, registration);
      } catch (error) {
        throw raise(error, undefined, "Listener", "stop");
      }
    }
  }
}

/** Listens to `event` of `self`, an object of `className`: `events` maps an event to its member's place in `ids()` and the decoders of its arguments. */
export function listen(self, namespace, ids, events, event, handler, className) {
  const spec = events[event];
  if (spec === undefined) {
    throw new TypeError(`no event ${JSON.stringify(event)}; the events are ${Object.keys(events).join(", ")}`);
  }
  if (typeof handler !== "function") {
    throw new TypeError(`expected a function, got ${typeof handler}`);
  }
  const [at, decoders] = spec;
  let registration;
  try {
    registration = native.listen(self[HANDLE], ids()[at], (member, args) => {
      handler(...args.map((arg, k) => decoders[k](arg)));
    });
  } catch (error) {
    throw raise(error, self, className, event);
  }
  return new Listener(namespace, registration);
}

/** Writes the property `name` of `self`, an object of `className`, over a time. `spell` is the table of the class (`raise`). */
export function setTimed(self, member, value, timing, className, name, spell, shown = className) {
  try {
    native.setTimed(self[HANDLE], member, value, {
      seconds: need(timing?.seconds, "timing.seconds"),
      delay: timing.delay ?? 0,
      tween: timing.tween ?? 0,
      samples: timing.samples ?? [],
    });
  } catch (error) {
    throw raise(error, self, className, name, spell, shown);
  }
}

/** The members already added to a class, so that loading a library again replaces its own and refuses another's. */
const augmented = new WeakSet();

function augmentable(target, name) {
  if (name in target.prototype) {
    const own = Object.getOwnPropertyDescriptor(target.prototype, name);
    if (own === undefined || !augmented.has(own.get ?? own.value)) {
      throw new TypeError(`${target.name} has a member "${name}" of its own: a library cannot add one of the same name`);
    }
  }
}

/**
 * Adds the property `name` to the core class `target`, which reads `read(object)` for the object it is read on. With `write`, an
 * assignment calls `write(object, value)`; without it the property is read-only.
 */
export function augmentGet(target, name, read, write) {
  augmentable(target, name);
  const get = function () {
    return read(this);
  };
  augmented.add(get);
  const set =
    write === undefined
      ? undefined
      : function (value) {
          write(this, value);
        };
  Object.defineProperty(target.prototype, name, { configurable: true, enumerable: false, get, set });
}

/** Adds the method `name` to the core class `target`, which calls `run(object, ...args)` for the object it is called on. */
export function augmentCall(target, name, run) {
  augmentable(target, name);
  const value = function (...args) {
    return run(this, ...args);
  };
  augmented.add(value);
  Object.defineProperty(target.prototype, name, { configurable: true, enumerable: false, writable: true, value });
}

/**
 * `set(props, options)` of an object: writes each property `props` names in one transition, which `request(work, options)` commits.
 * Every key must be a writable property of the object, or nothing is written. Without `options` the change is not animated.
 */
export function assign(self, label, props, options, request) {
  const target = at(self, label, "set");
  if (props === null || typeof props !== "object" || Array.isArray(props)) {
    throw new TypeError(`${target}: expects an object of properties`);
  }
  for (const key of Object.keys(props)) {
    let found;
    for (let proto = self; proto !== null && found === undefined; proto = Object.getPrototypeOf(proto)) {
      found = Object.getOwnPropertyDescriptor(proto, key);
    }
    if (found === undefined || typeof found.set !== "function") {
      throw new TypeError(`${target}: ${key} is not a writable property`);
    }
  }
  return request(() => {
    for (const [key, value] of Object.entries(props)) {
      self[key] = value;
    }
  }, options ?? { duration: 0 });
}

/** Where a service class keeps the kinds its `find` knows: `[method, () => QueryClass]` by kind name. */
export const FINDERS = Symbol("finders");

/** The kinds libraries above added to a class's `find`, so loading a library again replaces its own and refuses another's. */
const augmentedKinds = new WeakSet();

/** Adds the kind `kind` to the `find` of the core class `target`: its objects are listed by the method `method`, which a library above
 * added, filtered by the record class `query()` returns. */
export function augmentFind(target, kind, method, query) {
  const table = target[FINDERS];
  if (table === undefined) {
    throw new TypeError(`${target.name} has no find: a library cannot add the kind "${kind}" to it`);
  }
  if (Object.hasOwn(table, kind) && !augmentedKinds.has(table[kind])) {
    throw new TypeError(`${target.name}.find has a kind "${kind}" of its own: a library cannot add one of the same name`);
  }
  const entry = [method, query];
  augmentedKinds.add(entry);
  table[kind] = entry;
}
