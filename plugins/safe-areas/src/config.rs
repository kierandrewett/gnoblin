//! The plugin's block of `config.kdl`. A key the block leaves out has its default, and so does a key with a mistake, which is
//! reported with its place. Every key can be written in an `output "NAME" { ... }` block too, which overrides it for that monitor.

use gnoblin::config::{Block, Node, Problem};

/// Every key of the block.
pub(crate) const KEYS: &[&str] = &["layer-shell", "bar-insets", "margin", "keep-inside", "output"];

/// The keys an `output` block may override.
const OUTPUT_KEYS: &[&str] = &["layer-shell", "bar-insets", "margin", "keep-inside"];

/// The keys of a `keep-inside` block.
pub(crate) const KEEP_KEYS: &[&str] = &["drag", "keyboard", "new-windows", "area-change", "output-removed"];

/// The sides of a `margin`.
const SIDES: &[&str] = &["top", "right", "bottom", "left"];

/// Room kept free on each side of an output, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Margin {
    pub(crate) top: f64,
    pub(crate) right: f64,
    pub(crate) bottom: f64,
    pub(crate) left: f64,
}

impl Margin {
    pub(crate) const ZERO: Margin = Margin {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };
}

/// What keeps a window's whole frame inside the area, one switch for each way a window gets outside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Keep {
    /// `drag`: a pointer drag and a drag a window's own request starts are held inside as they happen.
    pub(crate) drag: bool,
    /// `keyboard`: the keyboard move mode is held inside.
    pub(crate) keyboard: bool,
    /// `new-windows`: a window that opens outside is moved in, and made smaller when larger than the area.
    pub(crate) new_windows: bool,
    /// `area-change`: floating windows are fitted again when the area changes.
    pub(crate) area_change: bool,
    /// `output-removed`: the windows of an unplugged monitor are fitted to one that remains.
    pub(crate) output_removed: bool,
}

impl Default for Keep {
    fn default() -> Keep {
        Keep::all(true)
    }
}

impl Keep {
    /// Every way switched on or off together (`keep-inside true`, `keep-inside false`).
    fn all(on: bool) -> Keep {
        Keep {
            drag: on,
            keyboard: on,
            new_windows: on,
            area_change: on,
            output_removed: on,
        }
    }
}

/// What the plugin does on one output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rules {
    /// `layer-shell`: the strips layer surfaces reserve are taken off the output.
    pub(crate) layer_shell: bool,
    /// `bar-insets`: the room plugins reserve for their own bars is taken off the output.
    pub(crate) bar_insets: bool,
    /// `margin`: extra room kept free.
    pub(crate) margin: Margin,
    /// `keep-inside`.
    pub(crate) keep: Keep,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            layer_shell: true,
            bar_insets: true,
            margin: Margin::ZERO,
            keep: Keep::default(),
        }
    }
}

/// The keys of a `keep-inside` that a block wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeepOverrides {
    drag: Option<bool>,
    keyboard: Option<bool>,
    new_windows: Option<bool>,
    area_change: Option<bool>,
    output_removed: Option<bool>,
}

impl KeepOverrides {
    fn applied_to(&self, keep: Keep) -> Keep {
        Keep {
            drag: self.drag.unwrap_or(keep.drag),
            keyboard: self.keyboard.unwrap_or(keep.keyboard),
            new_windows: self.new_windows.unwrap_or(keep.new_windows),
            area_change: self.area_change.unwrap_or(keep.area_change),
            output_removed: self.output_removed.unwrap_or(keep.output_removed),
        }
    }
}

/// The keys a block (the section, or an `output` block) wrote: each one it leaves out keeps the value outside it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Overrides {
    layer_shell: Option<bool>,
    bar_insets: Option<bool>,
    margin: Option<Margin>,
    keep: KeepOverrides,
}

impl Overrides {
    fn applied_to(&self, rules: Rules) -> Rules {
        Rules {
            layer_shell: self.layer_shell.unwrap_or(rules.layer_shell),
            bar_insets: self.bar_insets.unwrap_or(rules.bar_insets),
            margin: self.margin.unwrap_or(rules.margin),
            keep: self.keep.applied_to(rules.keep),
        }
    }
}

/// What the block says.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    base: Overrides,
    outputs: Vec<(String, Overrides)>,
}

impl Settings {
    /// The rules for the output with this connector name: the block's, with what each `output` block for it overrides, in order.
    pub(crate) fn rules_for(&self, connector: &str) -> Rules {
        let mut rules = self.base.applied_to(Rules::default());
        for (_, found) in self.outputs.iter().filter(|(name, _)| name == connector) {
            rules = found.applied_to(rules);
        }
        rules
    }
}

/// The settings `block` says, and a problem for each mistake in it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings {
        base: overrides(|name| block.get(name), &mut problems),
        outputs: Vec::new(),
    };
    for node in block.all("output") {
        let name = match (node.args(), node.props().is_empty()) {
            ([name], true) => name.as_str().map(str::to_owned),
            _ => None,
        };
        let Some(name) = name else {
            problems.push(node.problem("`output` takes the connector's name as a string (`output \"DP-1\" { ... }`)"));
            continue;
        };
        problems.extend(node.unknown(OUTPUT_KEYS));
        let found = overrides(|key| node.child(key), &mut problems);
        settings.outputs.push((name, found));
    }
    (settings, problems)
}

/// One boolean key, read through `get`: a mistake goes to `problems` and leaves the key unset.
fn flag<'n>(
    get: &impl Fn(&str) -> Result<Option<&'n Node>, Problem>,
    key: &str,
    problems: &mut Vec<Problem>,
) -> Option<bool> {
    match get(key) {
        Ok(Some(node)) => match node.bool() {
            Ok(on) => Some(on),
            Err(problem) => {
                problems.push(problem);
                None
            }
        },
        Ok(None) => None,
        Err(problem) => {
            problems.push(problem);
            None
        }
    }
}

/// The keys, read through `get`; each mistake goes to `problems` and leaves its key unset.
fn overrides<'n>(get: impl Fn(&str) -> Result<Option<&'n Node>, Problem>, problems: &mut Vec<Problem>) -> Overrides {
    let mut found = Overrides {
        layer_shell: flag(&get, "layer-shell", problems),
        bar_insets: flag(&get, "bar-insets", problems),
        ..Overrides::default()
    };
    match get("margin") {
        Ok(Some(node)) => match margin(node) {
            Ok(margin) => found.margin = Some(margin),
            Err(problem) => problems.push(problem),
        },
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    match get("keep-inside") {
        Ok(Some(node)) => found.keep = keep(node, problems),
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    found
}

/// A `keep-inside`: `keep-inside false` for none of the ways, or a block of the ways.
fn keep(node: &Node, problems: &mut Vec<Problem>) -> KeepOverrides {
    if !node.has_block() {
        return match node.bool() {
            Ok(on) => KeepOverrides {
                drag: Some(on),
                keyboard: Some(on),
                new_windows: Some(on),
                area_change: Some(on),
                output_removed: Some(on),
            },
            Err(_) => {
                problems.push(node.problem("`keep-inside` takes `true`, `false` or a block of keys"));
                KeepOverrides::default()
            }
        };
    }
    problems.extend(node.unknown(KEEP_KEYS));
    let get = |key: &str| node.child(key);
    KeepOverrides {
        drag: flag(&get, "drag", problems),
        keyboard: flag(&get, "keyboard", problems),
        new_windows: flag(&get, "new-windows", problems),
        area_change: flag(&get, "area-change", problems),
        output_removed: flag(&get, "output-removed", problems),
    }
}

/// A `margin top=.. right=.. bottom=.. left=..`: each side 0 or more, and 0 when it is left out.
fn margin(node: &Node) -> Result<Margin, Problem> {
    if node.has_block() || !node.args().is_empty() {
        return Err(node.problem("`margin` takes the sides as properties: `margin top=8 left=4`"));
    }
    let mut margin = Margin::ZERO;
    for (name, value) in node.props() {
        let slot = match name.as_str() {
            "top" => &mut margin.top,
            "right" => &mut margin.right,
            "bottom" => &mut margin.bottom,
            "left" => &mut margin.left,
            other => {
                return Err(node.problem(format!(
                    "`{other}` is no side of `margin`; the sides are {}",
                    SIDES
                        .iter()
                        .map(|side| format!("`{side}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        };
        match value.as_float() {
            Some(pixels) if pixels.is_finite() && pixels >= 0.0 => *slot = pixels,
            _ => {
                return Err(node.problem(format!(
                    "`margin {name}` takes a number of pixels of 0 or more, not {}",
                    value.kind()
                )));
            }
        }
    }
    Ok(margin)
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("safe-areas-{}-{}", std::process::id(), text.len()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads");
        let section = sections
            .iter()
            .find(|section| section.name == "safe-areas")
            .expect("the block");
        let block = Block::from_records(&section.block).expect("the records");
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_is_the_defaults() {
        let (settings, problems) = read_text("safe-areas true\n");
        assert!(problems.is_empty(), "{problems:?}");
        let rules = settings.rules_for("DP-1");
        assert_eq!(rules, Rules::default());
        assert!(rules.layer_shell && rules.bar_insets);
        assert_eq!(rules.margin, Margin::ZERO);
        assert_eq!(rules.keep, Keep::all(true));
    }

    #[test]
    fn every_key_is_read() {
        let (settings, problems) = read_text(
            r#"safe-areas {
    layer-shell false
    bar-insets false
    margin top=4 left=2
    keep-inside {
        drag false
        keyboard false
        new-windows false
        area-change false
        output-removed false
    }
}
"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings.rules_for("DP-1"),
            Rules {
                layer_shell: false,
                bar_insets: false,
                margin: Margin {
                    top: 4.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 2.0
                },
                keep: Keep::all(false),
            }
        );
    }

    #[test]
    fn each_way_of_keeping_a_window_inside_is_its_own_key() {
        for (key, read) in [
            ("drag", (|keep: Keep| keep.drag) as fn(Keep) -> bool),
            ("keyboard", |keep| keep.keyboard),
            ("new-windows", |keep| keep.new_windows),
            ("area-change", |keep| keep.area_change),
            ("output-removed", |keep| keep.output_removed),
        ] {
            let text = format!("safe-areas {{\n    keep-inside {{\n        {key} false\n    }}\n}}\n");
            let (settings, problems) = read_text(&text);
            assert!(problems.is_empty(), "{key}: {problems:?}");
            let keep = settings.rules_for("DP-1").keep;
            assert!(!read(keep), "{key} is off");
            let all = [
                keep.drag,
                keep.keyboard,
                keep.new_windows,
                keep.area_change,
                keep.output_removed,
            ];
            assert_eq!(
                all.iter().filter(|on| !**on).count(),
                1,
                "{key} switches only itself off"
            );
        }
    }

    #[test]
    fn keep_inside_true_or_false_switches_every_way_together() {
        let (settings, problems) = read_text("safe-areas {\n    keep-inside false\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.rules_for("DP-1").keep, Keep::all(false));
        let (settings, _) = read_text("safe-areas {\n    keep-inside true\n}\n");
        assert_eq!(settings.rules_for("DP-1").keep, Keep::all(true));
    }

    #[test]
    fn an_output_overrides_only_what_it_writes_and_every_key_can_be_overridden() {
        let (settings, problems) = read_text(
            r#"safe-areas {
    layer-shell false
    margin top=4 left=2
    keep-inside {
        drag false
    }
    output "DP-1" {
        margin top=8
        layer-shell true
        bar-insets false
        keep-inside {
            drag true
            keyboard false
        }
    }
}
"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let other = settings.rules_for("HDMI-A-1");
        assert!(!other.layer_shell && other.bar_insets && !other.keep.drag && other.keep.keyboard);
        assert_eq!(
            other.margin,
            Margin {
                top: 4.0,
                right: 0.0,
                bottom: 0.0,
                left: 2.0
            }
        );
        let first = settings.rules_for("DP-1");
        assert!(first.layer_shell && !first.bar_insets);
        assert_eq!(
            first.margin,
            Margin {
                top: 8.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0
            }
        );
        assert!(first.keep.drag && !first.keep.keyboard && first.keep.new_windows);
    }

    #[test]
    fn a_mistake_is_reported_with_its_place_and_leaves_its_key_at_the_default() {
        let (settings, problems) = read_text(
            r#"safe-areas {
    layer-shell "yes"
    bar-insets 3
    margin top=-3
    gap 4
    keep-inside {
        drag maybe
        speed 3
    }
    output {
        margin top=1
    }
}
"#,
        );
        assert_eq!(settings.rules_for("DP-1"), Rules::default());
        assert_eq!(problems.len(), 7, "{problems:?}");
        for needle in [
            "layer-shell",
            "bar-insets",
            "margin top",
            "`gap`",
            "`drag`",
            "`speed`",
            "connector",
        ] {
            assert!(
                problems.iter().any(|problem| problem.contains(needle)),
                "{needle}: {problems:?}"
            );
        }
        assert!(
            problems.iter().all(|problem| problem.contains("config.kdl:")),
            "{problems:?}"
        );
    }

    #[test]
    fn an_unknown_side_of_a_margin_is_reported() {
        let (_, problems) = read_text("safe-areas {\n    margin up=3\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`up`"), "{problems:?}");
    }

    #[test]
    fn a_key_the_block_does_not_have_is_an_unknown_one() {
        for key in ["keep-windows-inside false", "visible 100"] {
            let (_, problems) = read_text(&format!("safe-areas {{\n    {key}\n}}\n"));
            assert_eq!(problems.len(), 1, "{key}: {problems:?}");
        }
    }
}
