//! Changing the mode, the scale or the turn of one live output, with the kernel behind a trait.
//!
//! [`configure`] is the order of operations of a mode change and the rule for every way it can fail. It reads
//! no device: [`ModesetKernel`] is what it asks of the kernel, so a fake checks the ordering and the rollback
//! without a GPU, and `scanout::LiveModeset` is the one implementation that talks to smithay.
//!
//! # Order
//!
//! A scale-only change commits nothing: the CRTC keeps its mode blob, the output composes at the new scale
//! from its next frame, and it is marked dirty so that frame repaints everything. A change of the supersample factor
//! or of the turn is the same, plus a new virtual surface (the buffers' composing target, `mode * s` pixels, with its
//! axes exchanged under a quarter turn) made before anything is marked when its size changes, so a surface the GPU
//! refuses leaves the output exactly as it was. The turn asks nothing of the kernel either: the scan-out pass draws the
//! upright frame into the buffer the way the panel shows it. A mode change is an atomic modeset, and every step that
//! can fail comes before the step that cannot be undone:
//! 1. the pure decision ([`crate::plan::modeset`]): no pixels, not driven, dark, a mode the connector does not list, or a
//!    supersample factor that is not a whole virtual size within the GPU's texture limit are refused before anything
//!    is allocated;
//! 2. buffers for the new size (and its virtual surface) are allocated beside the old ones, which stay in use;
//! 3. an atomic commit with `TEST_ONLY` over the new buffers;
//! 4. the real commit, which scans the new buffers' [`COMMITTED_SLOT`] out;
//! 5. only now the output's buffers are replaced (the old ones are dropped after the commit that stopped
//!    scanning them), its swapchain is reset onto the committed slot, and the gamma table the output had is
//!    written again.
//!
//! # Off until asked for
//!
//! A mode change blanks a real display, and it has only ever run against a fake kernel. It therefore does nothing
//! to a real one unless the process opted in with [`MODESET_ENV`] ([`RealModeset`]): [`configure`] and [`check`]
//! refuse a mode change with [`ModesetError::Disabled`] before anything is allocated, and the output keeps what it
//! had. A scale-only change commits nothing, so it needs no opt-in. The fake kernels of the tests say they have it,
//! because what they check is the order and the rollback of a change that is allowed.
//!
//! # Failure modes first
//!
//! 0. **Real modesetting is off.** The change is refused before the kernel is touched:
//!    `a_mode_change_is_refused_before_anything_is_allocated_while_real_modesetting_is_off`.
//! 1. **The kernel refuses the test.** Nothing was committed and nothing was replaced: the new buffers are
//!    dropped, the old ones, the swapchain and any flip in flight are untouched:
//!    `a_kernel_refusal_in_the_test_leaves_the_output_exactly_as_it_was`.
//! 2. **The kernel refuses the commit after the test passed.** The staged mode is put back before the error
//!    is returned, and the output keeps its buffers and its swapchain:
//!    `a_refusal_at_the_commit_restores_the_previous_mode_and_buffers`. A restore that is itself refused is
//!    named in the error rather than hidden.
//! 3. **A flip is in flight.** The blocking commit is ordered after it by the kernel, so the old buffers are
//!    dropped only after the commit returned, and the swapchain abandons that flip and ignores its one
//!    completion report: `a_modeset_over_a_flip_in_flight_abandons_it_and_drops_the_old_buffers_after_the_commit`.
//! 4. **A modeset loses the gamma table.** The table the output had is written again after the commit, and a
//!    refusal to do so is reported with the success, because the mode did change:
//!    `the_gamma_table_is_written_again_after_the_commit`.
//!
//! # HDR10
//!
//! Driving an output in HDR10, or back in SDR, is a modeset of its connector ([`switch_hdr`]): the monitor is told the
//! new signal by the connector's properties (`crate::hdr`), and the output scans out buffers of the signal's depth (ten
//! bits for HDR10). It is off with real mode changes, and its order is a mode change's:
//! 1. buffers of the new depth at the same size, beside the old ones, the committed slot cleared in the new signal;
//! 2. a test-only commit of the connector's properties;
//! 3. the connector commit;
//! 4. the commit that scans the new buffers' committed slot out at the mode the output has; refused, the connector is
//!    put back to what it was;
//! 5. the buffers replaced, the swapchain reset, the gamma table written again.
//!
//! Levels that differ only in where SDR white is shown tell the monitor nothing new: they change the frames only.
//! Tests: `hdr_is_committed_on_the_connector_then_the_ten_bit_buffers_are_scanned_out` and the ones after it.

use gnoblin_backend::Output;
use gnoblin_output::DisplayMode;
use gnoblin_output::supersample::MAX_VIRTUAL_EDGE;
use gnoblin_render_frame::colour::HdrLevels;
use gnoblin_render_frame::error::RenderError;
use gnoblin_types::{Orientation, Scale, Size};

use crate::plan::{Connector, ModesetRefusal, ModesetStep, OutputState, modeset};
use crate::present::Presenter;

/// The slot of a fresh set of buffers that a modeset commit scans out.
///
/// It is the first, because the swapchain's next frame is drawn into the other slot, which is never the one on screen.
pub(crate) const COMMITTED_SLOT: usize = 0;

/// The environment variable that turns real mode changes on. See [`RealModeset`].
pub const MODESET_ENV: &str = "GNOBLIN_DRM_MODESET";

/// Whether this process may change the mode of a real display.
///
/// Off unless the process says otherwise, so a session that has not been told cannot blank a display on a code
/// path that has never run against a real kernel. The one place that says so is [`MODESET_ENV`], read by
/// [`RealModeset::from_process_env`]; nothing in a configuration file or a script can switch it on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RealModeset {
    on: bool,
}

impl RealModeset {
    /// Real mode changes are refused.
    pub const OFF: Self = Self { on: false };
    /// Real mode changes are allowed.
    pub const ON: Self = Self { on: true };

    /// [`RealModeset::ON`] when `lookup` finds [`MODESET_ENV`] set to `1`, `true`, `yes` or `on` (in any case), and
    /// [`RealModeset::OFF`] for everything else, an unset variable and a value this does not know included: a typo
    /// must not turn a display-blanking change on.
    ///
    /// The lookup is passed in so a test needs no `set_var`, which is unsafe under this workspace's edition.
    pub fn from_env(lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let on = lookup(MODESET_ENV).is_some_and(|value| {
            let value = value.to_string_lossy().to_ascii_lowercase();
            matches!(value.as_str(), "1" | "true" | "yes" | "on")
        });
        Self { on }
    }

    /// [`RealModeset::from_env`] over this process's environment.
    #[must_use]
    pub fn from_process_env() -> Self {
        Self::from_env(|name| std::env::var_os(name))
    }

    /// Whether mode changes are allowed.
    #[must_use]
    pub const fn is_on(self) -> bool {
        self.on
    }
}

/// What a mode change asks of the kernel and the buffer allocator.
pub(crate) trait ModesetKernel {
    /// The buffers of one output.
    type Buffers;

    /// Whether this kernel may be asked for a mode change. A real kernel says what the process opted in to; a fake
    /// that stands in for an allowed change says [`RealModeset::ON`].
    fn real_modeset(&self) -> RealModeset;

    /// Allocates buffers for an output shown at `shown` physical pixels and composed on a virtual surface of
    /// `composed` pixels (the same size when there is no supersampling), in the depth of the signal the kernel was made
    /// for (ten bits for an HDR10 output), with [`COMMITTED_SLOT`] cleared so the first frame on the new mode is black
    /// and not whatever memory held.
    ///
    /// # Errors
    ///
    /// [`RenderError`] when the buffers cannot be made. The output is untouched.
    fn allocate(&mut self, shown: Size, composed: Size) -> Result<Self::Buffers, RenderError>;

    /// Gives `buffers` a virtual surface of `composed` pixels, keeping the scan-out buffers.
    ///
    /// # Errors
    ///
    /// [`RenderError`] when the surface cannot be made. `buffers` keep the one they had, so the frame on screen is not
    /// lost.
    fn recompose(&mut self, buffers: &mut Self::Buffers, composed: Size) -> Result<(), RenderError>;

    /// The largest edge, in pixels, a virtual surface of this GPU can have, within the compositor's own limit.
    fn max_composed_edge(&mut self) -> u32;

    /// An atomic commit with `TEST_ONLY` of `mode` over `buffers`. It stages nothing: on `Ok` and on `Err` the
    /// kernel and the surface are as they were.
    ///
    /// # Errors
    ///
    /// The reason the kernel refused.
    fn test(&mut self, mode: DisplayMode, buffers: &Self::Buffers) -> Result<(), String>;

    /// The real atomic commit: `mode` with [`COMMITTED_SLOT`] of `buffers` scanned out.
    ///
    /// # Errors
    ///
    /// The reason the kernel refused. The mode may still be staged on the surface; [`ModesetKernel::unstage`]
    /// puts it back.
    fn commit(&mut self, mode: DisplayMode, buffers: &Self::Buffers) -> Result<(), String>;

    /// Puts the surface's staged mode back to the mode that was committed last.
    ///
    /// # Errors
    ///
    /// The reason the kernel refused, in which case the surface still holds the mode that failed.
    fn unstage(&mut self) -> Result<(), String>;

    /// Writes the gamma table the output had, which a modeset can lose. An output that never had one is not an error.
    ///
    /// # Errors
    ///
    /// The reason the kernel refused the table.
    fn reapply_gamma(&mut self) -> Result<(), String>;

    /// An atomic commit with `TEST_ONLY` of the connector's properties for HDR10 at `hdr`, or SDR with `None`. Nothing
    /// changes, whatever the answer.
    ///
    /// # Errors
    ///
    /// The reason the kernel refused, or what the connector lacks.
    fn test_hdr(&mut self, hdr: Option<HdrLevels>) -> Result<(), String>;

    /// The real commit of the connector's properties for HDR10 at `hdr`, or SDR with `None`.
    ///
    /// # Errors
    ///
    /// The reason the kernel refused; the connector is then as it was.
    fn commit_hdr(&mut self, hdr: Option<HdrLevels>) -> Result<(), String>;
}

/// What [`configure`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ModesetKind {
    /// The output already drove that mode and scale; nothing was asked of the kernel.
    Unchanged,
    /// Only the scale changed; nothing was committed.
    Scale,
    /// The mode changed through an atomic modeset.
    Mode,
}

/// A mode change that was made.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct ModesetOutcome {
    /// The output as it is now.
    pub(crate) state: OutputState,
    /// What was done to get there.
    pub(crate) kind: ModesetKind,
    /// Why the gamma table could not be written again after the modeset, if it could not. The mode did change.
    pub(crate) gamma_failure: Option<String>,
}

/// Why a mode change was not made. In every case the output is as it was.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum ModesetError {
    /// The change was refused before the kernel was asked.
    Refused(ModesetRefusal),
    /// Real mode changes are off ([`RealModeset`]); nothing was allocated or asked of the kernel.
    Disabled,
    /// The buffers for the new size could not be made.
    Buffers(RenderError),
    /// The kernel refused the test-only commit.
    Test(String),
    /// The kernel refused the real commit after the test passed.
    Commit {
        /// What the kernel said.
        reason: String,
        /// Why the previous mode could not be staged again, if it could not. The caller must not trust the surface.
        rollback_failure: Option<String>,
    },
}

impl std::fmt::Display for ModesetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => write!(formatter, "{refusal}"),
            Self::Disabled => write!(
                formatter,
                "changing a display's mode is off: it has only been proven against a fake kernel, so set {MODESET_ENV}=1 to turn it on"
            ),
            Self::Buffers(error) => write!(formatter, "the buffers for the new mode could not be made: {error}"),
            Self::Test(reason) => write!(formatter, "the kernel refused the test commit: {reason}"),
            Self::Commit {
                reason,
                rollback_failure: None,
            } => write!(formatter, "the kernel refused the commit: {reason}"),
            Self::Commit {
                reason,
                rollback_failure: Some(rollback),
            } => write!(
                formatter,
                "the kernel refused the commit: {reason}; the previous mode could not be staged again: {rollback}"
            ),
        }
    }
}

impl std::error::Error for ModesetError {}

/// What an output is asked to compose at: a mode, the scale clients are told, the supersample factor and the turn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Composition {
    /// The mode the display is driven at.
    pub(crate) mode: DisplayMode,
    /// The scale before supersampling.
    pub(crate) scale: Scale,
    /// The supersample factor; one is none.
    pub(crate) supersample: Scale,
    /// How the panel is turned from the frame.
    pub(crate) orientation: Orientation,
}

impl Composition {
    /// The pixels of the virtual surface this composition is made on: the turned mode times the factor.
    fn composed(&self) -> Size {
        Output::composed_extent(self.mode, self.orientation, self.supersample)
    }

    /// The pixels the display shows.
    fn shown(&self) -> Size {
        Size::new(self.mode.width, self.mode.height)
    }

    /// The pure decision for this composition, with the GPU's limit asked only when a virtual surface is needed.
    fn decide<K: ModesetKernel>(
        &self,
        kernel: &mut K,
        connector: &Connector,
        current: &OutputState,
    ) -> Result<ModesetStep, ModesetError> {
        let limit = if self.supersample.is_identity() {
            MAX_VIRTUAL_EDGE
        } else {
            kernel.max_composed_edge()
        };
        modeset(
            connector,
            current,
            self.mode,
            self.scale,
            self.supersample,
            self.orientation,
            limit,
        )
        .map_err(ModesetError::Refused)
    }
}

/// Changes one live output from `current` to `wanted`.
///
/// `buffers` and `presenter` are the output's: on `Err` neither is touched, so the output keeps presenting what it was
/// presenting, a flip in flight included. On `Ok` the buffers are the new ones and the presenter is reset onto them.
///
/// # Errors
///
/// [`ModesetError`] naming the step that refused.
pub(crate) fn configure<K: ModesetKernel>(
    kernel: &mut K,
    connector: &Connector,
    current: &OutputState,
    wanted: Composition,
    buffers: &mut Option<K::Buffers>,
    presenter: &mut Presenter,
) -> Result<ModesetOutcome, ModesetError> {
    match wanted.decide(kernel, connector, current)? {
        ModesetStep::Unchanged => Ok(ModesetOutcome {
            state: *current,
            kind: ModesetKind::Unchanged,
            gamma_failure: None,
        }),
        ModesetStep::Scale(state) => {
            // A new factor or a new quarter turn is a new virtual surface. It is made before the presenter is touched: a
            // surface the GPU refuses leaves the output composing, and presenting, exactly as it did.
            let before = Output::composed_extent(current.mode, current.orientation, current.supersample);
            if wanted.composed() != before
                && let Some(held) = buffers.as_mut()
            {
                kernel
                    .recompose(held, wanted.composed())
                    .map_err(ModesetError::Buffers)?;
            }
            presenter.mark_dirty();
            Ok(ModesetOutcome {
                state,
                kind: ModesetKind::Scale,
                gamma_failure: None,
            })
        }
        ModesetStep::Mode(state) => {
            if !kernel.real_modeset().is_on() {
                return Err(ModesetError::Disabled);
            }
            let mode = wanted.mode;
            let fresh = kernel
                .allocate(wanted.shown(), wanted.composed())
                .map_err(ModesetError::Buffers)?;
            kernel.test(mode, &fresh).map_err(ModesetError::Test)?;
            if let Err(reason) = kernel.commit(mode, &fresh) {
                let rollback_failure = kernel.unstage().err();
                return Err(ModesetError::Commit {
                    reason,
                    rollback_failure,
                });
            }
            // The commit is blocking and the kernel orders it after any flip in flight, so the old buffers are no
            // longer scanned out and may be dropped now, and not before.
            presenter.after_modeset(COMMITTED_SLOT);
            *buffers = Some(fresh);
            let gamma_failure = kernel.reapply_gamma().err();
            Ok(ModesetOutcome {
                state,
                kind: ModesetKind::Mode,
                gamma_failure,
            })
        }
    }
}

/// Checks that [`configure`] would be accepted, changing nothing: the pure decision, then buffers for the new size and
/// a test-only commit over them. A scale or factor change needs no kernel; its limit is part of the decision.
///
/// # Errors
///
/// [`ModesetError`] naming the step that refused.
pub(crate) fn check<K: ModesetKernel>(
    kernel: &mut K,
    connector: &Connector,
    current: &OutputState,
    wanted: Composition,
) -> Result<(), ModesetError> {
    match wanted.decide(kernel, connector, current)? {
        ModesetStep::Unchanged | ModesetStep::Scale(_) => Ok(()),
        ModesetStep::Mode(_) => {
            // Refused here too, so a configuration is turned down before any output has been driven.
            if !kernel.real_modeset().is_on() {
                return Err(ModesetError::Disabled);
            }
            let fresh = kernel
                .allocate(wanted.shown(), wanted.composed())
                .map_err(ModesetError::Buffers)?;
            kernel.test(wanted.mode, &fresh).map_err(ModesetError::Test)
        }
    }
}

/// What [`switch_hdr`] did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct HdrSwitch {
    /// Whether the connector was committed: false when only SDR white moved, which changes the frames only.
    pub(crate) committed: bool,
    /// Why the gamma table could not be written again after the commit, if it could not. The signal did change.
    pub(crate) gamma_failure: Option<String>,
}

/// Drives one live output, at `mode` shown at `shown` and composed at `composed`, in HDR10 at `wanted`, or in SDR with
/// `None`, from `current` (see the module docs for the order). `buffers` and `presenter` are the output's, untouched on
/// `Err`; on `Ok` after a commit the buffers are the new ones and the presenter is reset onto them. The kernel's
/// [`ModesetKernel::allocate`] makes buffers for the signal of `wanted`.
///
/// # Errors
///
/// [`ModesetError::Disabled`] while real mode changes are off, and the step that refused otherwise. A refused buffer
/// commit puts the connector back to `current`, and a refusal to do so is named in the error.
#[allow(clippy::too_many_arguments)]
pub(crate) fn switch_hdr<K: ModesetKernel>(
    kernel: &mut K,
    mode: DisplayMode,
    shown: Size,
    composed: Size,
    current: Option<HdrLevels>,
    wanted: Option<HdrLevels>,
    buffers: &mut Option<K::Buffers>,
    presenter: &mut Presenter,
) -> Result<HdrSwitch, ModesetError> {
    let same_signal = match (current, wanted) {
        (None, None) => true,
        (Some(current), Some(wanted)) => (current.min, current.peak) == (wanted.min, wanted.peak),
        _ => false,
    };
    if same_signal {
        if current != wanted {
            presenter.mark_dirty();
        }
        return Ok(HdrSwitch {
            committed: false,
            gamma_failure: None,
        });
    }
    if !kernel.real_modeset().is_on() {
        return Err(ModesetError::Disabled);
    }
    let fresh = kernel.allocate(shown, composed).map_err(ModesetError::Buffers)?;
    kernel.test_hdr(wanted).map_err(ModesetError::Test)?;
    kernel.commit_hdr(wanted).map_err(|reason| ModesetError::Commit {
        reason,
        rollback_failure: None,
    })?;
    if let Err(reason) = kernel.commit(mode, &fresh) {
        let failures: Vec<String> = [
            kernel
                .commit_hdr(current)
                .err()
                .map(|error| format!("the connector could not be put back: {error}")),
            kernel.unstage().err(),
        ]
        .into_iter()
        .flatten()
        .collect();
        return Err(ModesetError::Commit {
            reason,
            rollback_failure: (!failures.is_empty()).then(|| failures.join("; ")),
        });
    }
    // The commit blocks and is ordered after any flip in flight: the old buffers are no longer scanned out.
    presenter.after_modeset(COMMITTED_SLOT);
    *buffers = Some(fresh);
    Ok(HdrSwitch {
        committed: true,
        gamma_failure: kernel.reapply_gamma().err(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gnoblin_output::VrrSupport;
    use gnoblin_types::{Orientation, OutputId};

    use super::*;
    use crate::frame::{Presented, Scanout, present};
    use crate::plan::PhysicalExtent;
    use crate::present::FrameStep;

    pub(crate) const FULL_HD: DisplayMode = DisplayMode::new(1920, 1080, 60_000);
    pub(crate) const FOUR_K: DisplayMode = DisplayMode::new(3840, 2160, 60_000);
    pub(crate) const UNLISTED: DisplayMode = DisplayMode::new(1280, 720, 60_000);

    type Log = Rc<RefCell<Vec<String>>>;

    /// Buffers that say when they are dropped, so the order against the commit is checked.
    pub(crate) struct Held {
        pub(crate) size: Size,
        /// The virtual surface the output composes on, which is `size` when there is no supersampling.
        composed: Size,
        log: Log,
    }

    impl Drop for Held {
        fn drop(&mut self) {
            self.log
                .borrow_mut()
                .push(format!("drop {}x{}", self.size.width, self.size.height));
        }
    }

    /// A kernel that records every call and refuses the ones it is told to.
    #[derive(Default)]
    pub(crate) struct Fake {
        log: Log,
        /// The texture limit the GPU reports, or 8192 when none is set.
        limit: Option<u32>,
        refuse_recompose: bool,
        refuse_allocation: bool,
        refuse_test: bool,
        refuse_commit: bool,
        refuse_unstage: bool,
        refuse_gamma: bool,
        refuse_hdr_test: bool,
        refuse_hdr_commit: bool,
        /// A fake takes real mode changes unless a test turns them off, as a kernel the opt-in was given to does.
        pub(crate) real_modeset_off: bool,
    }

    impl Fake {
        /// A kernel the process never opted in to real mode changes for.
        pub(crate) fn without_modeset() -> Self {
            Self {
                real_modeset_off: true,
                ..Self::default()
            }
        }

        fn note(&self, line: String) {
            self.log.borrow_mut().push(line);
        }

        pub(crate) fn held(&self, size: Size) -> Held {
            Held {
                size,
                composed: size,
                log: Rc::clone(&self.log),
            }
        }

        pub(crate) fn calls(&self) -> Vec<String> {
            self.log.borrow().clone()
        }

        fn clear(&self) {
            self.log.borrow_mut().clear();
        }
    }

    impl ModesetKernel for Fake {
        type Buffers = Held;

        fn real_modeset(&self) -> RealModeset {
            if self.real_modeset_off {
                RealModeset::OFF
            } else {
                RealModeset::ON
            }
        }

        fn allocate(&mut self, shown: Size, composed: Size) -> Result<Held, RenderError> {
            if composed == shown {
                self.note(format!("allocate {}x{}", shown.width, shown.height));
            } else {
                self.note(format!(
                    "allocate {}x{} composed {}x{}",
                    shown.width, shown.height, composed.width, composed.height
                ));
            }
            if self.refuse_allocation {
                return Err(RenderError::Unavailable);
            }
            // `Held` has a destructor, so the struct update syntax cannot move out of it.
            let mut held = self.held(shown);
            held.composed = composed;
            Ok(held)
        }

        fn recompose(&mut self, buffers: &mut Held, composed: Size) -> Result<(), RenderError> {
            self.note(format!("recompose {}x{}", composed.width, composed.height));
            if self.refuse_recompose {
                return Err(RenderError::Unavailable);
            }
            buffers.composed = composed;
            Ok(())
        }

        fn max_composed_edge(&mut self) -> u32 {
            self.note("limit".to_owned());
            self.limit.unwrap_or(MAX_VIRTUAL_EDGE)
        }

        fn test(&mut self, mode: DisplayMode, buffers: &Held) -> Result<(), String> {
            self.note(format!(
                "test {}x{} over {}",
                mode.width, mode.height, buffers.size.width
            ));
            if self.refuse_test {
                return Err("test-only commit refused".to_owned());
            }
            Ok(())
        }

        fn commit(&mut self, mode: DisplayMode, buffers: &Held) -> Result<(), String> {
            self.note(format!(
                "commit {}x{} over {}",
                mode.width, mode.height, buffers.size.width
            ));
            if self.refuse_commit {
                return Err("commit refused".to_owned());
            }
            Ok(())
        }

        fn unstage(&mut self) -> Result<(), String> {
            self.note("unstage".to_owned());
            if self.refuse_unstage {
                return Err("unstage refused".to_owned());
            }
            Ok(())
        }

        fn reapply_gamma(&mut self) -> Result<(), String> {
            self.note("gamma".to_owned());
            if self.refuse_gamma {
                return Err("gamma refused".to_owned());
            }
            Ok(())
        }

        fn test_hdr(&mut self, hdr: Option<HdrLevels>) -> Result<(), String> {
            self.note(format!("test {}", signal(hdr)));
            if self.refuse_hdr_test {
                return Err("connector test refused".to_owned());
            }
            Ok(())
        }

        fn commit_hdr(&mut self, hdr: Option<HdrLevels>) -> Result<(), String> {
            self.note(format!("commit {}", signal(hdr)));
            if self.refuse_hdr_commit {
                return Err("connector commit refused".to_owned());
            }
            Ok(())
        }
    }

    /// How the fake names a signal in its log.
    fn signal(hdr: Option<HdrLevels>) -> String {
        hdr.map_or_else(|| "SDR".to_owned(), |levels| format!("HDR10 peak {}", levels.peak))
    }

    pub(crate) fn connector(connected: bool) -> Connector {
        Connector {
            id: OutputId::new(1),
            name: "DP-1".to_owned(),
            connected,
            edid: None,
            modes: vec![FULL_HD, FOUR_K],
            physical: PhysicalExtent::default(),
            vrr: VrrSupport::Supported,
            gamma_length: 256,
        }
    }

    pub(crate) fn lit() -> OutputState {
        OutputState {
            vrr: true,
            kelvin: Some(4000),
            ..OutputState::lit(FULL_HD, Scale::integral(1), Orientation::Normal)
        }
    }

    /// An output that has drawn and flipped once: clean, slot 0 on screen, over buffers of its mode.
    pub(crate) fn presenting(fake: &Fake) -> (Option<Held>, Presenter) {
        let mut presenter = Presenter::new();
        presenter.flip_submitted(0);
        presenter.vblank();
        (Some(fake.held(Size::new(1920, 1080))), presenter)
    }

    /// A request for `mode` and `scale` with no supersampling.
    pub(crate) fn ask(mode: DisplayMode, scale: Scale) -> Composition {
        Composition {
            mode,
            scale,
            supersample: Scale::IDENTITY,
            orientation: Orientation::Normal,
        }
    }

    fn size_of(buffers: &Option<Held>) -> Option<(u32, u32)> {
        buffers.as_ref().map(|held| (held.size.width, held.size.height))
    }

    #[test]
    fn a_mode_the_connector_lists_is_committed_and_the_next_frame_is_presented_at_it() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(2)),
            &mut buffers,
            &mut presenter,
        )
        .expect("the connector lists 4K");
        assert_eq!(outcome.kind, ModesetKind::Mode);
        assert_eq!(
            (outcome.state.mode, outcome.state.scale),
            (FOUR_K, Scale::integral(2)),
            "the state the backend reports is the new one"
        );
        assert_eq!(
            size_of(&buffers),
            Some((3840, 2160)),
            "the buffers were made for the new size"
        );
        assert_eq!(
            fake.calls(),
            [
                "allocate 3840x2160",
                "test 3840x2160 over 3840",
                "commit 3840x2160 over 3840",
                "drop 1920x1080",
                "gamma"
            ],
            "test before commit, the old buffers dropped after it, the gamma last"
        );

        /// Draws into the buffers the output now has, and says which slot.
        struct Frames(Vec<String>);
        impl Scanout for Frames {
            type Frame = u8;
            fn draw(&mut self, slot: usize, _: &u8) -> Result<(), String> {
                self.0.push(format!("draw {slot}"));
                Ok(())
            }
            fn flip(&mut self, slot: usize) -> Result<(), String> {
                self.0.push(format!("flip {slot}"));
                Ok(())
            }
        }
        let mut frames = Frames(Vec::new());
        assert_eq!(
            present(&mut presenter, &mut frames, &0),
            Presented::Queued { slot: 1 },
            "the next frame repaints in full into the slot that is not on screen"
        );
        assert_eq!(frames.0, ["draw 1", "flip 1"]);
    }

    #[test]
    fn a_mode_the_connector_does_not_list_is_refused_with_no_state_change() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        let before = presenter.clone();
        fake.clear();
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(UNLISTED, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("not listed");
        assert!(
            matches!(error, ModesetError::Refused(ModesetRefusal::UnsupportedMode { .. })),
            "{error}"
        );
        assert!(fake.calls().is_empty(), "nothing was allocated or asked of the kernel");
        assert_eq!(size_of(&buffers), Some((1920, 1080)));
        assert_eq!(presenter, before);
    }

    #[test]
    fn a_kernel_refusal_in_the_test_leaves_the_output_exactly_as_it_was() {
        let mut fake = Fake {
            refuse_test: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        // A flip is in flight, so a change that touched the swapchain would show.
        presenter.mark_dirty();
        assert_eq!(presenter.step(), FrameStep::Draw { slot: 1 });
        presenter.flip_submitted(1);
        let before = presenter.clone();
        fake.clear();
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("the kernel refuses the test");
        assert_eq!(error, ModesetError::Test("test-only commit refused".to_owned()));
        assert_eq!(
            fake.calls(),
            ["allocate 3840x2160", "test 3840x2160 over 3840", "drop 3840x2160"],
            "no commit, and only the new buffers are dropped"
        );
        assert_eq!(
            size_of(&buffers),
            Some((1920, 1080)),
            "the old buffers were not dropped"
        );
        assert_eq!(presenter, before, "the output is still presenting what it was");
        assert_eq!(presenter.pending(), Some(1));
    }

    #[test]
    fn a_refusal_at_the_commit_restores_the_previous_mode_and_buffers() {
        let mut fake = Fake {
            refuse_commit: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let before = presenter.clone();
        fake.clear();
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("the kernel refuses the commit");
        assert_eq!(
            error,
            ModesetError::Commit {
                reason: "commit refused".to_owned(),
                rollback_failure: None
            }
        );
        assert_eq!(
            fake.calls(),
            [
                "allocate 3840x2160",
                "test 3840x2160 over 3840",
                "commit 3840x2160 over 3840",
                "unstage",
                "drop 3840x2160"
            ],
            "the staged mode is put back and the new buffers are the ones dropped"
        );
        assert_eq!(size_of(&buffers), Some((1920, 1080)));
        assert_eq!(presenter, before);
    }

    #[test]
    fn a_rollback_that_is_refused_is_named_in_the_error() {
        let mut fake = Fake {
            refuse_commit: true,
            refuse_unstage: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("refused twice");
        let text = error.to_string();
        assert!(
            text.contains("commit refused") && text.contains("unstage refused"),
            "{text}"
        );
    }

    #[test]
    fn buffers_that_cannot_be_made_refuse_before_the_kernel_is_asked() {
        let mut fake = Fake {
            refuse_allocation: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("no buffers");
        assert_eq!(error, ModesetError::Buffers(RenderError::Unavailable));
        assert_eq!(fake.calls(), ["allocate 3840x2160"]);
        assert_eq!(size_of(&buffers), Some((1920, 1080)));
    }

    #[test]
    fn a_scale_alone_commits_nothing_and_repaints_in_full() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        assert!(!presenter.is_dirty());
        fake.clear();
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FULL_HD, Scale::integral(2)),
            &mut buffers,
            &mut presenter,
        )
        .expect("a scale");
        assert_eq!(outcome.kind, ModesetKind::Scale);
        assert_eq!(outcome.state.scale, Scale::integral(2));
        assert!(
            fake.calls().is_empty(),
            "no mode blob is changed, so the kernel is not asked"
        );
        assert_eq!(
            size_of(&buffers),
            Some((1920, 1080)),
            "the buffers are the same, at the same size"
        );
        assert!(presenter.is_dirty(), "the next frame repaints");
        assert_eq!(presenter.front(), Some(0), "the buffer on screen is still the front");
    }

    #[test]
    fn the_mode_and_scale_the_output_already_has_ask_nothing() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FULL_HD, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect("unchanged");
        assert_eq!(outcome.kind, ModesetKind::Unchanged);
        assert!(fake.calls().is_empty());
        assert!(!presenter.is_dirty());
    }

    #[test]
    fn a_dark_output_and_one_without_a_monitor_are_refused() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let dark = OutputState {
            power: crate::plan::Power::Off,
            ..lit()
        };
        let off = configure(
            &mut fake,
            &connector(true),
            &dark,
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("dark");
        assert!(matches!(off, ModesetError::Refused(ModesetRefusal::Dark(_))), "{off}");
        let undriven = configure(
            &mut fake,
            &connector(false),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("no CRTC");
        assert!(
            matches!(undriven, ModesetError::Refused(ModesetRefusal::NotDriven(_))),
            "{undriven}"
        );
        assert!(fake.calls().is_empty());
        assert_eq!(size_of(&buffers), Some((1920, 1080)));
    }

    #[test]
    fn the_gamma_table_is_written_again_after_the_commit() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect("modeset");
        let calls = fake.calls();
        let commit = calls
            .iter()
            .position(|call| call.starts_with("commit"))
            .expect("commit");
        let gamma = calls.iter().position(|call| call == "gamma").expect("gamma");
        assert!(commit < gamma, "{calls:?}");
        assert_eq!(outcome.gamma_failure, None);
        assert!(outcome.state.vrr, "variable refresh survives the modeset");
        assert_eq!(outcome.state.kelvin, Some(4000), "the tint survives the modeset");
    }

    #[test]
    fn a_gamma_table_the_kernel_refuses_does_not_undo_the_mode() {
        let mut fake = Fake {
            refuse_gamma: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect("the mode changed");
        assert_eq!(outcome.gamma_failure.as_deref(), Some("gamma refused"));
        assert_eq!(size_of(&buffers), Some((3840, 2160)), "the new mode stays");
    }

    #[test]
    fn a_modeset_over_a_flip_in_flight_abandons_it_and_drops_the_old_buffers_after_the_commit() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        presenter.mark_dirty();
        assert_eq!(presenter.step(), FrameStep::Draw { slot: 1 });
        presenter.flip_submitted(1);
        assert_eq!(presenter.pending(), Some(1), "a flip is in flight over the old buffers");
        fake.clear();
        configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect("modeset");
        let calls = fake.calls();
        let commit = calls
            .iter()
            .position(|call| call.starts_with("commit"))
            .expect("commit");
        let dropped = calls
            .iter()
            .position(|call| call == "drop 1920x1080")
            .expect("old buffers dropped");
        assert!(
            commit < dropped,
            "the old buffers are not freed while the kernel may scan them: {calls:?}"
        );
        assert_eq!(presenter.pending(), None, "nothing waits on the abandoned flip");
        assert_eq!(presenter.front(), Some(COMMITTED_SLOT));
        assert_eq!(presenter.abandoned(), 1);
        assert_eq!(
            presenter.step(),
            FrameStep::Draw { slot: 1 },
            "the committed slot is on screen and is not drawn into"
        );
        presenter.flip_submitted(1);
        assert!(!presenter.vblank(), "the abandoned flip's report is ignored");
        assert_eq!(presenter.pending(), Some(1), "the new flip is not completed by it");
    }

    #[test]
    fn a_check_allocates_and_tests_and_commits_nothing() {
        let mut fake = Fake::default();
        check(&mut fake, &connector(true), &lit(), ask(FOUR_K, Scale::integral(1))).expect("would be accepted");
        assert_eq!(
            fake.calls(),
            ["allocate 3840x2160", "test 3840x2160 over 3840", "drop 3840x2160"]
        );
        fake.clear();
        check(&mut fake, &connector(true), &lit(), ask(FULL_HD, Scale::integral(2))).expect("a scale needs no kernel");
        assert!(fake.calls().is_empty());
        let mut refusing = Fake {
            refuse_test: true,
            ..Fake::default()
        };
        assert!(matches!(
            check(&mut refusing, &connector(true), &lit(), ask(FOUR_K, Scale::integral(1))),
            Err(ModesetError::Test(_))
        ));
        assert!(matches!(
            check(
                &mut refusing,
                &connector(true),
                &lit(),
                ask(UNLISTED, Scale::integral(1))
            ),
            Err(ModesetError::Refused(_))
        ));
    }

    #[test]
    fn a_mode_change_is_refused_before_anything_is_allocated_while_real_modesetting_is_off() {
        // The change this guards blanks a real display, and it has only ever run against a fake kernel. Off, it must
        // not reach the kernel at all: no buffers, no test, no commit, and the output keeps what it had.
        let mut fake = Fake {
            real_modeset_off: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FOUR_K, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("real modesetting is off");
        assert_eq!(error, ModesetError::Disabled);
        assert!(
            error.to_string().contains(MODESET_ENV),
            "the way to turn it on is named: {error}"
        );
        assert!(
            fake.calls().is_empty(),
            "nothing reached the kernel: {:?}",
            fake.calls()
        );
        assert_eq!(size_of(&buffers), Some((1920, 1080)), "the output keeps its buffers");

        assert_eq!(
            check(&mut fake, &connector(true), &lit(), ask(FOUR_K, Scale::integral(1))),
            Err(ModesetError::Disabled),
            "a configuration is tested before any output is driven, so the refusal comes then"
        );
        assert!(fake.calls().is_empty());
    }

    const HDR: HdrLevels = HdrLevels {
        sdr_white: 203,
        min: 500,
        peak: 1000,
    };

    /// `switch_hdr` of the presenting 1080p output from `current` to `wanted`.
    fn switch(
        fake: &mut Fake,
        buffers: &mut Option<Held>,
        presenter: &mut Presenter,
        current: Option<HdrLevels>,
        wanted: Option<HdrLevels>,
    ) -> Result<HdrSwitch, ModesetError> {
        let size = Size::new(1920, 1080);
        switch_hdr(fake, FULL_HD, size, size, current, wanted, buffers, presenter)
    }

    #[test]
    fn hdr_is_committed_on_the_connector_then_the_ten_bit_buffers_are_scanned_out() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let outcome = switch(&mut fake, &mut buffers, &mut presenter, None, Some(HDR)).expect("HDR10");
        assert_eq!(
            outcome,
            HdrSwitch {
                committed: true,
                gamma_failure: None
            }
        );
        assert_eq!(
            fake.calls(),
            [
                "allocate 1920x1080",
                "test HDR10 peak 1000",
                "commit HDR10 peak 1000",
                "commit 1920x1080 over 1920",
                "drop 1920x1080",
                "gamma"
            ],
            "new buffers first, the connector tested then committed, then the new buffers scanned out, and only then \
             the old ones dropped"
        );
        assert_eq!(
            presenter.front(),
            Some(COMMITTED_SLOT),
            "the swapchain is reset onto the committed slot"
        );
        fake.clear();
        switch(&mut fake, &mut buffers, &mut presenter, Some(HDR), None).expect("back to SDR");
        assert_eq!(fake.calls()[1..3], ["test SDR", "commit SDR"]);
    }

    #[test]
    fn a_connector_the_kernel_refuses_leaves_the_output_exactly_as_it_was() {
        let mut fake = Fake {
            refuse_hdr_test: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let before = presenter.clone();
        fake.clear();
        let error = switch(&mut fake, &mut buffers, &mut presenter, None, Some(HDR)).expect_err("test refused");
        assert!(matches!(error, ModesetError::Test(_)));
        assert_eq!(
            fake.calls(),
            ["allocate 1920x1080", "test HDR10 peak 1000", "drop 1920x1080"],
            "only the new buffers are dropped"
        );
        assert_eq!(presenter, before);
        assert_eq!(size_of(&buffers), Some((1920, 1080)));

        let mut refusing = Fake {
            refuse_hdr_commit: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&refusing);
        refusing.clear();
        let error = switch(&mut refusing, &mut buffers, &mut presenter, None, Some(HDR)).expect_err("commit refused");
        assert!(matches!(
            error,
            ModesetError::Commit {
                rollback_failure: None,
                ..
            }
        ));
        assert!(
            !refusing.calls().iter().any(|call| call.starts_with("commit 1920")),
            "no buffer is committed over a connector that refused: {:?}",
            refusing.calls()
        );
    }

    #[test]
    fn a_refused_buffer_commit_puts_the_connector_back() {
        let mut fake = Fake {
            refuse_commit: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let before = presenter.clone();
        fake.clear();
        let error = switch(&mut fake, &mut buffers, &mut presenter, None, Some(HDR)).expect_err("refused");
        assert!(matches!(
            error,
            ModesetError::Commit {
                rollback_failure: None,
                ..
            }
        ));
        assert_eq!(
            fake.calls(),
            [
                "allocate 1920x1080",
                "test HDR10 peak 1000",
                "commit HDR10 peak 1000",
                "commit 1920x1080 over 1920",
                "commit SDR",
                "unstage",
                "drop 1920x1080"
            ],
            "the connector goes back to SDR and the output keeps its eight-bit buffers"
        );
        assert_eq!(presenter, before);
        assert_eq!(size_of(&buffers), Some((1920, 1080)));
    }

    #[test]
    fn sdr_white_alone_commits_nothing_and_repaints_and_needs_no_opt_in() {
        let mut fake = Fake::without_modeset();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let brighter = HdrLevels { sdr_white: 300, ..HDR };
        let outcome = switch(&mut fake, &mut buffers, &mut presenter, Some(HDR), Some(brighter)).expect("frames only");
        assert!(!outcome.committed);
        assert!(
            fake.calls().is_empty(),
            "the monitor is told nothing: {:?}",
            fake.calls()
        );
        assert_eq!(
            presenter.step(),
            FrameStep::Draw { slot: 1 },
            "the next frame is drawn at the new white"
        );
        assert_eq!(
            switch(&mut fake, &mut buffers, &mut presenter, None, Some(HDR)),
            Err(ModesetError::Disabled),
            "a new signal is a modeset, off until the process opts in"
        );
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn a_scale_change_and_an_unchanged_mode_need_no_opt_in() {
        // Neither commits anything, so neither can blank a display.
        let mut fake = Fake {
            real_modeset_off: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let scaled = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FULL_HD, Scale::integral(2)),
            &mut buffers,
            &mut presenter,
        )
        .expect("a scale commits nothing");
        assert_eq!(scaled.kind, ModesetKind::Scale);
        let same = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FULL_HD, Scale::integral(1)),
            &mut buffers,
            &mut presenter,
        )
        .expect("the same mode is nothing to do");
        assert_eq!(same.kind, ModesetKind::Unchanged);
        assert!(fake.calls().is_empty());
        check(&mut fake, &connector(true), &lit(), ask(FULL_HD, Scale::integral(2))).expect("a scale needs no kernel");
    }

    #[test]
    fn real_modesetting_is_on_only_when_the_variable_says_so() {
        let from = |value: Option<&str>| {
            RealModeset::from_env(|name| {
                assert_eq!(name, MODESET_ENV, "no other variable is read");
                value.map(std::ffi::OsString::from)
            })
        };
        assert_eq!(from(None), RealModeset::OFF, "unset is off");
        assert_eq!(RealModeset::default(), RealModeset::OFF);
        for off in ["", "0", "false", "no", "off", "banana", "2", " 1"] {
            assert_eq!(from(Some(off)), RealModeset::OFF, "{off:?} is not an opt-in");
        }
        for on in ["1", "true", "yes", "on", "TRUE"] {
            assert_eq!(from(Some(on)), RealModeset::ON, "{on:?} is an opt-in");
        }
    }

    /// A request for `mode` at `scale` composed at `supersample` times the mode.
    fn ask_supersampled(mode: DisplayMode, scale: Scale, supersample: u32) -> Composition {
        Composition {
            supersample: Scale::integral(supersample),
            ..ask(mode, scale)
        }
    }

    #[test]
    fn a_supersample_factor_makes_a_new_virtual_surface_and_repaints_in_full() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask_supersampled(FULL_HD, Scale::integral(1), 2),
            &mut buffers,
            &mut presenter,
        )
        .expect("2x on full HD is 3840x2160");
        assert_eq!(outcome.kind, ModesetKind::Scale, "a factor commits no mode");
        assert_eq!(outcome.state.supersample, Scale::integral(2));
        assert_eq!(
            fake.calls(),
            ["limit", "recompose 3840x2160"],
            "the kernel is never asked"
        );
        let held = buffers.as_ref().expect("the buffers are kept");
        assert_eq!(
            (held.size, held.composed),
            (Size::new(1920, 1080), Size::new(3840, 2160)),
            "the scan-out buffers stay at the mode and the virtual surface is twice it"
        );
        assert!(presenter.is_dirty(), "the next frame repaints");
        assert_eq!(presenter.front(), Some(0), "the buffer on screen is still the front");
    }

    #[test]
    fn a_quarter_turn_composes_on_a_surface_with_its_axes_exchanged_and_asks_nothing_of_the_kernel() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let turned = Composition {
            orientation: Orientation::Rotate90,
            ..ask(FULL_HD, Scale::integral(1))
        };
        let outcome = configure(
            &mut fake,
            &connector(true),
            &lit(),
            turned,
            &mut buffers,
            &mut presenter,
        )
        .expect("a turn is drawn by the scan-out pass");
        assert_eq!(outcome.kind, ModesetKind::Scale, "a turn commits no mode");
        assert_eq!(outcome.state.orientation, Orientation::Rotate90);
        assert_eq!(
            fake.calls(),
            ["recompose 1080x1920"],
            "the plane is never asked to rotate"
        );
        let held = buffers.as_ref().expect("the buffers are kept");
        assert_eq!(
            (held.size, held.composed),
            (Size::new(1920, 1080), Size::new(1080, 1920)),
            "the scan-out buffers stay at the mode and the frame is composed upright at the turned size"
        );
        assert!(presenter.is_dirty(), "the next frame repaints");

        // A half turn from there exchanges the axes back.
        fake.clear();
        let half = Composition {
            orientation: Orientation::Rotate180,
            ..turned
        };
        let outcome = configure(
            &mut fake,
            &connector(true),
            &outcome.state,
            half,
            &mut buffers,
            &mut presenter,
        )
        .expect("a half turn");
        assert_eq!(fake.calls(), ["recompose 1920x1080"]);
        // And a half turn the other way keeps the surface: only the scan-out pass changes.
        fake.clear();
        let flipped = Composition {
            orientation: Orientation::Normal,
            ..half
        };
        let back = configure(
            &mut fake,
            &connector(true),
            &outcome.state,
            flipped,
            &mut buffers,
            &mut presenter,
        )
        .expect("upright again");
        assert_eq!(back.kind, ModesetKind::Scale);
        assert!(fake.calls().is_empty(), "the same size needs no new surface");
    }

    #[test]
    fn a_virtual_surface_the_gpu_refuses_leaves_the_output_exactly_as_it_was() {
        let mut fake = Fake {
            refuse_recompose: true,
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        let before = presenter.clone();
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask_supersampled(FULL_HD, Scale::integral(1), 2),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("no surface");
        assert_eq!(error, ModesetError::Buffers(RenderError::Unavailable));
        assert_eq!(
            presenter, before,
            "nothing is marked dirty for a change that was not made"
        );
        let held = buffers.as_ref().expect("the buffers are kept");
        assert_eq!(
            held.composed,
            Size::new(1920, 1080),
            "the old surface is still the one drawn on"
        );
    }

    #[test]
    fn a_factor_past_the_gpus_limit_is_refused_before_anything_is_made() {
        let mut fake = Fake {
            limit: Some(2048),
            ..Fake::default()
        };
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        let error = configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask_supersampled(FULL_HD, Scale::integral(1), 2),
            &mut buffers,
            &mut presenter,
        )
        .expect_err("3840 is above 2048");
        let text = error.to_string();
        assert!(
            text.contains("3840") && text.contains("2048") && text.contains("1920x1080"),
            "{text}"
        );
        assert_eq!(fake.calls(), ["limit"], "only the limit was asked");
    }

    #[test]
    fn a_mode_change_with_a_factor_allocates_the_shown_and_the_composed_size() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask_supersampled(FOUR_K, Scale::integral(1), 2),
            &mut buffers,
            &mut presenter,
        )
        .expect("4K at 2x is 7680x4320");
        assert_eq!(
            fake.calls(),
            [
                "limit",
                "allocate 3840x2160 composed 7680x4320",
                "test 3840x2160 over 3840",
                "commit 3840x2160 over 3840",
                "drop 1920x1080",
                "gamma"
            ]
        );
    }

    #[test]
    fn a_factor_of_one_never_asks_the_gpu_for_its_limit() {
        let mut fake = Fake::default();
        let (mut buffers, mut presenter) = presenting(&fake);
        fake.clear();
        configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask(FULL_HD, Scale::integral(2)),
            &mut buffers,
            &mut presenter,
        )
        .expect("a scale");
        assert!(fake.calls().is_empty(), "no virtual surface, so no limit to ask");
    }

    #[test]
    fn an_output_with_no_buffers_yet_makes_none_for_a_new_factor() {
        let mut fake = Fake::default();
        let mut buffers: Option<Held> = None;
        let mut presenter = Presenter::new();
        configure(
            &mut fake,
            &connector(true),
            &lit(),
            ask_supersampled(FULL_HD, Scale::integral(1), 2),
            &mut buffers,
            &mut presenter,
        )
        .expect("a factor");
        assert!(buffers.is_none(), "the first frame allocates them at the right sizes");
        assert_eq!(fake.calls(), ["limit"]);
    }

    #[test]
    fn a_check_of_a_factor_asks_the_limit_and_allocates_nothing() {
        let mut fake = Fake::default();
        check(
            &mut fake,
            &connector(true),
            &lit(),
            ask_supersampled(FULL_HD, Scale::integral(1), 2),
        )
        .expect("would be accepted");
        assert_eq!(fake.calls(), ["limit"]);
        let mut tight = Fake {
            limit: Some(1920),
            ..Fake::default()
        };
        assert!(matches!(
            check(
                &mut tight,
                &connector(true),
                &lit(),
                ask_supersampled(FULL_HD, Scale::integral(1), 2)
            ),
            Err(ModesetError::Refused(ModesetRefusal::Supersample(_)))
        ));
    }
}
