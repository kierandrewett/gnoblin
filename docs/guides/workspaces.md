# Workspaces

A workspace is a named group of windows. Declare the ones you want as a list of `[[workspaces]]` tables in your
[config.toml](/guides/configuration-files). With no list, Gnoblin starts with four workspaces.

## Declare workspaces

This replaces the four default workspaces with three named ones:

```toml
# ~/.config/gnoblin/config.toml

# Each [[workspaces]] table adds one workspace, in this order.
[[workspaces]]
id = "main"
name = "Main"

[[workspaces]]
id = "chat"
name = "Chat"

[[workspaces]]
id = "media"
name = "Media"
```

Workspaces are read once, when the session starts, so a change takes effect in the next session.

## Workspace settings

Both settings are required:

| Setting | Accepts                                                                   | Effect                                                            |
| ------- | ------------------------------------------------------------------------- | ----------------------------------------------------------------- |
| `id`    | 1 to 64 letters, digits, `.`, `_` or `-`, starting with a letter or digit | The stable name that programs and logs use. Each id is used once. |
| `name`  | 1 to 80 characters                                                        | The label a panel shows for the workspace.                        |

The list must hold at least one workspace. A repeated `id` is refused, and the report names the entry. The `[window-management]` keys
`num-workspaces`, `workspace-names` and `workspace-ids` are refused, and the report points here.

## See the workspaces

```sh
# List the workspaces the session has, with the id of each.
gnoblinctl workspace list
```

A panel that speaks `ext-workspace-v1`, the Wayland protocol for a workspace list, reads the same workspaces. The
[Wayland protocols](/wayland-protocols) page lists which programs may bind it.
