//! Example 24: the scene of `libgnoblin-std`.
//!
//! A scene node is a node of the compositor's tree that the library makes for the plugin. This plugin makes a perspective camera and a
//! view that draws the first window through it, places both, mounts them under the scene's root, and logs the placement it reads
//! back. Every line it logs starts with `scene:`.
//!
//! Build it with `cargo build -p gnoblin-example-native-scene` and turn it on with a `native-scene` block in `config.kdl`;
//! `examples/README.md` shows how.

use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{Camera3D, Projection, Scene, SceneSize, Vec3, View};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?.std()?;
    let scene = Scene::get(&objects)?;

    let camera = Camera3D::new(&objects)?;
    camera.set_id("cam")?;
    camera.set_projection(Projection::Perspective)?;
    camera.set_fov(70.0)?;
    camera.set_position(&Vec3 { x: 1.0, y: 2.0, z: 3.0 })?;
    scene.add(&camera.as_scene_node()?)?;

    let view = View::new(&objects)?;
    view.set_id("panel")?;
    // The camera first: a size written to a view that has a camera is in metres (here 0.4 x 0.3 m, 400 x 300 units of the
    // camera's millimetre), and one written before the camera is taken as pixels.
    view.set_camera(&camera)?;
    view.set_size(&SceneSize {
        width: 0.4,
        height: 0.3,
    })?;
    view.set_position(&Vec3 {
        x: 0.5,
        y: 0.2,
        z: -1.4,
    })?;
    scene.add(&view.as_scene_node()?)?;

    let at = view.position()?.unwrap_or_default();
    g.log(&format!(
        "scene: the view {} is node {} at {} {} {}, the camera {} is node {} with fov {}",
        view.id()?,
        view.node()?,
        at.x,
        at.y,
        at.z,
        camera.id()?,
        camera.node()?,
        camera.fov()?
    ));
    // The nodes are retained: they stay in the tree when the plugin lets go of its references.
    Ok(())
}
