//! Output policy: what a plugin asked of the outputs (`screen.apply`), the profiles that keep it across a hotplug, and
//! the outputs the desktop gives no place of their own (a mirror, or one that is off).
//!
//! # The model
//!
//! The desktop is one global coordinate space. Every output that has a place in it (a *real* output) owns a rectangle
//! there, and a window straddling two of them is one window drawn in two pieces, so the extended desktop already is
//! the span: there is no separate span renderer, and a pointer that leaves one rectangle enters the next.
//!
//! An output with no place is a *shadow*. It keeps its screen node (a plugin can still find it and change it back) but
//! is withdrawn from the scene, the pointer's reach and `wl_output`. A shadow either mirrors a real output (it shows
//! that output's finished picture, scaled to fit its own panel and letterboxed when the aspect differs) or is off (it
//! shows black). The mirror is a copy of pixels, not a second layout position, so the pair is one monitor for the
//! pointer and for windows.
//!
//! # Applying
//!
//! `apply` is transactional, and it is one engine ([`State::apply_output_changes`]) for a plugin's `screen.apply` (and
//! `screen.apply_together`, several screens in one transaction), the IPC's `output.apply` and a
//! `zwlr_output_configuration_v1`. The request is read, laid over the output's profile, and
//! the whole candidate layout is resolved first, so an overlap, a gap or a mirror of a missing output is refused by
//! name before hardware is touched. Every mode and scale the candidate would drive is then tested on the backend
//! ([`Backend::test_output`]), so a configuration one output cannot take is refused before any output has gone through
//! a modeset. Only then are the modes and scales driven, in order; if the backend refuses one, the earlier ones are
//! put back and the last good arrangement, which was never replaced, stays. Only a fully driven candidate becomes the
//! profile.

use std::collections::{BTreeMap, BTreeSet};

use gnoblin_backend::{Backend, Output};
use gnoblin_output::{
    DisplayMode, Layout, LayoutConfig, LayoutError, OutputDescriptor, OutputProfile, OutputSighting, ProfileChange,
    ProfileStore, compute,
};
use gnoblin_render::transaction::TreeCall;
use gnoblin_render_frame::frame::{Layer, OutputFrame, Overlay};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Orientation, OutputId, Rect, Size};

use crate::gpu_memory::MemoryAdmission;
use crate::output_config::{OutputChange, apply_in_order};
use crate::{State, log};

/// An output the desktop gives no place of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OutputShadow {
    /// The output.
    pub(crate) output: OutputId,
    /// The real output it shows a copy of, or `None` when it is off.
    pub(crate) source: Option<OutputId>,
    /// The output's own logical size, which its picture is fitted into.
    pub(crate) logical: Size,
    /// The mode the output is driven in.
    pub(crate) mode: DisplayMode,
    /// The scale the output composes at.
    pub(crate) scale: gnoblin_types::Scale,
    /// The supersample factor the output composes at.
    pub(crate) supersample: gnoblin_types::Scale,
    /// How the output is turned.
    pub(crate) orientation: Orientation,
}

/// Where the answer to a queued `apply` goes.
#[derive(Debug)]
enum ApplyAnswer {
    /// A plugin's call on a screen node: answered under its token.
    Token(u64),
    /// A call from the IPC (`gnoblin-ctl output call apply`), answered on the channel the caller waits on.
    Channel(std::sync::mpsc::SyncSender<Result<(), String>>),
}

/// An `apply` or `apply_together` call waiting for the loop, which holds the backend.
#[derive(Debug)]
struct PendingApply {
    answer: ApplyAnswer,
    /// Each output the call changes with its request text, in the order the call names them, or why the call names no
    /// output it can change.
    changes: Result<Vec<(OutputId, String)>, String>,
}

/// The answer to a virtual output being added: its identity and connector, or why the backend refused.
pub(crate) type VirtualOutputAdded = Result<(OutputId, String), gnoblin_backend::BackendError>;

/// A virtual output change from the IPC, waiting for the loop, which holds the backend.
#[derive(Debug)]
enum PendingVirtual {
    /// Connect a new virtual output at a mode and scale.
    Add {
        mode: DisplayMode,
        scale: gnoblin_types::Scale,
        reply: std::sync::mpsc::SyncSender<VirtualOutputAdded>,
    },
    /// Disconnect one virtual output.
    Remove {
        output: OutputId,
        reply: std::sync::mpsc::SyncSender<Result<(), gnoblin_backend::BackendError>>,
    },
}

/// What the session remembers about outputs between layouts.
#[derive(Default)]
pub(crate) struct OutputPolicy {
    /// The profiles, kept for hardware that is not connected as well as for hardware that is.
    pub(crate) profiles: ProfileStore,
    /// Outputs with no place of their own, in connection order.
    shadows: Vec<OutputShadow>,
    /// The connector and EDID identity of every connected output, for the screen nodes.
    names: BTreeMap<OutputId, (String, String)>,
    /// Calls the loop has not run yet.
    applies: Vec<PendingApply>,
    /// Virtual outputs to add or remove, from the IPC, that the loop has not run yet.
    virtuals: Vec<PendingVirtual>,
    /// The picture a mirror shows in its next frame.
    pictures: BTreeMap<OutputId, Image>,
    /// Shadows whose next frame must be drawn whatever their source did, because they are new or changed.
    stale: BTreeSet<OutputId>,
}

impl OutputPolicy {
    /// Records the connector and identity of each connected output.
    pub(crate) fn remember(&mut self, connected: &[&Output]) {
        self.names = connected
            .iter()
            .map(|output| {
                (
                    output.id,
                    (output.connector.clone(), output.identity.clone().unwrap_or_default()),
                )
            })
            .collect();
    }

    /// The connector and identity of a connected output.
    pub(crate) fn name_of(&self, output: OutputId) -> Option<&(String, String)> {
        self.names.get(&output)
    }

    /// Whether the last layout knew the monitor on `output`: the same output reporting the same EDID identity. Another
    /// identity on the same output is another monitor, plugged in its place since.
    pub(crate) fn knows(&self, output: &Output) -> bool {
        self.names
            .get(&output.id)
            .is_some_and(|(_, identity)| identity.as_str() == output.identity.as_deref().unwrap_or_default())
    }

    /// The shadows as they stand.
    pub(crate) fn shadows(&self) -> &[OutputShadow] {
        &self.shadows
    }

    /// Replaces the shadows, marking each new or changed one stale so it draws its next frame.
    pub(crate) fn set_shadows(&mut self, shadows: Vec<OutputShadow>) {
        for shadow in &shadows {
            if !self.shadows.contains(shadow) {
                self.stale.insert(shadow.output);
            }
        }
        self.stale
            .retain(|output| shadows.iter().any(|shadow| shadow.output == *output));
        self.pictures
            .retain(|output, _| shadows.iter().any(|shadow| shadow.output == *output));
        self.shadows = shadows;
    }

    /// The shadow an output is, if it is one.
    pub(crate) fn shadow(&self, output: OutputId) -> Option<OutputShadow> {
        self.shadows.iter().find(|shadow| shadow.output == output).copied()
    }

    /// Whether a shadow has to draw this iteration: its source drew, or it is new or changed.
    pub(crate) fn shadow_due(&self, shadow: OutputShadow, source_drew: bool) -> bool {
        self.stale.contains(&shadow.output) || (shadow.source.is_some() && source_drew)
    }

    /// Hands a mirror the picture its next frame shows.
    pub(crate) fn set_picture(&mut self, output: OutputId, picture: Image) {
        self.pictures.insert(output, picture);
    }
}

/// The rectangle a picture of `source` pixels takes in a panel of `target` logical pixels: scaled to fit, keeping its
/// aspect, centred. The bars are what the output draws black around it.
fn fit(source: Size, target: Size) -> Rect {
    if source.is_empty() || target.is_empty() {
        return Rect::new(0, 0, target.width, target.height);
    }
    let (source_width, source_height) = (u64::from(source.width), u64::from(source.height));
    let (target_width, target_height) = (u64::from(target.width), u64::from(target.height));
    // Whichever side runs out first sets the scale; rounding the other side to the nearest pixel keeps a letterbox
    // symmetric to within one pixel and never larger than the panel.
    let (width, height) = if target_width * source_height <= target_height * source_width {
        (
            target_width,
            ((source_height * target_width + source_width / 2) / source_width).clamp(1, target_height),
        )
    } else {
        (
            ((source_width * target_height + source_height / 2) / source_height).clamp(1, target_width),
            target_height,
        )
    };
    let (width, height) = (width as u32, height as u32);
    Rect::new(
        ((target.width - width) / 2) as i32,
        ((target.height - height) / 2) as i32,
        width,
        height,
    )
}

/// The layout the profiles describe for `connected`, or the plain row when they do not resolve.
///
/// A stored arrangement that no longer resolves (a monitor swapped for a bigger one under an absolute position) must
/// not leave the session without a desktop, so it is reported and the row stands until a new `apply` replaces it.
pub(crate) fn plan(
    descriptors: &[OutputDescriptor],
    sightings: &[OutputSighting<'_>],
    profiles: &ProfileStore,
) -> Option<(Layout, LayoutConfig)> {
    let config = profiles.layout(sightings);
    match compute(descriptors, &config) {
        Ok(layout) => Some((layout, config)),
        Err(error) => {
            log::warn!(
                area = "output",
                %error,
                "the stored output arrangement does not resolve; showing the default row"
            );
            let order: Vec<String> = sightings.iter().map(|seen| seen.connector.to_owned()).collect();
            let row = LayoutConfig::row_over(&order);
            match compute(descriptors, &row) {
                Ok(layout) => Some((layout, row)),
                Err(error) => {
                    log::warn!(area = "output", %error, "the default row was refused; keeping the previous layout");
                    None
                }
            }
        }
    }
}

/// The sighting of a backend output.
fn sighting(output: &Output) -> OutputSighting<'_> {
    OutputSighting {
        connector: &output.connector,
        identity: output.identity.as_deref(),
    }
}

/// A transaction the output engine refused.
#[derive(Debug)]
pub(crate) struct TransactionRefusal {
    /// Why, by key and output.
    pub(crate) reason: String,
    /// Whether the refusal could be lifted by changing the transaction: it comes from how the outputs stand together
    /// (the layout, a mirror's source, the memory budget), or from an output none of the transaction's changes name.
    /// Otherwise one output the transaction changes cannot take its own change, whatever the other outputs do: a
    /// transform, its mode, scale or supersample factor.
    pub(crate) together: bool,
}

impl TransactionRefusal {
    fn own(reason: String) -> Self {
        Self {
            reason,
            together: false,
        }
    }

    fn together(reason: String) -> Self {
        Self { reason, together: true }
    }

    /// A refusal that names one output: its own when the transaction changes that output (`own`), otherwise one the
    /// other changes may lift.
    fn of(reason: String, own: bool) -> Self {
        Self { reason, together: !own }
    }
}

/// The key of a request that a layout refusal belongs to, so the error can say where to look.
fn attribute(error: &LayoutError, change: &ProfileChange) -> Option<&'static str> {
    match error {
        LayoutError::NoEnabledOutputs | LayoutError::PrimaryNotEnabled(_) => Some("enabled"),
        LayoutError::MirrorOfMirror { .. }
        | LayoutError::MirrorSourceUnavailable { .. }
        | LayoutError::MirrorOverridesSource(_) => Some("mirror_of"),
        LayoutError::ModeNotSupported { .. } => Some("mode"),
        LayoutError::ScaleNotSupported { .. } => Some("scale"),
        _ if change.position.is_some() => Some("position"),
        _ if change.scale.is_some() => Some("scale"),
        _ if change.mode.is_some() => Some("mode"),
        _ => None,
    }
}

/// The mode, scale, supersample factor and orientation an output is driven at under `profile`: what it names, and what
/// the backend already drives for anything it leaves open. A mirror keeps what it drives, because it shows its source's
/// picture at its own size. A profile that names no supersample factor means none: the factor is part of what a profile
/// decides, so a profile made by a mode change leaves the output unsupersampled. The orientation is always the
/// profile's (normal unless it names a transform).
fn wanted(
    output: &Output,
    profile: Option<&OutputProfile>,
) -> (DisplayMode, gnoblin_types::Scale, gnoblin_types::Scale, Orientation) {
    match profile {
        Some(profile) if profile.mirror_of.is_none() => (
            profile.mode.unwrap_or(output.mode),
            profile.scale.unwrap_or(output.scale),
            profile.supersample.unwrap_or(gnoblin_types::Scale::IDENTITY),
            profile.orientation,
        ),
        _ => (output.mode, output.scale, output.supersample, output.orientation),
    }
}

/// The bytes an output's targets are estimated to hold at `mode` and `supersample`: the target at the virtual size and, when
/// it is composed larger than it is shown, the copy it is averaged down into at the mode's size, at four bytes a pixel.
/// A factor that is not a whole size has been refused already and counts as one.
fn target_bytes(mode: DisplayMode, supersample: gnoblin_types::Scale) -> u64 {
    let colour = gnoblin_render_frame::footprint::COLOUR_BYTES_PER_PIXEL;
    let shown = u64::from(mode.width) * u64::from(mode.height) * colour;
    if supersample.is_identity() {
        return shown;
    }
    let virtual_bytes = gnoblin_output::supersample::virtual_size(mode, supersample, u32::MAX)
        .map_or(shown, |size| gnoblin_render_frame::footprint::image_bytes(size, colour));
    virtual_bytes.saturating_add(shown)
}

/// The settings a connect drives for a stored profile, in the order it tries them.
const STORED_KEYS: [&str; 4] = ["mode", "scale", "supersample", "transform"];

/// The screen nodes and request texts of an `apply_together` on `node`: the lines before the first `screen=NODE` line are
/// `node`'s, and each `screen=NODE` line starts the lines of the screen node `NODE`. A screen named twice is refused, as one
/// change would hide the other.
fn screens_together(node: gnoblin_types::NodeId, text: &str) -> Result<Vec<(gnoblin_types::NodeId, String)>, String> {
    let mut parts: Vec<(gnoblin_types::NodeId, Vec<&str>)> = vec![(node, Vec::new())];
    for line in text.lines() {
        match line.trim().strip_prefix("screen=") {
            Some(word) => {
                let id = word
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| format!("screen={word}: not a screen node"))?;
                let next = gnoblin_types::NodeId::new(id);
                if parts.iter().any(|(held, _)| *held == next) {
                    return Err(format!("screen={word}: the screen is named twice"));
                }
                parts.push((next, Vec::new()));
            }
            None => {
                if let Some((_, lines)) = parts.last_mut() {
                    lines.push(line);
                }
            }
        }
    }
    Ok(parts
        .into_iter()
        .map(|(node, lines)| (node, lines.join("\n")))
        .collect())
}

impl State {
    /// Takes the plugin's `apply` and `apply_together` calls on screen nodes, to be run by the loop once it holds the
    /// backend.
    pub(crate) fn queue_output_applies(&mut self, calls: Vec<TreeCall>) {
        for call in calls {
            let text = call.text.expose();
            let changes = if call.method == "apply_together" {
                self.together(call.node, text)
            } else {
                self.change_of(call.node, text.to_owned()).map(|change| vec![change])
            };
            self.output_policy.applies.push(PendingApply {
                answer: ApplyAnswer::Token(call.token),
                changes,
            });
        }
    }

    /// The output `node` stands for, with `text` as its request.
    fn change_of(&self, node: gnoblin_types::NodeId, text: String) -> Result<(OutputId, String), String> {
        self.output_of_node(node)
            .map(|output| (output, text))
            .ok_or_else(|| "the output is not connected".to_owned())
    }

    /// The outputs and request texts of an `apply_together` on `node` ([`screens_together`]).
    fn together(&self, node: gnoblin_types::NodeId, text: &str) -> Result<Vec<(OutputId, String)>, String> {
        screens_together(node, text)?
            .into_iter()
            .map(|(node, text)| self.change_of(node, text))
            .collect()
    }

    /// Takes an `apply` on `output` from the IPC, to be run by the loop once it holds the backend. The answer is
    /// sent on `reply` when it has run: `Ok` when the arrangement was driven and kept, the reason when it was not.
    pub(crate) fn queue_output_apply(
        &mut self,
        output: OutputId,
        text: String,
        reply: std::sync::mpsc::SyncSender<Result<(), String>>,
    ) {
        self.output_policy.applies.push(PendingApply {
            answer: ApplyAnswer::Channel(reply),
            changes: Ok(vec![(output, text)]),
        });
    }

    /// The output a screen node stands for, real or shadow.
    fn output_of_node(&self, node: gnoblin_types::NodeId) -> Option<OutputId> {
        self.output_policy
            .names
            .keys()
            .copied()
            .find(|output| self.composer.screen_node(*output) == Some(node))
    }

    /// Runs the queued `apply` calls against the backend and answers each: an empty error is success, anything else
    /// is why the arrangement was kept as it was.
    pub(crate) fn run_output_applies(&mut self, backend: &mut dyn Backend<State>) {
        if self.output_policy.applies.is_empty() {
            return;
        }
        for pending in std::mem::take(&mut self.output_policy.applies) {
            let result = pending
                .changes
                .and_then(|changes| self.apply_outputs(backend, &changes));
            match (pending.answer, result) {
                (ApplyAnswer::Token(token), Ok(())) => self.tree.answer(token, "ok".to_owned(), String::new()),
                (ApplyAnswer::Token(token), Err(reason)) => {
                    log::info!(area = "output", %reason, "an output configuration was refused");
                    self.tree.answer(token, String::new(), reason);
                }
                (ApplyAnswer::Channel(reply), result) => {
                    if let Err(reason) = &result {
                        log::info!(area = "output", %reason, "an output configuration was refused");
                    }
                    // The caller may have stopped waiting; its answer is then of no use to anyone.
                    let _ = reply.send(result);
                }
            }
        }
    }

    /// Takes a virtual output to add from the IPC, to be run by the loop once it holds the backend. The answer is sent on
    /// `reply`: the new output's identity and connector, or the backend's refusal.
    pub(crate) fn queue_virtual_output_add(
        &mut self,
        mode: DisplayMode,
        scale: gnoblin_types::Scale,
        reply: std::sync::mpsc::SyncSender<VirtualOutputAdded>,
    ) {
        self.output_policy
            .virtuals
            .push(PendingVirtual::Add { mode, scale, reply });
    }

    /// Takes a virtual output to remove from the IPC, to be run by the loop once it holds the backend.
    pub(crate) fn queue_virtual_output_remove(
        &mut self,
        output: OutputId,
        reply: std::sync::mpsc::SyncSender<Result<(), gnoblin_backend::BackendError>>,
    ) {
        self.output_policy
            .virtuals
            .push(PendingVirtual::Remove { output, reply });
    }

    /// Runs the queued virtual output changes against the backend and answers each. The backend reports an added or
    /// removed output on its next dispatch, so the layout settles on the next turn as it does for a hotplug.
    pub(crate) fn run_virtual_outputs(&mut self, backend: &mut dyn Backend<State>) {
        for pending in std::mem::take(&mut self.output_policy.virtuals) {
            match pending {
                PendingVirtual::Add { mode, scale, reply } => {
                    let added = backend.add_virtual_output(mode, scale);
                    match &added {
                        Ok((output, connector)) => log::info!(
                            area = "output",
                            output = output.get(),
                            connector = %connector,
                            width = mode.width,
                            height = mode.height,
                            scale = scale.as_f64(),
                            "a virtual output was added"
                        ),
                        Err(error) => log::info!(area = "output", %error, "a virtual output was not added"),
                    }
                    // The caller may have stopped waiting; its answer is then of no use to anyone.
                    let _ = reply.send(added);
                }
                PendingVirtual::Remove { output, reply } => {
                    let removed = backend.remove_virtual_output(output);
                    match &removed {
                        Ok(()) => log::info!(area = "output", output = output.get(), "a virtual output was removed"),
                        Err(error) => log::info!(
                            area = "output",
                            output = output.get(),
                            %error,
                            "a virtual output was not removed"
                        ),
                    }
                    let _ = reply.send(removed);
                }
            }
        }
    }

    /// Applies the requests to their outputs as one transaction, through the path described in the module docs.
    fn apply_outputs(
        &mut self,
        backend: &mut dyn Backend<State>,
        requests: &[(OutputId, String)],
    ) -> Result<(), String> {
        let changes = requests
            .iter()
            .map(|(output, text)| {
                ProfileChange::parse(text)
                    .map(|change| (*output, change))
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, String>>()?;
        self.apply_output_changes(backend, &changes, false)
    }

    /// Lays `change` over the stored profile of `connector`, for an output that is not connected: the profile applies
    /// when the connector appears. A profile made earlier keeps its monitor identity; a new one matches any monitor.
    pub(crate) fn park_output_profile(&mut self, connector: &str, change: &ProfileChange) {
        let seen = OutputSighting {
            connector,
            identity: None,
        };
        let profile = self
            .output_policy
            .profiles
            .find(seen)
            .cloned()
            .unwrap_or_else(|| OutputProfile::new(connector, None))
            .with(change);
        self.output_policy.profiles.keep(profile);
    }

    /// Applies `defaults` over every stored profile of `connector`, whichever monitor each was made for: a setting that
    /// left the configuration goes back to its default for every monitor that was on the connector, so none brings it back
    /// when it returns.
    pub(crate) fn forget_output_settings(&mut self, connector: &str, defaults: &ProfileChange) {
        self.output_policy.profiles.change_connector(connector, defaults);
    }

    /// Whether `output` has a scale of its own, which `monitors.global-scale` leaves alone: one its profile names, from a
    /// configuration section, an `output apply`, a plugin's `screen.apply` or a `zwlr_output_management_v1` client.
    pub(crate) fn has_own_scale(&self, output: &Output) -> bool {
        self.output_policy
            .profiles
            .find(sighting(output))
            .is_some_and(|profile| profile.scale.is_some())
    }

    /// Applies changes to one or more outputs as one transaction, or only checks them when `test_only` is set.
    ///
    /// This is the one engine behind a plugin's `screen.apply`, the IPC's `output.apply` and a
    /// `zwlr_output_configuration_v1`: each lays its changes over the profiles, the whole candidate layout is
    /// resolved, every mode and scale it would drive is tested on the backend, and only then are the outputs driven
    /// in order, with the earlier ones put back if one is refused. `Err` means nothing was left changed.
    pub(crate) fn apply_output_changes(
        &mut self,
        backend: &mut dyn Backend<State>,
        changes: &[(OutputId, ProfileChange)],
        test_only: bool,
    ) -> Result<(), String> {
        self.apply_output_changes_following(backend, changes, test_only, &[])
            .map_err(|refusal| refusal.reason)
    }

    /// [`State::apply_output_changes`], with the outputs of `following` moved to the scale beside each in the same
    /// transaction: a new `monitors.global-scale` and the `output` sections of one document are resolved and driven
    /// together, so a position is checked against the scale every output will have. The profiles of the outputs that
    /// follow are left as they are: the global scale is no output's own.
    ///
    /// A change that sets an output's scale back to its default (`scale=default`) gives an output with a natural scale
    /// ([`Backend::natural_scale`], a nested session's window and its host's scale) that scale, and leaves any other
    /// output's as it is.
    pub(crate) fn apply_output_changes_following(
        &mut self,
        backend: &mut dyn Backend<State>,
        changes: &[(OutputId, ProfileChange)],
        test_only: bool,
        following: &[(OutputId, gnoblin_types::Scale)],
    ) -> Result<(), TransactionRefusal> {
        let defaults: Vec<(OutputId, gnoblin_types::Scale)> = changes
            .iter()
            .filter(|(_, change)| change.scale == Some(None))
            .filter_map(|(id, _)| backend.natural_scale(*id).map(|scale| (*id, scale)))
            .collect();
        let driven = |output: &Output, profile: Option<&OutputProfile>| {
            let (mode, scale, supersample, orientation) = wanted(output, profile);
            let scale = following
                .iter()
                .chain(defaults.iter())
                .find(|(id, _)| *id == output.id)
                .map_or(scale, |(_, scale)| *scale);
            (mode, scale, supersample, orientation)
        };
        let outputs: Vec<Output> = backend.outputs().to_vec();
        let sightings: Vec<OutputSighting<'_>> = outputs.iter().map(sighting).collect();
        let mut candidate = self.output_policy.profiles.clone();
        for (output, change) in changes {
            let target = outputs
                .iter()
                .find(|candidate_output| candidate_output.id == *output)
                .ok_or_else(|| TransactionRefusal::own("the output is not connected".to_owned()))?;
            let next = candidate
                .find(sighting(target))
                .cloned()
                .unwrap_or_else(|| OutputProfile::new(&target.connector, target.identity.clone()))
                .with(change);
            if let Some(source) = &next.mirror_of {
                let named = outputs
                    .iter()
                    .find(|candidate_output| &candidate_output.connector == source);
                let Some(named) = named.filter(|named| named.id != *output) else {
                    return Err(TransactionRefusal::together(format!(
                        "mirror_of: {source} is not another connected output"
                    )));
                };
                let source_profile = candidate.find(sighting(named));
                if source_profile.is_some_and(|profile| !profile.enabled) {
                    return Err(TransactionRefusal::together(format!("mirror_of: {source} is off")));
                }
                if source_profile.is_some_and(|profile| profile.mirror_of.is_some()) {
                    return Err(TransactionRefusal::together(format!(
                        "mirror_of: {source} is itself a mirror"
                    )));
                }
            }
            candidate.keep(next);
        }

        // The layout is resolved for the modes and scales the candidate would drive, so a refusal here costs the
        // hardware nothing.
        let descriptors: Vec<OutputDescriptor> = outputs
            .iter()
            .map(|candidate_output| {
                let (mode, scale, _, _) = driven(candidate_output, candidate.find(sighting(candidate_output)));
                let mut descriptor =
                    OutputDescriptor::new(candidate_output.id, candidate_output.connector.clone(), vec![mode]);
                descriptor.scales = vec![scale];
                descriptor
            })
            .collect();
        // A refusal is the transaction's own only when it names an output the transaction changes: an output no change
        // names refuses for what it held before (a stored setting a connect could not drive), which no other section's
        // refusal should be blamed on.
        let changed = |id: OutputId| changes.iter().any(|(output, _)| *output == id);
        if let Err(error) = compute(&descriptors, &candidate.layout(&sightings)) {
            let reason = match changes.iter().find_map(|(_, change)| attribute(&error, change)) {
                Some(key) => format!("{key}: {error}"),
                None => error.to_string(),
            };
            // A mode or a scale the output does not list is the output's own; everything else is where it stands.
            return Err(match &error {
                LayoutError::ModeNotSupported { output, .. } | LayoutError::ScaleNotSupported { output, .. } => {
                    let own = outputs
                        .iter()
                        .any(|candidate_output| &candidate_output.connector == output && changed(candidate_output.id));
                    TransactionRefusal::of(reason, own)
                }
                _ => TransactionRefusal::together(reason),
            });
        }

        // A factor has to give a whole virtual size within the renderer's limit, and the message names the numbers,
        // so it is checked here, before the backend is asked.
        for candidate_output in &outputs {
            let (mode, _, supersample, _) = wanted(candidate_output, candidate.find(sighting(candidate_output)));
            if supersample.is_identity() {
                continue;
            }
            let limit = backend.max_virtual_edge(candidate_output.id);
            if let Err(error) = gnoblin_output::supersample::virtual_size(mode, supersample, limit) {
                return Err(TransactionRefusal::of(
                    format!("supersample: {}: {error}", candidate_output.connector),
                    changed(candidate_output.id),
                ));
            }
        }

        // The targets the candidate would drive have to fit the memory budget, which a mode or a factor that grows a
        // target can pass without any client asking for anything. What the renderer holds now is taken off what it
        // would hold, and caches are given back for the rest before the change is refused.
        let mut growth: u64 = 0;
        for candidate_output in &outputs {
            let (mode, _, supersample, _) = wanted(candidate_output, candidate.find(sighting(candidate_output)));
            let held = backend.footprint(candidate_output.id).target;
            growth = growth.saturating_add(target_bytes(mode, supersample).saturating_sub(held));
        }
        if growth > 0 {
            match self.gpu_ledger.admit_growth(growth) {
                Ok(MemoryAdmission::Fits) => {}
                Ok(MemoryAdmission::Evict { .. }) if test_only => {}
                Ok(MemoryAdmission::Evict { .. }) => self.settle_gpu_memory(backend),
                Err(refusal) => {
                    return Err(TransactionRefusal::together(format!(
                        "memory: the output would hold {growth} bytes more: {refusal}"
                    )));
                }
            }
        }

        let steps: Vec<OutputChange> = outputs
            .iter()
            .filter_map(|candidate_output| {
                let (mode, scale, supersample, orientation) =
                    driven(candidate_output, candidate.find(sighting(candidate_output)));
                (mode != candidate_output.mode
                    || scale != candidate_output.scale
                    || supersample != candidate_output.supersample
                    || orientation != candidate_output.orientation)
                    .then_some(OutputChange {
                        id: candidate_output.id,
                        mode,
                        before_mode: candidate_output.mode,
                        before: candidate_output.scale,
                        after: scale,
                        before_supersample: candidate_output.supersample,
                        supersample,
                        before_orientation: candidate_output.orientation,
                        orientation,
                    })
            })
            .collect();
        let name = |id: OutputId| {
            outputs
                .iter()
                .find(|candidate_output| candidate_output.id == id)
                .map_or_else(|| format!("output {}", id.get()), |found| found.connector.clone())
        };
        let key = if changes.iter().any(|(_, change)| change.mode.is_some()) {
            "mode"
        } else if changes.iter().any(|(_, change)| change.supersample.is_some()) {
            "supersample"
        } else if changes.iter().any(|(_, change)| change.orientation.is_some()) {
            "transform"
        } else {
            "scale"
        };
        if !steps.is_empty() && !backend.output_controls().configure {
            return Err(TransactionRefusal::of(
                format!("{key}: this backend cannot change an output's mode, scale, supersample factor or transform"),
                steps.iter().any(|step| changed(step.id)),
            ));
        }
        // Every change is tested before the first is driven, so a configuration one output cannot take is refused
        // without any output having flickered through a modeset it then has to undo.
        for step in &steps {
            backend
                .test_output(step.id, step.mode, step.after, step.supersample, step.orientation)
                .map_err(|error| {
                    TransactionRefusal::of(
                        format!("{key}: {}: the backend refused the change: {error}", name(step.id)),
                        changed(step.id),
                    )
                })?;
        }
        if test_only {
            return Ok(());
        }
        if let Err(failure) = apply_in_order(&steps, |id, mode, scale, supersample, orientation| {
            backend
                .configure_output(id, mode, scale, supersample, orientation)
                .map_err(|error| error.to_string())
        }) {
            let own = changed(failure.output);
            return Err(TransactionRefusal::of(
                format!("{key}: {}", failure.describe(name)),
                own,
            ));
        }
        for (_, change) in changes {
            if let Some(Some(supersample)) = change.supersample
                && let Some(notice) = gnoblin_output::supersample::notice(supersample)
            {
                log::warn!(area = "output", "{notice}");
            }
        }
        self.output_policy.profiles = candidate;
        self.sync_outputs(backend.outputs());
        Ok(())
    }

    /// Settles the outputs after the backend reported a change: puts back the mode and scale a profile holds for each
    /// output that has just connected, then recomputes the layout.
    ///
    /// Only a newly connected output is driven (a new output, or another monitor on one the last layout knew): one that
    /// has been here keeps what it is driven at, so a change made elsewhere (the output management protocol) is not
    /// undone by an unrelated hotplug. A stored mode, scale or supersample factor the backend refuses is dropped from the
    /// profile and logged, and the output keeps what it drives for it: a profile that kept it would ask for it again in
    /// every later transaction, which would then be refused for a setting none of its changes name. The `output`
    /// section that set it is applied whole to the next monitor on the connector (`OutputSections::step`).
    pub(crate) fn settle_outputs(&mut self, backend: &mut dyn Backend<State>) {
        let outputs: Vec<Output> = backend.outputs().to_vec();
        let steps: Vec<OutputChange> = outputs
            .iter()
            .filter(|candidate| {
                let known = self.outputs.iter().any(|entry| entry.backend == candidate.id)
                    && self.output_policy.knows(candidate);
                !known && self.output_policy.shadow(candidate.id).is_none()
            })
            .filter_map(|candidate| {
                let profile = self.output_policy.profiles.find(sighting(candidate));
                let (mode, scale, supersample, orientation) = wanted(candidate, profile);
                (mode != candidate.mode
                    || scale != candidate.scale
                    || supersample != candidate.supersample
                    || orientation != candidate.orientation)
                    .then_some(OutputChange {
                        id: candidate.id,
                        mode,
                        before_mode: candidate.mode,
                        before: candidate.scale,
                        after: scale,
                        before_supersample: candidate.supersample,
                        supersample,
                        before_orientation: candidate.orientation,
                        orientation,
                    })
            })
            .collect();
        for step in steps {
            let configure = |backend: &mut dyn Backend<State>, step: OutputChange| {
                apply_in_order(&[step], |id, mode, scale, supersample, orientation| {
                    backend
                        .configure_output(id, mode, scale, supersample, orientation)
                        .map_err(|error| error.to_string())
                })
            };
            let Err(failure) = configure(backend, step) else {
                continue;
            };
            let Some(output) = outputs.iter().find(|candidate| candidate.id == step.id) else {
                continue;
            };
            // What the backend can drive is found field by field (mode, scale, supersample factor, transform), the mode
            // first because a factor's surface depends on it; a field it cannot drive stays at what the output has.
            let differs = [
                step.mode != step.before_mode,
                step.after != step.before,
                step.supersample != step.before_supersample,
                step.orientation != step.before_orientation,
            ];
            let with = |taken: [bool; 4]| OutputChange {
                mode: if taken[0] { step.mode } else { step.before_mode },
                after: if taken[1] { step.after } else { step.before },
                supersample: if taken[2] {
                    step.supersample
                } else {
                    step.before_supersample
                },
                orientation: if taken[3] {
                    step.orientation
                } else {
                    step.before_orientation
                },
                ..step
            };
            let mut taken = [false; 4];
            for (field, _) in differs.iter().enumerate().filter(|(_, differs)| **differs) {
                let mut trial = taken;
                trial[field] = true;
                let change = with(trial);
                if backend
                    .test_output(
                        change.id,
                        change.mode,
                        change.after,
                        change.supersample,
                        change.orientation,
                    )
                    .is_ok()
                {
                    taken = trial;
                }
            }
            if taken.contains(&true) && configure(backend, with(taken)).is_err() {
                taken = [false; 4];
            }
            let dropped: Vec<&str> = STORED_KEYS
                .iter()
                .zip(differs.iter().zip(taken))
                .filter(|(_, (differs, taken))| **differs && !taken)
                .map(|(key, _)| *key)
                .collect();
            if dropped.is_empty() {
                continue;
            }
            if let Some(profile) = self.output_policy.profiles.find(sighting(output)) {
                let mut profile = profile.clone();
                for key in &dropped {
                    match *key {
                        "mode" => profile.mode = None,
                        "scale" => profile.scale = None,
                        "supersample" => profile.supersample = None,
                        _ => profile.orientation = Orientation::Normal,
                    }
                }
                self.output_policy.profiles.keep(profile);
            }
            log::warn!(
                area = "output",
                connector = %output.connector,
                dropped = %dropped.join(", "),
                reason = %failure.reason,
                "a stored output setting could not be restored and was dropped; the output keeps what it drives for it"
            );
        }
        self.sync_outputs(backend.outputs());
    }

    /// Whether an output is one the desktop gives no place of its own.
    pub(crate) fn is_shadow(&self, output: OutputId) -> bool {
        self.output_policy.shadow(output).is_some()
    }

    /// The shadows, for the frame loop.
    pub(crate) fn shadow_outputs(&self) -> Vec<OutputShadow> {
        self.output_policy.shadows().to_vec()
    }

    /// Whether a shadow has to draw this iteration.
    pub(crate) fn shadow_due(&self, shadow: OutputShadow, source_drew: bool) -> bool {
        self.output_policy.shadow_due(shadow, source_drew)
    }

    /// Gives a mirror the picture of its source for its next frame.
    pub(crate) fn set_mirror_picture(&mut self, output: OutputId, picture: Image) {
        self.output_policy.set_picture(output, picture);
    }

    /// Describes the frame of a shadow: the source's picture fitted into the panel, or black when it is off.
    ///
    /// Returns whether there is something to draw. A mirror with no picture yet draws nothing and stays due.
    pub(crate) fn shadow_frame(&mut self, shadow: OutputShadow, frame: &mut OutputFrame) -> bool {
        frame.clear();
        let bounds = Rect::new(0, 0, shadow.logical.width, shadow.logical.height);
        if shadow.source.is_some() {
            let Some(picture) = self.output_policy.pictures.remove(&shadow.output) else {
                return false;
            };
            let Some(overlay) = Overlay::new(fit(picture.size(), shadow.logical), &picture) else {
                return false;
            };
            frame.push_layer(Layer::Overlay(overlay));
        }
        frame.push_damage(bounds);
        self.output_policy.stale.remove(&shadow.output);
        self.last_frame = Some((shadow.output, frame.damage().to_vec()));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_apply_together_is_split_at_each_screen_line() {
        let node = gnoblin_types::NodeId::new;
        assert_eq!(
            screens_together(node(4), "position=1920,0\nscale=2\nscreen=9\nposition=0,0"),
            Ok(vec![
                (node(4), "position=1920,0\nscale=2".to_owned()),
                (node(9), "position=0,0".to_owned()),
            ])
        );
        // A screen that only follows its first line changes nothing of its own: its text is empty.
        assert_eq!(
            screens_together(node(4), "screen=9\nenabled=false"),
            Ok(vec![(node(4), String::new()), (node(9), "enabled=false".to_owned())])
        );
        assert_eq!(
            screens_together(node(4), "screen=x"),
            Err("screen=x: not a screen node".to_owned())
        );
        assert_eq!(
            screens_together(node(4), "scale=1\nscreen=4\nscale=2"),
            Err("screen=4: the screen is named twice".to_owned())
        );
    }

    #[test]
    fn a_picture_of_the_same_size_fills_the_panel() {
        assert_eq!(fit(Size::new(64, 48), Size::new(64, 48)), Rect::new(0, 0, 64, 48));
        // A HiDPI source and panel at the same logical size are still a whole-panel picture.
        assert_eq!(fit(Size::new(128, 96), Size::new(64, 48)), Rect::new(0, 0, 64, 48));
    }

    #[test]
    fn a_wider_panel_gets_bars_at_the_sides() {
        // 4:3 into 16:9: the height is the limit, the picture is centred.
        assert_eq!(fit(Size::new(64, 48), Size::new(128, 72)), Rect::new(16, 0, 96, 72));
    }

    #[test]
    fn a_taller_panel_gets_bars_above_and_below() {
        assert_eq!(fit(Size::new(64, 48), Size::new(64, 64)), Rect::new(0, 8, 64, 48));
    }

    #[test]
    fn another_identity_on_a_known_output_is_another_monitor() {
        let id = OutputId::new(5);
        let monitor = |identity: Option<&str>| {
            Output::new(
                id,
                "DP-1",
                DisplayMode::new(1920, 1080, 60_000),
                gnoblin_types::Scale::integral(1),
            )
            .with_identity(identity.map(str::to_owned))
        };
        let first = monitor(Some("AAA:1:1"));
        let mut policy = OutputPolicy::default();
        assert!(!policy.knows(&first), "an output no layout has seen");
        policy.remember(&[&first]);
        assert!(policy.knows(&first));
        assert!(
            !policy.knows(&monitor(Some("BBB:2:2"))),
            "another monitor on the same output"
        );
        assert!(!policy.knows(&monitor(None)), "a monitor that reports no identity");
    }

    #[test]
    fn a_picture_never_leaves_the_panel_whatever_the_rounding() {
        for source in [(1, 1), (3, 7), (1920, 1080), (7, 3), (1366, 768)] {
            for target in [(1, 1), (5, 3), (64, 48), (1279, 721)] {
                let rect = fit(Size::new(source.0, source.1), Size::new(target.0, target.1));
                assert!(rect.x >= 0 && rect.y >= 0, "{source:?} into {target:?}: {rect:?}");
                assert!(
                    rect.x as u32 + rect.width <= target.0,
                    "{source:?} into {target:?}: {rect:?}"
                );
                assert!(
                    rect.y as u32 + rect.height <= target.1,
                    "{source:?} into {target:?}: {rect:?}"
                );
            }
        }
    }
}
