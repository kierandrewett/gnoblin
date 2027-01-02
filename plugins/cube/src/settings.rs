//! The plugin's block of `config.kdl`: how the cube looks and settles. A key the block leaves out keeps its default, and so
//! does a key with a mistake, which is reported with its place.

use gnoblin::config::{Block, Node, Problem};

/// Every key of the block.
const KEYS: &[&str] = &["fov", "duration", "depth"];

/// The range each key takes.
const FOV: (f64, f64) = (10.0, 150.0);
const DURATION: (f64, f64) = (0.0, 5000.0);
const DEPTH: (f64, f64) = (0.0, 4.0);

/// What the block says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    /// The vertical field of view of the cube's camera, in degrees.
    pub(crate) fov: f64,
    /// How long the cube takes to settle on a face after the button is let go, in milliseconds; 0 settles at once.
    pub(crate) duration: f64,
    /// How far the cube moves away while it turns, in output widths.
    pub(crate) depth: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            fov: 50.0,
            duration: 300.0,
            depth: 0.4,
        }
    }
}

/// What `block` says, and a problem for each mistake in it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    for (name, range, slot) in [
        ("fov", FOV, &mut settings.fov),
        ("duration", DURATION, &mut settings.duration),
        ("depth", DEPTH, &mut settings.depth),
    ] {
        match block
            .get(name)
            .and_then(|found| found.map(|node| within(node, range)).transpose())
        {
            Ok(Some(value)) => *slot = value,
            Ok(None) => {}
            Err(problem) => problems.push(problem),
        }
    }
    (settings, problems)
}

/// The number `node` holds, from `min` to `max`.
fn within(node: &Node, (min, max): (f64, f64)) -> Result<f64, Problem> {
    let value = node.float()?;
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(node.problem(format!(
            "`{}` takes a number from {min} to {max}, got {value}",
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
        let dir = std::env::temp_dir().join(format!("cube-{}-{n}", std::process::id()));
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
            .find(|section| section.name == "cube")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_keys_keep_the_defaults() {
        let (settings, problems) = read_text("cube true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn each_key_sets_its_setting() {
        let (settings, problems) = read_text("cube {\n    fov 70\n    duration 0\n    depth 1.5\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings,
            Settings {
                fov: 70.0,
                duration: 0.0,
                depth: 1.5
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_and_keeps_the_default() {
        let (settings, problems) = read_text("cube {\n    fov 200\n    spin 3\n}\n");
        assert_eq!(settings, Settings::default());
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("`fov` takes a number from 10 to 150, got 200")),
            "{problems:?}"
        );
        assert!(problems.iter().any(|problem| problem.contains("spin")), "{problems:?}");
    }
}
