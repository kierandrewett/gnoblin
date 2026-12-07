//! The plugin's block of `config.kdl`: what opens the overview.
//!
//! ```kdl
//! overview {
//!     hot-corner "top-left"       // top-right, bottom-left, bottom-right, or "none"
//!     hot-corner-delay 150        // how long the pointer rests in the corner first, in milliseconds
//!     super-tap true              // pressing and letting go of Super on its own
//!     pinch-fingers 4             // a pinch in on the touchpad with this many fingers; false for none
//! }
//! ```
//!
//! Each key may be written as a property of the block too (`overview hot-corner="none"`). A key with a mistake is reported with its
//! place and keeps its default.

use gnoblin::config::{Block, Node, Problem};

/// The keys of the block.
const KEYS: &[&str] = &["hot-corner", "hot-corner-delay", "super-tap", "pinch-fingers"];

/// The corners a hot corner may be.
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];

/// What the block says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    /// The corner that opens the overview, or `None`.
    pub(crate) hot_corner: Option<String>,
    /// How long the pointer rests in the corner first, in milliseconds.
    pub(crate) hot_corner_delay: u32,
    /// Whether a tap of Super opens and closes the overview.
    pub(crate) super_tap: bool,
    /// The fingers of the touchpad pinch that opens it, or `None`.
    pub(crate) pinch_fingers: Option<u8>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hot_corner: Some("top-left".to_owned()),
            hot_corner_delay: 150,
            super_tap: true,
            pinch_fingers: Some(4),
        }
    }
}

/// The node `name` of `block`, its problem kept.
fn node<'a>(block: &'a Block, name: &str, problems: &mut Vec<Problem>) -> Option<&'a Node> {
    match block.get(name) {
        Ok(node) => node,
        Err(problem) => {
            problems.push(problem);
            None
        }
    }
}

/// The settings `block` gives, and a problem for each mistake; a key with a mistake keeps its default.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    if let Some(found) = node(block, "hot-corner", &mut problems) {
        match found.string() {
            Ok("none") => settings.hot_corner = None,
            Ok(corner) if CORNERS.contains(&corner) => settings.hot_corner = Some(corner.to_owned()),
            Ok(other) => problems.push(found.problem(format!(
                "`hot-corner` is top-left, top-right, bottom-left, bottom-right or none, not {other:?}"
            ))),
            Err(problem) => problems.push(problem),
        }
    }
    if let Some(found) = node(block, "hot-corner-delay", &mut problems) {
        match found.int() {
            Ok(ms) if (0..=2000).contains(&ms) => settings.hot_corner_delay = ms as u32,
            Ok(ms) => problems.push(found.problem(format!("`hot-corner-delay` is 0 to 2000 milliseconds, not {ms}"))),
            Err(problem) => problems.push(problem),
        }
    }
    if let Some(found) = node(block, "super-tap", &mut problems) {
        match found.bool() {
            Ok(on) => settings.super_tap = on,
            Err(problem) => problems.push(problem),
        }
    }
    if let Some(found) = node(block, "pinch-fingers", &mut problems) {
        match (found.arg(0).and_then(|value| value.as_bool()), found.int()) {
            (Some(false), _) => settings.pinch_fingers = None,
            (_, Ok(fingers)) if (2..=5).contains(&fingers) => settings.pinch_fingers = Some(fingers as u8),
            _ => problems.push(found.problem("`pinch-fingers` is a finger count from 2 to 5, or false for no pinch")),
        }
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
            "overview-{}-{:x}",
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
            .find(|section| section.name == "overview")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_opens_by_the_top_left_corner_super_and_a_four_finger_pinch() {
        let (settings, problems) = read_text("");
        assert!(problems.is_empty());
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.hot_corner.as_deref(), Some("top-left"));
        assert_eq!(settings.pinch_fingers, Some(4));
    }

    #[test]
    fn the_block_sets_each_way_in() {
        let (settings, problems) = read_text(
            "overview {\n    hot-corner \"bottom-right\"\n    hot-corner-delay 0\n    super-tap false\n    pinch-fingers 3\n}\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.hot_corner.as_deref(), Some("bottom-right"));
        assert_eq!(settings.hot_corner_delay, 0);
        assert!(!settings.super_tap);
        assert_eq!(settings.pinch_fingers, Some(3));
    }

    #[test]
    fn none_and_false_turn_a_way_in_off() {
        let (settings, problems) = read_text("overview hot-corner=\"none\" pinch-fingers=false\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.hot_corner, None);
        assert_eq!(settings.pinch_fingers, None);
    }

    #[test]
    fn a_mistake_is_reported_with_its_line_and_keeps_the_default() {
        let (settings, problems) = read_text(
            "overview {\n    hot-corner \"middle\"\n    hot-corner-delay 5000\n    pinch-fingers 9\n    expo true\n}\n",
        );
        assert_eq!(settings, Settings::default());
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(":2:") && problem.contains("\"middle\""))
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(":3:") && problem.contains("0 to 2000"))
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains(":4:") && problem.contains("2 to 5"))
        );
        assert!(problems.iter().any(|problem| problem.contains("expo")));
    }
}
