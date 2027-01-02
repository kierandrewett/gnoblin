//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`): the picture, how it covers an output and the colour around
//! it, for every output and for single outputs by name. A key with a mistake is reported with its place and keeps its default; an
//! `output` entry with a mistake in its name is left out.

use gnoblin::config::{Block, Node, Problem};

/// The keys of the block.
const KEYS: &[&str] = &["image", "mode", "colour", "output"];

/// The keys of an `output` entry.
const OUTPUT_KEYS: &[&str] = &["image", "mode", "colour"];

/// The words of `mode`, in the order of [`Mode::ALL`].
const MODE_WORDS: [&str; 4] = ["fill", "fit", "centre", "tile"];

/// How the picture covers an output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Scaled to cover the whole output, keeping its shape; what does not fit is cut off equally on both sides.
    #[default]
    Fill,
    /// Scaled to fit inside the output, keeping its shape; the colour shows round it.
    Fit,
    /// At its own size in the middle of the output; the colour shows round a smaller picture, and a larger one is cut off.
    Centre,
    /// At its own size, repeated from the top-left corner.
    Tile,
}

impl Mode {
    const ALL: [Mode; 4] = [Mode::Fill, Mode::Fit, Mode::Centre, Mode::Tile];
}

/// An opaque sRGB colour.
pub(crate) type Rgb = [u8; 3];

/// The colour with no block.
pub(crate) const STOCK_COLOUR: Rgb = [0, 0, 0];

/// What one output shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Look {
    /// The picture's path as written (`~/` is the home directory), or none for the colour alone.
    pub(crate) image: Option<String>,
    pub(crate) mode: Mode,
    pub(crate) colour: Rgb,
}

impl Default for Look {
    fn default() -> Look {
        Look {
            image: None,
            mode: Mode::default(),
            colour: STOCK_COLOUR,
        }
    }
}

/// What an `output` entry changes of the look of every output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Patch {
    /// `image`; the empty text takes the picture away on that output.
    pub(crate) image: Option<String>,
    pub(crate) mode: Option<Mode>,
    pub(crate) colour: Option<Rgb>,
}

/// What the block says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    /// The look of every output.
    pub(crate) all: Look,
    /// The `output` entries, by the name each was written with, in order.
    pub(crate) outputs: Vec<(String, Patch)>,
}

impl Settings {
    /// The look of the output with connector `connector` (`DP-1`) and node name `name`: the look of every output, changed by the
    /// first `output` entry that names either.
    pub(crate) fn look_for(&self, connector: &str, name: &str) -> Look {
        let mut look = self.all.clone();
        let entry = self
            .outputs
            .iter()
            .find(|(wanted, _)| (!connector.is_empty() && wanted == connector) || (!name.is_empty() && wanted == name));
        if let Some((_, patch)) = entry {
            if let Some(image) = &patch.image {
                look.image = (!image.is_empty()).then(|| image.clone());
            }
            if let Some(mode) = patch.mode {
                look.mode = mode;
            }
            if let Some(colour) = patch.colour {
                look.colour = colour;
            }
        }
        look
    }
}

/// The settings `block` says, and a problem for each mistake in it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    let mut keep = |result: Result<(), Problem>| {
        if let Err(problem) = result {
            problems.push(problem);
        }
    };
    keep(block.get("image").and_then(|found| {
        found.map_or(Ok(()), |node| {
            settings.all.image = Some(node.string()?.to_owned()).filter(|image| !image.is_empty());
            Ok(())
        })
    }));
    keep(block.get("mode").and_then(|found| {
        found.map_or(Ok(()), |node| {
            settings.all.mode = mode_of(node.string()?, |message| node.problem(message))?;
            Ok(())
        })
    }));
    keep(block.get("colour").and_then(|found| {
        found.map_or(Ok(()), |node| {
            settings.all.colour = colour_of(node.string()?, |message| node.problem(message))?;
            Ok(())
        })
    }));
    for node in block.all("output") {
        match output(node) {
            Ok((name, patch, mut found)) => {
                problems.append(&mut found);
                if let Some((_, _)) = settings.outputs.iter().find(|(earlier, _)| *earlier == name) {
                    problems.push(node.problem(format!(
                        "the output `{name}` has an earlier entry, which wins; write one"
                    )));
                } else {
                    settings.outputs.push((name, patch));
                }
            }
            Err(problem) => problems.push(problem),
        }
    }
    (settings, problems)
}

/// One `output` entry: its name, what it changes, and the mistakes in its keys (each key with one keeps the look of every output).
fn output(node: &Node) -> Result<(String, Patch, Vec<Problem>), Problem> {
    let name = match node.args() {
        [value] => value.as_str().filter(|name| !name.is_empty()).map(str::to_owned),
        _ => None,
    }
    .ok_or_else(|| node.problem("`output` takes the output's name (`output \"DP-1\"`), then its keys"))?;
    let mut problems = node.unknown_keys(OUTPUT_KEYS);
    let mut patch = Patch::default();
    for key in OUTPUT_KEYS {
        let read = node.key(key).and_then(|found| {
            let Some(found) = found else {
                return Ok(());
            };
            let text = found.string()?;
            match *key {
                "image" => patch.image = Some(text),
                "mode" => patch.mode = Some(mode_of(&text, |message| found.problem(message))?),
                _ => patch.colour = Some(colour_of(&text, |message| found.problem(message))?),
            }
            Ok(())
        });
        if let Err(problem) = read {
            problems.push(problem);
        }
    }
    Ok((name, patch, problems))
}

/// The mode `word` names; any other word is a problem made by `problem`.
fn mode_of(word: &str, problem: impl FnOnce(String) -> Problem) -> Result<Mode, Problem> {
    MODE_WORDS
        .iter()
        .position(|known| *known == word)
        .map(|index| Mode::ALL[index])
        .ok_or_else(|| problem(format!("`mode` takes one of {}, got \"{word}\"", MODE_WORDS.join(", "))))
}

/// The colour `text` spells (`#rgb` or `#rrggbb`); any other text is a problem made by `problem`.
pub(crate) fn colour_of(text: &str, problem: impl FnOnce(String) -> Problem) -> Result<Rgb, Problem> {
    parse_colour(text).ok_or_else(|| problem(format!("`colour` takes a colour as #rgb or #rrggbb, got \"{text}\"")))
}

fn parse_colour(text: &str) -> Option<Rgb> {
    let hex = text.strip_prefix('#')?;
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |index: usize| u8::from_str_radix(&hex[index..=index], 16).ok();
    match hex.len() {
        3 => Some([digit(0)? * 17, digit(1)? * 17, digit(2)? * 17]),
        6 => Some([
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ]),
        _ => None,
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
        let dir = std::env::temp_dir().join(format!("wallpaper-{}-{n}", std::process::id()));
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
            .find(|section| section.name == "wallpaper")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_block_is_the_stock_colour_alone() {
        let (settings, problems) = read_text("wallpaper true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.look_for("DP-1", "DP-1"), Look::default());
    }

    #[test]
    fn every_key_is_read_and_an_output_entry_changes_its_output_only() {
        let (settings, problems) = read_text(
            r##"wallpaper {
    image "~/Pictures/hills.jpg"
    mode "fit"
    colour "#1e1e2e"
    output "HDMI-A-1" {
        image "/srv/tile.png"
        mode "tile"
    }
    output "DP-2" colour="#fff" image=""
}
"##,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let all = Look {
            image: Some("~/Pictures/hills.jpg".to_owned()),
            mode: Mode::Fit,
            colour: [0x1e, 0x1e, 0x2e],
        };
        assert_eq!(settings.look_for("eDP-1", "eDP-1"), all);
        assert_eq!(
            settings.look_for("HDMI-A-1", "HDMI-A-1"),
            Look {
                image: Some("/srv/tile.png".to_owned()),
                mode: Mode::Tile,
                ..all.clone()
            }
        );
        assert_eq!(
            settings.look_for("DP-2", "screen"),
            Look {
                image: None,
                colour: [255, 255, 255],
                ..all
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_at_its_line_and_that_key_keeps_its_default() {
        let (settings, problems) = read_text(
            "wallpaper {\n    mode \"stretch\"\n    colour \"blue\"\n    image \"/a.png\"\n    output {\n        mode \"fit\"\n    }\n    output \"DP-1\" shade=\"x\" mode=\"tile\"\n    size 3\n}\n",
        );
        assert_eq!(problems.len(), 5, "{problems:?}");
        assert!(
            problems.iter().any(|problem| problem.contains("config.kdl:2")
                && problem.contains("`mode` takes one of fill, fit, centre, tile, got \"stretch\"")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("config.kdl:3") && problem.contains("#rgb or #rrggbb, got \"blue\"")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("config.kdl:5") && problem.contains("output's name")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("config.kdl:8") && problem.contains("shade")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("config.kdl:9") && problem.contains("size")),
            "{problems:?}"
        );
        assert_eq!(settings.all.mode, Mode::Fill);
        assert_eq!(settings.all.colour, STOCK_COLOUR);
        assert_eq!(
            settings.all.image.as_deref(),
            Some("/a.png"),
            "the keys without a mistake still apply"
        );
        assert_eq!(settings.look_for("DP-1", "").mode, Mode::Tile);
    }

    #[test]
    fn colours_are_three_or_six_hex_digits() {
        assert_eq!(parse_colour("#abc"), Some([0xaa, 0xbb, 0xcc]));
        assert_eq!(parse_colour("#3584e4"), Some([0x35, 0x84, 0xe4]));
        assert_eq!(parse_colour("3584e4"), None);
        assert_eq!(parse_colour("#3584e4ff"), None);
        assert_eq!(parse_colour("#xyz"), None);
    }
}
