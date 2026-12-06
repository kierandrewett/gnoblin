//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`): how long the session may go without input before it is
//! locked and before the monitors are switched off. A key the block leaves out is off, and so is a key with a mistake or one
//! written twice in one place, which is reported with its place.

use gnoblin::config::{Block, Node, Problem};

/// Every key of the block.
const KEYS: &[&str] = &["lock-after", "blank-after"];

/// The longest time a key takes, in seconds: a day, the longest idle watch the core keeps.
const MAX_SECONDS: f64 = 86_400.0;

/// What the block says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    /// `lock-after`: the seconds without input after which the session is locked.
    pub(crate) lock_after: Option<f64>,
    /// `blank-after`: the seconds without input after which every monitor is switched off, until the next input.
    pub(crate) blank_after: Option<f64>,
}

/// The settings `block` says, and a problem for each mistake in it. A key written twice in one file (`Block::get`) is a problem
/// and leaves its timer off; a later file that writes it again replaces it.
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

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("idle-{}-{}", std::process::id(), text.len()));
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
    fn no_block_sets_no_timer() {
        let (settings, problems) = read_text("idle true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn both_keys_are_read_in_seconds() {
        let (settings, problems) = read_text("idle {\n    lock-after 300\n    blank-after 90.5\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings,
            Settings {
                lock_after: Some(300.0),
                blank_after: Some(90.5),
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_at_its_line_and_leaves_that_timer_off() {
        let (settings, problems) =
            read_text("idle {\n    lock-after 0\n    blank-after \"soon\"\n    suspend-after 10\n}\n");
        assert_eq!(problems.len(), 3, "{problems:?}");
        for (line, text) in [
            (
                2,
                "`lock-after` takes a number of seconds above 0 and at most 86400, got 0",
            ),
            (3, "a number"),
            (4, "suspend-after"),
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
    fn a_key_written_twice_in_one_file_is_reported_with_both_lines_and_leaves_that_timer_off() {
        let (settings, problems) = read_text("idle {\n    lock-after 300\n    blank-after 60\n    lock-after 600\n}\n");
        assert_eq!(
            problems,
            [
                "config.kdl:4: `lock-after` of this plugin's section is written twice, at config.kdl:2 and config.kdl:4; write it once"
            ]
        );
        assert_eq!(
            settings,
            Settings {
                lock_after: None,
                blank_after: Some(60.0),
            }
        );
    }
}
