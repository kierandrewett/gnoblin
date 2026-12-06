//! The per-device input settings the connections set on the `input_devices` object, and the one list the backend lays over the
//! `input` section.
//!
//! An entry is a connection's, under an owner the connection names: the plugin host names it after a plugin's generation. A
//! connection replaces or takes back only its own entries, and every entry of a connection goes when the connection ends. The list
//! the backend gets is every entry in the order it was first set, so a later entry wins a setting an earlier one also gives.

use gnoblin_backend::input_settings::{DeviceMatch, DeviceOverride};
use gnoblin_config::{Config, Input};
use gnoblin_types::ClientId;

/// One entry: whose it is, the device test as it was written, and what it gives.
#[derive(Debug)]
struct Entry {
    client: ClientId,
    owner: String,
    device: String,
    settings: DeviceOverride,
}

/// The entries in force.
#[derive(Debug, Default)]
pub(super) struct DeviceEntries {
    entries: Vec<Entry>,
}

impl DeviceEntries {
    /// Records the entry `owner` of `client` sets for `device`, replacing the one it set before for the same device where it
    /// stands.
    ///
    /// # Errors
    ///
    /// The device test or the settings cannot be read; nothing is recorded.
    pub(super) fn set(&mut self, client: ClientId, owner: &str, device: &str, settings: &str) -> Result<(), String> {
        let matcher = DeviceMatch::parse(device)?;
        let input = input_section(settings)?;
        let entry = Entry {
            client,
            owner: owner.to_owned(),
            device: device.to_owned(),
            settings: DeviceOverride { matcher, input },
        };
        match self
            .entries
            .iter_mut()
            .find(|held| held.client == client && held.owner == owner && held.device == device)
        {
            Some(held) => *held = entry,
            None => self.entries.push(entry),
        }
        Ok(())
    }

    /// Takes back the entry `owner` of `client` set for `device`. Whether there was one.
    pub(super) fn clear(&mut self, client: ClientId, owner: &str, device: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|held| !(held.client == client && held.owner == owner && held.device == device));
        self.entries.len() != before
    }

    /// Takes back every entry of `client`, whose connection ended. Whether there was one.
    pub(super) fn departed(&mut self, client: ClientId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|held| held.client != client);
        self.entries.len() != before
    }

    /// The list the backend lays over the `input` section, in order.
    pub(super) fn overrides(&self) -> Vec<DeviceOverride> {
        self.entries.iter().map(|entry| entry.settings.clone()).collect()
    }

    /// The device each entry names, in order, as the `input_devices` object publishes it.
    pub(super) fn devices(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| entry.settings.matcher.to_string())
            .collect()
    }
}

/// Reads the JSON of an `input` section as the configuration document reads it, with the same checks and the same words for a
/// value it refuses. Only the `input` section of what it reads is kept.
fn input_section(settings: &str) -> Result<Input, String> {
    let section = settings.trim();
    if !(section.starts_with('{') && section.ends_with('}')) {
        return Err(format!(
            "the settings are an `input` section, a JSON object with mouse, touchpad, trackball or pointing-stick sections, got {section:?}"
        ));
    }
    let config = Config::from_json_bytes(format!("{{\"input\":{section}}}").as_bytes())?;
    Ok(config.input.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gnoblin_config::Inherit;

    fn client(id: u64) -> ClientId {
        ClientId::new(id)
    }

    #[test]
    fn an_entry_reads_the_input_section_and_names_its_device() {
        let mut entries = DeviceEntries::default();
        entries
            .set(client(1), "input-devices#1", "046D:4082", r#"{"mouse":{"speed":0.3}}"#)
            .expect("an entry");
        let overrides = entries.overrides();
        assert_eq!(overrides.len(), 1);
        assert_eq!(
            overrides[0].input.mouse.as_ref().and_then(|mouse| mouse.speed),
            Some(Inherit::Value(0.3))
        );
        assert_eq!(entries.devices(), vec!["046d:4082".to_owned()]);
    }

    #[test]
    fn a_setting_out_of_range_or_a_bad_device_is_refused_and_records_nothing() {
        let mut entries = DeviceEntries::default();
        let refused = entries
            .set(client(1), "a", "mouse", r#"{"mouse":{"speed":3}}"#)
            .expect_err("speed 3 is out of range");
        assert!(refused.contains("input.mouse.speed"), "{refused}");
        assert!(entries.set(client(1), "a", "", r#"{"mouse":{}}"#).is_err());
        assert!(entries.set(client(1), "a", "mouse", "[1]").is_err());
        assert!(entries.overrides().is_empty());
    }

    #[test]
    fn an_entry_is_its_connections_and_owners_and_goes_with_the_connection() {
        let mut entries = DeviceEntries::default();
        let speed = |value: f64| format!(r#"{{"mouse":{{"speed":{value}}}}}"#);
        entries.set(client(1), "a", "mouse", &speed(0.1)).expect("set");
        entries.set(client(2), "a", "mouse", &speed(0.2)).expect("set");
        entries.set(client(1), "b", "mouse", &speed(0.3)).expect("set");
        // The same owner and device on the same connection is replaced where it stands.
        entries.set(client(1), "a", "mouse", &speed(0.4)).expect("set");
        let speeds = |entries: &DeviceEntries| {
            entries
                .overrides()
                .iter()
                .filter_map(|entry| entry.input.mouse.as_ref()?.speed)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            speeds(&entries),
            vec![Inherit::Value(0.4), Inherit::Value(0.2), Inherit::Value(0.3)]
        );
        assert!(
            !entries.clear(client(2), "b", "mouse"),
            "another connection's entry is not this one's"
        );
        assert!(entries.clear(client(1), "b", "mouse"));
        assert!(entries.departed(client(1)));
        assert_eq!(speeds(&entries), vec![Inherit::Value(0.2)]);
        assert!(!entries.departed(client(1)));
    }
}
