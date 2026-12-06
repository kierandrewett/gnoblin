# Build from source

Use this on a system that has no package for Gnoblin. You build Gnoblin from a Git checkout with Cargo, install it into a
prefix with `cargo xtask dist`, and add a login session.

## Prerequisites

Install these with your package manager:

- A C compiler, `pkg-config` and Git
- [`just`](https://just.systems/), optional: the recipes below are one-line wrappers over `cargo` and `cargo xtask`
- Rust, through [rustup](https://rustup.rs/). The toolchain that `rust-toolchain.toml` pins is installed on first use.
- The system libraries the Rust crates link: `libwayland`, `libdrm`, `libinput`, `libseat`, `libudev`, `libgbm`,
  `libxkbcommon`, `pixman`, `PipeWire`, `libclang` and `OpenSSL`, with their development files

`scripts/ci-install-system-libraries.sh` installs all of them with `apt-get`, `dnf`, `pacman` or `zypper`.
`scripts/ci-install-system-libraries.sh list` prints the package names without installing anything.

At run time you also need Xwayland for X11 applications, `dbus-daemon`, `xdg-desktop-portal` and WirePlumber.

## 1. Get the source and build

```sh
git clone https://github.com/kierandrewett/gnoblin.git
cd gnoblin
cargo build --release --workspace
```

Run the build as your normal user.

## 2. Try it in a window

Gnoblin loads its bundled plugins only from an installed layout, so install the build into a folder of the checkout
first. Then, from a Wayland desktop, run it as a nested session:

```sh
# Install into target/try, then start a session in a window.
cargo xtask dist install --prefix "$PWD/target/try" --profile release
GNOBLIN_BACKEND=nested target/try/bin/gnoblin
```

A Gnoblin window opens on your desktop, with the bundled plugins. Close it to end the session.
[Start Gnoblin](starting-gnoblin.md#in-a-window) has the settings of a session in a window.

## 3. Install and add a login session {#login-session}

Install `xdg-desktop-portal` and WirePlumber with your package manager first. Then build and install the session under a
prefix:

```sh
just dist /usr/local
```

`just dist PREFIX` builds Gnoblin in release mode, then runs `cargo xtask dist install --prefix PREFIX`. It installs:

- The `gnoblin` and `gnoblinctl` programs, the core, std and services libraries, and the bundled plugins
- `gnoblin-devkit`, which runs a separate session and shows each of its outputs in a window on your desktop
- The portal backend, the PAM module and the lock screen's PAM service
- The **Gnoblin** login entry, `share/wayland-sessions/gnoblin.desktop`, and the systemd user target

[Install layout](https://github.com/kierandrewett/gnoblin/blob/main/CONTRIBUTING.md#install-layout) lists every file.

A login manager finds the login entry only in a directory it searches, and `/usr` is always one. For a system-wide
session, pass `--prefix /usr` to `cargo xtask dist install`, as root, or with `--destdir` for a staged copy.

## Check the install

```sh
gnoblin --version
cargo xtask dist-check --prefix /usr/local
```

`dist-check` verifies the core library's name and exports, what each library links against, and that no library is
missing.

## Update

```sh
git pull --ff-only
just dist /usr/local
```

The install replaces only files its manifest lists and that still hold what the install wrote. It refuses any other file at
a destination before it writes anything. Log out and back in to use the new version.

## Remove

Log in to another session first. Then run:

```sh
cargo xtask dist uninstall --prefix /usr/local
```

It removes exactly the files `share/gnoblin/install-manifest` lists and that still hold what the install wrote. It keeps
and reports a file you changed, and removes a directory only when it is empty. Your configuration stays.

See [troubleshooting](troubleshooting.md) if the session does not start. To work on the code, read
[Contributing](https://github.com/kierandrewett/gnoblin/blob/main/CONTRIBUTING.md).

## Next: your first session

Log out, and choose **Gnoblin** in the session menu at the login screen. [Your first session](first-session.md) shows what
you get and how to change it.
