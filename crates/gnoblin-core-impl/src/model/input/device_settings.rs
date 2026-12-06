//! `input_manager.set_device_settings` and `clear_device_settings`: the settings a plugin gives single input devices, over the settings of
//! their kind.
//!
//! A setting of a kind of device (`Mouse.sensitivity`) is written to the configuration document ([`super::settings`]). A setting of one
//! device is not part of the document: it is an entry on the compositor's `input_devices` object, laid over the kind's settings for the
//! devices it names. This module checks what the plugin gave, writes it in the spelling of the document's `input` section (the record has one
//! field for a setting every kind that has it reads, and the section has one key in each kind's group), and sends it.
//!
//! An entry is the generation's: its owner on the compositor is the plugin's module and the generation's number, so a reload's new entries
//! and the old generation's are told apart, and every entry the generation set is taken back when it ends ([`forget`]). The compositor also
//! takes back the entries of a connection that ends.

use gnoblin_core_abi::GnoblinCtx;
use gnoblin_model::{Fields, Value};
use gnoblin_object::server::Cx;
use gnoblin_object::{Fail, Res, Val};

use super::settings::{PROFILES, enum_name, number_text};
use super::with;
use crate::{log, registry};

/// The class and the methods of the compositor's object.
const CLASS: &str = "input_devices";

/// What the plugin gave, checked, as `(group, key, value)` in the spelling of the document's `input` section.
type Section = Vec<(&'static str, &'static str, String)>;

/// The groups of the `input` section a setting of the record is written to: each kind of device that has it.
fn groups(field: &str) -> &'static [&'static str] {
    match field {
        "speed" => &["mouse", "touchpad", "pointing-stick"],
        "acceleration" => &["mouse", "touchpad", "trackball", "pointing-stick"],
        "natural_scroll" | "left_handed" => &["mouse", "touchpad"],
        "middle_click_emulation" => &["mouse", "touchpad", "trackball"],
        "scroll_speed" | "tap_to_click" | "tap_and_drag" | "tap_and_drag_lock" | "disable_while_typing" => {
            &["touchpad"]
        }
        _ => &[],
    }
}

/// The key of a setting of the record in the document.
fn key(field: &'static str) -> &'static str {
    match field {
        "speed" => "speed",
        "acceleration" => "accel-profile",
        "natural_scroll" => "natural-scroll",
        "left_handed" => "left-handed",
        "middle_click_emulation" => "middle-click-emulation",
        "scroll_speed" => "scroll-speed",
        "tap_to_click" => "tap-to-click",
        "tap_and_drag" => "tap-and-drag",
        "tap_and_drag_lock" => "tap-and-drag-lock",
        "disable_while_typing" => "disable-while-typing",
        other => other,
    }
}

/// Checks a `device_settings` record and writes it as the document's `input` section would hold it.
fn section(cx: &Cx<'_>, settings: &Val) -> Res<Section> {
    let what = "gnoblin.input.set_device_settings";
    let mut section = Section::new();
    for (field, value) in super::super::values::fields_of(cx, "device_settings", settings)? {
        if value.is_none() {
            continue;
        }
        let number = |low: f64, high: f64| -> Res<String> {
            let number = value.double()?;
            if number.is_finite() && (low..=high).contains(&number) {
                Ok(number_text(number))
            } else {
                Err(Fail::type_error(format!(
                    "{what}: `{field}` must be a number from {low} to {high}, got {}",
                    number_text(number)
                )))
            }
        };
        let text = match field {
            "speed" => number(-1.0, 1.0)?,
            "scroll_speed" => number(0.0, 2.0)?,
            "acceleration" => {
                let refuse = |shown: String| {
                    Fail::type_error(format!(
                        "{what}: `acceleration` must be one of default, flat, adaptive, got {shown}"
                    ))
                };
                format!(
                    "\"{}\"",
                    enum_name(cx, "acceleration_profile", &PROFILES, value, &refuse)?
                )
            }
            _ => value.bool()?.to_string(),
        };
        for group in groups(field) {
            // A touchpad's handedness is a choice of three in the document, where `follow-mouse` is the third.
            let text = match (field, *group, text.as_str()) {
                ("left_handed", "touchpad", "true") => "\"left\"".to_owned(),
                ("left_handed", "touchpad", _) => "\"right\"".to_owned(),
                _ => text.clone(),
            };
            section.push((*group, key(field), text));
        }
    }
    Ok(section)
}

/// The JSON of an `input` section that holds `section`, its groups and keys in the order they came.
fn section_json(section: &Section) -> String {
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for (group, key, value) in section {
        let entry = format!("\"{key}\":{value}");
        match groups.iter_mut().find(|(held, _)| held == group) {
            Some((_, keys)) => keys.push(entry),
            None => groups.push((group, vec![entry])),
        }
    }
    let groups: Vec<String> = groups
        .into_iter()
        .map(|(group, keys)| format!("\"{group}\":{{{}}}", keys.join(",")))
        .collect();
    format!("{{{}}}", groups.join(","))
}

/// The devices a plugin names: a whole name or `vendor:product`, which the compositor tells apart. Refused when no device can be named so.
fn device_arg(what: &str, device: &str) -> Res<String> {
    if device.trim().is_empty() || device.contains(['\n', '\r']) {
        return Err(Fail::type_error(format!(
            "{what}: a device is named by its whole name or by vendor:product in hexadecimal (046d:4082), got {device:?}"
        )));
    }
    Ok(device.to_owned())
}

/// The owner the compositor files the generation's entries under: the plugin's module and the generation's number.
fn owner_of(ctx: GnoblinCtx) -> String {
    let generation = registry::generation_of(ctx).unwrap_or(0);
    let module = registry::module_path_of(generation)
        .and_then(|path| {
            std::path::Path::new(&path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    format!("{module}#{generation}")
}

/// Sends one call to the compositor's object. A refusal is logged: the plugin was answered when the call went out.
fn send(ctx: GnoblinCtx, what: &'static str, method: &str, fields: Fields) -> Res<()> {
    let device = match fields.get("device") {
        Some(Value::Text(device)) => device.clone(),
        _ => String::new(),
    };
    super::super::glue::owner_call(ctx, what, CLASS, method, fields, move |outcome| {
        if let Err(code) = outcome {
            log::warn!(area = "input", %device, %code, "the compositor refused the settings of a device");
        }
    })
}

/// `set_device_settings`.
pub(super) fn set(cx: &Cx<'_>, device: &str, settings: &Val) -> Res<()> {
    let what = "gnoblin.input.set_device_settings";
    let device = device_arg(what, device)?;
    let section = section(cx, settings)?;
    let ctx = cx.ctx();
    let owner = owner_of(ctx);
    let fields = Fields::from([
        ("owner".to_owned(), Value::Text(owner.clone())),
        ("device".to_owned(), Value::Text(device.clone())),
        ("settings".to_owned(), Value::Text(section_json(&section))),
    ]);
    send(ctx, what, "set", fields)?;
    with(ctx, |table| {
        table.device_owner = owner;
        if !table.device_entries.contains(&device) {
            table.device_entries.push(device);
        }
    });
    Ok(())
}

/// `clear_device_settings`.
pub(super) fn clear(cx: &Cx<'_>, device: &str) -> Res<bool> {
    let what = "gnoblin.input.clear_device_settings";
    let ctx = cx.ctx();
    let (held, owner) = with(ctx, |table| {
        (
            table.device_entries.iter().any(|held| held == device),
            table.device_owner.clone(),
        )
    });
    if !held {
        return Ok(false);
    }
    let fields = Fields::from([
        ("owner".to_owned(), Value::Text(owner)),
        ("device".to_owned(), Value::Text(device.to_owned())),
    ]);
    send(ctx, what, "clear", fields)?;
    with(ctx, |table| table.device_entries.retain(|held| held != device));
    Ok(true)
}

/// The generation ended: every entry it set is taken back.
pub(super) fn forget(owner: String, devices: Vec<String>) {
    for device in devices {
        let fields = Fields::from([
            ("owner".to_owned(), Value::Text(owner.clone())),
            ("device".to_owned(), Value::Text(device)),
        ]);
        let _ = super::super::glue::owner_fire("input_devices.clear", CLASS, "clear", fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_written_to_every_kind_that_has_it_and_a_touchpad_hand_is_a_side() {
        let section: Section = vec![
            ("mouse", "speed", "0.3".to_owned()),
            ("touchpad", "speed", "0.3".to_owned()),
            ("mouse", "left-handed", "true".to_owned()),
            ("touchpad", "left-handed", "\"left\"".to_owned()),
        ];
        assert_eq!(
            section_json(&section),
            r#"{"mouse":{"speed":0.3,"left-handed":true},"touchpad":{"speed":0.3,"left-handed":"left"}}"#
        );
        assert_eq!(section_json(&Section::new()), "{}");
        assert_eq!(groups("tap_to_click"), &["touchpad"]);
        assert_eq!(groups("speed"), &["mouse", "touchpad", "pointing-stick"]);
    }

    #[test]
    fn a_device_is_one_line_of_text() {
        assert!(device_arg("t", "Logitech MX Master 3").is_ok());
        assert!(device_arg("t", "046d:4082").is_ok());
        assert!(device_arg("t", " ").is_err());
        assert!(device_arg("t", "a\nb").is_err());
    }
}
