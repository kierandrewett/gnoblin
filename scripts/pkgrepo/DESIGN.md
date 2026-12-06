# Package repositories

How the signed RPM, APT, pacman and Alpine repositories that serve Gnoblin and Bingux are laid out, versioned, signed
and published. Users read [`docs/package-repositories.md`](../../docs/package-repositories.md); the commands are in the
[README](README.md).

## Decisions

| Question           | Decision                                                                                                                     |
| ------------------ | ---------------------------------------------------------------------------------------------------------------------------- |
| Layout             | `https://repo.gnoblin.org/{gnoblin,bingux}/{stable,nightly}/...`, one `gpg.key` and `<project>.rsa.pub` at the root          |
| Choosing a channel | The user adds the stable repository, the nightly repository, or both                                                         |
| Package names      | The same in both channels, so a package moves between them as a normal upgrade                                               |
| Nightly version    | A pre-release of the next stable version: `0.1.13~nightly.<date>.<count>.g<commit>`                                          |
| Signing            | One GnuPG key signs the RPMs, the pacman packages and the metadata of those formats; a separate RSA key signs Alpine's index |
| APT suites         | One suite per distribution release (`trixie`, `noble`), one component (`main`)                                               |
| APT indexing       | `apt-ftparchive`, which keeps no state                                                                                       |
| Retention          | Stable keeps everything. Nightly keeps the newest 14 versions of each package.                                               |
| Architectures      | `x86_64` (`amd64` for APT) and `aarch64` (`arm64` for APT)                                                                   |
| Tool location      | `scripts/pkgrepo` in the Gnoblin repository, used by Bingux through a pinned commit                                          |
| Hosting            | A tree of static files. Back ends `rsync`, `s3` and `pages`; the default is a dry run.                                       |

## Layout

```text
repo.gnoblin.org/
  gpg.key                                      the public key, ASCII-armoured
  gnoblin.rsa.pub                              the public key of the Alpine index
  <project>/                                   gnoblin or bingux
    <channel>/                                 stable or nightly
      manifest.json                            every package, its sha256, the commit it was built from
      fedora/
        gnoblin-stable.repo                    ready-made dnf repository file ($releasever, $basearch)
        <release>/<arch>/                      RPMs, repodata/, repodata/repomd.xml.asc
      opensuse/
        <release>/gnoblin-stable.repo
        <release>/<arch>/
      deb/
        gnoblin-stable-<suite>.sources         ready-made deb822 sources file
        dists/<suite>/{Release,InRelease,Release.gpg}
        dists/<suite>/main/binary-<arch>/{Packages,Packages.gz,Packages.xz}
        pool/<suite>/*.deb
      arch/
        gnoblin.conf                           the pacman.conf section
        <arch>/                                packages, .sig files, gnoblin.db, gnoblin.files (+ .sig)
      alpine/
        <branch>/gnoblin-stable.list           the line for /etc/apk/repositories
        <branch>/<arch>/                       .apk files and APKINDEX.tar.gz
```

- An RPM tree's `<release>` is what the package manager substitutes (`$releasever` is `43` on Fedora 43). openSUSE
  Tumbleweed has no number, so its `.repo` file names `tumbleweed`.
- Architecture-independent packages are copied into every architecture directory of their release, so a client never
  needs a second repository for them. APT keeps one copy in the pool and lists it in every `binary-<arch>/Packages`. In
  Alpine's index the copy carries its directory's architecture, not `noarch`, because apk downloads from the directory
  the entry names.
- The pacman database name is the `pacman.conf` section name: `[gnoblin]` and `gnoblin.db` for stable,
  `[gnoblin-nightly]` and `gnoblin-nightly.db` for nightly, so a client can have both. The databases are copies, not the
  symlinks `repo-add` makes, because static hosts have no symlinks.
- apk appends `/<arch>/APKINDEX.tar.gz` to the repository line, so the line names the branch. The branch is in the path
  because a package built on edge links edge's libraries.
- `.apk` files of every architecture share one file name, so the input of `pkgrepo build` has one directory per
  architecture.
- `manifest.json` is the machine-readable record: `pull` fetches from it, `needs-build` reads its commit, and `publish`
  uploads only files whose checksum changed.

### One APT suite per distribution

The channel is already in the URL, so a suite named after it would say nothing. What differs between Debian 13 and
Ubuntu 24.04 is the libraries a package was built against, and that is what a suite is for. A package built for two
suites is stored once per suite: that costs disk and never claims a release the package was not built for. One suite
with a component per distribution was rejected, because APT resolves versions across the components of a suite and could
pick a Debian build on Ubuntu.

`apt-ftparchive` regenerates everything from the `.deb` files, so no database has to survive between CI runs. `reprepro`
needs its database kept and uploaded, and losing it loses package history; `aptly` is a server-style tool with more than
a static tree needs.

## Channels

A user chooses a channel by adding its repository; there is no setting to toggle. With both enabled, dnf, zypper, apt
and apk take the highest version, which is the nightly. pacman takes the first section in `pacman.conf` that has the
package. To go back to stable, remove the nightly repository and downgrade (`dnf distro-sync`,
`apt-get install pkg=VERSION`, `pacman -S pkg`, `apk add pkg=VERSION`).

## Versions

A nightly must sort above the last stable release and below the next one in every package manager, so installing a
release replaces the nightly of the same version. The base is the last stable tag with the patch raised, or the tree's
version when a release is being prepared and it is higher.

| Format | Stable          | Nightly                                       | Why it sorts correctly                                                   |
| ------ | --------------- | --------------------------------------------- | ------------------------------------------------------------------------ |
| RPM    | `0.1.13-1.fc45` | `0.1.13~nightly.20261031.142.gabc1234-1.fc45` | `~` sorts before everything, including the end of the string.            |
| deb    | `0.1.13-1`      | `0.1.13~nightly.20261031.142.gabc1234-1`      | The same rule in dpkg.                                                   |
| pacman | `0.1.13-1`      | `0.1.13nightly20261031.142-1`                 | A trailing letter segment sorts below the same version without it.       |
| apk    | `0.1.13-r1`     | `0.1.13_pre20261031142-r1`                    | The suffix `_pre` sorts below the release, and one number orders builds. |

The nightly string is `<base>~nightly.<UTC commit date>.<commits since the last stable tag>.g<short commit>`. The commit
count orders two nightlies of one day; the hash is only a label. pacman has no tilde, and treats a letter segment after
a dot (`0.1.13.nightly`) as newer, so the Arch spelling has no dot before `nightly` and no hash; a test fails when
someone adds the dot. apk has neither rule, so the date and count are joined into the one number after `_pre`; both only
grow, so the number does too.

`versions.py` implements the four orderings. `tests/pkgrepo/compare-versions.py` checks them against `rpm`, `dpkg`,
`vercmp` and `apk version -t` on random pairs.

The version is applied to a throw-away CI checkout, never committed. `pkgrepo version --git .` computes the SemVer
pre-release (`0.1.13-nightly.20261031.142.gabc1234`), and each package recipe spells it for its format.

## Signing

| Part                        | Signature                                                                           | Checked by                             |
| --------------------------- | ----------------------------------------------------------------------------------- | -------------------------------------- |
| Each RPM                    | An embedded OpenPGP signature (`rpmsign --addsign`)                                 | `dnf` with `gpgcheck=1`                |
| `repodata/repomd.xml`       | `repomd.xml.asc`, detached                                                          | `dnf` with `repo_gpgcheck=1`           |
| `dists/<suite>/Release`     | `InRelease` (clearsigned) and `Release.gpg` (detached)                              | `apt`                                  |
| Each `.deb`                 | None. `Packages` lists its SHA-256 and `Release` lists `Packages`'s                 | `apt`, through the signed chain        |
| Each pacman package         | `<package>.sig`, detached                                                           | `pacman` with `SigLevel = Required`    |
| `<name>.db`, `<name>.files` | `.sig`, detached                                                                    | `pacman` with `DatabaseRequired`       |
| `APKINDEX.tar.gz`           | An RSA signature in its first gzip stream, `.SIGN.RSA256.<project>.rsa.pub`         | `apk`, with the key in `/etc/apk/keys` |
| Each `.apk`                 | None. The index holds the hash of its control part, `.PKGINFO` the hash of its data | `apk`, through the signed index        |

APT never verifies signatures embedded in a `.deb`, so none is written. The generated `.repo`, `.sources` and
`pacman.conf` files turn every check on. `pkgrepo build` verifies its own output after signing with a key ring that
holds only the public keys.

### The keys

The GnuPG key is RSA 4096, because older `rpm` releases cannot verify Ed25519. It expires after three years, which
forces a rotation: a leaked key does not stay valid for ever. To rotate, publish both public keys in `gpg.key` for one
release cycle, then switch the secret. Create it offline, once:

```sh
export GNUPGHOME="$(mktemp -d)"
gpg --quick-generate-key 'Gnoblin package repository <repo@gnoblin.org>' rsa4096 sign 3y
gpg --armor --export-secret-keys FINGERPRINT > repo-private.asc     # password manager and CI secret REPO_GPG_PRIVATE_KEY
gpg --armor --export FINGERPRINT > gpg.key
gpg --gen-revoke FINGERPRINT > revoke.asc                            # keep offline: the only way to retract the key
```

apk does not read OpenPGP. It reads an RSA signature of the index and finds the public key by file name in
`/etc/apk/keys`, so the Alpine key is a second key whose file name (`gnoblin.rsa.pub`) stays the same for its life. It
is unencrypted, because apk signing runs `openssl` non-interactively:

```sh
openssl genrsa -out apk-private.pem 4096                       # password manager and CI secret REPO_APK_PRIVATE_KEY
```

The private keys reach CI only as environment variables. The tool imports them into a temporary `GNUPGHOME`, writes the
passphrase to a mode 0600 file outside the tree, and removes both when the job ends. A fork without the secrets builds
and verifies with throw-away keys and publishes nothing.

## Retention

- A published stable file is never replaced: `build` stops when a stable package of the same name and version exists,
  and `--replace-stable` is the explicit repair.
- Nightly keeps the newest 14 versions of each package per release and architecture, enough to bisect a regression over
  a fortnight. A rerun of the same night replaces its packages.

## Hosting

The tree is plain files, so any static host serves it. The back end is chosen by the repository variables `REPO_BACKEND`
and `REPO_DESTINATION`, so changing host is not a code change. `--dry-run` is the default; only `--apply` uploads. Every
back end uploads in one order, so a client never reads metadata that names a missing file:

1. package files that are new or changed,
2. metadata,
3. removal of files the new tree no longer has.

The `s3` back end does not use `aws s3 sync`: when a bucket lists `name.sig` before `name`, it uploads and deletes the
same key in one run and the bucket loses files. The tool lists the bucket once, uploads what differs from the manifest
or the bucket, and deletes only after every upload, so it does not depend on listing order.

A build merges with the packages already published, so a build made without them would delete them on upload. Guards:

- `pull` fails when the host cannot be reached (`--allow-unreachable` is for runs that publish nothing) or a listed file
  is missing. A missing copy of an architecture-independent package is taken from another architecture directory when
  its sha256 matches, and `--restore-from DIR` takes a lost file from a build artifact under the same rule.
- `publish` refuses a first publication when the destination already has a `manifest.json` for the channel: `REPO_URL`
  and `REPO_DESTINATION` then name different places.
- `verify-published` asks the public host for every published file, once past its cache and once as a client would, so a
  nightly that replaced a cached file of the same name is reported (`--fail-on-stale` fails on it).

## The tool and where it lives

`scripts/pkgrepo` is the only place that knows the layout, the versions and the signing, so a fix lands once for both
projects. Bingux pins a commit of it. A copy per repository was rejected because two copies drift; a pip package because
the tool needs system programs anyway. The programs it runs (`createrepo_c`, `rpmsign`, `apt-ftparchive`, `repo-add`,
`gpg`, `openssl`) come from one Debian 13 image, `container/`.

The CI stage that publishes takes one concurrency group per channel, so two publications never interleave. Publication
needs these; a run without them builds and verifies only:

| Name                                          | Kind     | Purpose                                               |
| --------------------------------------------- | -------- | ----------------------------------------------------- |
| `REPO_GPG_PRIVATE_KEY`, `REPO_GPG_PASSPHRASE` | secret   | Signing                                               |
| `REPO_APK_PRIVATE_KEY`                        | secret   | Signs the Alpine index; without it Alpine is left out |
| `REPO_BACKEND`, `REPO_DESTINATION`            | variable | `rsync`, `s3` or `pages`, and where to                |
| `REPO_URL`                                    | variable | Public base URL; default `https://repo.gnoblin.org`   |
| `REPO_RSYNC_KEY`, `REPO_RSYNC_KNOWN_HOSTS`    | secret   | The `rsync` back end                                  |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`  | secret   | The `s3` back end; variable `AWS_ENDPOINT_URL` for R2 |
| `REPO_PAGES_TOKEN`                            | secret   | The `pages` back end                                  |
