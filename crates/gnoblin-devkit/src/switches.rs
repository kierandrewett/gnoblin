//! The plugin menu's rows: what the session reports of each plugin and the switches the devkit made that the session
//! has not applied yet.
//!
//! The rows are the plugins by name in alphabetical order, one row per name, whatever order the session lists them in
//! and whatever state they are in, so a switch or a new list never moves a row. A plugin the session stops listing keeps
//! its row (as [`RowState::Unlisted`]); a new name gets one.
//!
//! A switch goes through three states: [`PluginSwitches::toggle`] makes it pending (the row shows the wanted state, and
//! the window sends the write to the session thread); a list in which the plugin is in the wanted state applies it; a
//! failed write ([`PluginSwitches::written`]) or no such list within [`APPLY_TIMEOUT`] ([`PluginSwitches::expire`])
//! fails it, and the row shows why until the next switch or a list in which the plugin is in the state it was switched
//! to.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gnoblin_client::wire::PluginRow;

/// How long a switch waits for the session to report the plugin in the wanted state.
pub const APPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// The state a plugin's row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    /// The session's last list: `running`, `failed`, `missing`, `disabled`, `degraded` or `stopped`.
    Reported(String),
    /// A switch to `enabled` the session has not applied yet.
    Pending { enabled: bool },
    /// The last switch failed, for this reason.
    Failed(String),
    /// The session's last list does not have the plugin.
    Unlisted,
}

/// A switch the session has not applied yet.
#[derive(Clone, Copy, Debug)]
struct Pending {
    enabled: bool,
    since: Instant,
}

/// A switch that failed.
#[derive(Clone, Debug)]
struct Failure {
    enabled: bool,
    reason: String,
}

/// One plugin's row.
#[derive(Clone, Debug)]
pub struct SwitchRow {
    name: String,
    reported: Option<PluginRow>,
    pending: Option<Pending>,
    failure: Option<Failure>,
}

impl SwitchRow {
    /// The plugin's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the row's switch shows on: the wanted state while a switch is pending, otherwise whether the session's
    /// last list has the plugin in a state other than `disabled`.
    pub fn on(&self) -> bool {
        match self.pending {
            Some(pending) => pending.enabled,
            None => self.reported.as_ref().is_some_and(|row| row.state != "disabled"),
        }
    }

    /// What the row shows beside the switch.
    pub fn state(&self) -> RowState {
        if let Some(pending) = self.pending {
            return RowState::Pending {
                enabled: pending.enabled,
            };
        }
        if let Some(failure) = &self.failure {
            return RowState::Failed(failure.reason.clone());
        }
        match &self.reported {
            Some(row) => RowState::Reported(row.state.clone()),
            None => RowState::Unlisted,
        }
    }

    /// Why the plugin failed, when anything says: the failed switch's reason, else the session's error for it.
    pub fn detail(&self) -> Option<&str> {
        self.failure
            .as_ref()
            .map(|failure| failure.reason.as_str())
            .or_else(|| {
                self.reported
                    .as_ref()
                    .map(|row| row.error.as_str())
                    .filter(|error| !error.is_empty())
            })
    }

    /// Whether a switch waits for the session.
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// Whether a plugin the session reports in `state` is what a switch to `enabled` asked for.
fn applied(state: &str, enabled: bool) -> bool {
    (state == "disabled") != enabled
}

/// Every plugin's row, by name.
#[derive(Clone, Debug, Default)]
pub struct PluginSwitches {
    rows: BTreeMap<String, SwitchRow>,
}

impl PluginSwitches {
    /// The rows, in alphabetical order of the plugins' names.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &SwitchRow> {
        self.rows.values()
    }

    /// The row of the plugin `name`.
    pub fn row(&self, name: &str) -> Option<&SwitchRow> {
        self.rows.get(name)
    }

    /// Whether no plugin has a row.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Whether any switch waits for the session.
    pub fn any_pending(&self) -> bool {
        self.rows.values().any(SwitchRow::is_pending)
    }

    /// Takes the session's plugin list: each listed plugin's row (a new one for a new name) gets its reported state,
    /// a pending switch the list shows applied is done, and a failure the list shows overtaken is cleared. A plugin the
    /// list does not have keeps its row, unlisted.
    pub fn report(&mut self, list: Vec<PluginRow>) {
        for row in self.rows.values_mut() {
            row.reported = None;
        }
        for reported in list {
            let row = self.rows.entry(reported.name.clone()).or_insert_with(|| SwitchRow {
                name: reported.name.clone(),
                reported: None,
                pending: None,
                failure: None,
            });
            if row
                .pending
                .is_some_and(|pending| applied(&reported.state, pending.enabled))
            {
                row.pending = None;
            }
            if row
                .failure
                .as_ref()
                .is_some_and(|failure| applied(&reported.state, failure.enabled))
            {
                row.failure = None;
            }
            row.reported = Some(reported);
        }
    }

    /// Flips the switch of the plugin `name` at `now`: the switch becomes pending to the opposite of what the row shows,
    /// and that state is answered for the window to write. `None` when the plugin has no row.
    pub fn toggle(&mut self, name: &str, now: Instant) -> Option<bool> {
        let row = self.rows.get_mut(name)?;
        let enabled = !row.on();
        row.pending = Some(Pending { enabled, since: now });
        row.failure = None;
        Some(enabled)
    }

    /// The session thread's answer to the write of a switch of `name` to `enabled`: a failed write fails the switch
    /// (when it is still the pending one); a written one waits for the session's list.
    pub fn written(&mut self, name: &str, enabled: bool, result: Result<(), String>) {
        let Err(reason) = result else {
            return;
        };
        let Some(row) = self.rows.get_mut(name) else {
            return;
        };
        if row.pending.is_some_and(|pending| pending.enabled == enabled) {
            row.pending = None;
            row.failure = Some(Failure { enabled, reason });
        }
    }

    /// Fails every switch pending for [`APPLY_TIMEOUT`] or longer at `now`.
    pub fn expire(&mut self, now: Instant) {
        for row in self.rows.values_mut() {
            let Some(pending) = row.pending else {
                continue;
            };
            if now.saturating_duration_since(pending.since) >= APPLY_TIMEOUT {
                row.pending = None;
                row.failure = Some(Failure {
                    enabled: pending.enabled,
                    reason: format!(
                        "the session did not switch it {} within {} s",
                        if pending.enabled { "on" } else { "off" },
                        APPLY_TIMEOUT.as_secs()
                    ),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, state: &str) -> PluginRow {
        PluginRow {
            name: name.to_owned(),
            state: state.to_owned(),
            source: "bundled".to_owned(),
            path: String::new(),
            generation: u64::from(state == "running"),
            error: String::new(),
            status: String::new(),
            kind: "native".to_owned(),
        }
    }

    fn names(switches: &PluginSwitches) -> Vec<&str> {
        switches.rows().map(SwitchRow::name).collect()
    }

    #[test]
    fn rows_are_in_alphabetical_order_whatever_order_the_session_lists() {
        let mut switches = PluginSwitches::default();
        switches.report(vec![
            row("window-menu", "running"),
            row("dock", "disabled"),
            row("launcher", "running"),
        ]);
        assert_eq!(names(&switches), ["dock", "launcher", "window-menu"]);
    }

    #[test]
    fn a_switch_is_pending_until_the_session_lists_it_applied() {
        let start = Instant::now();
        let mut switches = PluginSwitches::default();
        switches.report(vec![row("dock", "running"), row("launcher", "running")]);
        assert_eq!(switches.toggle("dock", start), Some(false));
        let dock = switches.row("dock").unwrap();
        assert_eq!(dock.state(), RowState::Pending { enabled: false });
        assert!(!dock.on(), "the switch shows the wanted state at once");

        switches.written("dock", false, Ok(()));
        // The session has not reloaded yet: the old state is still listed.
        switches.report(vec![row("dock", "running"), row("launcher", "running")]);
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Pending { enabled: false }
        );
        assert!(!switches.row("dock").unwrap().on(), "and does not flick back");

        switches.report(vec![row("dock", "disabled"), row("launcher", "running")]);
        let dock = switches.row("dock").unwrap();
        assert_eq!(dock.state(), RowState::Reported("disabled".to_owned()));
        assert!(!dock.on());
        assert!(!switches.any_pending());
    }

    #[test]
    fn a_failed_write_fails_the_switch_and_shows_why() {
        let mut switches = PluginSwitches::default();
        switches.report(vec![row("dock", "disabled")]);
        assert_eq!(switches.toggle("dock", Instant::now()), Some(true));
        switches.written("dock", true, Err("config.kdl: line 3: unexpected `}`".to_owned()));
        let dock = switches.row("dock").unwrap();
        assert_eq!(
            dock.state(),
            RowState::Failed("config.kdl: line 3: unexpected `}`".to_owned())
        );
        assert!(!dock.on(), "the switch shows the session's state again");
        assert_eq!(dock.detail(), Some("config.kdl: line 3: unexpected `}`"));

        // The next list does not clear it while the plugin is still not in the state asked for.
        switches.report(vec![row("dock", "disabled")]);
        assert!(matches!(switches.row("dock").unwrap().state(), RowState::Failed(_)));
        // A list showing it switched after all (say by an edit of config.kdl) does.
        switches.report(vec![row("dock", "running")]);
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Reported("running".to_owned())
        );
    }

    #[test]
    fn a_switch_the_session_never_applies_fails_after_the_timeout() {
        let start = Instant::now();
        let mut switches = PluginSwitches::default();
        switches.report(vec![row("dock", "running")]);
        switches.toggle("dock", start);
        switches.expire(start + APPLY_TIMEOUT - Duration::from_millis(1));
        assert!(switches.row("dock").unwrap().is_pending());
        switches.expire(start + APPLY_TIMEOUT);
        let dock = switches.row("dock").unwrap();
        assert_eq!(
            dock.state(),
            RowState::Failed("the session did not switch it off within 10 s".to_owned())
        );
        assert!(dock.on());
    }

    #[test]
    fn a_stale_write_answer_does_not_fail_a_newer_switch() {
        let start = Instant::now();
        let mut switches = PluginSwitches::default();
        switches.report(vec![row("dock", "running")]);
        assert_eq!(switches.toggle("dock", start), Some(false));
        assert_eq!(
            switches.toggle("dock", start),
            Some(true),
            "flipped back before it applied"
        );
        switches.written("dock", false, Err("busy".to_owned()));
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Pending { enabled: true }
        );
        switches.report(vec![row("dock", "running")]);
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Reported("running".to_owned())
        );
    }

    #[test]
    fn a_toggle_and_a_list_refresh_keep_every_row_in_its_place() {
        let start = Instant::now();
        let mut switches = PluginSwitches::default();
        switches.report(vec![
            row("window-menu", "running"),
            row("dock", "running"),
            row("launcher", "disabled"),
        ]);
        let before: Vec<String> = names(&switches).into_iter().map(str::to_owned).collect();
        switches.toggle("dock", start);
        switches.toggle("launcher", start);
        assert_eq!(names(&switches), before, "a toggle moves no row");
        // The session lists the switched plugins in another order, and leaves one out while it reloads.
        switches.report(vec![row("launcher", "running"), row("window-menu", "running")]);
        assert_eq!(names(&switches), before, "a refresh moves no row and drops none");
        assert_eq!(switches.rows().len(), before.len());
        assert_eq!(
            switches.row("dock").unwrap().state(),
            RowState::Pending { enabled: false }
        );
        assert_eq!(
            switches.row("launcher").unwrap().state(),
            RowState::Reported("running".to_owned())
        );
        switches.report(vec![row("window-menu", "running"), row("launcher", "running")]);
        let dock = switches.row("dock").unwrap();
        assert!(dock.is_pending(), "an unlisted plugin's switch stays pending");
        switches.expire(start + APPLY_TIMEOUT);
        assert!(matches!(switches.row("dock").unwrap().state(), RowState::Failed(_)));
        switches.report(vec![row("window-menu", "running"), row("launcher", "running")]);
        assert_eq!(names(&switches), before);
    }

    #[test]
    fn an_unlisted_plugin_keeps_its_row() {
        let mut switches = PluginSwitches::default();
        switches.report(vec![row("dock", "running"), row("launcher", "running")]);
        switches.report(vec![row("launcher", "running")]);
        assert_eq!(names(&switches), ["dock", "launcher"]);
        let dock = switches.row("dock").unwrap();
        assert_eq!(dock.state(), RowState::Unlisted);
        assert!(!dock.on());
    }
}
