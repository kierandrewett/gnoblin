// Installs the host services and public object model for one generation.
// It creates root collections, adopts existing nodes, and gives the shell its frame entry. This is everything a shell
// that imports only `gnoblin` gets; a package built on it (`gnoblin/std`) installs itself on top when imported.

import { adoptExisting } from "gnoblin/host/adoption";
import { host, installTracking } from "gnoblin/host/bridge";
import { registerInspectors } from "gnoblin/host/console";
import { makeEntry } from "gnoblin/host/entry";
import { Gnoblin } from "gnoblin/host/gnoblin";
import { installInput } from "gnoblin/host/input_bridge";
import { installRoots } from "gnoblin/host/roots";
import { installServices, trackLaunches } from "gnoblin/host/services";
import { installHostApi } from "gnoblin/host/session_bridge";
import { inspect } from "gnoblin/inspect";

installTracking();
installRoots();
installInput();
installServices();
installHostApi();

/** The object model installed as `globalThis.gnoblin` for this generation. */
export const gnoblin = new Gnoblin();

trackLaunches();

registerInspectors();

adoptExisting();

Object.defineProperty(globalThis, "gnoblin", { value: gnoblin, enumerable: false });

// The console's helpers: `inspect.clients()` and the rest are typed at a console prompt without an import. Unlike
// `gnoblin` the name is a convenience and not part of the object model, so a script may replace it.
Object.defineProperty(globalThis, "inspect", { value: inspect, enumerable: false, writable: true, configurable: true });

host.entry = makeEntry();
