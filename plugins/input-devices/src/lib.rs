//! Bundled plugin `input-devices`: settings for single input devices, from the `input-devices` block of `config.kdl`.
//!
//! The `input` section sets every mouse, every touchpad, once for each kind of device. An entry of this block names one device, by the
//! whole name it reports (`device "Logitech MX Master 3" { speed 0.3 }`) or by its USB or Bluetooth vendor and product in hexadecimal
//! (`device "046d:4082" speed=0.3`), and gives it settings of its own: `speed`, `accel-profile`, `natural-scroll`, `left-handed`,
//! `middle-click-emulation`, `scroll-speed`, `tap-to-click`, `tap-and-drag`, `tap-and-drag-lock` and `disable-while-typing`. A setting
//! an entry gives replaces the `input` section's for the devices it names; one it leaves out stays the section's. A kind of device reads
//! the settings it has, so `tap-to-click` on a mouse does nothing.
//!
//! The plugin hands each entry to the core (`input.set_device_settings`) when it starts and when the block is saved, and takes back the
//! entries a saved block no longer has. The compositor applies them to the devices there and to each one plugged in later. When the plugin
//! is unloaded or reloaded, the core takes its entries back and the devices go back to the `input` section.
//!
//! A mistake in the block is logged with its file and line, and leaves its entry out.

mod config;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::config::Block;
use gnoblin::{AccelerationProfile, DeviceSettings, Gnoblin};

use config::{Device, Settings};

/// The devices the plugin gave settings, as it named them.
type Shared = Rc<RefCell<Vec<String>>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::default();
    take(&shared, g, &g.config()?)?;
    let shared = Rc::clone(&shared);
    g.on_config(move |g, block| {
        if let Err(error) = take(&shared, g, block) {
            g.host()
                .log_at(gnoblin::host::LogLevel::Warn, &format!("input-devices: {error}"));
        }
    })?;
    Ok(())
}

/// Takes in the entries of `block`: each one is handed to the core, and a device the block no longer names is given back. Each mistake is
/// reported with its place.
fn take(shared: &Shared, g: &Gnoblin, block: &Block) -> gnoblin::Result<()> {
    let (devices, problems) = config::devices_of(block);
    for problem in &problems {
        g.report_config(problem);
    }
    let input = g.input()?;
    let gone: Vec<String> = shared
        .borrow()
        .iter()
        .filter(|held| !devices.iter().any(|device| device.device == **held))
        .cloned()
        .collect();
    for device in &gone {
        let _ = input.clear_device_settings(device)?;
    }
    let mut given = Vec::new();
    for Device { device, settings } in &devices {
        input.set_device_settings(device, &device_settings(settings))?;
        given.push(device.clone());
    }
    g.log(&if given.is_empty() {
        "input-devices: no devices".to_owned()
    } else {
        format!("input-devices: settings for {}", given.join(", "))
    });
    *shared.borrow_mut() = given;
    Ok(())
}

/// The record `set_device_settings` takes for an entry's settings; a key the entry leaves out is left out.
fn device_settings(settings: &Settings) -> DeviceSettings {
    let Settings {
        speed,
        accel_profile,
        natural_scroll,
        left_handed,
        middle_click_emulation,
        scroll_speed,
        tap_to_click,
        tap_and_drag,
        tap_and_drag_lock,
        disable_while_typing,
    } = settings;
    DeviceSettings {
        speed: *speed,
        acceleration: accel_profile.as_deref().and_then(profile_of),
        natural_scroll: *natural_scroll,
        left_handed: *left_handed,
        middle_click_emulation: *middle_click_emulation,
        scroll_speed: *scroll_speed,
        tap_to_click: *tap_to_click,
        tap_and_drag: *tap_and_drag,
        tap_and_drag_lock: *tap_and_drag_lock,
        disable_while_typing: *disable_while_typing,
    }
}

/// The profile a word of [`config::PROFILES`] names.
fn profile_of(word: &str) -> Option<AccelerationProfile> {
    Some(match word {
        "default" => AccelerationProfile::Default,
        "flat" => AccelerationProfile::Flat,
        "adaptive" => AccelerationProfile::Adaptive,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_word_names_a_profile() {
        for word in config::PROFILES {
            assert!(profile_of(word).is_some(), "{word}");
        }
    }

    #[test]
    fn an_entry_gives_only_the_keys_it_writes() {
        let settings = Settings {
            speed: Some(0.3),
            accel_profile: Some("flat".to_owned()),
            tap_to_click: Some(true),
            ..Settings::default()
        };
        assert_eq!(
            device_settings(&settings),
            DeviceSettings {
                speed: Some(0.3),
                acceleration: Some(AccelerationProfile::Flat),
                tap_to_click: Some(true),
                ..DeviceSettings::default()
            }
        );
        assert_eq!(device_settings(&Settings::default()), DeviceSettings::default());
    }
}
