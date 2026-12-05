//! Which renderer the devkit's session draws with.
//!
//! The devkit's session runs on the headless backend, which draws with the renderer `compositor.renderer` names. The
//! devkit leaves that setting alone unless it is asked ([`RendererChoice::Config`]): the session then draws with what
//! the user's `config.kdl` says, and `auto` there is the headless backend's own choice, software. Asked for a renderer
//! (`--renderer`, or the *Renderer* menu), the devkit starts its session with that renderer written over the setting
//! ([`crate::launch::LaunchOptions::renderer`]); the user's files are not changed. Its `auto`
//! ([`RendererChoice::Auto`]) is the nested backend's: GLES, then Vulkan, then software, the GPU renderers only when the
//! machine has a render node, each tried by starting the session with it, and each one that did not start noted with
//! why.
//!
//! A session never draws with another renderer than the one it was started with: a renderer the machine cannot create
//! is refused when the session starts. So the renderer the devkit asked for, or the one the configuration names, is the
//! one the session draws with.

use std::path::{Path, PathBuf};

use gnoblin_kdl::Options;

/// A renderer a session draws with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    /// OpenGL ES, on the GPU.
    Gles,
    /// Vulkan, on the device the loader offers (which may be a software driver).
    Vulkan,
    /// The CPU.
    Software,
}

impl Renderer {
    /// Every renderer, in the order `auto` tries them.
    pub const ALL: [Self; 3] = [Self::Gles, Self::Vulkan, Self::Software];

    /// The `compositor.renderer` value that names it.
    #[must_use]
    pub const fn setting(self) -> &'static str {
        match self {
            Self::Gles => "gles",
            Self::Vulkan => "vulkan",
            Self::Software => "software",
        }
    }

    /// Its name for a person.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Gles => "OpenGL ES",
            Self::Vulkan => "Vulkan",
            Self::Software => "Software",
        }
    }

    /// The renderer a `compositor.renderer` value names; `None` for `auto` and anything else.
    #[must_use]
    pub fn from_setting(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|renderer| renderer.setting() == value)
    }
}

/// What the devkit was asked to draw its session with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RendererChoice {
    /// What the session's `config.kdl` says (the devkit writes nothing over it).
    #[default]
    Config,
    /// The first of GLES, Vulkan and software that starts, the GPU ones only on a machine with a render node.
    Auto,
    /// This renderer.
    Fixed(Renderer),
}

impl RendererChoice {
    /// The choices, in the order the *Renderer* menu lists them.
    pub const ALL: [Self; 5] = [
        Self::Config,
        Self::Auto,
        Self::Fixed(Renderer::Gles),
        Self::Fixed(Renderer::Vulkan),
        Self::Fixed(Renderer::Software),
    ];

    /// The choice a `--renderer` value names: `auto`, `gles`, `vulkan` or `software`.
    ///
    /// # Errors
    ///
    /// The value and what is accepted.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim() {
            "auto" => Ok(Self::Auto),
            other => Renderer::from_setting(other)
                .map(Self::Fixed)
                .ok_or_else(|| format!("`{value}` is not a renderer: auto, gles, vulkan or software")),
        }
    }

    /// Its name in the *Renderer* menu.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Config => "As config.kdl says",
            Self::Auto => "Automatic",
            Self::Fixed(renderer) => renderer.label(),
        }
    }
}

/// The first render node of the machine (`/dev/dri/renderD*`), which the GPU renderers draw on.
#[must_use]
pub fn render_node() -> Option<PathBuf> {
    render_node_in(Path::new("/dev/dri"))
}

fn render_node_in(directory: &Path) -> Option<PathBuf> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir(directory)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
        .map(|entry| entry.path())
        .collect();
    nodes.sort();
    nodes.into_iter().next()
}

/// The renderers `auto` tries, in order: GLES, Vulkan and software with a render node, software alone without.
#[must_use]
pub fn auto_order(render_node: Option<&Path>) -> Vec<Renderer> {
    match render_node {
        Some(_) => Renderer::ALL.to_vec(),
        None => vec![Renderer::Software],
    }
}

/// The renderer the session a `config` starts draws with when the devkit writes nothing over it: the
/// `compositor.renderer` the file (with its includes) states last, and software, the headless backend's `auto`, when it
/// states none or `auto`.
///
/// # Errors
///
/// Why the file cannot be read.
pub fn configured(config: &Path) -> Result<Renderer, String> {
    let loaded = gnoblin_kdl::load(config, &Options::default());
    if loaded.has_errors() {
        return Err(loaded
            .errors()
            .map(|diagnostic| diagnostic.render(&loaded.sources))
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let stated = loaded
        .nodes
        .iter()
        .filter(|node| node.name == "compositor")
        .flat_map(|node| node.kids().iter().filter(|kid| kid.name == "renderer"))
        .filter_map(|kid| kid.args.first().and_then(|arg| arg.value.as_str()).map(str::to_owned))
        .next_back();
    Ok(stated
        .as_deref()
        .and_then(Renderer::from_setting)
        .unwrap_or(Renderer::Software))
}

/// The configuration a session started with `renderer` reads: `config` (an absolute path) and its includes, then
/// `compositor.renderer` set to `renderer`, after them, so it replaces any renderer they state.
#[must_use]
pub fn override_text(config: &Path, renderer: Renderer) -> String {
    format!(
        "// Written by gnoblin-devkit for its session: the configuration below, drawn with {label}.\ninclude {path}\ncompositor {{\n    renderer \"{setting}\"\n}}\n",
        label = renderer.label(),
        path = kdl_string(&config.to_string_lossy()),
        setting = renderer.setting(),
    )
}

/// `text` as a quoted KDL string.
fn kdl_string(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_renderer_flag_takes_the_settings_words() {
        assert_eq!(RendererChoice::parse("auto"), Ok(RendererChoice::Auto));
        assert_eq!(RendererChoice::parse("gles"), Ok(RendererChoice::Fixed(Renderer::Gles)));
        assert_eq!(
            RendererChoice::parse("vulkan"),
            Ok(RendererChoice::Fixed(Renderer::Vulkan))
        );
        assert_eq!(
            RendererChoice::parse(" software "),
            Ok(RendererChoice::Fixed(Renderer::Software))
        );
        assert_eq!(
            RendererChoice::parse("opengl"),
            Err("`opengl` is not a renderer: auto, gles, vulkan or software".to_owned())
        );
        assert_eq!(RendererChoice::default(), RendererChoice::Config);
    }

    #[test]
    fn auto_tries_the_gpu_renderers_only_with_a_render_node() {
        assert_eq!(
            auto_order(Some(Path::new("/dev/dri/renderD128"))),
            [Renderer::Gles, Renderer::Vulkan, Renderer::Software]
        );
        assert_eq!(auto_order(None), [Renderer::Software]);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(render_node_in(dir.path()), None);
        std::fs::write(dir.path().join("card1"), b"").unwrap();
        std::fs::write(dir.path().join("renderD129"), b"").unwrap();
        std::fs::write(dir.path().join("renderD128"), b"").unwrap();
        assert_eq!(render_node_in(dir.path()), Some(dir.path().join("renderD128")));
    }

    #[test]
    fn the_configured_renderer_is_the_last_stated_and_auto_is_software() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.kdl");
        std::fs::write(&config, "launcher true\n").unwrap();
        assert_eq!(configured(&config), Ok(Renderer::Software), "unstated");
        std::fs::write(dir.path().join("gpu.kdl"), "compositor {\n    renderer \"vulkan\"\n}\n").unwrap();
        std::fs::write(&config, "compositor {\n    renderer \"gles\"\n}\ninclude \"gpu.kdl\"\n").unwrap();
        assert_eq!(configured(&config), Ok(Renderer::Vulkan), "the include's comes later");
        std::fs::write(&config, "compositor {\n    renderer \"auto\"\n}\n").unwrap();
        assert_eq!(
            configured(&config),
            Ok(Renderer::Software),
            "auto on the headless backend"
        );
        std::fs::write(&config, "compositor {\n").unwrap();
        assert!(configured(&config).is_err());
    }

    #[test]
    fn the_override_includes_the_config_and_sets_the_renderer_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("my \"odd\" dir").join("config.kdl");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "compositor {\n    renderer \"software\"\n}\n").unwrap();
        let wrapper = dir.path().join("session.kdl");
        std::fs::write(&wrapper, override_text(&config, Renderer::Vulkan)).unwrap();
        assert_eq!(configured(&wrapper), Ok(Renderer::Vulkan));
    }
}
