# Keyring service

`gnoblin-service-keyring` runs in the services role. It implements the Secret Service API on the session bus, so
existing clients (libsecret, `secret-tool`, browsers, mail clients) use it unchanged. Its items live in one
SQLCipher-encrypted file (`gnoblin-keyring-store`). The Secret portal serves per-app secrets from the same store.
Gnoblin depends on no other keyring, and `keyring.enabled = false` turns the whole service off.

## Key source

The store is unlocked by the login password, handed over by a PAM module, as GNOME and KDE do.

1. `pam_gnoblin_keyring` (`crates/pam-gnoblin-keyring`) reads `PAM_AUTHTOK` in the auth stage and holds it in a zeroing
   buffer. In the session stage it sends it once over a `0600` unix socket in the user's runtime directory
   (`gnoblin-keyring-handoff`). The service is long-lived, not a child of the PAM caller, so stdin cannot carry it.
   SQLCipher stretches the password with an explicit `kdf_iter` of 256000, never the library default.
2. **No password** (fingerprint login, autologin). The service offers a `prompt.secret` request when a client asks to
   unlock. A plugin claims that slot and draws the prompt; the keyring draws no UI. With no plugin claiming it, the
   request is refused at once and the store stays locked. Asks made while a request is pending join it, so the user sees
   one prompt. A wrong or dismissed answer ends the request and the next ask prompts again, so a typo does not lock the
   user out for the session.
3. **Password change.** The PAM password stage re-keys the store when both old and new passwords are present. Without
   the hook, or with the service down, the store stays locked with the old password.
4. **Screen lock does not lock the store**: locking it would ask the user again on every unlock.

The PAM module never fails or grants a login: auth returns `PAM_IGNORE`, session and password return `PAM_SUCCESS`. A
failed hand-off falls back to the prompt. The derived key stays in the service's memory for the session; a restart of
the service asks again.

Rejected key sources:

| Option                             | Why not                                                                                               |
| ---------------------------------- | ----------------------------------------------------------------------------------------------------- |
| A second passphrase at every login | Asks the user twice.                                                                                  |
| `systemd-creds` / TPM2 sealed key  | Ties the store to one machine and TPM, needs root-only host key data, and no desktop keyring does it. |
| The kernel session keyring         | Lost at logout and not a root of trust; the service's memory already holds the key.                   |

## A locked store

The store is one SQLCipher file, so attributes are inside the cipher and `SearchItems` cannot read them while locked: a
locked collection reports locked and returns no items (`search_locked` in `src/objects.rs`). gnome-keyring keeps hashed
attributes outside its cipher so search works while locked, and KWallet keeps them in a plain-text file beside the
wallet; both leak what a user stores. Gnoblin keeps every attribute and value inside the cipher.

`pam_fprintd` sets no `PAM_AUTHTOK`, so a fingerprint login never unlocks a keyring. The common workaround, a blank
keyring password, leaves the store unencrypted; the prompt path above covers that case instead.

## Coexistence

The service requests `org.freedesktop.secrets` with `DO_NOT_QUEUE` and without `REPLACE_EXISTING` or
`ALLOW_REPLACEMENT`. If another program owns the name, the service does not take it, binds no hand-off socket, serves no
client from a private name, and the services role logs the owner. `ALLOW_REPLACEMENT` is never set, because a new owner
would read every secret sent to the name.

The Secret portal is routed to `gnoblin` alone, with no fallback
(`crates/xdg-desktop-portal-gnoblin/tests/portal_routing.rs`). While the keyring is on, an autostart entry that starts
`gnome-keyring-daemon` is refused at config load (`crates/gnoblin-config/src/autostart.rs`). Not in Gnoblin's control:
`pam_gnome_keyring`, gnome-keyring's D-Bus activation file and its systemd user units.

With `keyring.enabled = false` the services role requests no name, creates no store, runs no keyring code, and the
portal exports no Secret object. Gnoblin does not need to know which other keyring exists.

## Secret Service API

The `Service`, `Collection`, `Item`, `Session` and `Prompt` interfaces of the Secret Service specification.

- `OpenSession` accepts `dh-ietf1024-sha256-aes128-cbc-pkcs7` and refuses `plain`.
- Lock state is per collection. `Unlock` returns a `Prompt`, or `/` when none is needed.
- The `default` alias points at one collection, created on first run.
- `Collection.CreateItem` on a locked store is deferred as the specification says: it answers `/` and a `Prompt`, holds
  the decrypted secret in a zeroing buffer, and writes once the prompt completes undismissed. Other writes on a locked
  store return `IsLocked`.
- Attributes are stored in an indexed table, so a search does not decrypt every item.

## Secret portal

One per-user master secret (64 random bytes, attribute `gnoblin-purpose=portal-secret`) lives in the default collection.
Each app's secret is derived from it with HKDF-SHA256 and the app id as `info`. Consent is asked on an app's first
retrieval; the grant lasts for the session, in memory only. Two master items are never created: the oldest is used and
the others are logged.

## Failure modes

| Event                        | Result                                                                            |
| ---------------------------- | --------------------------------------------------------------------------------- |
| Store locked                 | Collections report locked; `Unlock` returns a `Prompt`; portal `error { locked }` |
| Unlock cancelled             | `cancelled { user }`; the store stays locked                                      |
| Wrong key                    | SQLCipher refuses to open; no data is touched                                     |
| Client refuses `dh-ietf1024` | `error { not-supported }`; no `plain` fallback                                    |
| Services role down           | Portal `error { not-supported }` until it returns                                 |
| Session locked               | Portal `error { locked }`, as for every consent request                           |

## Security

- The master secret and the SQLCipher key live in the service process only: never logged, never sent to the compositor,
  never in argv or the environment.
- The compositor and the portal relay see only per-app secrets, and only after consent.
- SQLCipher gives page-level encryption and an authenticated check on open, so a wrong key reveals nothing.
- SQLCipher links `libcrypto.so.3` dynamically, which every package format must declare as a runtime dependency.

Out of scope: migrating secrets from gnome-keyring or KWallet.
