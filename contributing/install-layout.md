# Install layout

This page lists the files a Gnoblin install puts on disk, so you can package it, find a library a plugin needs, or check
that an install is whole. Paths are relative to the install prefix, `/usr` for a distribution package.

`<libdir>` is the library directory: `lib` by default, `lib64` on some distributions, or a multiarch directory such as
`lib/x86_64-linux-gnu`.

## Install from a source tree

Build the tree, then install it:

```sh
cargo build --release
cargo xtask dist install --prefix ~/gnoblin --profile release
```

| Option            | Accepted values           | Default   | Effect                                                                      |
| ----------------- | ------------------------- | --------- | --------------------------------------------------------------------------- |
| `--prefix PREFIX` | An absolute path          | required  | Where the files go. The session file and the portal file name it.           |
| `--destdir DIR`   | A directory               | none      | Stages the install under `DIR`, for a package build.                        |
| `--profile NAME`  | A cargo profile directory | `release` | Which `target/NAME/` directory to install from, for example `debug`.        |
| `--libdir NAME`   | A relative path           | `lib`     | The library directory under the prefix: `lib`, `lib64` or a multiarch path. |

`dist install` lists every file it wrote in `share/gnoblin/install-manifest` with a sha256 digest. It refuses to
overwrite a file the manifest does not list, and `cargo xtask dist uninstall --prefix PREFIX` removes exactly what the
manifest lists and still holds what the install wrote.

A prefix that is not on the loader's search path needs no `LD_LIBRARY_PATH`: `gnoblin` looks for its libraries in the
`lib` and `lib64` directories under its own prefix.

A native plugin that uses the std or services library needs nothing either. Before `gnoblin` loads such a plugin it opens each
library the plugin records from beside the core, so the plugin runs under any prefix. `GNOBLIN_STD_DIR` and
`GNOBLIN_SERVICES_DIR` name a directory to look in first. The [compile and link flags](#headers-and-pkg-config) come from
`pkg-config`.

A multiarch library directory works for a prefix the loader already searches, such as `/usr`.

`cargo xtask dist-check --prefix PREFIX` verifies an installed tree: the core library's name and exports, what each
library links against, and that no library is missing.

## Programs

| Path                                 | What it is                                                                        |
| ------------------------------------ | --------------------------------------------------------------------------------- |
| `bin/gnoblin`                        | The session entry point. Starts the session.                                      |
| `bin/gnoblinctl`                     | The command-line client for a running session.                                    |
| `bin/gnoblin-devkit`                 | The developer viewer: a nested headless session shown in windows on your desktop. |
| `libexec/xdg-desktop-portal-gnoblin` | The portal backend.                                                               |

`gnoblin-devkit` is a Cargo workspace of its own, so `cargo build --release` at the root does not build it and
`dist install` installs it only when it is in the target directory. `just dist` builds it; by hand, run
`cargo build --release --manifest-path crates/gnoblin-devkit/Cargo.toml --target-dir target` before `dist install`.

## Libraries

Each Gnoblin library has a SONAME with its ABI major version: `libgnoblin-core.so.1`, `libgnoblin-std.so.1` and
`libgnoblin-services.so.1`. A plugin records that SONAME, so any installed library with the same major version satisfies it.

| Path                                                | What it is                                                               |
| --------------------------------------------------- | ------------------------------------------------------------------------ |
| `<libdir>/libgnoblin-core.so.1.<minor>.<patch>`     | The compositor: windows, input, outputs, the tree and the plugin loader. |
| `<libdir>/libgnoblin-core.so.1`                     | A link to the file above. This is the SONAME a plugin asks for.          |
| `<libdir>/libgnoblin-core.so`                       | A link for the linker, used when you build a plugin.                     |
| `<libdir>/libgnoblin-std.so.1.<minor>.<patch>`      | The optional desktop library: workspaces, layouts, window policy.        |
| `<libdir>/libgnoblin-std.so.1`, `.so`               | The same two links for the std library.                                  |
| `<libdir>/libgnoblin-services.so.1.<minor>.<patch>` | The optional services library: the battery. It needs only the core.      |
| `<libdir>/libgnoblin-services.so.1`, `.so`          | The same two links for the services library.                             |

The core is required. The std and services libraries are optional: an install without one runs the plugins that do not use
it, and a plugin that needs it fails to load with a message that names `libgnoblin-std` or `libgnoblin-services`.

## Headers and pkg-config

Development files let you build a plugin against the installed libraries from C or any language that links C libraries.

| Path                                     | What it is                                                      |
| ---------------------------------------- | --------------------------------------------------------------- |
| `include/gnoblin/core.h`                 | The C declarations of the core library.                         |
| `include/gnoblin/std.h`                  | The C declarations of the std library. Includes `core.h`.       |
| `include/gnoblin/services.h`             | The C declarations of the services library. Includes `core.h`.  |
| `<libdir>/pkgconfig/gnoblin-core.pc`     | Compile and link flags for the core.                            |
| `<libdir>/pkgconfig/gnoblin-std.pc`      | Flags for std. Requires `gnoblin-core`.                         |
| `<libdir>/pkgconfig/gnoblin-services.pc` | Flags for services. Requires `gnoblin-core`, not `gnoblin-std`. |

```sh
pkg-config --cflags --libs gnoblin-core
pkg-config --libs gnoblin-std
pkg-config --libs gnoblin-services
```

On a prefix that is not on the default path, set `PKG_CONFIG_PATH=<prefix>/<libdir>/pkgconfig`. The `Version:` field of
each file is the library's ABI version, and `pkg-config --atleast-version=1.0 gnoblin-core` checks it.

## Plugins

| Path                        | What it is                                                                  |
| --------------------------- | --------------------------------------------------------------------------- |
| `<libdir>/gnoblin/plugins/` | The bundled plugins, and any plugin a package installs for every user.      |
| `share/gnoblin/plugins/`    | Plugins a package installs beside the data files. Empty on a fresh install. |

The plugin host finds a plugin by name in `~/.config/gnoblin/plugins`, then each XDG data directory's `gnoblin/plugins`, then
`<libdir>/gnoblin/plugins`, unless the plugin's block in `config.kdl` gives a `path`. A package installs a plugin's library
into one of these directories; a plugin there with a bundled plugin's name replaces the bundled one. The
[Plugins page](../docs/plugins.md#add-a-plugin) describes how Gnoblin finds plugins.

## Session files

| Path                                                                        | What it is                                                                                 |
| --------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| `share/wayland-sessions/gnoblin.desktop`                                    | The login-manager entry.                                                                   |
| `share/applications/org.gnoblin.Session.desktop`                            | The hidden entry GNOME groups nested session windows (app id `org.gnoblin.Session`) under. |
| `lib/systemd/user/gnoblin-session.target`                                   | The systemd user target.                                                                   |
| `share/dbus-1/services/org.freedesktop.impl.portal.desktop.gnoblin.service` | Starts the portal backend.                                                                 |
| `share/xdg-desktop-portal/portals/gnoblin.portal`, `gnoblin-portals.conf`   | Portal routing.                                                                            |
| `lib/security/pam_gnoblin_keyring.so`, `lib/pam.d/gnoblin-lock`             | PAM module and the lock screen's PAM service.                                              |

See [package repositories](package-repositories.md) for the packages Gnoblin publishes.
