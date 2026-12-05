# Gnoblin agent and contributor guidance

Follow these rules for all work in this repository, together with the user's
current instructions and any more specific `AGENTS.md` files. The user's
explicit direction takes precedence. Keep this file focused on durable working
rules; put detailed procedures in `CONTRIBUTING.md` or beside the relevant code.

## Establish the task before changing files

- Read the relevant issue, nearby code, existing documentation, and applicable
  repository guidance before deciding how to implement a request.
- For every change, check which documentation describes the affected behavior.
  Update those docs in the same change whenever behavior, a public interface,
  defaults, configuration, commands, visible UI, or troubleshooting guidance
  changes. Verify the docs against the implementation before finishing; do not
  leave documentation updates for later.
- Inspect `git status`, the current branch, and diffs in the files and
  submodules you may touch. This repository may contain valuable in-progress
  work. Preserve it; do not reset, clean, overwrite, or stage unrelated work.
- Turn the request into a clear user-visible outcome and check the whole path
  needed to deliver it. Do not stop at a plan, isolated source edit, or partial
  fix when the request calls for implementation.
- Follow constraints and decisions already given in the conversation. Do not
  ask the user to repeat settled preferences. Ask only when missing information
  materially blocks a safe or correct decision; otherwise proceed with a
  reasonable, stated assumption.

## Hard product rules (Kieran; never break or work around these)

- **There are no shells.** Everything is a plugin, and many plugins run at once
  on one plugin host. Never add a shell slot, a single module that is "the
  desktop", or the word shell for a Gnoblin concept (external names such as
  xdg-shell, wlr-layer-shell and the Unix shell keep it).
- **Gnoblin draws no UI.** Core, std, services and the compositor offer no
  canvas, paint or text API and no UI toolkit, and draw no menus, cards,
  titlebars, launchers, alerts, toasts or dialogs. A plugin that shows UI
  vendors its own UI library and renders into buffers the compositor
  composites, or runs Wayland client surfaces given roles through a privileged
  Gnoblin protocol. Gnoblin composites; it never draws. Shader effects on
  surfaces (blur, shadows, rounded corners) are not UI.
- **config.kdl is the only control** for which plugins run: a plugin is a
  `.so` in a plugins folder (or a block's `path`), enabled in config.kdl.
- **No built-in fallback functionality.** Nothing in core, std, services or the
  compositor stands in for a plugin. If no plugin provides a behaviour (window
  frames, placement, focus, workspaces, shortcuts, a window manager, a lock
  screen, dialogs, alerts, notifications), the session does not have it. A
  request that needs a missing provider is refused or answered "none"; it is
  never served by built-in code.

## Product boundaries and implementation

- Gnoblin owns compositor and session services. Presentation, including every
  piece of UI, belongs to plugins or to the projects that provide them. Keep
  these responsibilities separate and use their documented interfaces.
- Keep upstream dependencies at their pinned revisions. Put Gnoblin-owned
  behavior in Gnoblin's crates, and review the exact diff of any dependency
  bump or vendored file.
- Trace behavior across the relevant configuration, protocol, compositor,
  plugin, packaging, and startup boundaries. Change only the parts required by
  the requested outcome, but do not leave required integration incomplete.
- Keep compatibility and failure behavior explicit. Where a feature depends on
  system, protocol, or security guarantees, consult authoritative sources and
  retain safe behavior until the required guarantee is actually established.
- Respect the product's existing interaction model when improving UI. Fix the
  reported friction within the established model unless the user asks to
  replace it. Do not substitute cosmetic changes for working behavior.
- Prefer a small coherent implementation over a pile of special cases. Do not
  invent settings, public APIs, architecture, or abstractions without a real
  user need and evidence in the existing design.

## Public documentation

- `docs/` is the published product documentation. It is for users and external
  developers integrating with Gnoblin. Every page must help readers install,
  configure, use, troubleshoot, or integrate the product through a supported
  interface.
- Keep internal implementation rationale, design proposals, security analysis,
  test plans, rollout status, and release evidence out of the published site.
  Rationale goes in source comments or a `DESIGN.md` beside the code it
  describes; the map of the tree is `ARCHITECTURE.md`. Open work and status go
  in Beads, not in a document. Do not recreate a top-level `design/` directory.
- Start with the reader's task and give direct instructions. Explain only the
  concepts needed to complete that task. Keep prose, navigation, page titles,
  and URLs plain, consistent, and easy to scan.
- Document the real product and public API. Derive names and available options
  from the source of truth; do not invent configuration leaves, promise
  unsupported behavior, or use paths and titles that obscure what a page
  covers.
- Make examples complete, runnable, and relevant. Say where they go and what
  the user should observe. Keep the primary workflow in the README and link to
  focused pages for detail instead of scattering or duplicating instructions.
- When a setting, field, command argument, or protocol option may be unfamiliar,
  state its accepted values and defaults where known. Include a short example
  and link to an authoritative reference when the option set is too broad to
  list. Do not leave users guessing what values they can supply.
- For every enum, explain what each choice does and when it applies. Do not
  list variant names without defining their differences. Call out any
  platform, version, or session context that changes or disables an option.
- Use screenshots to show the actual interface or outcome. Capture a clean,
  representative product state; screenshots should look like documentation,
  not smoke-test output. Do not put terminal text, status labels, or narration
  into an image to explain what the image shows. Do not add decorative copy to
  repeat visible content or to stand in for clear instructions. Keep
  comparisons with other projects factual and respectful.
- Docs are for people who use Gnoblin. `scripts/markdown-style.md` has the full rules under "Write for the person who
  uses Gnoblin", and `scripts/markdown-style.py lint` checks the ones a pattern can find. In short:
    - Never mention GNOME Shell or GJS, and never compare Gnoblin with GNOME or describe how they coexist. GNOME
      userspace notes go in a collapsed `::: details` block.
    - Write nothing that goes out of date: no versions, release names, dates, architecture lists, "currently" or
      "not yet". Link to the page that holds the fact.
    - Install pages have no failure sections and follow each package manager's normal process.
    - Send readers to the maintained documentation of the tools they use.
- Before finishing documentation changes, check links, navigation, names, and
  examples against the current source and intended audience. Use the
  documentation build when verification is requested or needed for the change.
- An agent changing Markdown must run
  `python3 scripts/markdown-style.py review --fail-on-flags` on the changed
  files under `docs/` before finishing. The review uses the editorial rules in
  `scripts/markdown-style.md` and deterministic checks for long paragraphs, long table
  cells, and repeated table definitions. Missing credentials, request failures,
  or unresolved flags block completion. The script sends selected files and
  `scripts/markdown-style.md` to the provider configured in the ignored repo-root
  `.env`. Fix every flag; the report prints its exact rule. `scripts/markdown-style.md`
  is the source of truth. The `split` command previews a single explicit
  paragraph break.

## Writing style

- Use plain, specific language. Prefer concrete nouns and verbs, short
  paragraphs, and headings that describe the content beneath them.
- Lead with the result or action the reader needs. Remove throat-clearing,
  generic introductions, repeated conclusions, marketing language, and filler
  that adds no information.
- Make claims proportionate to the evidence. Separate confirmed behavior from
  assumptions, proposals, and missing verification; do not make prose sound
  more certain or polished than the underlying work.
- Avoid presentation that calls attention to itself. Use the simplest layout
  that makes the information clear; do not add ornamental panels, oversized
  labels, decorative terminal blocks, or visual flourishes without a reader
  need.
- Before publishing, look for common signs of slop: screenshots staged like
  test reports; terminal output used to narrate screenshots; image captions
  that repeat visible text; verbose or generic explanations; invented API
  names; inconsistent page names or paths; and gratuitous criticism of other
  projects. Replace these with real product evidence and concise, accurate
  explanation.
- A screenshot must show one wallpaper source. When capture setup starts a
  separate wallpaper client, disable the compositor's built-in wallpaper.

## Verification and evidence

- On Kieran's workstation, never compile: no cargo, rustc or build script runs
  there. Build on the a37 box, pull the built install tree (or test
  executables), and run Gnoblin on the workstation.
- Choose verification that matches the changed boundary and the requested
  outcome. Prefer the narrowest meaningful existing check, then broaden it
  when the change crosses more components. The testing guide describes what
  each check proves and which checks need a running session, real seat, or
  hardware.
- Distinguish source edits, successful builds, installed artifacts, active
  runtime behavior, and published deployments. Evidence at one level does not
  prove the next.
- For user-facing behavior, verify the actual path as far end-to-end as the
  environment permits. A fixture or successful compile alone does not prove a
  running desktop behaves correctly.
- Report what was changed and what was actually checked. State material gaps
  plainly; do not imply runtime, packaging, hardware, or publishing success
  without evidence.

## Scope, collaboration, and delivery

- Keep changes reviewable and limited to the request. Do not commit, push,
  publish, deploy, or change external systems unless the user has asked for it.
- When collaboration is requested, split only independent work, define file or
  responsibility ownership, and integrate the results against the shared
  worktree without reverting another contributor's changes.
- If a request includes research, establish the relevant facts from primary or
  authoritative sources before making product or compatibility claims.
- Do not leave actionable bugs or follow-up tasks only in chat. Use the issue
  process below when creating or changing tracked work.

## Issue tracking

Gnoblin uses Beads (`bd`) for the dependency-aware work queue and GitHub Issues
as the durable, visible issue list. Keep each actionable bug or task visible in
GitHub so it can be picked up from another machine or session.

- Before choosing work, run `./scripts/gnoblin-issues sync --pull-only`, then
  `bd ready`. Search with `bd search` before filing a duplicate.
- A pre-commit hook runs bidirectional Beads/GitHub sync. Install it once with
  `uv tool run --from pre-commit==4.6.2 pre-commit install`. If offline, skip
  only this hook explicitly with `SKIP=beads-github-sync git commit ...` and
  sync again before the next commit.
- To file from Beads, run `bd create "..."` and immediately publish the
  returned ID with `./scripts/gnoblin-issues push <id>`.
- To file directly in GitHub, use `gh issue create --repo kierandrewett/gnoblin`
  and import it with `./scripts/gnoblin-issues pull <issue-url-or-number>`.
- After changing a synced issue or closing it with `bd close`, publish that ID
  with `./scripts/gnoblin-issues push <id>`.
- Manual syncs should specify `--pull-only` or `--push-only`. The pre-commit
  hook runs bidirectionally with `--prefer-newer`; if that reports a conflict,
  resolve it deliberately before proceeding.
- Beads' dependency graph is stored separately from GitHub Issues. Use
  `bd dolt pull` before coordinating from another clone and `bd dolt push`
  after changes when sharing that graph through the configured GitHub remote.

See `.beads/README.md` for setup and command details.
