# Gnoblin Beads workflow

GitHub Issues is the shared, durable list of Gnoblin bugs and tasks. Beads adds local search, readiness and dependency
tracking for the maintainers. A contributor who does not use Beads files on GitHub and commits with
`SKIP=beads-github-sync`; a maintainer imports the issue.

Install [`bd`](https://github.com/steveyegge/beads) and log in with `gh auth login`. Use the `./scripts/gnoblin-issues`
wrapper, which sets the GitHub repository and takes the token from `gh auth token` (or `GITHUB_TOKEN` in CI). It never
stores a token in the repository.

```sh
./scripts/gnoblin-issues sync --pull-only
bd ready
```

## Capture and update work

Install the pre-commit hook once per clone. Each commit then pulls GitHub changes into Beads and pushes local Beads
changes to GitHub. A sync or authentication failure blocks the commit, so an issue never stays local by accident:

```sh
uv tool run --from pre-commit==4.6.2 pre-commit install
```

Offline, `SKIP=beads-github-sync git commit ...` skips the sync for that commit. Sync before you commit again.

Create a bead, then publish it at once so it appears on GitHub:

```sh
bd create "Investigate compositor crash during window teardown" -t bug -p 1
./scripts/gnoblin-issues push <bead-id>
```

Import a GitHub issue into Beads:

```sh
./scripts/gnoblin-issues pull <issue-number-or-url>
```

After you change or close a synced bead, push its ID again. `./scripts/gnoblin-issues status` checks the GitHub
connection. A manual sync names `--pull-only` or `--push-only`; resolve a conflict before you continue.

## Local database and clones

Git ignores the embedded Dolt database. `.beads/config.yaml` and `.beads/metadata.json` hold the shared project
configuration. The pull command above refills the local queue from GitHub, and the Dolt remote shares the dependency
graph across clones:

```sh
bd dolt pull
bd dolt push
```

On a fresh clone with no shared Dolt data, initialise Beads once with a clean Git index: `bd init` commits its own files
and anything already staged. Check `git diff --cached`, then run
`bd init --prefix gnoblin --skip-hooks --skip-agents`.
