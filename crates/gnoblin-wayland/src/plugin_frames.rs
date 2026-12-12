//! Where the frame path calls the plugins' per-frame hooks (`hook_frame`), and the frame timing they are told.
//!
//! Before an output's frame is composed ([`State::plugin_frame_before`], from `Host::frame`) the hooks of the output run with the
//! last presented frame's timing ([`State::last_frame_timing`]). They are given the composer's [`FrameWriter`](crate::FrameWriter),
//! and what they write through it is applied when the last of them returns, so the frame composed next draws it
//! (`gnoblin-backend`'s `frame_values`). One that asks for the next frame has what it animates damaged
//! (`Composer::damage_for_frame_hook`: the nodes a mesh bends, the meshes the hooks set for this frame among them, or the whole
//! output when it bends none) and the loop woken once this frame is drawn ([`State::plugin_frame_drawn`]), so a per-frame
//! animation keeps the output drawing without repainting what does not move.
//! After the frame reaches the screen the hooks run with this frame's [`FrameTiming`], from [`State::frame_presented`]: its
//! sequence, presentation time, the interval since the frame before, the draw time, the refresh period and whether a frame was
//! missed. The timing is the compositor's one measurement of presented frames (`frame_timing.rs`), the same the screen node's
//! frame statistics count.
//!
//! No hook runs for an output no frame hook is registered for; the frame values its hooks wrote before end in its next frame all
//! the same.

use std::time::Duration;

use gnoblin_types::OutputId;

use crate::State;
use crate::frame_timing::FrameTiming;
use crate::plugin_hooks::{FrameInfo, FramePhase, monotonic_ns};

impl State {
    /// The connector name and the refresh period (nanoseconds, zero when unknown) of `output`, when frame hooks are registered for it.
    fn hooked_output(&self, output: OutputId) -> Option<(String, u64)> {
        let (smithay_output, _) = self.frame_target(output)?;
        let name = smithay_output.name();
        if !self.plugin_hooks.has_frame_hooks(&name) {
            return None;
        }
        let refresh = smithay_output
            .current_mode()
            .and_then(|mode| u64::try_from(mode.refresh).ok())
            .filter(|millihertz| *millihertz > 0)
            .map_or(0, |millihertz| 1_000_000_000_000 / millihertz);
        Some((name, refresh))
    }

    /// Runs the frame hooks of `output` before its frame is composed, with the timing of the last frame it presented, and applies
    /// what they wrote for the frame.
    pub(crate) fn plugin_frame_before(&mut self, output: OutputId) {
        let mut redraw = false;
        if let Some((name, refresh_ns)) = self.hooked_output(output) {
            let last = self.last_frame_timing(output);
            let info = FrameInfo {
                phase: FramePhase::BeforeCompose,
                output,
                name: &name,
                sequence: last.map_or(0, |timing| timing.sequence),
                time_ns: monotonic_ns(),
                refresh_ns,
                interval_ns: last.and_then(|timing| timing.interval).map_or(0, nanos),
                draw_ns: last.map_or(0, |timing| nanos(timing.draw)),
                missed: last.is_some_and(|timing| timing.missed),
            };
            let mut writer = self.composer.frame_writer();
            redraw = self.plugin_hooks.frame(&info, Some(&mut writer));
        }
        // A value the hooks wrote on a node another output shows is drawn there in a later iteration, which nothing else may wake.
        if self.composer.apply_frame_values(output)
            && let Some(waker) = &self.redraw_waker
        {
            waker();
        }
        if redraw {
            // The next frame is drawn, whatever else changed: what the meshes bend now, the values just applied among them, is
            // damaged, or the whole output when nothing on it is bent. The draw's end wakes the loop for it.
            self.composer.damage_for_frame_hook(output);
            self.plugin_frame_redraws.insert(output);
        }
    }

    /// The frame of `output` was drawn: a next frame a hook asked for is due.
    pub(crate) fn plugin_frame_drawn(&mut self, output: OutputId) {
        if self.plugin_frame_redraws.remove(&output) {
            self.composer.damage_for_frame_hook(output);
            if let Some(waker) = &self.redraw_waker {
                waker();
            }
        }
    }

    /// Runs the frame hooks of `output` after a frame reached its screen, with that frame's `timing`.
    pub(crate) fn plugin_frame_presented(&mut self, output: OutputId, timing: &FrameTiming) {
        let Some((name, refresh_ns)) = self.hooked_output(output) else {
            return;
        };
        let info = FrameInfo {
            phase: FramePhase::Presented,
            output,
            name: &name,
            sequence: timing.sequence,
            time_ns: timing.presented_ns,
            refresh_ns,
            interval_ns: timing.interval.map_or(0, nanos),
            draw_ns: nanos(timing.draw),
            missed: timing.missed,
        };
        self.plugin_hooks.frame(&info, None);
    }
}

/// A duration in whole nanoseconds.
fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use gnoblin_backend::headless::Headless;
    use gnoblin_backend::{Backend, BackendError, Host as _, InputSource, Present};
    use gnoblin_render::NodeSpec;
    use gnoblin_render::transaction::{ClassInfo, PropertyInfo, TreeChange, ValueType};
    use gnoblin_render_frame::frame::{Layer, OutputFrame};
    use gnoblin_render_frame::image::Image;
    use gnoblin_types::{NodeId, Rect};
    use smithay::reexports::calloop::LoopHandle;
    use smithay::reexports::wayland_server::Display;

    use super::*;
    use crate::plugin_hooks::{FrameHook, FrameWriter, HookOwner};

    /// A schema in which a `buffer` has a `mesh` anyone may set.
    struct Buffers;

    impl ClassInfo for Buffers {
        fn has_class(&self, class: &str) -> bool {
            class == "buffer"
        }

        fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
            (class == "buffer" && key == "mesh").then_some(PropertyInfo {
                kind: ValueType::ListDouble,
                readonly: false,
                animated: false,
            })
        }

        fn has_method(&self, _class: &str, _method: &str) -> bool {
            false
        }
    }

    /// A backend that draws nothing and keeps, for each frame it was given, the horizontal offset of the first grid point of
    /// each layer's mesh (`None` for a flat layer).
    struct Recording {
        outputs: Vec<gnoblin_backend::Output>,
        frame: OutputFrame,
        drawn: Vec<Vec<Option<f32>>>,
    }

    impl Backend<State> for Recording {
        fn name(&self) -> &'static str {
            "recording"
        }

        fn outputs(&self) -> &[gnoblin_backend::Output] {
            &self.outputs
        }

        fn output(&self, id: OutputId) -> Option<&gnoblin_backend::Output> {
            self.outputs.iter().find(|output| output.id == id)
        }

        fn target(&mut self, _id: OutputId) -> Option<&mut dyn gnoblin_backend::Target> {
            None
        }

        fn input(&mut self) -> &mut dyn InputSource {
            unreachable!("this backend has no input")
        }

        fn register(&mut self, _loop_handle: &LoopHandle<'static, State>) -> std::io::Result<()> {
            Ok(())
        }

        fn render(&mut self, host: &mut State, output: OutputId) -> Result<Present, BackendError> {
            if host.frame(output, &mut self.frame) {
                let meshes = self
                    .frame
                    .layers()
                    .iter()
                    .filter_map(|layer| match layer {
                        Layer::Surface(surface) => Some(surface.effects.mesh().map(|mesh| mesh.offsets()[0][0])),
                        _ => None,
                    })
                    .collect();
                self.drawn.push(meshes);
            }
            Ok(Present::Nothing)
        }

        fn capture(&mut self, _output: OutputId, _with_cursor: bool) -> Option<Image> {
            None
        }

        fn dispatch(&mut self, _host: &mut State) -> Vec<gnoblin_backend::BackendEvent> {
            Vec::new()
        }
    }

    /// A frame hook that bends `node` by one more pixel in each frame it is asked about, for as many frames as `frames`.
    struct Bend {
        node: NodeId,
        frames: u32,
        seen: Arc<AtomicU32>,
    }

    impl FrameHook for Bend {
        fn frame(&self, _frame: &FrameInfo<'_>, writer: Option<&mut FrameWriter<'_>>) -> bool {
            let Some(writer) = writer else {
                return false;
            };
            let seen = self.seen.fetch_add(1, Ordering::Relaxed) + 1;
            if seen > self.frames {
                return false;
            }
            let dx = f64::from(seen);
            writer
                .set_mesh(self.node, &[1.0, 1.0, dx, 0.0, dx, 0.0, dx, 0.0, dx, 0.0])
                .expect("a buffer takes a mesh");
            true
        }
    }

    /// The mesh a frame hook sets before a compose is in that frame's draw, with no frame of lag; the frame after the last
    /// one it sets draws the node flat, and nothing of it is published to the tree.
    #[test]
    fn a_mesh_set_before_a_compose_is_drawn_in_that_frame() {
        let headless = Headless::new();
        let outputs = Backend::<State>::outputs(&headless).to_vec();
        let mut backend = Recording {
            outputs: outputs.clone(),
            frame: OutputFrame::new(),
            drawn: Vec::new(),
        };
        let display: Display<State> = Display::new().expect("a display");
        let tree = crate::tree_frame::TreeHooks {
            classes: Arc::new(Buffers),
            ..crate::tree_frame::TreeHooks::default()
        };
        let mut state = State::new(
            display,
            &outputs,
            "seat0",
            None,
            None,
            tree,
            &gnoblin_config::Protocols::default(),
            crate::server::CursorSettings::default(),
            &[],
            crate::lock_auth::LockAuth::new(Arc::new(gnoblin_lock_auth::FakeAuthenticator::new()), None).0,
            Box::<gnoblin_wm_api::NullWm>::default(),
        )
        .expect("a state for the default output");
        let canvas = NodeId::new(2);
        state.composer.with_scene(|scene| {
            scene
                .insert(canvas, NodeSpec::new(Rect::new(100, 100, 4, 3)))
                .expect("a buffer node");
            scene.set_class(canvas, Some("buffer".to_owned())).expect("its class");
            let mut pixels: Vec<u8> = [u32::from_le_bytes(*b"GBUF"), 4, 3, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            pixels.extend([200_u8, 0, 0, 255].repeat(12));
            scene.set_pixels(canvas, pixels).expect("its picture");
        });
        let owner = HookOwner {
            generation: 1,
            plugin: "bend".to_owned(),
            rank: 0,
            active: true,
        };
        let seen = Arc::new(AtomicU32::new(0));
        state.plugin_hooks.add_frame(
            &owner,
            None,
            Box::new(Bend {
                node: canvas,
                frames: 3,
                seen: Arc::clone(&seen),
            }),
        );
        let stats = Arc::new(Mutex::new(crate::frame::FrameStats::default()));
        let screenshots = crate::frame::Screenshots::default();
        for _ in 0..5 {
            crate::frame::render(&mut backend, &mut state, &stats, &screenshots);
        }
        assert_eq!(
            backend.drawn,
            vec![vec![Some(1.0)], vec![Some(2.0)], vec![Some(3.0)], vec![None]],
            "each frame draws the mesh its own hook call set, and the frame after the last draws the node flat; nothing is \
             drawn once nothing changes"
        );
        assert!(
            !state
                .composer
                .take_tree_changes()
                .iter()
                .any(|change| matches!(change, TreeChange::Set { key, .. } if key == "mesh")),
            "the frame's mesh never reaches the tree"
        );
    }
}
