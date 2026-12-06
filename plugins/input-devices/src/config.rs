//! The plugin's block of `config.kdl`, as the core gives it (`g.config()`, `g.on_config`), turned into [`Device`] entries. Every
//! mistake is a [`Problem`] with the file and line it was written on; an entry with a mistake is left out, the others are used.

use gnoblin::config::{Block, Node, Problem, Value};

/// The name of the block, the plugin's name.
pub(crate) const SECTION: &str = "input-devices";

/// The words of `accel-profile`.
pub(crate) const PROFILES: &[&str] = &["default", "flat", "adaptive"];

/// One `device "name" { … }` or `device "name" key=value …`: the devices it names, and their settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Device {
    /// The device's whole name, or `vendor:product` in hexadecimal.
    pub(crate) device: String,
    pub(crate) settings: Settings,
}

/// The settings of an entry; a key left out keeps the setting of the device's kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    pub(crate) speed: Option<f64>,
    /// One of [`PROFILES`].
    pub(crate) accel_profile: Option<String>,
    pub(crate) natural_scroll: Option<bool>,
    pub(crate) left_handed: Option<bool>,
    pub(crate) middle_click_emulation: Option<bool>,
    pub(crate) scroll_speed: Option<f64>,
    pub(crate) tap_to_click: Option<bool>,
    pub(crate) tap_and_drag: Option<bool>,
    pub(crate) tap_and_drag_lock: Option<bool>,
    pub(crate) disable_while_typing: Option<bool>,
}

/// The entries of the block, in the order written, and the mistakes, each with its place. A device written twice is one mistake
/// that names both lines, and only its first entry is used.
pub(crate) fn devices_of(block: &Block) -> (Vec<Device>, Vec<Problem>) {
    let mut errors = Vec::new();
    let mut devices: Vec<Device> = Vec::new();
    let mut lines: Vec<&Node> = Vec::new();
    for node in block.nodes() {
        if node.name() != "device" {
            errors.push(node.problem(format!(
                "`{}` is not a key of `{SECTION}`; write each device as `device \"Logitech MX Master 3\" {{ speed 0.3 }}`",
                node.name()
            )));
            continue;
        }
        match device(node) {
            Ok(device) => {
                if let Some(at) = devices.iter().position(|held| held.device == device.device) {
                    errors.push(node.problem(format!(
                        "the device {:?} is written twice, at {} and {}; write it once",
                        device.device,
                        lines[at].place(),
                        node.place()
                    )));
                    continue;
                }
                devices.push(device);
                lines.push(node);
            }
            Err(problem) => errors.push(problem),
        }
    }
    (devices, errors)
}

/// One entry: its device and its settings, as children of its block or as properties of a line with no block.
fn device(node: &Node) -> Result<Device, Problem> {
    let name = match node.args() {
        [name] => name
            .as_str()
            .filter(|name| !name.trim().is_empty() && !name.contains(['\n', '\r'])),
        _ => None,
    };
    let Some(name) = name else {
        return Err(node.problem(
            "`device` takes one device: its whole name or vendor:product in hexadecimal (`device \"046d:4082\" { … }`)"
                .to_owned(),
        ));
    };
    let mut settings = Settings::default();
    for (key, value) in node.props() {
        setting(&mut settings, node, key, value)?;
    }
    let mut read: Vec<&str> = Vec::new();
    for child in node.children() {
        // Each key is written once: twice in one place is a mistake with both lines (`Node::child`).
        if read.contains(&child.name()) {
            continue;
        }
        read.push(child.name());
        node.child(child.name())?;
        let value = match child.args() {
            [value] if child.props().is_empty() && !child.has_block() => value,
            _ => return Err(child.problem(format!("`{}` takes one value", child.name()))),
        };
        setting(&mut settings, child, child.name(), value)?;
    }
    if settings == Settings::default() {
        return Err(node.problem(format!("the device {name:?} sets nothing")));
    }
    Ok(Device {
        device: name.to_owned(),
        settings,
    })
}

/// Reads the setting `key` = `value`, written at `node`, into `settings`.
fn setting(settings: &mut Settings, node: &Node, key: &str, value: &Value) -> Result<(), Problem> {
    let flag = || {
        value
            .as_bool()
            .ok_or_else(|| node.problem(format!("`{key}`: expected true or false, got {}", value.kind())))
    };
    let number = |min: f64, max: f64| match value.as_float() {
        Some(number) if number.is_finite() && (min..=max).contains(&number) => Ok(number),
        Some(number) => Err(node.problem(format!("`{key}`: expected a number from {min} to {max}, got {number}"))),
        None => Err(node.problem(format!("`{key}`: expected a number, got {}", value.kind()))),
    };
    match key {
        "speed" => settings.speed = Some(number(-1.0, 1.0)?),
        "scroll-speed" => settings.scroll_speed = Some(number(0.0, 2.0)?),
        "accel-profile" => {
            let found = value
                .as_str()
                .ok_or_else(|| node.problem(format!("`{key}`: expected a string, got {}", value.kind())))?;
            if !PROFILES.contains(&found) {
                return Err(node.problem(format!(
                    "`{key}`: expected one of {}, got {found:?}",
                    PROFILES.join(", ")
                )));
            }
            settings.accel_profile = Some(found.to_owned());
        }
        "natural-scroll" => settings.natural_scroll = Some(flag()?),
        "left-handed" => settings.left_handed = Some(flag()?),
        "middle-click-emulation" => settings.middle_click_emulation = Some(flag()?),
        "tap-to-click" => settings.tap_to_click = Some(flag()?),
        "tap-and-drag" => settings.tap_and_drag = Some(flag()?),
        "tap-and-drag-lock" => settings.tap_and_drag_lock = Some(flag()?),
        "disable-while-typing" => settings.disable_while_typing = Some(flag()?),
        other => {
            return Err(node.problem(format!(
                "`{other}` is not a setting of a device; write speed, accel-profile, natural-scroll, left-handed, \
                 middle-click-emulation, scroll-speed, tap-to-click, tap-and-drag, tap-and-drag-lock or disable-while-typing"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The entries and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin. Each read has a
    /// directory of its own: tests run at once, and two may read the same text.
    fn read_text(text: &str) -> (Vec<Device>, Vec<String>) {
        static READS: AtomicUsize = AtomicUsize::new(0);
        let read = READS.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("input-devices-{}-{read}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        assert!(!loaded.nodes.is_empty(), "the file loads: {:?}", loaded.diagnostics);
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads");
        let section = sections
            .iter()
            .find(|section| section.name == SECTION)
            .expect("the block");
        let block = Block::from_records(&section.block).expect("the records");
        let (devices, errors) = devices_of(&block);
        (devices, errors.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn every_setting_is_read_in_the_block_and_the_property_form() {
        let (devices, errors) = read_text(
            r#"input-devices {
    device "Logitech MX Master 3" {
        speed 0.3
        natural-scroll true
        accel-profile "flat"
        left-handed false
        middle-click-emulation true
    }
    device "046d:4082" speed=-0.5 natural-scroll=false
    device "SYNA8004:00 06CB:CD8B Touchpad" {
        scroll-speed 1.5
        tap-to-click true
        tap-and-drag false
        tap-and-drag-lock true
        disable-while-typing false
    }
}
"#,
        );
        assert_eq!(errors, Vec::<String>::new());
        assert_eq!(
            devices,
            vec![
                Device {
                    device: "Logitech MX Master 3".to_owned(),
                    settings: Settings {
                        speed: Some(0.3),
                        accel_profile: Some("flat".to_owned()),
                        natural_scroll: Some(true),
                        left_handed: Some(false),
                        middle_click_emulation: Some(true),
                        ..Settings::default()
                    },
                },
                Device {
                    device: "046d:4082".to_owned(),
                    settings: Settings {
                        speed: Some(-0.5),
                        natural_scroll: Some(false),
                        ..Settings::default()
                    },
                },
                Device {
                    device: "SYNA8004:00 06CB:CD8B Touchpad".to_owned(),
                    settings: Settings {
                        scroll_speed: Some(1.5),
                        tap_to_click: Some(true),
                        tap_and_drag: Some(false),
                        tap_and_drag_lock: Some(true),
                        disable_while_typing: Some(false),
                        ..Settings::default()
                    },
                },
            ]
        );
    }

    #[test]
    fn a_mistake_names_its_line_and_leaves_only_its_entry_out() {
        let (devices, errors) = read_text(
            r#"input-devices {
    device "a" { speed 2 }
    device "b" { wobble true }
    device "c" { natural-scroll "yes" }
    device "d" { }
    device "e" { accel-profile "custom" }
    mouse { speed 0.1 }
    device "f" { speed 0.1 }
}
"#,
        );
        let names: Vec<&str> = devices.iter().map(|device| device.device.as_str()).collect();
        assert_eq!(names, ["f"]);
        assert_eq!(devices[0].settings.speed, Some(0.1));
        let expected = [
            ":2:",
            "`speed`: expected a number from -1 to 1, got 2",
            ":3:",
            "`wobble` is not a setting of a device",
            ":4:",
            "`natural-scroll`: expected true or false",
            ":5:",
            "the device \"d\" sets nothing",
            ":6:",
            "`accel-profile`: expected one of default, flat, adaptive, got \"custom\"",
            ":7:",
            "`mouse` is not a key of `input-devices`",
        ];
        assert_eq!(errors.len(), expected.len() / 2, "{errors:#?}");
        for (error, pair) in errors.iter().zip(expected.chunks(2)) {
            assert!(
                error.contains(pair[0]) && error.contains(pair[1]),
                "{error} has {pair:?}"
            );
        }
    }
}
