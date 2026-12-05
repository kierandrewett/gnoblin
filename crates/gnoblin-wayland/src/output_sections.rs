//! The `output` sections of the configuration: what the document says about each connector, applied and kept.
//!
//! [`ControlHandle::set_output_sections`](crate::ControlHandle::set_output_sections) hands the loop the `output` sections
//! of an accepted document. The accepted document is the whole truth, so every turn that finds a new request (or an
//! output that was connected or removed) runs one step here:
//!
//! * A section for a connected output is laid over the output's profile as `key=value` text and goes through
//!   [`State::apply_output_changes_following`], the engine a plugin's `screen.apply` uses, so a section is refused by name
//!   and nothing is half applied. All the sections of one step are tried as one transaction, because outputs placed next
//!   to each other overlap while only one of them has moved. When that transaction is refused, a section its own output
//!   cannot take whatever the others do (a transform or a mode the backend cannot drive) is refused first, and the rest are
//!   tried together; when they are refused too, they are taken one at a time in the order of their connectors, and each
//!   that fits beside those taken before it is kept. So one bad section does not hold back the rest, sections placed
//!   against each other still move together, and a step tries a few transactions a section, never every group of them.
//!   A section left out is then applied alone at the scale each output really has once the global scale has moved or been
//!   refused, so a global scale the backend refuses holds back no section that does not need it.
//! * A section for an output that is not connected is written into the profile store, which applies it the moment that
//!   connector appears. A mode that needs the output's mode list (`preferred`, or a size with no rate) cannot be
//!   resolved without the output; it is applied on the connect step that follows. A mode, scale, supersample factor or
//!   transform the connected output cannot take is dropped from its profile and logged (`State::settle_outputs`), so it
//!   holds back no later transaction.
//! * A monitor that appears on a connector (a new output, or the same output reporting another EDID identity) has had
//!   nothing of its section applied by a transaction: what the profile store gave it at connect may be a setting short
//!   (one it dropped), or nothing (a profile bound to the monitor that was there before). So the connect step applies
//!   the whole section to it, and until a transaction has taken the section the connector stays marked, so every later
//!   step that plans tries the whole section again: the next document, a reload of the same one (a re-save of
//!   `config.kdl`, `gnoblinctl config reload`), or an output connected or removed on any connector.
//! * Only what changed is applied. A setting that was in the previous document and is gone from this one goes back to the
//!   default, in every profile the connector holds (one for each monitor that was on it), so a monitor that returns does
//!   not bring it back; an output the document never mentioned keeps whatever a person set with `output apply`.
//! * A refusal is logged with the connector and the key, and the output keeps what it had. A transform is the backend's
//!   to take: one that cannot show a turned frame refuses it, and the section is refused whole, as `output apply` is. A
//!   refused section is tried again by the same steps as a marked connector's.
//! * `hdr` and `sdr-white-nits` are no profile settings: they are the backend's to drive ([`Backend::set_hdr`]). After the
//!   sections of a step are applied, each connected output is driven in HDR10 when its section says `hdr true` (with SDR
//!   white at `sdr-white-nits`, 203 cd/m² when left out) and in SDR otherwise, including an output no section names. A
//!   refusal (a monitor without PQ, a connector without the HDR properties, a renderer that composes in SDR) is logged
//!   and becomes the `output` object's `hdr_refused`; the output stays as it was, and the next step that plans tries
//!   again, as it does a refused section. A monitor connected later is driven as its section says by the step its connect
//!   runs.
//!
//! An output with a scale of its own, one its profile names (a section's scale, or one set with `output apply`, a plugin's
//! `screen.apply` or a `zwlr_output_management_v1` client), is left alone by `monitors.global-scale`
//! ([`State::has_own_scale`]). A document brings its global scale and its sections together, and one step applies both:
//! the outputs that follow the global scale move in the same transaction as the sections, so a section's position is
//! checked against the scale every output will have, whether the global scale goes up or down. An output whose section
//! with a scale is refused has no scale of its own, and follows the global scale in the same transaction.

use std::collections::{BTreeMap, BTreeSet};

use gnoblin_backend::{Backend, Output};
use gnoblin_config::{Output as Section, OutputTransform, Outputs};
use gnoblin_output::{DisplayMode, ProfileChange};
use gnoblin_types::{Orientation, OutputId};

use crate::output_policy::TransactionRefusal;
use crate::{State, log};

/// SDR white on an HDR output whose section leaves out `sdr-white-nits`, in cd/m²: the reference white of ITU-R BT.2408.
const DEFAULT_SDR_WHITE: u32 = 203;

/// The signal `section` asks for, as [`Backend::set_hdr`] takes it: SDR white in cd/m² for HDR10 (`hdr true`), `None`
/// for SDR, which is also what an output with no section is driven in.
fn hdr_of(section: Option<&Section>) -> Option<u32> {
    let section = section.filter(|section| section.hdr == Some(true))?;
    Some(
        section
            .sdr_white_nits
            .and_then(|nits| u32::try_from(nits).ok())
            .unwrap_or(DEFAULT_SDR_WHITE),
    )
}

/// The sections the document holds, and what has been done about them.
#[derive(Default)]
pub(crate) struct OutputSections {
    /// The sections of the accepted document, by connector.
    wanted: BTreeMap<String, Section>,
    /// What is in force for each connector: applied to the output, or written into its parked profile. A section that
    /// was refused is not here, so the next edit is measured from what the output really has.
    done: BTreeMap<String, Section>,
    /// The connectors whose monitor appeared since a transaction last took their section: the next step writes every
    /// setting their section names, not only what changed since `done`.
    fresh: BTreeSet<String>,
    /// The outputs the last step saw, with the EDID identity each reported, so a connect, a removal or another monitor
    /// on an output runs a step.
    seen: Vec<(OutputId, Option<String>)>,
    /// A new document arrived, or a reload asked for the one in force again, and the next step has to plan.
    dirty: bool,
}

/// Whether `output` is a monitor the step before did not see: a new output, or one that now reports another identity.
fn arrived(seen: &[(OutputId, Option<String>)], output: &Output) -> bool {
    !seen
        .iter()
        .any(|(id, identity)| *id == output.id && identity.as_deref() == output.identity.as_deref())
}

/// One section ready to apply to a connected output.
struct Planned {
    id: OutputId,
    connector: String,
    change: ProfileChange,
    section: Option<Section>,
    /// The settings that left the section, at their defaults, for every profile of the connector once it is applied.
    forgotten: ProfileChange,
}

fn transform_text(transform: OutputTransform) -> &'static str {
    match transform {
        OutputTransform::Normal => "normal",
        OutputTransform::Rotate90 => "90",
        OutputTransform::Rotate180 => "180",
        OutputTransform::Rotate270 => "270",
        OutputTransform::Flipped => "flipped",
        OutputTransform::Flipped90 => "flipped-90",
        OutputTransform::Flipped180 => "flipped-180",
        OutputTransform::Flipped270 => "flipped-270",
    }
}

fn mode_text(mode: DisplayMode) -> String {
    format!(
        "{}x{}@{}",
        mode.width,
        mode.height,
        f64::from(mode.refresh_mhz) / 1000.0
    )
}

/// The mode an output is asked for, written as the engine reads it.
///
/// `preferred` is the monitor's first listed mode, and a size with no rate takes the highest rate the output lists at
/// that size. A size the output does not list takes the preferred mode's rate, so the engine refuses it by name when the
/// backend cannot drive it, and a backend that lists only the mode it is in (a virtual output) can still be asked for
/// any size. `None` for the mode list of an output that is not connected, where only a complete mode can be written.
fn resolve_mode(spelling: &str, modes: Option<&[DisplayMode]>, connector: &str) -> Result<Option<String>, String> {
    if spelling.contains('@') {
        return Ok(Some(spelling.to_owned()));
    }
    let Some(modes) = modes else {
        return Ok(None);
    };
    if spelling == "preferred" {
        return modes
            .first()
            .map(|mode| Some(mode_text(*mode)))
            .ok_or_else(|| format!("mode: {connector} lists no mode"));
    }
    let (width, height) = spelling
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?)))
        .ok_or_else(|| format!("mode: `{spelling}` is not `preferred` or `WIDTHxHEIGHT`"))?;
    let rate = modes
        .iter()
        .filter(|mode| mode.width == width && mode.height == height)
        .map(|mode| mode.refresh_mhz)
        .max()
        .or_else(|| modes.first().map(|mode| mode.refresh_mhz))
        .ok_or_else(|| format!("mode: {connector} lists no mode"))?;
    Ok(Some(mode_text(DisplayMode::new(width, height, rate))))
}

/// The `key=value` lines that take an output from `before` to `after`, the section that is in force once they are
/// applied, and the settings that left the section, each at its default, which every profile of the connector takes once
/// the lines are applied.
///
/// A setting `after` leaves out and `before` had goes back to its default. `modes` is the output's mode list, or
/// `None` when it is not connected. `fresh` is set for a monitor no transaction has applied the section to yet: every
/// setting `after` names is written, whatever `before` holds. `natural` is set for an output that has a scale of its own
/// when nothing sets one (a nested session's window has its host's), which a scale that left the section goes back to
/// when there is no global scale.
fn lines(
    connector: &str,
    before: Option<&Section>,
    after: Option<&Section>,
    modes: Option<&[DisplayMode]>,
    global_scale: Option<u32>,
    natural: bool,
    fresh: bool,
) -> Result<(Vec<String>, Section, ProfileChange), String> {
    let empty = Section::default();
    let (old, new) = (before.unwrap_or(&empty), after.unwrap_or(&empty));
    let mut out = Vec::new();
    let mut in_force = new.clone();
    let mut forgotten = ProfileChange::default();
    let write = |differs: bool, named: bool| differs || (fresh && named);

    if write(new.mode != old.mode, new.mode.is_some()) {
        match new.mode.as_deref() {
            Some(spelling) => match resolve_mode(spelling, modes, connector)? {
                Some(text) => out.push(format!("mode={text}")),
                None => in_force.mode.clone_from(&old.mode),
            },
            None => {
                match modes {
                    Some(_) => out.push(format!(
                        "mode={}",
                        resolve_mode("preferred", modes, connector)?.unwrap_or_default()
                    )),
                    None => out.push("mode=preferred".to_owned()),
                }
                forgotten.mode = Some(None);
            }
        }
    }
    if write(new.scale != old.scale, new.scale.is_some()) {
        match new.scale {
            Some(scale) => out.push(format!("scale={scale}")),
            // A scale that left the document is put back to the one the output would have without a section: the global
            // scale, or with none the output's own (`default`, which the engine reads as the backend's natural scale for
            // the outputs this transaction names), or one. The profiles then forget it, so the output follows the global
            // scale again.
            None => {
                match (global_scale, natural) {
                    (Some(global), _) => out.push(format!("scale={global}")),
                    (None, true) => out.push("scale=default".to_owned()),
                    (None, false) => out.push("scale=1".to_owned()),
                }
                forgotten.scale = Some(None);
            }
        }
    }
    if write(new.supersample != old.supersample, new.supersample.is_some()) {
        out.push(format!("supersample={}", new.supersample.unwrap_or(1)));
        if new.supersample.is_none() {
            forgotten.supersample = Some(None);
        }
    }
    if write(new.transform != old.transform, new.transform.is_some()) {
        out.push(format!(
            "transform={}",
            transform_text(new.transform.unwrap_or(OutputTransform::Normal))
        ));
        if new.transform.is_none() {
            forgotten.orientation = Some(Orientation::Normal);
        }
    }
    if write(new.position != old.position, new.position.is_some()) {
        match &new.position {
            Some(position) => match (position.x, position.y) {
                (Some(x), Some(y)) => out.push(format!("position={x},{y}")),
                _ => return Err("position: needs both x and y".to_owned()),
            },
            None => {
                out.push("position=auto".to_owned());
                forgotten.position = Some(None);
            }
        }
    }
    if write(new.enabled != old.enabled, new.enabled.is_some()) {
        out.push(format!("enabled={}", new.enabled.unwrap_or(true)));
        if new.enabled.is_none() {
            forgotten.enabled = Some(true);
        }
    }
    if write(new.mirror_of != old.mirror_of, new.mirror_of.is_some()) {
        out.push(format!("mirror_of={}", new.mirror_of.as_deref().unwrap_or("")));
        if new.mirror_of.is_none() {
            forgotten.mirror_of = Some(None);
        }
    }
    Ok((out, in_force, forgotten))
}

/// The outputs that move with the global scale from `from` to `to` when the sections `group` of `planned` apply: those at
/// `from` with no scale of their own and none in the group. No global scale is the scale an output has when nothing sets
/// one: its backend's natural scale, or one.
fn following(
    state: &State,
    backend: &dyn Backend<State>,
    planned: &[Planned],
    group: &[usize],
    from: Option<u32>,
    to: Option<u32>,
) -> Vec<(OutputId, gnoblin_types::Scale)> {
    if from == to {
        return Vec::new();
    }
    backend
        .outputs()
        .iter()
        .filter_map(|output| {
            let natural = backend
                .natural_scale(output.id)
                .unwrap_or(gnoblin_types::Scale::IDENTITY);
            let old = from.map_or(natural, gnoblin_types::Scale::integral);
            let new = to.map_or(natural, gnoblin_types::Scale::integral);
            let follows = output.scale == old
                && !state.has_own_scale(output)
                && !group
                    .iter()
                    .any(|&index| planned[index].id == output.id && planned[index].change.scale.is_some());
            follows.then_some((output.id, new))
        })
        .collect()
}

/// The changes of the sections `group` of `planned`, for the engine.
fn batch(planned: &[Planned], group: &[usize]) -> Vec<(OutputId, ProfileChange)> {
    group
        .iter()
        .map(|&index| (planned[index].id, planned[index].change.clone()))
        .collect()
}

/// Applies the sections `group` of `planned` with the outputs that follow the global scale from `from` to `to`, as one
/// transaction, or only checks them when `test_only` is set.
fn attempt(
    state: &mut State,
    backend: &mut dyn Backend<State>,
    planned: &[Planned],
    group: &[usize],
    (from, to): (Option<u32>, Option<u32>),
    test_only: bool,
) -> Result<(), TransactionRefusal> {
    let following = following(state, &*backend, planned, group, from, to);
    state.apply_output_changes_following(backend, &batch(planned, group), test_only, &following)
}

/// Whether `output` no longer has what `section` names of it: its scale, its mode's size, or a refresh rate the section
/// spells out. A `preferred` mode, and the rate of a size written without one, are the output's own to choose.
fn departed(section: &Section, output: &Output) -> bool {
    let scale = section.scale.is_some_and(|scale| {
        ProfileChange::parse(&format!("scale={scale}"))
            .ok()
            .and_then(|change| change.scale.flatten())
            .is_some_and(|scale| scale != output.scale)
    });
    let mode = section.mode.as_deref().is_some_and(|spelling| {
        let size = spelling
            .split('@')
            .next()
            .and_then(|size| size.split_once('x'))
            .and_then(|(width, height)| Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?)));
        let Some(size) = size else {
            return false;
        };
        if size != (output.mode.width, output.mode.height) {
            return true;
        }
        spelling.contains('@')
            && ProfileChange::parse(&format!("mode={spelling}"))
                .ok()
                .and_then(|change| change.mode.flatten())
                .is_some_and(|mode| mode.refresh_mhz != output.mode.refresh_mhz)
    });
    scale || mode
}

impl OutputSections {
    /// Takes a new document, which the next [`OutputSections::step`] applies.
    pub(crate) fn accept(&mut self, request: Option<Box<Outputs>>) {
        self.wanted = request.map(|outputs| outputs.output).unwrap_or_default();
        self.dirty = true;
    }

    /// Has the next [`OutputSections::step`] try the document in force again, as a reload of a document that says nothing
    /// new asks: a section its output refused, or one a monitor's connect could not drive, applies if it fits now. A
    /// section in force is left as it is, since it differs in nothing from what was done.
    pub(crate) fn retry(&mut self) {
        self.dirty = true;
    }

    /// Puts back what the document sets on the outputs the backend changed on its own (`resized`).
    ///
    /// A nested session's window follows its host where the document is silent, and a value the document names that was
    /// the host's own when it applied is the host's to move: the window goes to a host output of another scale or rate,
    /// or the host resizes it. The document wins, so such an output's section is applied again (the backend then holds
    /// the value as the session's), and an output that follows `monitors.global-scale` is moved back to it. An output the
    /// compositor itself changed already has what the document says, and is left alone. Returns whether an output was
    /// changed.
    pub(crate) fn reassert(
        &mut self,
        state: &mut State,
        backend: &mut dyn Backend<State>,
        global_scale: Option<u32>,
        resized: &[OutputId],
    ) -> bool {
        let outputs: Vec<Output> = backend
            .outputs()
            .iter()
            .filter(|output| resized.contains(&output.id))
            .cloned()
            .collect();
        let mut changed = false;
        for output in &outputs {
            if self
                .done
                .get(&output.connector)
                .is_some_and(|section| departed(section, output))
            {
                log::info!(
                    area = "output",
                    connector = %output.connector,
                    "the backend moved an output off its configuration section; the section is applied again"
                );
                self.fresh.insert(output.connector.clone());
                self.dirty = true;
                continue;
            }
            let Some(global) = global_scale else {
                continue;
            };
            let scale = gnoblin_types::Scale::integral(global);
            if output.scale == scale || state.has_own_scale(output) {
                continue;
            }
            match backend.configure_output(output.id, output.mode, scale, output.supersample, output.orientation) {
                Ok(()) => changed = true,
                Err(error) => log::warn!(
                    area = "monitors",
                    %error,
                    connector = %output.connector,
                    "global-scale {global} refused; the output keeps its scale"
                ),
            }
        }
        if self.dirty {
            changed |= self.step(state, backend, global_scale, global_scale);
        }
        changed
    }

    /// Runs one step: moves the global scale from `from` to `to` and applies what differs from the document for the outputs
    /// as they stand, as one transaction. An output follows the global scale when it is at `from` and has no scale of its
    /// own and none in this step.
    ///
    /// When the transaction is refused, each section that is refused alone for a reason of its own output (a transform,
    /// a mode the backend cannot drive) is refused, and the rest are tried together with the global scale. When that is
    /// refused too, they are taken one at a time in the order of their connectors, and each that fits beside those taken
    /// before it is kept; the kept ones are applied together. When no section applies the global scale moves on its own.
    /// Each section still left out is then applied alone against the outputs as they stand, at the scale each really
    /// has, so a global scale the backend refuses (a nested session's output keeps its host's scale) holds back no
    /// section that does not need it. A step tries at most a few transactions a section, so a document with many outputs
    /// cannot hold the loop.
    /// Returns whether an output was changed, so the caller lays the outputs out again and publishes them to
    /// `zwlr_output_management_v1`.
    pub(crate) fn step(
        &mut self,
        state: &mut State,
        backend: &mut dyn Backend<State>,
        from: Option<u32>,
        to: Option<u32>,
    ) -> bool {
        let unchanged = backend
            .outputs()
            .iter()
            .map(|output| (output.id, output.identity.as_deref()))
            .eq(self.seen.iter().map(|(id, identity)| (*id, identity.as_deref())));
        if !self.dirty && unchanged && from == to {
            return false;
        }
        let planning = self.dirty || !unchanged;
        let planned = if planning {
            self.dirty = false;
            let outputs = backend.outputs();
            for output in outputs.iter().filter(|output| arrived(&self.seen, output)) {
                self.fresh.insert(output.connector.clone());
            }
            self.fresh
                .retain(|connector| outputs.iter().any(|output| &output.connector == connector));
            self.seen = outputs
                .iter()
                .map(|output| (output.id, output.identity.clone()))
                .collect();
            self.plan(state, backend, to)
        } else {
            Vec::new()
        };
        let scales = (from, to);
        let everything: Vec<usize> = (0..planned.len()).collect();
        let mut applied: Vec<usize> = Vec::new();
        let mut left: Vec<usize> = Vec::new();
        if !planned.is_empty() && attempt(state, backend, &planned, &everything, scales, false).is_ok() {
            applied = everything;
        } else if !planned.is_empty() {
            // A section one output cannot take whatever the others do is refused before any group is tried.
            let mut candidates: Vec<usize> = Vec::new();
            for index in everything {
                match attempt(state, backend, &planned, &[index], (from, from), true) {
                    Err(refusal) if !refusal.together => refused(&planned[index].connector, &refusal.reason),
                    _ => candidates.push(index),
                }
            }
            let together = !candidates.is_empty()
                && candidates.len() < planned.len()
                && attempt(state, backend, &planned, &candidates, scales, true).is_ok();
            let mut kept: Vec<usize> = Vec::new();
            if together {
                kept = candidates;
            } else {
                for index in candidates {
                    kept.push(index);
                    if attempt(state, backend, &planned, &kept, scales, true).is_err() {
                        kept.pop();
                        left.push(index);
                    }
                }
            }
            if !kept.is_empty() {
                if attempt(state, backend, &planned, &kept, scales, false).is_ok() {
                    applied = kept;
                } else {
                    left.extend(kept);
                }
            }
        }
        let moved = applied.is_empty()
            && crate::server::apply_global_scale(backend, from, to, &|output| state.has_own_scale(output));
        let mut changed = !applied.is_empty() || moved;
        let mut left_entries = Vec::new();
        for (index, entry) in planned.into_iter().enumerate() {
            if applied.contains(&index) {
                self.settle(state, entry);
            } else if left.contains(&index) {
                left_entries.push(entry);
            }
        }
        // The global scale has moved, or been refused, by now: what is left is applied at the scale each output has.
        for entry in left_entries {
            match state.apply_output_changes_following(backend, &[(entry.id, entry.change.clone())], false, &[]) {
                Ok(()) => {
                    changed = true;
                    self.settle(state, entry);
                }
                Err(refusal) => refused(&entry.connector, &refusal.reason),
            }
        }
        // The signal follows the profile settings, so a section that also changes the mode is driven in its new mode.
        if planning {
            changed |= self.apply_hdr(state, backend);
        }
        changed
    }

    /// Drives each connected output in HDR10 or SDR as its section says, where it is not already: see the module's
    /// documentation. Returns whether an output was changed.
    fn apply_hdr(&self, state: &mut State, backend: &mut dyn Backend<State>) -> bool {
        let outputs: Vec<(OutputId, String, Option<u32>)> = backend
            .outputs()
            .iter()
            .map(|output| {
                (
                    output.id,
                    output.connector.clone(),
                    output.hdr.map(|levels| levels.sdr_white),
                )
            })
            .collect();
        let mut changed = false;
        for (id, connector, driven) in outputs {
            let wanted = hdr_of(self.wanted.get(&connector));
            if wanted == driven {
                state.set_hdr_refused(id, None);
                continue;
            }
            match backend.set_hdr(id, wanted) {
                Ok(()) => {
                    changed = true;
                    state.set_hdr_refused(id, None);
                }
                Err(error) => {
                    let reason = error.to_string();
                    refused(&connector, &format!("hdr: {reason}"));
                    state.set_hdr_refused(id, Some(reason));
                }
            }
        }
        changed
    }

    /// The sections to apply to connected outputs, and the sections of the others written into the profile store.
    fn plan(&mut self, state: &mut State, backend: &mut dyn Backend<State>, global_scale: Option<u32>) -> Vec<Planned> {
        let mut planned: Vec<Planned> = Vec::new();
        if self.wanted.is_empty() && self.done.is_empty() {
            return planned;
        }
        let outputs: Vec<Output> = backend.outputs().to_vec();
        let names: BTreeSet<String> = self.wanted.keys().chain(self.done.keys()).cloned().collect();
        for name in names {
            let after = self.wanted.get(&name);
            let before = self.done.get(&name);
            match outputs.iter().find(|output| output.connector == name) {
                Some(output) => {
                    let fresh = self.fresh.contains(&name);
                    if before == after && !fresh {
                        continue;
                    }
                    let modes = backend.output_modes(output.id);
                    let natural = backend.natural_scale(output.id).is_some();
                    match lines(&name, before, after, Some(&modes), global_scale, natural, fresh) {
                        Ok((text, _, forgotten)) => match ProfileChange::parse(&text.join("\n")) {
                            Ok(change) => planned.push(Planned {
                                id: output.id,
                                connector: name,
                                change,
                                section: after.cloned(),
                                forgotten,
                            }),
                            Err(error) => refused(&name, &error.to_string()),
                        },
                        Err(reason) => refused(&name, &reason),
                    }
                }
                None => self.park(state, &name, global_scale),
            }
        }
        planned
    }

    /// Records an applied section, and makes every profile of its connector forget the settings that left it.
    fn settle(&mut self, state: &mut State, entry: Planned) {
        state.forget_output_settings(&entry.connector, &entry.forgotten);
        self.fresh.remove(&entry.connector);
        match entry.section {
            Some(section) => {
                self.done.insert(entry.connector, section);
            }
            None => {
                self.done.remove(&entry.connector);
            }
        }
    }

    /// Writes the section of an output that is not connected into the profile store, which applies it on connect, and
    /// makes every profile of the connector forget the settings that left it: the store applies the section to the first
    /// profile only.
    fn park(&mut self, state: &mut State, name: &str, global_scale: Option<u32>) {
        let after = self.wanted.get(name);
        let before = self.done.get(name);
        if before == after {
            return;
        }
        let parked =
            lines(name, before, after, None, global_scale, false, false).and_then(|(text, in_force, forgotten)| {
                let change = ProfileChange::parse(&text.join("\n")).map_err(|error| error.to_string())?;
                Ok((change, in_force, forgotten))
            });
        match parked {
            Ok((change, in_force, forgotten)) => {
                state.park_output_profile(name, &change);
                state.forget_output_settings(name, &forgotten);
                if after.is_some() {
                    self.done.insert(name.to_owned(), in_force);
                } else {
                    self.done.remove(name);
                }
            }
            Err(reason) => refused(name, &reason),
        }
    }
}

fn refused(connector: &str, reason: &str) {
    log::warn!(
        area = "output",
        connector = %connector,
        %reason,
        "the configuration's output section was refused; the output keeps what it has"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_config::OutputPosition;

    fn section() -> Section {
        Section::default()
    }

    fn modes() -> Vec<DisplayMode> {
        vec![
            DisplayMode::new(2560, 1440, 144_000),
            DisplayMode::new(2560, 1440, 60_000),
            DisplayMode::new(1920, 1080, 60_000),
        ]
    }

    #[test]
    fn a_new_section_writes_every_setting_it_sets() {
        let new = Section {
            mode: Some("1920x1080@60".to_owned()),
            scale: Some(1.5),
            supersample: Some(2),
            position: Some(OutputPosition {
                x: Some(10),
                y: Some(-20),
            }),
            enabled: Some(false),
            mirror_of: Some("DP-1".to_owned()),
            ..section()
        };
        let (text, in_force, _) = lines("DP-2", None, Some(&new), Some(&modes()), None, false, false).expect("lines");
        assert_eq!(
            text,
            [
                "mode=1920x1080@60",
                "scale=1.5",
                "supersample=2",
                "position=10,-20",
                "enabled=false",
                "mirror_of=DP-1"
            ]
        );
        assert_eq!(in_force, new);
    }

    #[test]
    fn only_what_changed_is_written() {
        let old = Section {
            scale: Some(1.5),
            enabled: Some(true),
            ..section()
        };
        let new = Section {
            scale: Some(2.0),
            enabled: Some(true),
            ..section()
        };
        let (text, _, _) = lines("DP-2", Some(&old), Some(&new), Some(&modes()), None, false, false).expect("lines");
        assert_eq!(text, ["scale=2"]);
        let (none, _, _) = lines("DP-2", Some(&new), Some(&new), Some(&modes()), None, false, false).expect("lines");
        assert!(none.is_empty());
    }

    /// `hdr` asks for HDR10 at the section's SDR white, or at BT.2408's 203 cd/m²; anything else is SDR. Neither key is
    /// a profile setting, so a section that changes only them writes no profile line.
    #[test]
    fn hdr_is_asked_at_the_sections_sdr_white_and_writes_no_profile_line() {
        let hdr = |hdr, sdr_white_nits| Section {
            hdr,
            sdr_white_nits,
            ..section()
        };
        assert_eq!(hdr_of(None), None, "an output no section names is SDR");
        assert_eq!(hdr_of(Some(&section())), None);
        assert_eq!(hdr_of(Some(&hdr(Some(false), Some(300)))), None);
        assert_eq!(hdr_of(Some(&hdr(Some(true), None))), Some(203));
        assert_eq!(hdr_of(Some(&hdr(Some(true), Some(300)))), Some(300));
        let (text, _, _) = lines(
            "DP-2",
            Some(&section()),
            Some(&hdr(Some(true), Some(300))),
            Some(&modes()),
            None,
            false,
            false,
        )
        .expect("lines");
        assert!(text.is_empty(), "{text:?}");
    }

    #[test]
    fn a_setting_that_left_the_document_goes_back_to_its_default() {
        let old = Section {
            mode: Some("1920x1080".to_owned()),
            scale: Some(1.5),
            supersample: Some(2),
            transform: Some(OutputTransform::Rotate90),
            position: Some(OutputPosition { x: Some(0), y: Some(0) }),
            enabled: Some(false),
            mirror_of: Some("DP-1".to_owned()),
            // The signal is the backend's, not the profile's: leaving it writes no profile line.
            hdr: Some(true),
            sdr_white_nits: Some(300),
        };
        let (text, _, forgotten) =
            lines("DP-2", Some(&old), None, Some(&modes()), Some(2), false, false).expect("lines");
        assert_eq!(
            text,
            [
                "mode=2560x1440@144",
                "scale=2",
                "supersample=1",
                "transform=normal",
                "position=auto",
                "enabled=true",
                "mirror_of="
            ]
        );
        assert_eq!(
            forgotten,
            ProfileChange {
                mode: Some(None),
                scale: Some(None),
                supersample: Some(None),
                orientation: Some(Orientation::Normal),
                position: Some(None),
                enabled: Some(true),
                mirror_of: Some(None),
            },
            "every profile of the connector forgets each setting that left the section"
        );
    }

    #[test]
    fn an_output_has_departed_its_section_only_for_a_value_the_section_names() {
        let nested = Output::new(
            OutputId::new(1),
            "NESTED-1",
            DisplayMode::new(1600, 900, 144_000),
            gnoblin_types::Scale::new(3, 2),
        );
        let with = |mode: Option<&str>, scale: Option<f64>| Section {
            mode: mode.map(str::to_owned),
            scale,
            ..section()
        };
        assert!(!departed(&with(None, None), &nested), "a section that names nothing");
        assert!(!departed(&with(None, Some(1.5)), &nested), "the scale it names");
        assert!(
            departed(&with(None, Some(1.0)), &nested),
            "the host moved it to 1.5 from the 1 the section names"
        );
        assert!(
            !departed(&with(Some("1600x900"), None), &nested),
            "a size with no rate leaves the rate to the host"
        );
        assert!(departed(&with(Some("1280x720"), None), &nested), "the host resized it");
        assert!(!departed(&with(Some("1600x900@144"), None), &nested));
        assert!(
            departed(&with(Some("1600x900@60"), None), &nested),
            "a rate the section spells out"
        );
        assert!(
            !departed(&with(Some("preferred"), None), &nested),
            "`preferred` is the host's window"
        );
    }

    #[test]
    fn a_scale_that_left_the_document_goes_back_to_the_global_scale_then_the_outputs_own_then_one() {
        let old = Section {
            scale: Some(2.0),
            ..section()
        };
        let back = |global: Option<u32>, natural: bool| {
            lines("NESTED-1", Some(&old), None, Some(&modes()), global, natural, false)
                .expect("lines")
                .0
        };
        assert_eq!(back(Some(2), true), ["scale=2"], "a global scale wins over the host's");
        assert_eq!(
            back(None, true),
            ["scale=default"],
            "with none, an output with a scale of its own (a nested window's host scale) goes back to it"
        );
        assert_eq!(back(None, false), ["scale=1"], "and any other output to one");
    }

    #[test]
    fn a_size_with_no_rate_takes_the_highest_rate_at_that_size() {
        assert_eq!(
            resolve_mode("2560x1440", Some(&modes()), "DP-1").expect("mode"),
            Some("2560x1440@144".to_owned())
        );
        assert_eq!(
            resolve_mode("preferred", Some(&modes()), "DP-1").expect("mode"),
            Some("2560x1440@144".to_owned())
        );
        // A size the output does not list takes the preferred rate; the engine refuses it by name if it cannot be driven.
        assert_eq!(
            resolve_mode("800x600", Some(&modes()), "DP-1").expect("mode"),
            Some("800x600@144".to_owned())
        );
        assert_eq!(
            resolve_mode("800x600", Some(&[]), "DP-1").expect_err("no mode at all"),
            "mode: DP-1 lists no mode"
        );
    }

    #[test]
    fn an_output_that_is_not_connected_takes_only_a_complete_mode() {
        let new = Section {
            mode: Some("2560x1440".to_owned()),
            scale: Some(2.0),
            ..section()
        };
        let (text, in_force, _) = lines("DP-2", None, Some(&new), None, None, false, false).expect("lines");
        assert_eq!(text, ["scale=2"]);
        assert_eq!(
            in_force.mode, None,
            "the mode waits for the output, so the connect step applies it"
        );
        let rated = Section {
            mode: Some("1920x1080@59.94".to_owned()),
            ..section()
        };
        let (text, _, _) = lines("DP-2", None, Some(&rated), None, None, false, false).expect("lines");
        assert_eq!(text, ["mode=1920x1080@59.94"]);
    }

    #[test]
    fn a_position_with_one_coordinate_is_refused() {
        let new = Section {
            position: Some(OutputPosition { x: Some(5), y: None }),
            ..section()
        };
        let refusal = lines("DP-2", None, Some(&new), None, None, false, false).expect_err("half a position");
        assert_eq!(refusal, "position: needs both x and y");
    }

    #[test]
    fn a_transform_is_written_in_the_engines_spelling() {
        let new = Section {
            transform: Some(OutputTransform::Flipped270),
            ..section()
        };
        let (text, _, _) = lines("DP-2", None, Some(&new), None, None, false, false).expect("lines");
        assert_eq!(text, ["transform=flipped-270"]);
        let change = ProfileChange::parse(&text.join("\n")).expect("the engine reads it");
        assert_eq!(change.orientation, Some(gnoblin_types::Orientation::Flipped270));
    }

    #[test]
    fn a_monitor_new_to_its_connector_is_given_every_setting_its_section_names() {
        let old = Section {
            scale: Some(2.0),
            supersample: Some(16),
            enabled: Some(true),
            ..section()
        };
        let new = Section {
            scale: Some(2.0),
            supersample: Some(16),
            ..section()
        };
        let (text, _, forgotten) =
            lines("DP-2", Some(&old), Some(&new), Some(&modes()), None, false, true).expect("lines");
        assert_eq!(
            text,
            ["scale=2", "supersample=16", "enabled=true"],
            "what the section names is written whatever was done before, and what left it goes back to its default"
        );
        assert_eq!(
            forgotten,
            ProfileChange {
                enabled: Some(true),
                ..ProfileChange::default()
            },
            "only what left the section is forgotten"
        );
    }

    #[test]
    fn another_monitor_on_an_output_the_last_step_saw_has_arrived() {
        let id = OutputId::new(5);
        let mode = DisplayMode::new(1920, 1080, 60_000);
        let monitor = |identity: Option<&str>| {
            Output::new(id, "DP-1", mode, gnoblin_types::Scale::integral(1)).with_identity(identity.map(str::to_owned))
        };
        let seen = [(id, Some("AAA:1:1".to_owned()))];
        assert!(!arrived(&seen, &monitor(Some("AAA:1:1"))), "the same monitor");
        assert!(
            arrived(&seen, &monitor(Some("BBB:2:2"))),
            "another monitor on the same output"
        );
        assert!(arrived(&seen, &monitor(None)), "a monitor that reports no identity");
        assert!(arrived(&[], &monitor(Some("AAA:1:1"))), "a new output");
    }
}
