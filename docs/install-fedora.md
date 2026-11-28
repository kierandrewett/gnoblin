# Fedora

Install Gnoblin on Fedora from the Gnoblin package repository. See [platform support](platform-support.md) for the supported releases and architectures.

## Install

Add the Gnoblin repository, then install Gnoblin:

```sh
sudo dnf config-manager addrepo --from-repofile=https://repo.gnoblin.org/gnoblin/stable/fedora/gnoblin-stable.repo
sudo dnf install gnoblin
```

`dnf` shows the signing key the first time. Check that its fingerprint matches the one in [package repositories](package-repositories.md#signing-key), then accept it.

To follow the main branch instead of releases, use `nightly` in place of `stable` and `gnoblin-nightly.repo`
in the first command.

## Update

```sh
sudo dnf upgrade --refresh gnoblin
```

Log out and back in to use the new version.

## Remove

Log in to another session first, then run:

```sh
sudo dnf remove gnoblin
```

Your shell and your configuration stay. Remove the shell separately if you do not want it.

See [troubleshooting](troubleshooting.md) if the session does not start.

## More information

- [Fedora: adding and removing software repositories](https://docs.fedoraproject.org/en-US/quick-docs/adding-or-removing-software-repositories-in-fedora/)
- [DNF documentation](https://dnf5.readthedocs.io/en/latest/)

## Next: Start Gnoblin

Log out, and choose **Gnoblin** in the session menu at the login screen. Then [Start Gnoblin](/starting-gnoblin),
[choose a shell](/choose-a-shell) and [write your first shell](/write-your-first-shell).
