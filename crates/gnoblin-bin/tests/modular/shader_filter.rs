//! The custom shader pass through the std library, in a real session: a `ShaderFilter` of a Rust plugin reaches the window's node in the
//! compositor's tree as a `shader` effect, and the way it is refused when the user switched shaders off is what the user sees.
//!
//! The plugin is the shipped binary on a headless backend with a Wayland client that stays connected, and what is asserted is what the compositor's
//! tree holds (read over the socket) and what the session logs, not what the plugin believes. `compositor.user-shaders` is on by default and is a
//! setting of the accepted configuration document, read when the compositor starts. The test of a plugin with shaders switched off starts over
//! the plugin settings layer an earlier login's plugins committed, kept where the binary reads it (`XDG_STATE_HOME`) under the `config.kdl` that
//! enables the plugin; `native_settings.rs` shows a plugin writing the setting itself.
//!
//! What this cannot prove is a pixel: a headless session draws with the software renderer, which has no shader compiler and lists the pass as
//! skipped. The renderer lanes prove the drawing; the tests here assert the tree, the listing and the refusals. If the headless renderer comes to
//! draw shaders, the seat says so (`effect_kinds`) and the same tests assert that nothing is listed skipped.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use gnoblin_config::{Config, Store, Value};

use crate::support::native_plugin::{Gnoblin, Home, Launch, Typist, staged_library_path, std_plugins};
use crate::support::{Mapper, snapshot};

/// The evdev code of `w`.
const KEY_W: u32 = 17;

/// The tint of the example, as its `params` say: orange, a quarter of the way.
const TINT_PARAMS: [f64; 4] = [1.0, 0.55, 0.2, 0.25];

/// A home whose plugin settings layer says `compositor.user-shaders = user_shaders`, kept for the `config.kdl` of the configuration directory.
/// Returns the home and that file's path.
fn home_with(user_shaders: bool) -> (Home, PathBuf) {
    home_with_document(serde_json::json!({"compositor": {"user-shaders": user_shaders}}))
}

/// A home whose plugin settings layer is `document`: what an earlier login's plugins committed, kept beside the last accepted document for
/// the `config.kdl` of the configuration directory, which the session lays over it. The file does not exist yet; the session writes it with
/// the plugin's block. Returns the home and that file's path.
pub(crate) fn home_with_document(document: serde_json::Value) -> (Home, PathBuf) {
    let home = Home::new();
    let source = home.root().join("config/gnoblin/config.kdl");
    let state = home.root().join("state");
    fs::create_dir(&state).expect("the state directory");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).expect("the state mode");
    let document = Value::from_json(&document).expect("a document");
    Store::new(&state)
        .plugin_settings()
        .save(&source, &Config::from_value(document).expect("a valid document"))
        .expect("the plugin settings layer is stored");
    (home, source)
}

/// A session that runs the native plugin at `plugin`, in `home`.
pub(crate) fn start_native(home: Home, plugin: &Path) -> Gnoblin {
    let launch = Launch::compositor(&[])
        .with_plugin(plugin)
        .with_env("LD_LIBRARY_PATH", &staged_library_path());
    let mut session = Gnoblin::launch(home, launch);
    session.wait_plugin_runs();
    session
}

/// The last accepted document of the session at `ipc`, as JSON, once it holds one.
pub(crate) fn accepted_document(ipc: &Path) -> Option<serde_json::Value> {
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    let transport = gnoblin_client::unix::UnixTransport::connect(ipc).ok()?;
    let mut client =
        gnoblin_client::Client::connect(transport, gnoblin_proto::Version::new(major, minor, patch)).ok()?;
    let (_, bytes) = client.configuration().ok()??;
    serde_json::from_slice(&bytes).ok()
}

/// One entry of a node's `effects` list: `(kind, source, params)`.
type Held = (String, String, Vec<f64>);

/// The effects the window node of `app` holds, or `None` while the window has no node.
fn effects_of(ipc: &Path, app: &str) -> Option<Vec<Held>> {
    let node = snapshot(ipc)
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)?;
    Some(
        node.props
            .iter()
            .find(|prop| prop.key == "effects")
            .map(|prop| {
                prop.value_effects
                    .iter()
                    .map(|effect| (effect.kind.clone(), effect.source.clone(), effect.params.clone()))
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// What the compositor lists as undrawn on the window node of `app`.
fn skipped_of(ipc: &Path, app: &str) -> Vec<String> {
    snapshot(ipc)
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
        .and_then(|node| {
            node.props
                .iter()
                .find(|prop| prop.key == "skipped")
                .map(|prop| prop.value_texts.clone())
        })
        .unwrap_or_default()
}

/// Whether the active renderer draws the shader kind: the seat lists the kinds it draws.
fn renderer_draws_shaders(ipc: &Path) -> bool {
    snapshot(ipc).iter().any(|node| {
        node.class == "seat"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "effect_kinds" && prop.value_texts.iter().any(|kind| kind == "shader"))
    })
}

fn shaders(held: &[Held]) -> Vec<&Held> {
    held.iter().filter(|(kind, _, _)| kind == "shader").collect()
}

/// A window of `app` has been mapped, the library has written its style, and the node holds one shader effect that is the example's tint.
#[track_caller]
fn assert_tinted(session: &mut Gnoblin, mapper: &mut Mapper, app: &str) {
    let ipc = session.ipc();
    mapper.map_window(app, "Tinted");
    session.wait_for("the shader reaches the window's node", |_| {
        effects_of(&ipc, app).is_some_and(|held| shaders(&held).len() == 1)
    });
    let on_node = effects_of(&ipc, app).expect("the node");
    let (_, source, params) = shaders(&on_node)[0].clone();
    assert!(
        source.contains("fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32)"),
        "the node holds the plugin's source: {source}"
    );
    assert!(
        params.len() == TINT_PARAMS.len()
            && params
                .iter()
                .zip(TINT_PARAMS)
                .all(|(got, wanted)| (got - wanted).abs() < 1e-6),
        "the node holds the plugin's numbers: {params:?}"
    );
    // A renderer that draws shaders lists nothing; one that does not (the software renderer of a headless session) says so on the node.
    if renderer_draws_shaders(&ipc) {
        assert!(skipped_of(&ipc, app).is_empty(), "{:?}", skipped_of(&ipc, app));
    } else {
        session.wait_for("the node lists the shader as undrawn by this renderer", |_| {
            skipped_of(&ipc, app) == ["shader: unsupported-by-renderer"]
        });
    }
    assert!(
        session.log_text().lines().all(|line| !line.contains("ERROR")),
        "{}",
        session.log_text()
    );
}

#[test]
fn a_rust_plugin_tints_a_window_with_a_shader_filter_by_default() {
    let mut session = start_native(Home::new(), &std_plugins().shader_tint);
    let mut mapper = Mapper::connect(&session.wayland());
    assert_tinted(&mut session, &mut mapper, "tint.rs");
}

#[test]
fn with_the_setting_switched_off_a_rust_plugin_reads_why_from_the_style_warnings() {
    // What an earlier login committed: `compositor.user-shaders = false`.
    let (home, _) = home_with(false);
    let mut session = start_native(home, &std_plugins().shader_tint);
    let ipc = session.ipc();
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("off.rs", "Off");
    let mut typist = Typist::connect(&session.wayland());
    // The chord reports the windows' warnings; a window that is not yet styled reports none, so it is pressed until it does.
    let said = {
        let mut found = None;
        session.wait_for("the style warnings name the shader filter", |session| {
            typist.super_plus(KEY_W);
            found = session.log().into_iter().find(|line| {
                line.text
                    .contains("shader tint: not applied: style.filter: a ShaderFilter is not drawn")
            });
            found.is_some()
        });
        found.expect("the wait ended with the line")
    };
    assert!(said.text.contains("compositor.user-shaders"), "{}", said.text);
    assert!(
        effects_of(&ipc, "off.rs").is_some_and(|held| shaders(&held).is_empty()),
        "no shader reaches the node"
    );
}
