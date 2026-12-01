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

use crate::backend::ServiceReading;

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

/// A property value UPower sent, as the fold reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Prop {
    Bool(bool),
    Double(f64),
    Int(i64),
}

/// The properties of one UPower object, by their D-Bus names.
pub(crate) type Props = BTreeMap<String, Prop>;

/// The values of the catalog's `battery_state`, in UPower's numbering of `State` (0 to 6).
const STATES: [&str; 7] = [
    "unknown",
    "charging",
    "discharging",
    "empty",
    "fully-charged",
    "pending-charge",
    "pending-discharge",
];

/// What the service reads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reading {
    /// Why the readings are not UPower's; [`Reason::None`] while they are.
    reason: Reason,
    on_battery: bool,
    has_battery: bool,
    /// 0 to 100.
    percentage: f64,
    /// An index into [`STATES`].
    state: usize,
    /// Seconds, when UPower knows.
    time_left: Option<f64>,
}

impl Reading {
    /// What the service reads before the client answered.
    const STARTING: Reading = Reading::without(Reason::Starting);

    /// A reading of no UPower, for `reason`: every value at its stock.
    pub(crate) const fn without(reason: Reason) -> Reading {
        Reading {
            reason,
            on_battery: false,
            has_battery: false,
            percentage: 0.0,
            state: 0,
            time_left: None,
        }
    }

    /// The reading the manager's properties (`OnBattery`) and the display device's (`IsPresent`, `Percentage`, `State`,
    /// `TimeToEmpty`, `TimeToFull`) say. A property UPower did not send reads as its stock value; a percentage is held to 0..=100, a
    /// state UPower does not define is `unknown`, and a time of zero or less is no time.
    pub(crate) fn from_upower(manager: &Props, device: &Props) -> Reading {
        let flag = |props: &Props, name: &str| matches!(props.get(name), Some(Prop::Bool(true)));
        let number = |props: &Props, name: &str| match props.get(name) {
            Some(Prop::Double(value)) => Some(*value),
            Some(Prop::Int(value)) => Some(*value as f64),
            _ => None,
        };
        let state = match device.get("State") {
            Some(Prop::Int(state)) => usize::try_from(*state)
                .ok()
                .filter(|state| *state < STATES.len())
                .unwrap_or(0),
            _ => 0,
        };
        let time = match STATES[state] {
            "charging" => number(device, "TimeToFull"),
            "discharging" => number(device, "TimeToEmpty"),
            _ => None,
        };
        Reading {
            reason: Reason::None,
            on_battery: flag(manager, "OnBattery"),
            has_battery: flag(device, "IsPresent"),
            percentage: number(device, "Percentage")
                .filter(|value| value.is_finite())
                .map_or(0.0, |value| value.clamp(0.0, 100.0)),
            state,
            time_left: time.filter(|seconds| *seconds > 0.0),
        }
    }

    fn available(&self) -> bool {
        self.reason == Reason::None
    }

    /// The names of the properties that read differently in `self` and `other`, in catalog order.
    fn differences(&self, other: &Reading) -> Vec<&'static str> {
        [
            ("available", self.available() != other.available()),
            ("reason", self.reason != other.reason),
            ("on_battery", self.on_battery != other.on_battery),
            ("has_battery", self.has_battery != other.has_battery),
            ("percentage", self.percentage != other.percentage),
            ("state", self.state != other.state),
            ("time_left", self.time_left != other.time_left),
        ]
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect()
    }
}

/// The process's reading of UPower, which every generation's service reads.
static POWER: ServiceReading<Reading> = ServiceReading::new(Reading::STARTING, tell);

/// What a generation's service last told: its object, and the reading its listeners know.
struct PowerTold {
    service: Obj,
    reading: Reading,
}

thread_local! {
    /// The generations of this thread that have the service.
    static TOLD: RefCell<BTreeMap<GnoblinCtx, PowerTold>> = const { RefCell::new(BTreeMap::new()) };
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
    let told = PowerTold {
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
        .get("reason", |_, _| Ok(Val::Text(POWER.reading().reason.text())))
        .get("on_battery", |_, _| Ok(Val::Bool(POWER.reading().on_battery)))
        .get("has_battery", |_, _| Ok(Val::Bool(POWER.reading().has_battery)))
        .get("percentage", |_, _| Ok(Val::Double(POWER.reading().percentage)))
        .get("state", |_, cx| {
            cx.enum_val("battery_state", STATES[POWER.reading().state])
        })
        .get("time_left", |_, _| {
            Ok(Val::Double(POWER.reading().time_left.unwrap_or(0.0)))
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, Prop)]) -> Props {
        pairs.iter().map(|(name, prop)| ((*name).to_owned(), *prop)).collect()
    }

    #[test]
    fn each_reason_reads_as_the_catalog_spells_it() {
        assert_eq!(Reason::None.text(), "");
        assert_eq!(Reason::Starting.text(), "starting");
        assert_eq!(Reason::NotRunning.text(), "not-running");
        assert_eq!(Reason::NoBus("refused".to_owned()).text(), "no-bus: refused");
        assert_eq!(Reason::Unsupported.text(), "unsupported");
    }

    #[test]
    fn a_discharging_battery_reads_its_charge_and_the_time_to_empty() {
        let reading = Reading::from_upower(
            &props(&[("OnBattery", Prop::Bool(true))]),
            &props(&[
                ("IsPresent", Prop::Bool(true)),
                ("Percentage", Prop::Double(42.5)),
                ("State", Prop::Int(2)),
                ("TimeToEmpty", Prop::Int(3600)),
                ("TimeToFull", Prop::Int(99)),
            ]),
        );
        assert!(reading.available() && reading.on_battery && reading.has_battery);
        assert_eq!(reading.percentage, 42.5);
        assert_eq!(STATES[reading.state], "discharging");
        assert_eq!(reading.time_left, Some(3600.0));
    }

    #[test]
    fn a_charging_battery_reads_the_time_to_full_and_unknown_values_fall_back() {
        let charging = Reading::from_upower(
            &Props::new(),
            &props(&[
                ("State", Prop::Int(1)),
                ("TimeToFull", Prop::Int(600)),
                ("Percentage", Prop::Double(140.0)),
            ]),
        );
        assert_eq!(STATES[charging.state], "charging");
        assert_eq!(charging.time_left, Some(600.0));
        assert_eq!(charging.percentage, 100.0, "held to 100");
        assert!(
            !charging.on_battery && !charging.has_battery,
            "a property UPower did not send reads false"
        );

        let full = Reading::from_upower(
            &Props::new(),
            &props(&[("State", Prop::Int(4)), ("TimeToEmpty", Prop::Int(5))]),
        );
        assert_eq!(STATES[full.state], "fully-charged");
        assert_eq!(full.time_left, None, "no time when neither charging nor discharging");

        let strange = Reading::from_upower(
            &Props::new(),
            &props(&[("State", Prop::Int(9)), ("TimeToEmpty", Prop::Int(0))]),
        );
        assert_eq!(STATES[strange.state], "unknown");
        let unknown_time = Reading::from_upower(
            &Props::new(),
            &props(&[("State", Prop::Int(2)), ("TimeToEmpty", Prop::Int(0))]),
        );
        assert_eq!(unknown_time.time_left, None, "zero is UPower's unknown");
    }

    #[test]
    fn a_reading_is_available_only_without_a_reason_and_differs_by_property() {
        let answered = Reading::from_upower(&Props::new(), &Props::new());
        assert!(answered.available());
        assert!(!Reading::STARTING.available());
        assert_eq!(Reading::STARTING.differences(&answered), ["available", "reason"]);
        let charged = Reading::from_upower(&Props::new(), &props(&[("Percentage", Prop::Double(50.0))]));
        assert_eq!(answered.differences(&charged), ["percentage"]);
        assert!(answered.differences(&answered.clone()).is_empty());
    }
}
