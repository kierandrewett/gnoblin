//! `power`: the battery, read from UPower.
//!
//! The client (`upower`, with the feature `dbus`) runs on the library's D-Bus thread for the rest of the process once the first
//! generation gets the service, and publishes each [`Reading`] it folds into [`POWER`]. A generation's service reads [`POWER`] as it is;
//! the turn a change posts compares it with what the generation last told ([`TOLD`]) and tells each property that differs, then
//! `changed`.

#[cfg(feature = "dbus")]
mod upower;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Once;

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{Fail, Obj, Res, Val};

use crate::backend::Shared;

/// Why the service does not read UPower, in the words of the catalog's `reason`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// It does: the readings are UPower's.
    None,
    /// The client has not had an answer yet.
    Starting,
    /// UPower is not on the system bus.
    NotRunning,
    /// The system bus cannot be reached, for the reason given.
    NoBus(String),
    /// The library was built without D-Bus.
    #[cfg_attr(feature = "dbus", allow(dead_code))]
    Unsupported,
}

impl Reason {
    /// The text `reason` reads.
    fn text(&self) -> String {
        match self {
            Reason::None => String::new(),
            Reason::Starting => "starting".to_owned(),
            Reason::NotRunning => "not-running".to_owned(),
            Reason::NoBus(error) => format!("no-bus: {error}"),
            Reason::Unsupported => "unsupported".to_owned(),
        }
    }
}

/// What the service reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reading {
    /// Why the readings are not UPower's; [`Reason::None`] while they are.
    reason: Reason,
}

impl Reading {
    /// What the service reads before the client answered.
    const STARTING: Reading = Reading::without(Reason::Starting);

    /// A reading of no UPower, for `reason`.
    pub(crate) const fn without(reason: Reason) -> Reading {
        Reading { reason }
    }

    /// UPower answered.
    pub(crate) const fn answered() -> Reading {
        Reading { reason: Reason::None }
    }

    fn available(&self) -> bool {
        self.reason == Reason::None
    }

    /// The names of the properties that read differently in `self` and `other`, in catalog order.
    fn differences(&self, other: &Reading) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.available() != other.available() {
            names.push("available");
        }
        if self.reason != other.reason {
            names.push("reason");
        }
        names
    }
}

/// The process's reading of UPower, which every generation's service reads.
static POWER: Shared<Reading> = Shared::new(Reading::STARTING, tell);

/// What a generation's service last told: its object, and the reading its listeners know.
struct Told {
    service: Obj,
    reading: Reading,
}

thread_local! {
    /// The generations of this thread that have the service.
    static TOLD: RefCell<BTreeMap<GnoblinCtx, Told>> = const { RefCell::new(BTreeMap::new()) };
}

/// Starts the client, once for the process.
fn start_client() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        #[cfg(feature = "dbus")]
        upower::start(&POWER);
        #[cfg(not(feature = "dbus"))]
        POWER.publish(Reading::without(Reason::Unsupported));
    });
}

/// The generation of `cx` got the service: it is told every later change, and the client runs.
fn attach(cx: &Cx<'_>) -> Res<()> {
    let ctx = cx.ctx();
    let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
    POWER.subscribe(ctx, g.poster());
    let told = Told {
        service: cx.me(),
        reading: POWER.reading(),
    };
    TOLD.with(|generations| generations.borrow_mut().insert(ctx, told));
    start_client();
    Ok(())
}

/// The turn a change posted to generation `ctx`: tells what reads differently from what it last told.
fn tell(ctx: GnoblinCtx) {
    let now = POWER.reading();
    let Some((service, changed)) = TOLD.with(|generations| {
        let mut generations = generations.borrow_mut();
        let told = generations.get_mut(&ctx)?;
        let changed = told.reading.differences(&now);
        told.reading = now;
        Some((told.service, changed))
    }) else {
        return;
    };
    if changed.is_empty() {
        return;
    }
    let _ = crate::object::with_lib(|lib| {
        let _ = lib.with_cx(ctx, service, |cx| {
            for name in &changed {
                cx.changed(name);
            }
            cx.emit("changed", Vec::new());
        });
        lib.flush(ctx);
    });
}

/// Generation `ctx` ended: it is told nothing more.
pub(crate) fn forget(ctx: GnoblinCtx) {
    POWER.unsubscribe(ctx);
    TOLD.with(|generations| generations.borrow_mut().remove(&ctx));
}

pub(crate) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("power")
        .ctor(|cx, _| attach(cx))
        .get("available", |_, _| Ok(Val::Bool(POWER.reading().available())))
        .get("reason", |_, _| Ok(Val::Text(POWER.reading().reason.text())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reason_reads_as_the_catalog_spells_it() {
        assert_eq!(Reason::None.text(), "");
        assert_eq!(Reason::Starting.text(), "starting");
        assert_eq!(Reason::NotRunning.text(), "not-running");
        assert_eq!(Reason::NoBus("refused".to_owned()).text(), "no-bus: refused");
        assert_eq!(Reason::Unsupported.text(), "unsupported");
    }

    #[test]
    fn a_reading_is_available_only_without_a_reason_and_differs_by_property() {
        assert!(Reading::answered().available());
        assert!(!Reading::STARTING.available());
        assert_eq!(
            Reading::STARTING.differences(&Reading::answered()),
            ["available", "reason"]
        );
        assert_eq!(
            Reading::STARTING.differences(&Reading::without(Reason::NotRunning)),
            ["reason"]
        );
        assert!(Reading::answered().differences(&Reading::answered()).is_empty());
    }
}
