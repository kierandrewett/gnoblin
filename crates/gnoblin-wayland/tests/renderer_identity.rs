//! What draws an output, on its screen node, in a real session: `renderer_kind`, `renderer_api_version`,
//! `renderer_device`, `renderer_driver` and `renderer_driver_info`, as the renderer read them from the driver.
//!
//! The software renderer runs everywhere. The GLES and Vulkan sessions run where the machine can create the renderer (a
//! software driver such as llvmpipe or lavapipe is enough) and say so when it cannot.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessConfig};
use gnoblin_backend::render::renderer::RendererKind;
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::NodeId;
use session::plugin::Plugin;
use session::{Client, Session, TIMEOUT};

/// The window's colour as `wl_shm` stores it (blue, green, red, alpha).
const RED_BGRA: [u8; 4] = [0, 0, 255, 255];

/// What the screen node says draws it.
#[derive(Debug)]
struct Published {
    kind: String,
    api_version: String,
    device: String,
    driver: String,
    driver_info: String,
}

fn text(plugin: &Plugin, screen: NodeId, key: &str) -> String {
    match plugin.published(screen, key) {
        Some(TreeValue::Text(text)) => text,
        // A value equal to the node's default (empty) is not announced.
        None => String::new(),
        Some(other) => panic!("{key} is text, not {other:?}"),
    }
}

/// Starts a session on `backend`, maps a window so the output draws, and answers what its screen node says draws it.
fn published_on(backend: Headless) -> Published {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_on(backend, hooks);
    let (sender, receiver) = std::sync::mpsc::channel();
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _window = client.map_solid_window("org.gnoblin.Renderer", "Renderer", (200, 150), RED_BGRA);
        let screen = plugin.wait_screen_nodes(1)[0];
        let deadline = Instant::now() + TIMEOUT;
        while plugin.published(screen, "renderer_kind").is_none() {
            assert!(Instant::now() < deadline, "the output never published what draws it");
            thread::sleep(Duration::from_millis(5));
        }
        let published = Published {
            kind: text(&plugin, screen, "renderer_kind"),
            api_version: text(&plugin, screen, "renderer_api_version"),
            device: text(&plugin, screen, "renderer_device"),
            driver: text(&plugin, screen, "renderer_driver"),
            driver_info: text(&plugin, screen, "renderer_driver_info"),
        };
        assert_eq!(
            plugin.published_all(screen, "renderer_kind").len(),
            1,
            "a steady renderer is published once"
        );
        sender.send(published).expect("the test thread waits for the answer");
    });
    receiver.recv().expect("the session answered")
}

/// A headless backend drawing with `kind`, or `None` where the machine cannot create that renderer.
fn headless(kind: RendererKind) -> Option<Headless> {
    let backend = Headless::with_config(HeadlessConfig {
        renderer: kind,
        ..HeadlessConfig::default()
    });
    if backend.is_err() {
        println!("skipping the {} renderer: the machine cannot create it", kind.name());
    }
    backend.ok()
}

#[test]
fn the_software_renderer_is_pixman_with_no_device() {
    let published = published_on(Headless::new());
    assert_eq!(published.kind, "software");
    assert_eq!(published.driver, "pixman");
    assert_eq!(published.api_version, "", "{published:?}");
    assert_eq!(published.device, "", "{published:?}");
    assert_eq!(published.driver_info, "", "{published:?}");
}

#[test]
fn a_vulkan_output_names_its_device_and_driver() {
    let Some(backend) = headless(RendererKind::Vulkan) else {
        return;
    };
    let published = published_on(backend);
    println!("{published:?}");
    assert_eq!(published.kind, "vulkan");
    let parts: Vec<&str> = published.api_version.split('.').collect();
    assert!(
        parts.len() == 3 && parts.iter().all(|part| part.parse::<u32>().is_ok()) && parts[0] == "1",
        "a Vulkan version is 1.minor.patch: {published:?}"
    );
    assert!(
        !published.device.is_empty(),
        "the driver names the device: {published:?}"
    );
    assert!(
        !published.driver.is_empty(),
        "a Vulkan 1.2 driver names itself: {published:?}"
    );
}

#[test]
fn a_gles_output_names_its_device_and_version() {
    let Some(backend) = headless(RendererKind::Gles) else {
        return;
    };
    let published = published_on(backend);
    println!("{published:?}");
    assert_eq!(published.kind, "gles");
    let parts: Vec<&str> = published.api_version.split('.').collect();
    assert!(
        parts.len() == 2 && parts[0] == "3" && parts[1].parse::<u32>().is_ok(),
        "the renderer needs OpenGL ES 3: {published:?}"
    );
    assert!(
        !published.device.is_empty(),
        "GL_RENDERER names the device: {published:?}"
    );
}
