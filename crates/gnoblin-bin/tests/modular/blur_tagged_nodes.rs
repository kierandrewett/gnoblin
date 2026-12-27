//! The bundled `blur` plugin and the nodes a plugin makes: a `buffer` or a `node` that carries the tag `blur` (and, for a picture
//! with transparent parts, `blur-ignore-alpha=A`) is given the blur of the plugin's block, as a layer-shell surface is.
//!
//! The nodes come from a fixture plugin that stands for one with panels of its own (`plugin-glass`), in a real session of the
//! bundled plugins, so what is asserted is what the compositor's tree holds for each node and what the renderer says it cannot
//! draw. The software renderer has no program pass and lists the blur as skipped; GLES draws it and lists nothing. The GLES test
//! runs on whatever EGL device the machine has (llvmpipe in CI) and prints `skipping` and passes where there is none.

use std::path::{Path, PathBuf};

use gnoblin_proto::tree::snapshot_node::Properties;

use crate::support::native_plugin::{Gnoblin, Home, Launch, Prefix, save_over, std_plugins};
use crate::support::snapshot;

use super::desktop_windows::NO_PINGS;

/// The `pad` of the blur the default block builds, and of a block with `radius 6` (see `blur_plugin`).
const DEFAULT_PAD: f64 = 51.0;
const SMALL_PAD: f64 = 27.0;

/// The `config.kdl` of a session on `renderer` whose `blur` block holds `blur` and whose fixture plugin, at `plugin`, holds `glass`.
fn config(renderer: &str, blur: &str, plugin: &Path, glass: &str) -> String {
    format!(
        "{NO_PINGS}compositor {{\n    renderer \"{renderer}\"\n}}\nblur {{\n{blur}}}\nglass {{\n    path \"{}\"\n{glass}}}\n",
        plugin.display()
    )
}

/// Starts the bundled plugins and the fixture on `renderer`, waits until the fixture made its nodes, and returns what the session
/// needs kept alive with the fixture's path.
fn start(renderer: &str) -> (Prefix, Gnoblin, PathBuf) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let plugin = home.copy(&std_plugins().glass, "live/glass.so");
    home.write("config/gnoblin/config.kdl", &config(renderer, "", &plugin, ""));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the fixture made its nodes", |line| line.contains("glass: nodes made"));
    (prefix, session, plugin)
}

/// The node of `class` the fixture named `name`, as the tree holds it now.
fn node_of(ipc: &Path, class: &str, name: &str) -> Option<Properties> {
    snapshot(ipc).into_iter().find(|node| {
        node.class == class
            && node
                .props
                .iter()
                .any(|prop| prop.key == "name" && prop.value_text == name)
    })
}

/// The program effect on the node `name` of `class`: its `pad` and the source of its last pass; `None` while it has none.
fn program_of(ipc: &Path, class: &str, name: &str) -> Option<(f64, String)> {
    let node = node_of(ipc, class, name)?;
    let effects = node.props.iter().find(|prop| prop.key == "effects")?;
    let program = effects.value_effects.iter().find(|effect| effect.kind == "program")?;
    Some((program.pad, program.program.last()?.source.clone()))
}

/// What the compositor lists as undrawn on the node `name` of `class`.
fn skipped_of(ipc: &Path, class: &str, name: &str) -> Vec<String> {
    node_of(ipc, class, name)
        .and_then(|node| {
            node.props
                .iter()
                .find(|prop| prop.key == "skipped")
                .map(|prop| prop.value_texts.clone())
        })
        .unwrap_or_default()
}

/// Whether the active renderer draws `program` effects: the seat lists the kinds it draws.
pub(super) fn draws_programs(ipc: &Path) -> bool {
    snapshot(ipc).iter().any(|node| {
        node.class == "seat"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "effect_kinds" && prop.value_texts.iter().any(|kind| kind == "program"))
    })
}

/// Waits until the three tagged nodes have their blur and returns the `ipc` path; the plain buffer has none.
#[track_caller]
fn wait_for_the_blur(session: &mut Gnoblin) -> PathBuf {
    let ipc = session.ipc();
    session.wait_for("each tagged node has the blur program", |_| {
        program_of(&ipc, "buffer", "glass").is_some()
            && program_of(&ipc, "buffer", "frosted").is_some()
            && program_of(&ipc, "node", "pane").is_some()
    });
    ipc
}

/// The blur of the block lands on the tagged nodes alone, and the alpha tag masks the resolve.
#[track_caller]
fn assert_the_tagged_nodes_have_the_blur(ipc: &Path) {
    let (pad, glass) = program_of(ipc, "buffer", "glass").expect("the tagged buffer has the blur");
    assert_eq!(pad, DEFAULT_PAD, "the look of the block");
    assert!(!glass.contains("second(uv).a <="), "no alpha tag, no mask: {glass}");
    let (_, frosted) = program_of(ipc, "buffer", "frosted").expect("the buffer with an alpha tag has the blur");
    assert!(
        frosted.contains("second(uv).a <= 0.500"),
        "blur-ignore-alpha=0.5 masks the resolve by the picture's own alpha: {frosted}"
    );
    assert_eq!(
        program_of(ipc, "node", "pane").map(|(pad, _)| pad),
        Some(DEFAULT_PAD),
        "a plain node takes the tag too"
    );
    assert_eq!(
        program_of(ipc, "buffer", "plain"),
        None,
        "a buffer with no tag is left alone"
    );
}

#[test]
fn a_tagged_buffer_or_node_gets_the_blur_and_the_software_renderer_says_it_cannot_draw_it() {
    let (_prefix, mut session, plugin) = start("software");
    let ipc = wait_for_the_blur(&mut session);
    assert_the_tagged_nodes_have_the_blur(&ipc);
    assert!(!draws_programs(&ipc), "the software renderer draws no program");
    for (class, name) in [("buffer", "glass"), ("buffer", "frosted"), ("node", "pane")] {
        session.wait_for(&format!("{name} lists the blur as undrawn"), |_| {
            skipped_of(&ipc, class, name) == ["program: unsupported-by-renderer"]
        });
    }
    assert!(skipped_of(&ipc, "buffer", "plain").is_empty());

    // The block's look is the nodes' look: a saved block applies at once, and a radius of 0 blurs nothing.
    let config_path = session.home().config().join("config.kdl");
    save_over(&config_path, &config("software", "    radius 6\n", &plugin, ""));
    session.wait_for("a saved radius reaches the tagged nodes", |_| {
        program_of(&ipc, "buffer", "glass").map(|(pad, _)| pad) == Some(SMALL_PAD)
            && program_of(&ipc, "node", "pane").map(|(pad, _)| pad) == Some(SMALL_PAD)
    });
    save_over(&config_path, &config("software", "    radius 0\n", &plugin, ""));
    session.wait_for("a radius of 0 takes the blur off", |_| {
        program_of(&ipc, "buffer", "glass").is_none() && program_of(&ipc, "node", "pane").is_none()
    });
    save_over(&config_path, &config("software", "", &plugin, ""));
    session.wait_for("the default look is back", |_| {
        program_of(&ipc, "buffer", "glass").map(|(pad, _)| pad) == Some(DEFAULT_PAD)
    });

    // The plugin that owns the nodes takes the tags away, and the blur goes with them.
    save_over(&config_path, &config("software", "", &plugin, "    tagged false\n"));
    session.wait_for("the nodes lose the blur with their tags", |_| {
        program_of(&ipc, "buffer", "glass").is_none()
            && program_of(&ipc, "buffer", "frosted").is_none()
            && program_of(&ipc, "node", "pane").is_none()
            && skipped_of(&ipc, "buffer", "glass").is_empty()
    });
    save_over(&config_path, &config("software", "", &plugin, ""));
    let ipc = wait_for_the_blur(&mut session);
    assert_the_tagged_nodes_have_the_blur(&ipc);

    let log = session.log_text();
    assert!(
        !log.lines()
            .any(|line| line.contains("blur: ") && !line.contains("blur: radius ")),
        "no listener of the plugin failed: {log}"
    );
    assert!(session.exited().is_none(), "{log}");
}

#[test]
fn on_the_gles_renderer_a_tagged_buffer_has_the_blur_program_and_nothing_is_skipped() {
    let (_prefix, mut session, _plugin) = start("gles");
    let ipc = wait_for_the_blur(&mut session);
    if !draws_programs(&ipc) {
        println!("skipping the GLES session test: the session fell back to a renderer that draws no program");
        return;
    }
    assert_the_tagged_nodes_have_the_blur(&ipc);
    for (class, name) in [("buffer", "glass"), ("buffer", "frosted"), ("node", "pane")] {
        assert!(
            skipped_of(&ipc, class, name).is_empty(),
            "GLES draws the blur on {name}: {:?}",
            skipped_of(&ipc, class, name)
        );
    }
    let log = session.log_text();
    assert!(session.exited().is_none(), "{log}");
}
