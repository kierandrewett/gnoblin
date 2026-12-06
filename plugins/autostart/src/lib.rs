//! Bundled plugin `autostart`: the programs of its block in `config.kdl`, each started once in the session.
//!
//! ```kdl
//! autostart {
//!     welcome command="foot -T autostart"
//!     bar command="waybar"
//!     wallpaper {
//!         command "swaybg" "--image" "/usr/share/backgrounds/default.png"
//!     }
//!     clipboard command="wl-paste --watch cliphist store" enable=false
//! }
//! ```
//!
//! Each child of the block is one entry, by a name of 1 to 64 letters, digits, `_` and `-`. Each key of an entry is a property
//! of its node (`command="waybar"`) or a child (`command "waybar"`):
//!
//! - `command`: the program and its arguments, run directly. As a property it is one string split into words by the shell's
//!   rules (quotes keep spaces, no shell runs); as a child each string is one argument as written. Required.
//! - `enable false` keeps the entry in the file but starts nothing.
//! - `when "on_login"`, the only time an entry starts, and the default.
//!
//! An entry runs at most once in the session ([`marker`]): its record is written before its program starts, so neither a save of
//! `config.kdl` nor a later generation of the plugin (a reload, the plugin turned off and on, a restart after it failed) starts it
//! a second time. At start the plugin logs each listed entry the session already ran whose program no longer runs. An entry
//! removed from the block, or whose command changed, has its program
//! stopped (`SIGTERM` to its process group, `SIGKILL` two seconds later) and its record removed, so listing it again starts it
//! again.
//!
//! While the session's X server is starting, an entry waits for it, at most five seconds, so it gets `DISPLAY`. An entry that
//! starts gnome-keyring is refused while Gnoblin's keyring serves the session ([`keyring_conflict`]). A mistake is logged with
//! its file and line, and that entry is left out.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gnoblin::config::{Block, Node, Problem};
use gnoblin::host::{Host, LogLevel};
use gnoblin::{Gnoblin, Session, SessionStatus};
use rustix::process::Signal;

mod marker;

use marker::{Dir, Group, Record};

/// The keys of one entry.
const KEYS: &[&str] = &["command", "enable", "when"];

/// How long an entry waits for the session's X server to be ready.
const X11_WAIT: Duration = Duration::from_secs(5);

/// How often a waiting entry looks at the X server again, in milliseconds.
const X11_POLL_MS: u32 = 100;

/// How long a stopped entry's program has to end after `SIGTERM` before it gets `SIGKILL`, in milliseconds.
const KILL_GRACE_MS: u32 = 2000;

/// Whether `name` can name an entry: 1 to 64 letters, digits, `_` and `-`.
fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
}

/// Why entry `name` must not run while Gnoblin's keyring is on (`keyring_on`), if it must not.
///
/// The failure this prevents: a keyring daemon started at login registers `org.freedesktop.secrets` first, and every app that asks
/// for a secret reaches it instead of Gnoblin's keyring. Nothing in the session can then tell the user why their apps are not using
/// Gnoblin's. The check matches the basename of each word of the command, so `/usr/bin/gnome-keyring-daemon` and
/// `dbus-run-session gnome-keyring-daemon` are caught. It does not parse the words: `sh -c "gnome-keyring-daemon --start"` (one
/// word) is missed, and `docs/guides/desktop-services.md` says so.
fn keyring_conflict(keyring_on: bool, name: &str, argv: &[String]) -> Option<String> {
    if !keyring_on {
        return None;
    }
    let starts_another_keyring = argv.iter().any(|word| {
        let base = word.rsplit('/').next().unwrap_or(word);
        matches!(base, "gnome-keyring-daemon" | "gnome-keyring")
    });
    starts_another_keyring.then(|| {
        format!(
            "the autostart entry `{name}` starts gnome-keyring, which would take org.freedesktop.secrets from Gnoblin's keyring; \
             remove the entry, or set `keyring {{ enabled false }}` to use gnome-keyring instead"
        )
    })
}

/// Keeps the value of `found`, or puts its problem in `problems`.
fn take<T>(found: Result<Option<T>, Problem>, problems: &mut Vec<Problem>) -> Option<T> {
    found.unwrap_or_else(|problem| {
        problems.push(problem);
        None
    })
}

/// The command of entry `node`, named `name`. `Ok(None)` for one that says `enable false`.
fn read(node: &Node, name: &str, keyring_on: bool) -> Result<Option<Vec<String>>, Vec<Problem>> {
    let mut problems = node.unknown_keys(KEYS);
    if !valid_name(name) {
        problems.push(node.problem(format!(
            "`{name}` is not an autostart entry name: use 1 to 64 letters, digits, `_` and `-`"
        )));
    }
    if !node.args().is_empty() {
        problems.push(node.problem(format!(
            "the autostart entry `{name}` takes its keys as properties or children, as in `{name} command=\"waybar\"`"
        )));
    }
    let enabled = match take(node.key("enable"), &mut problems).map(|key| key.bool()) {
        None => true,
        Some(Ok(enabled)) => enabled,
        Some(Err(problem)) => {
            problems.push(problem);
            true
        }
    };
    if let Some(key) = take(node.key("when"), &mut problems) {
        match key.string() {
            Ok(when) if when == "on_login" => {}
            Ok(other) => problems.push(key.problem(format!("`when` is on_login, not {other:?}"))),
            Err(problem) => problems.push(problem),
        }
    }
    let argv = match take(node.key("command"), &mut problems) {
        Some(key) => match key.words() {
            Ok(words) if !words[0].is_empty() => Some(words),
            Ok(_) => {
                problems.push(key.problem("the first word of `command` names the program to run, and is empty"));
                None
            }
            Err(problem) => {
                problems.push(problem);
                None
            }
        },
        None => {
            problems.push(node.problem(format!(
                "the autostart entry `{name}` runs nothing: add a `command`, such as `{name} command=\"waybar\"`"
            )));
            None
        }
    };
    if enabled
        && let Some(argv) = &argv
        && let Some(conflict) = keyring_conflict(keyring_on, name, argv)
    {
        problems.push(node.problem(conflict));
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(argv.filter(|_| enabled))
}

/// The entries of `block` that start, by name, with their commands. A mistake is logged and its entry left out.
fn entries(h: &Host, block: &Block, keyring_on: bool) -> BTreeMap<String, Vec<String>> {
    let mut wanted = BTreeMap::new();
    let mut names = BTreeSet::new();
    for node in block.nodes() {
        let name = node.name().to_owned();
        if !names.insert(name.clone()) {
            h.report_config(&node.problem(format!(
                "the autostart entry `{name}` is written twice; the first one is used"
            )));
            continue;
        }
        match read(node, &name, keyring_on) {
            Ok(Some(argv)) => {
                wanted.insert(name, argv);
            }
            Ok(None) => {}
            Err(problems) => {
                for problem in &problems {
                    h.report_config(problem);
                }
            }
        }
    }
    wanted
}

/// An entry waiting for the session's X server.
struct Held {
    argv: Vec<String>,
    /// When it starts without `DISPLAY` if the X server is still not ready.
    until: Instant,
}

/// The plugin's state, shared by its callbacks.
struct Autostart {
    model: Gnoblin,
    session: Option<Session>,
    /// Where the session's records are, or `None` for a compositor no guardian runs: then only `ran` keeps them.
    dir: Option<Dir>,
    /// The session's records, by entry name.
    ran: BTreeMap<String, Record>,
    /// The entries the block listed at the last reconcile, so an entry is logged as already run only when it is newly listed.
    listed: BTreeSet<String>,
    held: BTreeMap<String, Held>,
    /// Whether a look at the X server is due.
    polling: bool,
}

impl Autostart {
    fn status(&self) -> Option<SessionStatus> {
        self.session.as_ref()?.status().ok().flatten()
    }

    /// Starts the entries `block` lists that the session has not run, stops the ones it no longer lists.
    fn reconcile(&mut self, h: &Host, block: &Block) {
        let keyring_on = self.status().is_none_or(|status| status.keyring_enabled);
        let wanted = entries(h, block, keyring_on);
        // The records on disk are the session's: an earlier generation of this plugin may have written them.
        if let Some(dir) = &self.dir {
            self.ran.extend(dir.read());
        }
        let dropped: Vec<String> = self
            .ran
            .iter()
            .filter(|(name, record)| wanted.get(*name) != Some(&record.argv))
            .map(|(name, _)| name.clone())
            .collect();
        for name in dropped {
            let Some(record) = self.ran.remove(&name) else {
                continue;
            };
            if let Some(dir) = &self.dir {
                dir.remove(&name);
            }
            if let Some(group) = record.group.filter(|group| group.alive()) {
                stop(h, &name, group);
            }
        }
        self.held.retain(|name, held| wanted.get(name) == Some(&held.argv));
        let listed: BTreeSet<String> = wanted.keys().cloned().collect();
        let mut due = Vec::new();
        for (name, argv) in wanted {
            if let Some(record) = self.ran.get(&name) {
                if !self.listed.contains(&name) && !record.alive() {
                    let why = if record.group.is_some() {
                        "ran earlier in this session and has ended"
                    } else {
                        "was due to start earlier in this session, and the plugin stopped before it was seen running"
                    };
                    h.log(&format!(
                        "autostart: {name} {why}; it does not start again this session"
                    ));
                }
                continue;
            }
            if !self.held.contains_key(&name) {
                due.push((name, argv));
            }
        }
        self.listed = listed;
        let pending = self.status().is_some_and(|status| status.x11_pending);
        let until = Instant::now() + X11_WAIT;
        for (name, argv) in due {
            if pending {
                self.held.insert(name, Held { argv, until });
            } else {
                self.start(h, &name, argv);
            }
        }
    }

    /// Starts every waiting entry whose wait is over: the X server is ready or failed, or it has waited [`X11_WAIT`]. Whether
    /// another look is due.
    fn poll(&mut self, h: &Host) -> bool {
        let pending = self.status().is_some_and(|status| status.x11_pending);
        let now = Instant::now();
        let over: Vec<String> = self
            .held
            .iter()
            .filter(|(_, held)| !pending || now >= held.until)
            .map(|(name, _)| name.clone())
            .collect();
        for name in over {
            if let Some(held) = self.held.remove(&name) {
                if pending {
                    h.log_at(
                        LogLevel::Warn,
                        &format!(
                            "autostart: {name} starts without DISPLAY: the session's X server was not ready within {} s",
                            X11_WAIT.as_secs()
                        ),
                    );
                }
                self.start(h, &name, held.argv);
            }
        }
        !self.held.is_empty()
    }

    /// Starts entry `name`. Its record is written first, so the entry runs at most once in the session.
    fn start(&mut self, h: &Host, name: &str, argv: Vec<String>) {
        let mut record = Record { argv, group: None };
        if let Some(dir) = &self.dir
            && let Err(error) = dir.write(name, &record)
        {
            h.log_at(
                LogLevel::Warn,
                &format!(
                    "autostart: {name} is not recorded in {} ({error}); a later generation of the plugin starts it again",
                    dir.path().display()
                ),
            );
        }
        match self.model.spawn(&record.argv) {
            Ok(process) => {
                let pid = process
                    .pid()
                    .ok()
                    .and_then(|pid| u32::try_from(pid).ok())
                    .filter(|pid| *pid > 0);
                record.group = pid.and_then(Group::of);
                match pid {
                    Some(pid) => h.log(&format!("autostart: started {name} (pid {pid})")),
                    None => h.log(&format!("autostart: started {name}")),
                }
                if let Some(dir) = &self.dir
                    && record.group.is_some()
                {
                    let _ = dir.write(name, &record);
                }
            }
            Err(error) => h.log_at(
                LogLevel::Warn,
                &format!("autostart: {name} did not start ({}): {error}", record.argv[0]),
            ),
        }
        self.ran.insert(name.to_owned(), record);
    }
}

/// Stops the program of entry `name`, which the block no longer starts: `SIGTERM` to its group now, `SIGKILL` to what is left
/// [`KILL_GRACE_MS`] later.
fn stop(h: &Host, name: &str, group: Group) {
    h.log(&format!(
        "autostart: stopping {name}; the configuration no longer starts it"
    ));
    group.signal(Signal::TERM);
    let name = name.to_owned();
    let killed = h.after(KILL_GRACE_MS, move |h| {
        if group.alive() {
            h.log_at(
                LogLevel::Warn,
                &format!("autostart: {name} did not stop within {KILL_GRACE_MS} ms; killing it"),
            );
            group.signal(Signal::KILL);
        }
    });
    if killed.is_err() {
        group.signal(Signal::KILL);
    }
}

/// Looks at the X server for the waiting entries every [`X11_POLL_MS`] until none waits.
fn arm_poll(h: &Host, state: &Rc<RefCell<Autostart>>) {
    if std::mem::replace(&mut state.borrow_mut().polling, true) {
        return;
    }
    let again = Rc::clone(state);
    let armed = h.after(X11_POLL_MS, move |h| {
        again.borrow_mut().polling = false;
        let waiting = again.borrow_mut().poll(h);
        if waiting {
            arm_poll(h, &again);
        }
    });
    if armed.is_err() {
        state.borrow_mut().polling = false;
    }
}

/// Reconciles with `block`, and looks at the X server while an entry waits for it.
fn apply(h: &Host, state: &Rc<RefCell<Autostart>>, block: &Block) {
    state.borrow_mut().reconcile(h, block);
    if !state.borrow().held.is_empty() {
        arm_poll(h, state);
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let h = g.host();
    let block = g.config()?;
    let dir = Dir::of_session();
    if dir.is_none() {
        h.log("autostart: no session id (no guardian runs this compositor); the entries that ran are remembered in memory only");
    }
    let state = Rc::new(RefCell::new(Autostart {
        model: g.clone(),
        session: g.session().ok(),
        dir,
        ran: BTreeMap::new(),
        listed: BTreeSet::new(),
        held: BTreeMap::new(),
        polling: false,
    }));
    // Programs start from a callback and not from this function: a program the entry function starts belongs to the generation,
    // and a reload of the plugin's library would stop one the new generation does not start again.
    let first = Rc::clone(&state);
    h.after(0, move |h| apply(h, &first, &block))?;
    let changed = Rc::clone(&state);
    g.on_config(move |g, block| apply(g.host(), &changed, block))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{keyring_conflict, valid_name};

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    /// The failure this prevents: an autostart entry starts another keyring's daemon while Gnoblin's keyring is on. The daemon
    /// then registers org.freedesktop.secrets first, and apps that asked for a secret reach it instead of Gnoblin's.
    #[test]
    fn an_entry_that_starts_gnome_keyring_is_refused_while_the_keyring_is_on() {
        let problem = keyring_conflict(true, "keyring", &argv(&["gnome-keyring-daemon", "--start"])).expect("refused");
        assert!(problem.contains("`keyring`"), "names the entry: {problem}");
        assert!(problem.contains("enabled false"), "names the setting: {problem}");
    }

    #[test]
    fn a_full_path_or_a_wrapper_that_starts_gnome_keyring_is_refused_too() {
        assert!(keyring_conflict(true, "k", &argv(&["/usr/bin/gnome-keyring-daemon"])).is_some());
        assert!(keyring_conflict(true, "k", &argv(&["gnome-keyring"])).is_some());
        assert!(keyring_conflict(true, "k", &argv(&["dbus-run-session", "gnome-keyring-daemon"])).is_some());
    }

    #[test]
    fn gnome_keyring_is_allowed_when_gnoblin_keyring_is_off() {
        assert_eq!(
            keyring_conflict(false, "keyring", &argv(&["gnome-keyring-daemon", "--start"])),
            None,
            "the user chose another keyring, so its daemon may run"
        );
    }

    #[test]
    fn other_programs_and_near_names_are_not_refused() {
        assert_eq!(keyring_conflict(true, "bar", &argv(&["waybar"])), None);
        assert_eq!(keyring_conflict(true, "x", &argv(&["gnome-keyring-daemonx"])), None);
        assert_eq!(
            keyring_conflict(true, "x", &argv(&["/opt/gnome-keyring-tools/run"])),
            None
        );
    }

    #[test]
    fn entry_names_are_letters_digits_underscores_and_dashes() {
        assert!(valid_name("bar"));
        assert!(valid_name("wall-paper_2"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name(&"x".repeat(65)));
    }
}
