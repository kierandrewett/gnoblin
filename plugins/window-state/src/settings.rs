//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`), read into std's window management settings: the focus
//! settings (`focus_policy.settings`), the edge tiling of drags, the motion of maximise and the titlebar clicks (`window_state`). A key the block leaves out has its
//! documented default (`docs/guides/window-management.md`), and so does a key with a mistake or one written twice in one place,
//! which is reported with its place.

use gnoblin::config::{Block, Node, Problem};
use gnoblin::stdlib::{FocusMode, FocusSettings, MotionEasing, NewWindowPolicy, TitlebarAction};

/// Every key of the block.
pub(crate) const KEYS: &[&str] = &[
    "focus-mode",
    "focus-new-windows",
    "focus-change-on-pointer-rest",
    "raise-on-click",
    "auto-raise",
    "auto-raise-delay",
    "action-double-click-titlebar",
    "action-middle-click-titlebar",
    "action-right-click-titlebar",
    "edge-tiling",
    "maximize-motion",
    "maximize-duration",
    "maximize-easing",
    "minimize-duration",
    "minimize-easing",
];

/// The longest `auto-raise-delay`, in milliseconds.
const MAX_AUTO_RAISE_DELAY: i64 = 10_000;

/// The words of `focus-mode`, in the order of [`focus_mode`].
const FOCUS_MODES: [&str; 3] = ["click", "hover", "hover-strict"];

/// The words of a titlebar action, in the order of [`titlebar_action`].
const TITLEBAR_ACTIONS: [&str; 7] = [
    "toggle-maximize",
    "toggle-maximize-horizontally",
    "toggle-maximize-vertically",
    "minimize",
    "lower",
    "menu",
    "none",
];

/// The words of `maximize-easing`, in the order of [`motion_easing`].
const MOTION_EASINGS: [&str; 4] = ["linear", "ease-out-quad", "ease-out-cubic", "ease-out-expo"];

/// What the block says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    /// `focus-mode`, `focus-new-windows`, `focus-change-on-pointer-rest`, `raise-on-click`, `auto-raise` and `auto-raise-delay`.
    pub(crate) focus: FocusSettings,
    /// `edge-tiling`.
    pub(crate) edge_tiling: bool,
    /// `maximize-motion`.
    pub(crate) maximize_motion: bool,
    /// `maximize-duration`, in milliseconds.
    pub(crate) maximize_duration: f64,
    /// `maximize-easing`.
    pub(crate) maximize_easing: MotionEasing,
    /// `minimize-duration`, in milliseconds: none says the motion of `maximize-duration`.
    pub(crate) minimize_duration: Option<f64>,
    /// `minimize-easing`: none says the curve of `maximize-easing`.
    pub(crate) minimize_easing: Option<MotionEasing>,
    /// `action-double-click-titlebar`.
    pub(crate) double_click: TitlebarAction,
    /// `action-middle-click-titlebar`.
    pub(crate) middle_click: TitlebarAction,
    /// `action-right-click-titlebar`.
    pub(crate) right_click: TitlebarAction,
}

impl Default for Settings {
    /// The documented defaults.
    fn default() -> Settings {
        Settings {
            focus: FocusSettings {
                mode: FocusMode::Click,
                new_windows: NewWindowPolicy::Prevent,
                raise_on_click: true,
                auto_raise: false,
                auto_raise_delay: 500.0,
                change_on_pointer_rest: false,
            },
            edge_tiling: true,
            maximize_motion: false,
            maximize_duration: 250.0,
            maximize_easing: MotionEasing::EaseOutCubic,
            minimize_duration: None,
            minimize_easing: None,
            double_click: TitlebarAction::ToggleMaximize,
            middle_click: TitlebarAction::Lower,
            right_click: TitlebarAction::Menu,
        }
    }
}

/// The settings `block` says, and a problem for each mistake in it. A key written twice in one file (`Block::get`) is a problem
/// and keeps its default; a later file that writes it again replaces it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    for name in KEYS {
        let applied = block
            .get(name)
            .and_then(|found| found.map_or(Ok(()), |node| apply(&mut settings, node)));
        if let Err(problem) = applied {
            problems.push(problem);
        }
    }
    (settings, problems)
}

/// Sets what the key `node` says. An unknown key is left alone: [`read`] reports it.
fn apply(settings: &mut Settings, node: &Node) -> Result<(), Problem> {
    match node.name() {
        "focus-mode" => settings.focus.mode = focus_mode(choice(node, &FOCUS_MODES)?),
        "focus-new-windows" => {
            settings.focus.new_windows = if choice(node, &["allow", "prevent"])? == 0 {
                NewWindowPolicy::Allow
            } else {
                NewWindowPolicy::Prevent
            };
        }
        "focus-change-on-pointer-rest" => settings.focus.change_on_pointer_rest = node.bool()?,
        "raise-on-click" => settings.focus.raise_on_click = node.bool()?,
        "auto-raise" => settings.focus.auto_raise = node.bool()?,
        "auto-raise-delay" => {
            let delay = node.int()?;
            if !(0..=MAX_AUTO_RAISE_DELAY).contains(&delay) {
                return Err(node.problem(format!(
                    "`auto-raise-delay` takes a number of milliseconds from 0 to {MAX_AUTO_RAISE_DELAY}, got {delay}"
                )));
            }
            settings.focus.auto_raise_delay = delay as f64;
        }
        "action-double-click-titlebar" => settings.double_click = titlebar_action(choice(node, &TITLEBAR_ACTIONS)?),
        "action-middle-click-titlebar" => settings.middle_click = titlebar_action(choice(node, &TITLEBAR_ACTIONS)?),
        "action-right-click-titlebar" => settings.right_click = titlebar_action(choice(node, &TITLEBAR_ACTIONS)?),
        "edge-tiling" => settings.edge_tiling = node.bool()?,
        "maximize-motion" => settings.maximize_motion = node.bool()?,
        // Whether it is a duration the library takes is the library's to say (`window_state.maximise_duration`): one range for
        // every caller, and `configure` reports its refusal at this key's line.
        "maximize-duration" => settings.maximize_duration = node.int()? as f64,
        "maximize-easing" => settings.maximize_easing = motion_easing(choice(node, &MOTION_EASINGS)?),
        "minimize-duration" => settings.minimize_duration = Some(node.int()? as f64),
        "minimize-easing" => settings.minimize_easing = Some(motion_easing(choice(node, &MOTION_EASINGS)?)),
        _ => {}
    }
    Ok(())
}

/// The place in `words` of the one string `node` holds.
fn choice(node: &Node, words: &[&str]) -> Result<usize, Problem> {
    let word = node.string()?;
    words.iter().position(|known| *known == word).ok_or_else(|| {
        node.problem(format!(
            "`{}` takes one of {}, got \"{word}\"",
            node.name(),
            words.join(", ")
        ))
    })
}

/// The library's focus mode for a word of [`FOCUS_MODES`]: `hover` is std's `sloppy` and `hover-strict` its `follow-mouse`.
fn focus_mode(index: usize) -> FocusMode {
    match index {
        0 => FocusMode::Click,
        1 => FocusMode::Sloppy,
        _ => FocusMode::FollowMouse,
    }
}

/// The action for a word of [`TITLEBAR_ACTIONS`].
fn titlebar_action(index: usize) -> TitlebarAction {
    match index {
        0 => TitlebarAction::ToggleMaximize,
        1 => TitlebarAction::ToggleMaximizeHorizontally,
        2 => TitlebarAction::ToggleMaximizeVertically,
        3 => TitlebarAction::Minimize,
        4 => TitlebarAction::Lower,
        5 => TitlebarAction::Menu,
        _ => TitlebarAction::None,
    }
}

/// The curve for a word of [`MOTION_EASINGS`].
fn motion_easing(index: usize) -> MotionEasing {
    match index {
        0 => MotionEasing::Linear,
        1 => MotionEasing::EaseOutQuad,
        2 => MotionEasing::EaseOutCubic,
        _ => MotionEasing::EaseOutExpo,
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin. Each call
    /// reads from a directory of its own, so tests that run in parallel never share or remove one another's file.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("window-state-{}-{n}", std::process::id()));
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
            .find(|section| section.name == "window-state")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_is_the_documented_defaults() {
        let (settings, problems) = read_text("window-state true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.focus.mode, FocusMode::Click);
        assert!(settings.edge_tiling);
        assert!(
            !settings.maximize_motion,
            "maximise and unmaximise land at once unless asked"
        );
        assert_eq!(settings.right_click, TitlebarAction::Menu);
    }

    #[test]
    fn every_key_is_read() {
        let (settings, problems) = read_text(
            r#"window-state {
    focus-mode "hover-strict"
    focus-new-windows "allow"
    focus-change-on-pointer-rest true
    raise-on-click false
    auto-raise true
    auto-raise-delay 250
    action-double-click-titlebar "minimize"
    action-middle-click-titlebar "none"
    action-right-click-titlebar "toggle-maximize-vertically"
    edge-tiling false
    maximize-motion true
}
"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings,
            Settings {
                focus: FocusSettings {
                    mode: FocusMode::FollowMouse,
                    new_windows: NewWindowPolicy::Allow,
                    raise_on_click: false,
                    auto_raise: true,
                    auto_raise_delay: 250.0,
                    change_on_pointer_rest: true,
                },
                edge_tiling: false,
                maximize_motion: true,
                maximize_duration: 250.0,
                maximize_easing: MotionEasing::EaseOutCubic,
                minimize_duration: None,
                minimize_easing: None,
                double_click: TitlebarAction::Minimize,
                middle_click: TitlebarAction::None,
                right_click: TitlebarAction::ToggleMaximizeVertically,
            }
        );
    }

    #[test]
    fn the_motion_takes_a_duration_and_a_curve() {
        let (settings, problems) = read_text(
            "window-state {\n    maximize-motion true\n    maximize-duration 400\n    maximize-easing \"ease-out-quad\"\n}\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert!((settings.maximize_duration - 400.0).abs() < f64::EPSILON);
        assert_eq!(settings.maximize_easing, MotionEasing::EaseOutQuad);
        let (settings, problems) =
            read_text("window-state {\n    minimize-duration 400\n    minimize-easing \"ease-out-expo\"\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.minimize_duration, Some(400.0));
        assert_eq!(settings.minimize_easing, Some(MotionEasing::EaseOutExpo));
        for (word, curve) in [
            ("linear", MotionEasing::Linear),
            ("ease-out-cubic", MotionEasing::EaseOutCubic),
            ("ease-out-expo", MotionEasing::EaseOutExpo),
        ] {
            let (settings, problems) = read_text(&format!("window-state {{\n    maximize-easing \"{word}\"\n}}\n"));
            assert!(problems.is_empty(), "{word}: {problems:?}");
            assert_eq!(settings.maximize_easing, curve);
        }
    }

    #[test]
    fn a_mistake_in_the_curve_keeps_the_default_and_is_reported_at_its_line() {
        let (settings, problems) =
            read_text("window-state {\n    maximize-easing \"bounce\"\n    maximize-motion true\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems.iter().any(|problem| problem.contains("config.kdl:2")
                && problem
                    .contains("takes one of linear, ease-out-quad, ease-out-cubic, ease-out-expo, got \"bounce\"")),
            "{problems:?}"
        );
        assert_eq!(settings.maximize_easing, MotionEasing::EaseOutCubic);
        assert!(settings.maximize_motion, "the keys without a mistake still apply");
    }

    #[test]
    fn the_range_of_the_duration_is_the_librarys_to_say_so_any_whole_number_is_passed_on() {
        for (text, wanted) in [("0", 0.0), ("1", 1.0), ("10000", 10_000.0), ("20000", 20_000.0)] {
            let (settings, problems) = read_text(&format!("window-state {{\n    maximize-duration {text}\n}}\n"));
            assert!(problems.is_empty(), "{text}: {problems:?}");
            assert!((settings.maximize_duration - wanted).abs() < f64::EPSILON, "{text}");
        }
        let (settings, problems) = read_text("window-state {\n    maximize-duration \"slow\"\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("config.kdl:2"), "{problems:?}");
        assert!(
            (settings.maximize_duration - 250.0).abs() < f64::EPSILON,
            "a word is no duration"
        );
    }

    #[test]
    fn the_old_drag_constraint_key_is_an_unknown_one_now_that_safe_areas_holds_windows_inside() {
        let (settings, problems) = read_text("window-state {\n    constrain-drag-to-work-area false\n}\n");
        assert_eq!(settings, Settings::default());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("constrain-drag-to-work-area"), "{problems:?}");
    }

    #[test]
    fn hover_is_the_librarys_sloppy_focus() {
        let (settings, _) = read_text("window-state {\n    focus-mode \"hover\"\n}\n");
        assert_eq!(settings.focus.mode, FocusMode::Sloppy);
    }

    #[test]
    fn a_mistake_is_reported_at_its_line_and_that_key_keeps_its_default() {
        let (settings, problems) = read_text(
            "window-state {\n    focus-mode \"sloppy\"\n    edge-tiling \"yes\"\n    auto-raise-delay 20000\n    raise-on-click false\n    snap true\n}\n",
        );
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(
            problems.iter().any(|problem| problem.contains("config.kdl:2")
                && problem.contains("`focus-mode` takes one of click, hover, hover-strict, got \"sloppy\"")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|problem| problem.contains("config.kdl:3")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("config.kdl:4") && problem.contains("from 0 to 10000, got 20000")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("config.kdl:6") && problem.contains("snap")),
            "{problems:?}"
        );
        assert_eq!(settings.focus.mode, FocusMode::Click);
        assert!(settings.edge_tiling);
        assert!((settings.focus.auto_raise_delay - 500.0).abs() < f64::EPSILON);
        assert!(!settings.focus.raise_on_click, "the keys without a mistake still apply");
    }

    #[test]
    fn a_key_written_twice_in_one_file_is_reported_with_both_lines_and_keeps_its_default() {
        let (settings, problems) = read_text(
            "window-state {\n    focus-mode \"hover\"\n    raise-on-click false\n    focus-mode \"hover\"\n}\n",
        );
        assert_eq!(
            problems,
            [
                "config.kdl:4: `focus-mode` of this plugin's section is written twice, at config.kdl:2 and config.kdl:4; write it once"
            ]
        );
        assert_eq!(settings.focus.mode, FocusMode::Click);
        assert!(!settings.focus.raise_on_click);
    }
}
