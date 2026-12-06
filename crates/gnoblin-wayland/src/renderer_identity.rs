//! What draws each output, on its screen node and on the IPC's `output` object: `renderer_kind`,
//! `renderer_api_version`, `renderer_device`, `renderer_driver` and `renderer_driver_info`, as the backend's renderer
//! read them from the driver.
//!
//! A renderer reads its identity once, when it is made, so the values change only when the renderer is made anew (a GPU
//! reset on DRM). The compositor compares the backend's answer with what it published after every frame and writes the
//! node, and publishes the session snapshot, only when they differ, so a steady session publishes nothing. It also
//! compares once at startup, before a plugin can attach, so a renderer made with its output is in the first snapshot and
//! not a change batch after it.
//!
//! # Failure modes
//!
//! 1. **A renderer made after the output appeared.** A backend that makes an output's renderer on its first draw (DRM)
//!    answers nothing until then; the comparison after the frame finds the identity on the frame that made it.
//! 2. **An output that goes and a new one with its id.** The published identity is forgotten with the output, so the
//!    new output's node is written.

use std::collections::HashMap;

use gnoblin_backend::Backend;
use gnoblin_render_frame::identity::RendererIdentity;
use gnoblin_types::OutputId;

use crate::State;

/// The identity each output's screen node holds.
pub(crate) type PublishedRenderers = HashMap<OutputId, RendererIdentity>;

impl State {
    /// Writes what draws each output to its screen node and the session snapshot, for an output whose renderer differs
    /// from what was published.
    pub(crate) fn publish_renderers(&mut self, backend: &dyn Backend<State>) {
        let mut published = false;
        for output in self.output_ids() {
            let Some(identity) = backend.renderer_identity(output) else {
                continue;
            };
            if self.renderers.get(&output) == Some(identity) {
                continue;
            }
            if self.composer.set_output_renderer(output, identity) {
                self.renderers.insert(output, identity.clone());
                published = true;
            }
        }
        if published {
            self.publish();
        }
    }

    /// Forgets what was published for an output that went away.
    pub(crate) fn forget_renderer(&mut self, output: OutputId) {
        self.renderers.remove(&output);
    }
}
