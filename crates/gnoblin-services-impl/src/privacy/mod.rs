//! `privacy`: whether a microphone or a camera is in use, read from the session's `org.gnoblin.Privacy`.
//!
//! The services role already folds PipeWire's graph into that answer (`gnoblin-service-privacy`), so the library opens no second watch
//! of PipeWire: its client (`agent`, with the feature `dbus`) reads the interface on the session bus, on a thread of the library's own,
//! for the rest of the process once the first generation gets the service, and publishes each [`Reading`] into [`PRIVACY`]. A generation's
//! service reads [`PRIVACY`] as it is; the turn a change posts tells each property that differs, then `changed`.

#[cfg(feature = "dbus")]
mod agent;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Once;

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{Res, Val};

use crate::backend::{FlatReading, Reason, ServiceReading, ToldGenerations};

/// What the service reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reading {
    /// Why the readings are not the session's; [`Reason::None`] while they are.
    reason: Reason,
    microphone_in_use: bool,
    camera_in_use: bool,
}

impl Reading {
    /// What the service reads before the client answered.
    const STARTING: Reading = Reading::without(Reason::Starting);

    /// A reading of no answer, for `reason`: nothing in use.
    pub(crate) const fn without(reason: Reason) -> Reading {
        Reading {
            reason,
            microphone_in_use: false,
            camera_in_use: false,
        }
    }

    /// The reading the agent's triple says (`GetActivity`, `ActivityChanged`): an agent that has not read PipeWire is `no-pipewire`, and
    /// what it says is in use counts only while it has.
    pub(crate) fn from_activity(available: bool, microphone_in_use: bool, camera_in_use: bool) -> Reading {
        if !available {
            return Reading::without(Reason::NoPipewire);
        }
        Reading {
            reason: Reason::None,
            microphone_in_use,
            camera_in_use,
        }
    }

    fn available(&self) -> bool {
        self.reason == Reason::None
    }
}

impl FlatReading for Reading {
    fn differences(&self, other: &Reading) -> Vec<&'static str> {
        [
            ("available", self.available() != other.available()),
            ("reason", self.reason != other.reason),
            ("microphone_in_use", self.microphone_in_use != other.microphone_in_use),
            ("camera_in_use", self.camera_in_use != other.camera_in_use),
        ]
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect()
    }
}

/// The process's reading of the session's privacy agent, which every generation's service reads.
static PRIVACY: ServiceReading<Reading> = ServiceReading::new(Reading::STARTING, tell);

thread_local! {
    /// The generations of this thread that have the service.
    static TOLD: ToldGenerations<Reading> = const { RefCell::new(BTreeMap::new()) };
}

/// Starts the client, once for the process.
fn start_client() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        #[cfg(feature = "dbus")]
        agent::start(&PRIVACY);
        #[cfg(not(feature = "dbus"))]
        PRIVACY.publish(Reading::without(Reason::Unsupported));
    });
}

/// The generation of `cx` got the service: it is told every later change, and the client runs.
fn attach(cx: &Cx<'_>) -> Res<()> {
    PRIVACY.attach_flat(cx, &TOLD)?;
    start_client();
    Ok(())
}

/// The turn a change posted to generation `ctx`: tells what reads differently from what it last told.
fn tell(ctx: GnoblinCtx) {
    PRIVACY.tell_flat(ctx, &TOLD);
}

/// Generation `ctx` ended: it is told nothing more.
pub(crate) fn forget(ctx: GnoblinCtx) {
    PRIVACY.forget_flat(ctx, &TOLD);
}

pub(crate) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("privacy")
        .ctor(|cx, _| attach(cx))
        .get("available", |_, _| Ok(Val::Bool(PRIVACY.reading().available())))
        .get("reason", |_, _| Ok(Val::Text(PRIVACY.reading().reason.text())))
        .get("microphone_in_use", |_, _| {
            Ok(Val::Bool(PRIVACY.reading().microphone_in_use))
        })
        .get("camera_in_use", |_, _| Ok(Val::Bool(PRIVACY.reading().camera_in_use)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_triple_reads_as_the_service_and_an_agent_without_pipewire_is_unavailable() {
        let both = Reading::from_activity(true, true, true);
        assert!(both.available() && both.microphone_in_use && both.camera_in_use);
        let blind = Reading::from_activity(false, true, false);
        assert_eq!(blind.reason, Reason::NoPipewire);
        assert!(
            !blind.microphone_in_use,
            "an agent that has not read PipeWire says nothing is in use"
        );
    }

    #[test]
    fn a_reading_differs_by_property_in_catalog_order() {
        let idle = Reading::from_activity(true, false, false);
        assert_eq!(Reading::STARTING.differences(&idle), ["available", "reason"]);
        let recording = Reading::from_activity(true, true, false);
        assert_eq!(idle.differences(&recording), ["microphone_in_use"]);
        assert!(recording.differences(&recording.clone()).is_empty());
    }
}
