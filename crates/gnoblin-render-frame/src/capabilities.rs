//! What a renderer draws, as the renderer itself states it.
//!
//! Each renderer crate states two answers. `DRAWS` is a constant: what its code draws on a device that has everything
//! it uses. `device_draws()` is a method: what one renderer draws on the device it is on, which is the constant
//! narrowed by that device (a Vulkan device with no depth-stencil format draws no View). A backend reads an instance's
//! answer, and the constant only before it has an instance, so a renderer that gains an effect changes one constant in
//! its own crate and no table anywhere else.

/// The effect kinds a GPU renderer draws on a layer a matrix places (in 3D, or turned about the depth axis): everything
/// drawn on the layer's own plane. A filter, a shader and a program read pictures of the flat output and are not drawn
/// there.
pub const SPATIAL_EFFECTS: &[&str] = &["shadow", "inset-shadow", "border", "background"];

/// What one renderer draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Draws {
    /// The effect kinds it draws, by `gnoblin_render::Pass::name`, in the order the renderer lists them (the order a
    /// plugin reads them in). A node's effect of any other kind is named in the node's `skipped` list.
    pub effect_kinds: &'static [&'static str],
    /// The effect kinds of `effect_kinds` it also draws on a layer a matrix places ([`SPATIAL_EFFECTS`] for a GPU
    /// renderer). A placed node's effect of any other kind is named `unsupported-effect-on-3d`.
    pub spatial_effects: &'static [&'static str],
    /// Whether it draws a layer through its mesh (`gnoblin_render::Mesh`). Otherwise a bent node is drawn flat and names
    /// its mesh in its `skipped` list.
    pub meshes: bool,
    /// Whether it draws a View's source subtree into a texture on the GPU. Otherwise a View is drawn on the CPU, which
    /// is the reference path.
    pub views: bool,
}

impl Draws {
    /// A renderer that draws no effect and no View on the GPU: the answer of a renderer this build does not have, and
    /// of a backend with no renderer at all.
    pub const NOTHING: Self = Self {
        effect_kinds: &[],
        spatial_effects: &[],
        meshes: false,
        views: false,
    };
}

impl Default for Draws {
    fn default() -> Self {
        Self::NOTHING
    }
}
