# Gnoblin agent rules

These rules apply to all work in this repository, by agents and by people. The user's explicit instructions take
precedence. A more specific `AGENTS.md` in a subdirectory adds to these rules.

Read next:

- `AGENTS.local.md`, if it exists beside this file. Git ignores it: it holds the rules of the maintainer and machine you
  work for (build hosts, paths, local tools). Where it is stricter than this file, it wins.
- [ARCHITECTURE.md](ARCHITECTURE.md): where a change goes, and the invariants.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to build, run, test, document, commit and ship a change. It is the one place
  for procedures; this file does not repeat them.
- [scripts/markdown-style.md](scripts/markdown-style.md): the documentation rules.

## Hard product rules

Never break or work around these rules.

- **There are no shells.** Everything is a plugin, and many plugins run at once on one plugin host. Do not add a shell
  slot, a module that is "the desktop", or the word shell for a Gnoblin concept. External names keep it (xdg-shell,
  wlr-layer-shell, the Unix shell).
- **Gnoblin draws no UI.** Core, std, services and the compositor have no canvas, paint, text or UI toolkit API. They
  draw no menus, cards, titlebars, launchers, alerts, toasts or dialogs. A plugin that shows UI vendors its own UI
  library and renders into buffers that the compositor composites, or starts ordinary Wayland clients. Shader effects
  on surfaces (blur, shadows, rounded corners) are not UI.
- **`config.kdl` is the only control** for which plugins run. A plugin is a `.so` in a plugins folder (or at the `path`
  of its block) that `config.kdl` enables.
- **No built-in fallback behaviour.** Nothing in core, std, services or the compositor stands in for a plugin. If no
  plugin provides a behaviour (window frames, placement, focus, workspaces, shortcuts, a window manager, a lock screen,
  dialogs, alerts, notifications), the session does not have it. A request that needs a missing provider is refused or
  answered "none".

## Owner decisions

- **Zero users.** Change the thing and update its users. Add no migration plans, deprecation aliases, `removed_in`
  fields, compatibility shims for old configuration or APIs, or redirects for removed pages.
- **Plugin authors come first.** Public API and examples read naturally for a plugin author. Nothing internal (for
  example "generated") appears in a public path, and examples have no needless boilerplate.
- **Every feature works on every renderer:** GLES, Vulkan, and software where it can. Vulkan is the minimum.
- **Name external services by their real names:** PipeWire, UPower, MPRIS, logind.
- **Keep upstream dependencies at their pinned revisions.** Review the exact diff of a dependency bump or a vendored
  file.
- **Do not invent** settings, public APIs, abstractions or architecture without a real user need.

## How to work

- Read the issue, the code you will change and the documentation that describes it.
- Run `git status` and look at the diffs of the files you will touch. Other people's work may be in progress. Do not
  reset, clean, overwrite or stage it.
- Deliver the whole outcome the request asks for. A plan or a partial source edit is not an implementation.
- Ask only when missing information blocks a safe or correct decision. Otherwise state your assumption and continue.

## Branches and pull requests

- `main` changes only when a maintainer merges a pull request. Never commit on `main` or push to it. The
  `no-commit-to-branch` hook refuses the commit, and GitHub refuses the push.
- One task is one branch and one pull request. Commit on the branch as you go, in small conventional commits that each
  leave the tree working (CONTRIBUTING.md, step 6). Then push the branch and open the pull request (step 7).
- An agent opens the pull request, reports its link and stops. Never merge a pull request. Deploy (the website,
  packages, releases) only when the user asks.

## Scope

- Change only the files that your task needs. If you find a problem anywhere else, file an issue (see "Issue
  tracking"). Do not fix it on your branch.
- Do not edit, revert or reformat changes that you did not make.
- Do not change this file, `.github/` or the hook configuration unless your task is about them.

## Documentation in the same change

- When a change affects behaviour, a public interface, a default, configuration, a command or visible UI, update the
  documentation that describes it in the same change. Check the documentation against the code before you finish.
- `docs/` is the published user documentation. Internal rationale goes in source comments or a `DESIGN.md` beside the
  code. Open work goes in Beads. Do not create a top-level `design/` directory.
- Follow `scripts/markdown-style.md`. The rules that agents break most often:
    - Never mention GNOME Shell or GJS in user documentation, and never compare Gnoblin with GNOME.
    - Write nothing that goes out of date: no versions, dates, release lists, "currently" or "not yet".
    - Use little prose and feature-oriented pages. The generated API reference holds the API detail. Code examples
      have short, human comments.
    - Derive names, values and defaults from the code. Never invent a configuration key.
- Before you finish a Markdown change under `docs/`, run Prettier and the Jev review on the changed pages and fix every
  flag (CONTRIBUTING.md, "Documentation"). Missing credentials, a failed request or an open flag block completion.

## Verification

- These are different claims: a source edit, a successful build, an installed artifact, runtime behaviour and a
  deployment. Evidence for one does not prove the next.
- Test like a person uses it: real clients and real input (virtual pointer and virtual keyboard) in a nested session.
  A CLI call does not prove UI behaviour, and a compile or a fixture does not prove a running desktop.
- Choose the narrowest check that covers the change (CONTRIBUTING.md, step 4), then widen it when the change crosses
  components.
- Report what you changed and what you checked. State each gap plainly.

## Issue tracking

Beads (`bd`) is the dependency-aware work queue. GitHub Issues is the durable, visible list. Every actionable bug or
task must be visible on GitHub. Do not leave one only in chat.

- Before you choose work, run `./scripts/gnoblin-issues sync --pull-only`, then `bd ready`. Search with `bd search`
  before you file a duplicate.
- File with `bd create "..."`, then publish the returned ID at once with `./scripts/gnoblin-issues push <id>`.
- After you change a synced issue or close it with `bd close`, run `./scripts/gnoblin-issues push <id>`.
- Do not skip the `beads-github-sync` commit hook except offline, and then sync before the next commit.

[.beads/README.md](.beads/README.md) has the setup, importing from GitHub, conflicts and the dependency graph.
