# Scripts

The Rust build needs no script: `cargo xtask` and `just` do the work (see `justfile` and CONTRIBUTING.md). These are the
tools CI, the conformance checks and the pre-commit hooks call.

## CI

| Script                           | What it does                                                                     | Run by                             |
| -------------------------------- | -------------------------------------------------------------------------------- | ---------------------------------- |
| `ci-install-system-libraries.sh` | Install the system packages the workspaces need, on a runner or in a container   | the workflows, `ci/distro-test.sh` |
| `ci/free-disk-space.sh`          | Remove the toolchains a hosted runner carries and no job uses                    | `rust.yml`, `matrix.yml`           |
| `ci/distro-test.sh`              | Run `just` recipes in a container of one distribution, as an ordinary user       | `matrix.yml` `distro`              |
| `ci/vm/run.sh`                   | Boot a distribution's cloud image under KVM and check Gnoblin on its DRM backend | `matrix.yml` `drm-vm`, `gpu-vm`    |
| `ci/vm/guest-session.sh`         | Start Gnoblin on the DRM backend inside the guest, with one client               | `ci/vm/run.sh`                     |
| `ci/vm/input-check.sh`           | Send real input to the guest and check what a client receives                    | `ci/vm/run.sh`                     |
| `ci/vm/vulkan-check.sh`          | Check the Vulkan renderer on the guest's card and on `vkms`                      | `ci/vm/run.sh`                     |
| `ci/vm/qmp.py`                   | Capture the guest's display and send it keys and pointer events through QMP      | the `ci/vm` checks                 |
| `ci/vm/pixels.py`                | Read the colours of a capture                                                    | `ci/vm/vulkan-check.sh`            |
| `pkgrepo/`                       | Build, sign and upload the RPM, APT, pacman and Alpine repositories              | `package-repository.yml`           |

## Conformance

| Script                     | What it does                                                                  | Run by     |
| -------------------------- | ----------------------------------------------------------------------------- | ---------- |
| `wlcs.sh`, `wlcs-run.py`   | Build Canonical's Wayland Conformance Suite and run it against the compositor | `wlcs.yml` |
| `real-host-conformance.sh` | Run the nested backend against a real host compositor, Sway or Weston         | by hand    |

## Measurement

| Script           | What it does                                                                                                | Run by            |
| ---------------- | ----------------------------------------------------------------------------------------------------------- | ----------------- |
| `frame-cost.py`  | CPU time and damaged pixels per presented frame, per scenario and renderer; compares two runs               | `just frame-cost` |
| `idle-census.py` | Start a headless session and count each thread's wakeups a second, the threads and the memory it holds idle | by hand           |

## Quality and issues

| Script              | What it does                                                                          | Run by          |
| ------------------- | ------------------------------------------------------------------------------------- | --------------- |
| `quality.sh`        | Run every pre-commit hook (`quality.sh lint`) or the formatters (`quality.sh format`) | you             |
| `markdown-style.py` | Review the prose of `docs/` pages (`markdown-style.md` has the rules)                 | pre-commit      |
| `gnoblin-issues`    | Sync Beads issues with GitHub                                                         | you, pre-commit |

`just script-tests` runs `tests/check-fast.sh`: syntax checks of these scripts and the tests of `pkgrepo`.

`quality.sh lint` runs the Beads sync and the Jev review too. `SKIP=beads-github-sync,markdown-jev-review` leaves them
out; CONTRIBUTING.md, "Lint and format", has the commands.
