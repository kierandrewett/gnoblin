//! The plugin's block of `config.kdl`. A key the block leaves out has its default, and so does a key with a mistake, which is
//! reported with its place.

use gnoblin::config::{Block, Node, Problem};

/// Every key of the block.
pub(crate) const KEYS: &[&str] = &["layer-shell", "margin", "keep-windows-inside", "output"];

/// The keys an `output` block may override.
const OUTPUT_KEYS: &[&str] = &["layer-shell", "margin", "keep-windows-inside"];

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

/// What the plugin does on one output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rules {
    /// `layer-shell`: the strips layer surfaces reserve are taken off the output.
    pub(crate) layer_shell: bool,
    /// `margin`: extra room kept free.
    pub(crate) margin: Margin,
    /// `keep-windows-inside`: windows are held inside the area.
    pub(crate) keep_windows_inside: bool,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            layer_shell: true,
            margin: Margin::ZERO,
            keep_windows_inside: true,
        }
    }
}

/// The keys an `output` block wrote: each one it leaves out keeps the block's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Overrides {
    layer_shell: Option<bool>,
    margin: Option<Margin>,
    keep_windows_inside: Option<bool>,
}

/// What the block says.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Settings {
    base: Rules,
    outputs: Vec<(String, Overrides)>,
}

impl Settings {
    /// The rules for the output with this connector name: the block's, with what the last `output` block for it overrides.
    pub(crate) fn rules_for(&self, connector: &str) -> Rules {
        let mut rules = self.base;
        for (_, found) in self.outputs.iter().filter(|(name, _)| name == connector) {
            rules.layer_shell = found.layer_shell.unwrap_or(rules.layer_shell);
            rules.margin = found.margin.unwrap_or(rules.margin);
            rules.keep_windows_inside = found.keep_windows_inside.unwrap_or(rules.keep_windows_inside);
        }
        rules
    }
}

/// The settings `block` says, and a problem for each mistake in it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let found = overrides(|name| block.get(name), &mut problems);
    let mut settings = Settings::default();
    settings.base.layer_shell = found.layer_shell.unwrap_or(settings.base.layer_shell);
    settings.base.margin = found.margin.unwrap_or(settings.base.margin);
    settings.base.keep_windows_inside = found.keep_windows_inside.unwrap_or(settings.base.keep_windows_inside);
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
        settings
            .outputs
            .push((name, overrides(|key| node.child(key), &mut problems)));
    }
    (settings, problems)
}

/// The three keys, read through `get`; each mistake goes to `problems` and leaves its key unset.
fn overrides<'n>(get: impl Fn(&str) -> Result<Option<&'n Node>, Problem>, problems: &mut Vec<Problem>) -> Overrides {
    let mut found = Overrides::default();
    let mut take = |result: Result<Option<()>, Problem>| {
        if let Err(problem) = result {
            problems.push(problem);
        }
    };
    take(get("layer-shell").and_then(|node| {
        node.map(|node| node.bool().map(|on| found.layer_shell = Some(on)))
            .transpose()
            .map(|_| None)
    }));
    take(get("keep-windows-inside").and_then(|node| {
        node.map(|node| node.bool().map(|on| found.keep_windows_inside = Some(on)))
            .transpose()
            .map(|_| None)
    }));
    take(get("margin").and_then(|node| {
        node.map(|node| margin(node).map(|margin| found.margin = Some(margin)))
            .transpose()
            .map(|_| None)
    }));
    found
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
        assert_eq!(settings.rules_for("DP-1"), Rules::default());
        assert!(settings.rules_for("DP-1").layer_shell && settings.rules_for("DP-1").keep_windows_inside);
    }

    #[test]
    fn every_key_is_read_and_an_output_overrides_only_what_it_writes() {
        let (settings, problems) = read_text(
            r#"safe-areas {
    layer-shell false
    margin top=4 left=2
    keep-windows-inside false
    output "DP-1" {
        margin top=8
        keep-windows-inside true
    }
}
"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings.rules_for("HDMI-A-1"),
            Rules {
                layer_shell: false,
                margin: Margin {
                    top: 4.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 2.0
                },
                keep_windows_inside: false,
            }
        );
        assert_eq!(
            settings.rules_for("DP-1"),
            Rules {
                layer_shell: false,
                margin: Margin {
                    top: 8.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0
                },
                keep_windows_inside: true,
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_and_leaves_its_key_at_the_default() {
        let (settings, problems) = read_text(
            r#"safe-areas {
    layer-shell "yes"
    margin top=-3
    gap 4
    output {
        margin top=1
    }
}
"#,
        );
        assert_eq!(settings.rules_for("DP-1"), Rules::default());
        assert_eq!(problems.len(), 4, "{problems:?}");
        assert!(
            problems.iter().any(|problem| problem.contains("layer-shell")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|problem| problem.contains("margin top")),
            "{problems:?}"
        );
        assert!(problems.iter().any(|problem| problem.contains("`gap`")), "{problems:?}");
        assert!(
            problems.iter().any(|problem| problem.contains("connector")),
            "{problems:?}"
        );
    }

    #[test]
    fn an_unknown_side_of_a_margin_is_reported() {
        let (_, problems) = read_text("safe-areas {\n    margin up=3\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`up`"), "{problems:?}");
    }
}
