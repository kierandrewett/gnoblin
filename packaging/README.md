# Packaging

The system files a Gnoblin install puts beside the binaries. `cargo xtask dist install` copies them into the prefix:
`xtask/src/dist.rs` has the table, and CONTRIBUTING.md, "Install layout", shows the result. The install writes the
prefix into the `Exec` line of both `.desktop` files.

- `session/gnoblin.desktop` registers Gnoblin as a Wayland session.
- `session/org.gnoblin.Session.desktop` is the hidden application entry for the windows of a nested session, whose app
  id is `org.gnoblin.Session`. The host desktop groups those windows under it.
- `session/systemd-user/gnoblin-session.target` groups Gnoblin's user services.
- `pam.d/gnoblin-lock` is the PAM service the session lock checks passwords with. It uses the system `login` stack for
  `auth` and `account`.
- `gnoblin-portals.conf` selects the Gnoblin portal backend, with any other installed backend as the fallback.
- `geoclue/50-gnoblin.conf` adds Gnoblin's location agent to the GeoClue whitelist. The install does not copy it,
  because its path belongs to the distribution: copy it to `/etc/geoclue/conf.d/`.

`scripts/pkgrepo` builds the package repositories.
