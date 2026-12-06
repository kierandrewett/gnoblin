//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`): the workspaces it declares, each with its name, layout, gaps
//! and the output that shows it first. A mistake is reported with its place; a workspace with a mistake in one key keeps that key's
//! default, and a `workspace` with no id is left out.

use gnoblin::config::{Block, Node, Problem};

/// The keys of a `workspace` node.
const WORKSPACE_KEYS: &[&str] = &["name", "layout", "inner-gap", "outer-gap", "output"];

/// The longest name, in characters.
const MAX_NAME: usize = 80;

/// The widest gap, in pixels.
const MAX_GAP: f64 = 1000.0;

/// The layouts a workspace can have, by the word `layout` takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum LayoutKind {
    /// Windows stay where they are put.
    #[default]
    Floating,
    /// A scrolling strip of columns.
    Strip,
    /// One master window and a stack beside it.
    MasterStack,
    /// A grid of equal cells.
    Grid,
    /// One window at a time, filling the area.
    Monocle,
    /// Each new window splits the last one.
    Dwindle,
}

/// The words of `layout`, in the order of [`LayoutKind::ALL`].
const LAYOUT_WORDS: [&str; 6] = ["floating", "strip", "master-stack", "grid", "monocle", "dwindle"];

impl LayoutKind {
    const ALL: [LayoutKind; 6] = [
        LayoutKind::Floating,
        LayoutKind::Strip,
        LayoutKind::MasterStack,
        LayoutKind::Grid,
        LayoutKind::Monocle,
        LayoutKind::Dwindle,
    ];
}

/// One `workspace` node.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Declared {
    /// The id after `workspace`.
    pub(crate) id: String,
    /// `name`; the id when left out.
    pub(crate) name: String,
    /// `layout`.
    pub(crate) layout: LayoutKind,
    /// `inner-gap`, the pixels between windows; the layout's own when left out.
    pub(crate) inner_gap: Option<f64>,
    /// `outer-gap`, the pixels at the edge of the area; the layout's own when left out.
    pub(crate) outer_gap: Option<f64>,
    /// `output`, the connector of the output that shows the workspace when the plugin starts.
    pub(crate) output: Option<String>,
}

/// Whether `id` is 1 to 64 letters, digits, dots, underscores or dashes, starting with a letter or digit.
fn id_shaped(id: &str) -> bool {
    let mut characters = id.chars();
    characters.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && id.len() <= 64
        && characters.all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
}

/// The workspaces `block` declares, in order, and a problem for each mistake. An id written twice keeps the first.
pub(crate) fn read(block: &Block) -> (Vec<Declared>, Vec<Problem>) {
    let mut problems = block.unknown(&["workspace"]);
    let mut declared: Vec<Declared> = Vec::new();
    for node in block.all("workspace") {
        let id = match node.args() {
            [value] if value.as_str().is_some_and(id_shaped) => value.as_str().unwrap_or_default().to_owned(),
            _ => {
                problems.push(node.problem(
                    "a `workspace` takes one id of 1 to 64 letters, digits, dots, underscores or dashes, starting with a \
                     letter or digit, as in `workspace \"web\" { }`",
                ));
                continue;
            }
        };
        if declared.iter().any(|known| known.id == id) {
            problems.push(node.problem(format!("the workspace `{id}` is declared twice; the first one is kept")));
            continue;
        }
        if !node.has_block() {
            // The merge of `config.kdl` lets a leaf replace the earlier node of its name whole, so a second `workspace "b"` would
            // drop `workspace "a"` before the plugin sees it; a keyed block merges by its id instead.
            problems.push(node.problem(format!(
                "write the workspace `{id}` as a block, `workspace \"{id}\" {{ }}`: a `workspace` without braces replaces \
                 the one written before it"
            )));
        }
        problems.extend(node.unknown_keys(WORKSPACE_KEYS));
        let mut workspace = Declared {
            name: id.clone(),
            id,
            layout: LayoutKind::default(),
            inner_gap: None,
            outer_gap: None,
            output: None,
        };
        for key in WORKSPACE_KEYS {
            if let Err(problem) = apply(&mut workspace, node, key) {
                problems.push(problem);
            }
        }
        declared.push(workspace);
    }
    (declared, problems)
}

/// Sets what the key `name` of the workspace `node` says, when it is written.
fn apply(workspace: &mut Declared, node: &Node, name: &str) -> Result<(), Problem> {
    let Some(key) = node.key(name)? else {
        return Ok(());
    };
    match name {
        "name" => {
            let text = key.string()?;
            let length = text.chars().count();
            if length == 0 || length > MAX_NAME {
                return Err(key.problem(format!("`name` takes 1 to {MAX_NAME} characters, got {length}")));
            }
            workspace.name = text;
        }
        "layout" => {
            let word = key.string()?;
            let index = LAYOUT_WORDS.iter().position(|known| *known == word).ok_or_else(|| {
                key.problem(format!(
                    "`layout` takes one of {}, got \"{word}\"",
                    LAYOUT_WORDS.join(", ")
                ))
            })?;
            workspace.layout = LayoutKind::ALL[index];
        }
        "inner-gap" | "outer-gap" => {
            let gap = key.float()?;
            if !(0.0..=MAX_GAP).contains(&gap) {
                return Err(key.problem(format!(
                    "`{name}` takes a number of pixels from 0 to {MAX_GAP}, got {gap}"
                )));
            }
            if name == "inner-gap" {
                workspace.inner_gap = Some(gap);
            } else {
                workspace.outer_gap = Some(gap);
            }
        }
        "output" => workspace.output = Some(key.string()?),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The workspaces and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin.
    fn read_text(text: &str) -> (Vec<Declared>, Vec<String>) {
        let dir = std::env::temp_dir().join(format!("workspace-switcher-{}-{}", std::process::id(), text.len()));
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
            .find(|section| section.name == "workspace-switcher")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (declared, problems) = read(&block);
        (declared, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_declares_nothing() {
        let (declared, problems) = read_text("workspace-switcher true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert!(declared.is_empty());
    }

    #[test]
    fn every_key_is_read_in_order() {
        let (declared, problems) = read_text(
            r#"workspace-switcher {
    workspace "web" {
        name "Web"
        layout "strip"
        inner-gap 8
        outer-gap 16.5
        output "DP-1"
    }
    workspace "chat" {
    }
}
"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            declared,
            vec![
                Declared {
                    id: "web".to_owned(),
                    name: "Web".to_owned(),
                    layout: LayoutKind::Strip,
                    inner_gap: Some(8.0),
                    outer_gap: Some(16.5),
                    output: Some("DP-1".to_owned()),
                },
                Declared {
                    id: "chat".to_owned(),
                    name: "chat".to_owned(),
                    layout: LayoutKind::Floating,
                    inner_gap: None,
                    outer_gap: None,
                    output: None,
                },
            ]
        );
    }

    #[test]
    fn a_mistake_is_reported_at_its_line_and_that_key_keeps_its_default() {
        let (declared, problems) = read_text(
            "workspace-switcher {\n    workspace \"a\" {\n        layout \"spiral\"\n        inner-gap -1\n        colour \"red\"\n        name \"A\"\n    }\n    workspace \"a\"\n    wallpaper \"x\"\n}\n",
        );
        assert_eq!(problems.len(), 5, "{problems:?}");
        for (line, text) in [
            (
                3,
                "`layout` takes one of floating, strip, master-stack, grid, monocle, dwindle, got \"spiral\"",
            ),
            (4, "`inner-gap` takes a number of pixels from 0 to 1000, got -1"),
            (5, "colour"),
            (8, "the workspace `a` is declared twice; the first one is kept"),
            (9, "wallpaper"),
        ] {
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains(&format!("config.kdl:{line}")) && problem.contains(text)),
                "line {line}: {problems:?}"
            );
        }
        assert_eq!(declared.len(), 1);
        assert_eq!(declared[0].name, "A", "the keys without a mistake still apply");
        assert_eq!(declared[0].layout, LayoutKind::Floating);
        assert_eq!(declared[0].inner_gap, None);
    }

    #[test]
    fn a_workspace_with_no_valid_id_is_left_out_and_an_empty_name_keeps_the_id() {
        // Each mistake in a file of its own: the merge of `config.kdl` lets a later block of a name replace an earlier leaf of it
        // whole (crate gnoblin-kdl, merge.rs), so `workspace "-x"` above `workspace { }` would never reach the plugin.
        let id_problem = "a `workspace` takes one id of 1 to 64 letters";
        for (text, line) in [
            (
                "workspace-switcher {\n    workspace \"ok\" {\n    }\n    workspace \"-x\"\n}\n",
                4,
            ),
            (
                "workspace-switcher {\n    workspace \"ok\" {\n    }\n    workspace {\n    }\n}\n",
                4,
            ),
        ] {
            let (declared, problems) = read_text(text);
            assert_eq!(problems.len(), 1, "{text}: {problems:?}");
            assert!(
                problems[0].contains(&format!("config.kdl:{line}")) && problems[0].contains(id_problem),
                "{text}: {problems:?}"
            );
            assert_eq!(declared.len(), 1, "{text}");
            assert_eq!(declared[0].id, "ok");
        }
        let (declared, problems) =
            read_text("workspace-switcher {\n    workspace \"ok\" {\n        name \"\"\n    }\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("config.kdl:3") && problems[0].contains("`name` takes 1 to 80 characters, got 0"),
            "{problems:?}"
        );
        assert_eq!(declared.len(), 1);
        assert_eq!((declared[0].id.as_str(), declared[0].name.as_str()), ("ok", "ok"));
    }

    #[test]
    fn a_workspace_written_without_braces_is_declared_and_reported() {
        // `config.kdl`'s merge keeps only the last of two leaves of one name: the plugin sees `b` alone, and says why.
        let (declared, problems) = read_text("workspace-switcher {\n    workspace \"a\"\n    workspace \"b\"\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("config.kdl:3")
                && problems[0].contains("write the workspace `b` as a block, `workspace \"b\" { }`"),
            "{problems:?}"
        );
        let ids: Vec<&str> = declared.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(ids, ["b"]);
    }
}
