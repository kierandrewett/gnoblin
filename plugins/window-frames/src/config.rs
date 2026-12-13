//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`): how far the resize handles reach outside a window's edges.
//!
//! ```kdl
//! window-frames {
//!     resize-reach 20     // logical pixels outside each edge and corner that start a resize, 1 to 64
//! }
//! ```
//!
//! The key may be written as a property of the block too (`window-frames resize-reach=12`). A key with a mistake is reported with
//! its place and keeps its default.

use gnoblin::config::{Block, Problem};

/// The keys of the block.
const KEYS: &[&str] = &["resize-reach"];

/// The reach the handles may be given, in logical pixels.
const REACH: std::ops::RangeInclusive<i64> = 1..=64;

/// What the block says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    /// How far the resize handles reach outside a window's edges, in logical pixels.
    pub(crate) resize_reach: f64,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { resize_reach: 20.0 }
    }
}

/// The settings `block` gives, and a problem for each mistake; a key with a mistake keeps its default.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    match block.get("resize-reach") {
        Ok(Some(found)) => match found.int() {
            Ok(pixels) if REACH.contains(&pixels) => settings.resize_reach = pixels as f64,
            Ok(pixels) => {
                problems.push(found.problem(format!("`resize-reach` is 1 to 64 logical pixels, not {pixels}")))
            }
            Err(problem) => problems.push(problem),
        },
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    (settings, problems)
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        let dir = std::env::temp_dir().join(format!(
            "window-frames-{}-{:x}",
            std::process::id(),
            text.bytes()
                .fold(0u64, |hash, byte| hash.wrapping_mul(31).wrapping_add(u64::from(byte)))
        ));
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
            .find(|section| section.name == "window-frames")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_reaches_20_pixels() {
        let (settings, problems) = read_text("");
        assert!(problems.is_empty());
        assert_eq!(settings.resize_reach, 20.0);
    }

    #[test]
    fn the_block_and_a_property_set_the_reach() {
        let (settings, problems) = read_text("window-frames {\n    resize-reach 6\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.resize_reach, 6.0);
        let (settings, problems) = read_text("window-frames resize-reach=64\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.resize_reach, 64.0);
    }

    #[test]
    fn a_mistake_is_reported_with_its_line_and_keeps_the_default() {
        for text in [
            "window-frames {\n    resize-reach -4\n}\n",
            "window-frames {\n    resize-reach 500\n}\n",
            "window-frames {\n    resize-reach \"wide\"\n}\n",
        ] {
            let (settings, problems) = read_text(text);
            assert_eq!(settings, Settings::default(), "{text}");
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].contains(":2:"), "{problems:?}");
        }
        let (settings, problems) = read_text("window-frames {\n    reach 10\n}\n");
        assert_eq!(settings, Settings::default());
        assert!(problems.len() == 1 && problems[0].contains("reach"), "{problems:?}");
    }
}
