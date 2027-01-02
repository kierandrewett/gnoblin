//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`): how long the session may go without input before it is
//! locked and before the monitors are switched off, and whether the session locks before the machine sleeps and when logind
//! asks. A timer the block leaves out is off, and so is a timer with a mistake or one written twice in one place. A switch the
//! block leaves out is on, and so is a switch with a mistake or one written twice: an unlocked machine going to sleep is the
//! failure the switches guard against. Every mistake is reported with its place.

use gnoblin::config::{Block, Node, Problem};

/// Every key of the block.
const KEYS: &[&str] = &["lock-after", "blank-after", "lock-before-sleep", "lock-on-request"];

/// The longest time a key takes, in seconds: a day, the longest idle watch the core keeps.
const MAX_SECONDS: f64 = 86_400.0;

/// What the block says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    /// `lock-after`: the seconds without input after which the session is locked.
    pub(crate) lock_after: Option<f64>,
    /// `blank-after`: the seconds without input after which every monitor is switched off, until the next input.
    pub(crate) blank_after: Option<f64>,
    /// `lock-before-sleep`: whether the session locks before the machine sleeps, and the sleep waits for the lock.
    pub(crate) lock_before_sleep: bool,
    /// `lock-on-request`: whether the session locks when logind asks for it (`loginctl lock-session`).
    pub(crate) lock_on_request: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            lock_after: None,
            blank_after: None,
            lock_before_sleep: true,
            lock_on_request: true,
        }
    }
}

/// The settings `block` says, and a problem for each mistake in it. A key written twice in one file (`Block::get`) is a problem
/// and leaves that key at its default; a later file that writes it again replaces it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    for (name, slot) in [
        ("lock-after", &mut settings.lock_after),
        ("blank-after", &mut settings.blank_after),
    ] {
        match block.get(name).and_then(|found| found.map(seconds).transpose()) {
            Ok(value) => *slot = value,
            Err(problem) => problems.push(problem),
        }
    }
    for (name, slot) in [
        ("lock-before-sleep", &mut settings.lock_before_sleep),
        ("lock-on-request", &mut settings.lock_on_request),
    ] {
        match block.get(name).and_then(|found| found.map(Node::bool).transpose()) {
            Ok(Some(value)) => *slot = value,
            Ok(None) => {}
            Err(problem) => problems.push(problem),
        }
    }
    (settings, problems)
}

/// The number of seconds `node` holds: more than 0, at most [`MAX_SECONDS`].
fn seconds(node: &Node) -> Result<f64, Problem> {
    let value = node.float()?;
    if value > 0.0 && value <= MAX_SECONDS {
        Ok(value)
    } else {
        Err(node.problem(format!(
            "`{}` takes a number of seconds above 0 and at most {MAX_SECONDS}, got {value}",
            node.name()
        )))
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin. Each call reads
    /// from a directory of its own, so tests that run in parallel never share or remove one another's file.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("idle-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads: {found:?}");
        let block = sections
            .iter()
            .find(|section| section.name == "idle")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_sets_no_timer_and_locks_before_sleep_and_on_request() {
        let (settings, problems) = read_text("idle true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings, Settings::default());
        assert!(settings.lock_before_sleep && settings.lock_on_request);
    }

    #[test]
    fn every_key_is_read() {
        let (settings, problems) = read_text(
            "idle {\n    lock-after 300\n    blank-after 90.5\n    lock-before-sleep false\n    lock-on-request false\n}\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings,
            Settings {
                lock_after: Some(300.0),
                blank_after: Some(90.5),
                lock_before_sleep: false,
                lock_on_request: false,
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_at_its_line_and_leaves_that_key_at_its_default() {
        let (settings, problems) = read_text(
            "idle {\n    lock-after 0\n    blank-after \"soon\"\n    suspend-after 10\n    lock-before-sleep \"no\"\n    lock-on-request 0\n}\n",
        );
        assert_eq!(problems.len(), 5, "{problems:?}");
        for (line, text) in [
            (
                2,
                "`lock-after` takes a number of seconds above 0 and at most 86400, got 0",
            ),
            (3, "a number"),
            (4, "suspend-after"),
            (5, "true or false"),
            (6, "true or false"),
        ] {
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains(&format!("config.kdl:{line}")) && problem.contains(text)),
                "line {line}: {problems:?}"
            );
        }
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn a_key_written_twice_in_one_file_is_reported_with_both_lines_and_leaves_that_key_at_its_default() {
        let (settings, problems) = read_text(
            "idle {\n    lock-after 300\n    blank-after 60\n    lock-after 600\n    lock-before-sleep false\n    lock-before-sleep false\n}\n",
        );
        assert_eq!(
            problems,
            [
                "config.kdl:4: `lock-after` of this plugin's section is written twice, at config.kdl:2 and config.kdl:4; write it once",
                "config.kdl:6: `lock-before-sleep` of this plugin's section is written twice, at config.kdl:5 and config.kdl:6; write it once"
            ]
        );
        assert_eq!(
            settings,
            Settings {
                lock_after: None,
                blank_after: Some(60.0),
                lock_before_sleep: true,
                lock_on_request: true,
            }
        );
    }
}
