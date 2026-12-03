//! `gnoblin-wayland-ext-workspace-v1`: the workspaces the shell has (or, while it names none, the ones the configuration
//! declares) and the one the shell shows.

use gnoblin_wayland_protocols::ext_workspace_v1::{self, WorkspaceSnapshot, Workspaces, workspaces_of};
use smithay::reexports::wayland_server::DisplayHandle;

use crate::State;

impl ext_workspace_v1::Host for State {
    fn workspace_snapshot(&self) -> WorkspaceSnapshot {
        let shell = self.composer.shell_workspaces();
        let listed = if shell.is_empty() {
            &self.workspace_names
        } else {
            &shell
        };
        WorkspaceSnapshot {
            workspaces: workspaces_of(listed, self.composer.active_workspace().as_deref()),
            outputs: self.outputs.iter().map(|entry| entry.output.clone()).collect(),
        }
    }

    fn workspace_display(&self) -> DisplayHandle {
        self.display_handle.clone()
    }

    fn workspaces(&mut self) -> &mut Workspaces {
        &mut self.workspace_protocol
    }
}
