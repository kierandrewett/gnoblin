//! `appearance`: the colour scheme, accent, contrast and reduced-motion preferences the session tells its applications.
//!
//! The compositor publishes them as the properties of its `settings` object (`color_scheme` 0, 1 or 2, the accent as three sRGB components,
//! `contrast` and `reduced_motion` as 0 or 1), from the `appearance` section of the configuration document; the Settings portal serves that
//! object to toolkits. The owner connection ([`crate::verbs`]) keeps the object's properties and says when one changed, so the service reads
//! what an application is told, and tells the plugin when it changes.
//!
//! A write is the plugin's override of the section: the ledger of the input manager holds it ([`super::input::settings`]), the plugin host
//! commits it with the rest of the plugin's settings, and the compositor applies the committed document and publishes the new `settings`.
//! Until the plugin takes the override back with `reset`, a property reads what the plugin wrote, and a change is a change of what the
//! property reads: a write is told at once, and the compositor publishing the same value later tells nothing more. A change is the
//! property's own (`cx.changed`), which every language has as `<property>Changed`. The compositor publishes a colour one component at a
//! time, so a change of colour may be told once for each component that moved.
//!
//! The connection is opened when the plugin first gets the service, which is when it first uses `gnoblin.appearance`. A plugin with none
//! reads the stock values, and hears nothing but its own writes.

use gnoblin_config::appearance::{Accent, AccentRgb, NAMED_ACCENTS};
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_model::Value;
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{Fail, Obj, Res, Val};

use super::glue::{self, PerGeneration};
use super::input::{
    self,
    settings::{DeviceSetting, DeviceSettingValue, accent_text},
};
use crate::events::{OwnerNotice, PluginEvent};
use crate::session as host_session;

/// What the session tells its applications, in the catalog's spelling.
#[derive(Clone, Debug, PartialEq)]
struct Preferences {
    /// A name of the catalog's `color_scheme`.
    scheme: &'static str,
    /// A named accent, a colour as `#rrggbb`, or the empty text while none is set.
    accent: String,
    /// The accent's exact colour as `#rrggbb`, or the empty text while none is set.
    accent_colour: String,
    high_contrast: bool,
    reduced_motion: bool,
    /// The corner radius of `appearance.radius`, or -1 while none is set.
    corner_radius: f64,
}

impl Default for Preferences {
    /// The stock values: the ones the compositor's `settings` object is created with.
    fn default() -> Self {
        Preferences {
            scheme: "default",
            accent: String::new(),
            accent_colour: String::new(),
            high_contrast: false,
            reduced_motion: false,
            corner_radius: -1.0,
        }
    }
}

/// What the service keeps for a generation.
#[derive(Default)]
struct AppearanceTable {
    service: Obj,
    hooked: bool,
    /// What the properties read when a change was last told.
    told: Preferences,
}

thread_local! {
    static APPEARANCE: PerGeneration<AppearanceTable> = PerGeneration::new();
}

/// An accent in the spelling the `accent` property uses: the name of a named accent that has exactly this colour, else the colour.
fn accent_reading(rgb: AccentRgb) -> String {
    NAMED_ACCENTS
        .iter()
        .find(|(_, named)| *named == rgb)
        .map_or_else(|| accent_text(Accent::Hex(rgb)), |(name, _)| (*name).to_owned())
}

/// The accent the compositor's three components say, as the `accent` reading and as the exact colour: none when one is outside [0, 1],
/// the portal's sentinel for no accent.
fn accent_of(red: f64, green: f64, blue: f64) -> (String, String) {
    let byte = |component: f64| {
        (0.0..=1.0)
            .contains(&component)
            .then(|| (component * 255.0).round() as u8)
    };
    match (byte(red), byte(green), byte(blue)) {
        (Some(red), Some(green), Some(blue)) => {
            let rgb = AccentRgb::new(red, green, blue);
            (accent_reading(rgb), accent_text(Accent::Hex(rgb)))
        }
        _ => (String::new(), String::new()),
    }
}

/// What the compositor published, from the owner connection, over the stock values for a property it has not published.
fn published() -> Preferences {
    let uint = |name: &str| match glue::owner_property("settings", name) {
        Some(Value::Uint(value)) => Some(value),
        Some(Value::Int(value)) => u64::try_from(value).ok(),
        _ => None,
    };
    let double = |name: &str| match glue::owner_property("settings", name) {
        Some(Value::Double(value)) => Some(value),
        _ => None,
    };
    let mut reading = Preferences::default();
    if let Some(scheme) = uint("color_scheme") {
        reading.scheme = match scheme {
            1 => "prefer-dark",
            2 => "prefer-light",
            _ => "default",
        };
    }
    if let (Some(red), Some(green), Some(blue)) = (double("accent_red"), double("accent_green"), double("accent_blue"))
    {
        (reading.accent, reading.accent_colour) = accent_of(red, green, blue);
    }
    reading.high_contrast = uint("contrast").is_some_and(|contrast| contrast != 0);
    reading.reduced_motion = uint("reduced_motion").is_some_and(|motion| motion != 0);
    if let Some(radius) = double("corner_radius") {
        reading.corner_radius = if radius >= 0.0 { radius } else { -1.0 };
    }
    reading
}

/// What the properties read: what the compositor published, with what the plugin wrote over it.
fn reading(cx: &Cx<'_>) -> Preferences {
    let mut reading = published();
    if let Some(DeviceSettingValue::Profile(scheme)) = input::written_setting(cx, DeviceSetting::ColorScheme) {
        reading.scheme = scheme;
    }
    if let Some(DeviceSettingValue::Colour(accent)) = input::written_setting(cx, DeviceSetting::Accent) {
        reading.accent = accent_reading(accent.rgb());
        reading.accent_colour = accent_text(Accent::Hex(accent.rgb()));
    }
    if let Some(DeviceSettingValue::Flag(high)) = input::written_setting(cx, DeviceSetting::Contrast) {
        reading.high_contrast = high;
    }
    if let Some(DeviceSettingValue::Flag(reduced)) = input::written_setting(cx, DeviceSetting::ReducedMotion) {
        reading.reduced_motion = reduced;
    }
    reading
}

fn contrast_name(high: bool) -> &'static str {
    if high { "high" } else { "normal" }
}

/// Tells the properties that read another value than when a change was last told, and notes what they read now. `written` is the property
/// a setter is writing: the object layer tells that one's change itself after every write, so it is not told twice.
fn refresh(cx: &Cx<'_>, written: Option<&str>) {
    let now = reading(cx);
    let before = APPEARANCE
        .with(|appearance| appearance.with(cx.ctx(), |table| std::mem::replace(&mut table.told, now.clone())));
    let tell = |name: &str, changed: bool| {
        if changed && written != Some(name) {
            cx.changed(name);
        }
    };
    tell("color_scheme", before.scheme != now.scheme);
    tell("accent", before.accent != now.accent);
    tell("contrast", before.high_contrast != now.high_contrast);
    tell("reduced_motion", before.reduced_motion != now.reduced_motion);
    tell("accent_colour", before.accent_colour != now.accent_colour);
    tell("corner_radius", before.corner_radius != now.corner_radius);
}

/// Whether an event is the compositor publishing one of the appearance's properties.
fn is_settings_event(event: &PluginEvent) -> bool {
    matches!(event, PluginEvent::Owner(OwnerNotice::Property { class, .. }) if class == "settings")
}

/// Opens the owner connection and listens for what the compositor publishes, once for the generation, and notes what the properties read
/// now, so that the first change is told against it.
fn hook(cx: &Cx<'_>) -> Res<()> {
    let (ctx, service) = (cx.ctx(), cx.me());
    let fresh = APPEARANCE.with(|appearance| {
        appearance.with(ctx, |table| {
            let fresh = !table.hooked;
            table.hooked = true;
            fresh
        })
    });
    if !fresh {
        return Ok(());
    }
    // Without a connection the stock values are what the properties read, and the compositor can say nothing more.
    let _ = host_session::with(|session| session.verbs().map(|_| ()));
    let now = reading(cx);
    APPEARANCE.with(|appearance| appearance.with(ctx, |table| table.told = now));
    glue::hear(ctx, "appearance readings", is_settings_event, move |_| {
        let _ = crate::object::run_in(ctx, service, |cx| refresh(cx, None));
    })?;
    Ok(())
}

/// Writes `setting`, or with none takes it back, and tells what that changed. `by_setter`: a property's setter is writing it.
fn write(cx: &Cx<'_>, setting: DeviceSetting, value: &Val, by_setter: bool) -> Res<()> {
    input::settings::write_service(cx, setting, value)?;
    refresh(cx, by_setter.then(|| setting.property()));
    Ok(())
}

/// The setting `reset` takes back, by its name in the catalog.
fn setting_named(name: &str) -> Res<DeviceSetting> {
    match name {
        "color_scheme" => Ok(DeviceSetting::ColorScheme),
        "accent" => Ok(DeviceSetting::Accent),
        "contrast" => Ok(DeviceSetting::Contrast),
        "reduced_motion" => Ok(DeviceSetting::ReducedMotion),
        _ => Err(Fail::type_error(format!(
            "gnoblin.appearance.reset: no setting `{name}` (color_scheme, accent, contrast or reduced_motion)"
        ))),
    }
}

pub(super) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<()>("appearance")
        .ctor(|cx, _| {
            let me = cx.me();
            APPEARANCE.with(|appearance| appearance.with(cx.ctx(), |table| table.service = me));
            hook(cx)?;
            Ok(())
        })
        .get("color_scheme", |_, cx| cx.enum_val("color_scheme", reading(cx).scheme))
        .set("color_scheme", |_, cx, value| {
            write(cx, DeviceSetting::ColorScheme, &value, true)
        })
        .get("accent", |_, cx| Ok(Val::Text(reading(cx).accent)))
        .set("accent", |_, cx, value| write(cx, DeviceSetting::Accent, &value, true))
        .get("contrast", |_, cx| {
            cx.enum_val("contrast_level", contrast_name(reading(cx).high_contrast))
        })
        .set("contrast", |_, cx, value| {
            write(cx, DeviceSetting::Contrast, &value, true)
        })
        .get("reduced_motion", |_, cx| Ok(Val::Bool(reading(cx).reduced_motion)))
        .set("reduced_motion", |_, cx, value| {
            write(cx, DeviceSetting::ReducedMotion, &value, true)
        })
        .get("accent_colour", |_, cx| Ok(Val::Text(reading(cx).accent_colour)))
        .get("corner_radius", |_, cx| Ok(Val::Double(reading(cx).corner_radius)))
        .method("reset", |_, cx, args| {
            let setting = setting_named(args[0].text()?)?;
            write(cx, setting, &Val::None, false).map(|()| Val::None)
        });
}

/// The generation ended: its table goes.
pub(super) fn forget(ctx: GnoblinCtx) {
    APPEARANCE.with(|appearance| appearance.take(ctx));
}
