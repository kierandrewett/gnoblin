//! The WGSL sources of the passes, as the compiler receives them.
//!
//! Every fragment stage is the preamble plus a body plus an entry point, concatenated at
//! compile time, so every shipped pass goes through exactly one path.

/// The vertex stage every pass shares.
pub const VERTEX: &str = include_str!("wgsl/quad.wgsl");

/// A rectangle of one colour, with the layer's corner radius and opacity.
pub const SOLID: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/solid.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

/// A layer's own pixels: cropped, scaled, tinted and clipped to its corner radius.
pub const SURFACE: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/surface.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

/// A drop shadow behind a layer.
pub const SHADOW: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/shadow.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

/// An inset shadow: the layer's own shape, shaded inwards from the edge of a hole cut from it.
pub const INSET_SHADOW: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/inset_shadow.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

/// A border: a ring along the edge of a layer's rounded silhouette, drawn over the layer.
pub const BORDER: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/border.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

/// One axis of the Gaussian blur of the backdrop behind a layer.
pub const BLUR: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/blur.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

/// The whole-output view pass: the magnifier and the colour matrix, applied to a copy of the
/// finished output. It has its own uniform block.
pub const VIEW: &str = include_str!("wgsl/view.wgsl");

/// The whole-output downsample pass of a supersampled output: the virtual surface averaged down to the real mode. It
/// has its own uniform block.
pub const DOWNSAMPLE: &str = include_str!("wgsl/downsample.wgsl");

/// The GLES pass that draws a two-plane YUV buffer (NV12, P010) into an RGBA texture of its size, from the luma and
/// chroma planes imported as textures of their own. It has its own two uniform blocks: the matrix and the chroma scale
/// (`crate::yuv`).
pub const YUV: &str = concat!(include_str!("wgsl/yuv_convert.wgsl"), include_str!("wgsl/yuv.wgsl"));

/// The Vulkan compute pass that makes the RGBA texture of an imported GPU buffer: a two-plane YUV buffer converted with
/// the same matrix as [`YUV`], or a packed one in any tiling copied, the right way up. It writes `rgba8unorm`;
/// [`yuv_compute`] names another storage format (a ten-bit buffer's texture).
pub const YUV_COMPUTE: &str = concat!(
    include_str!("wgsl/yuv_convert.wgsl"),
    include_str!("wgsl/yuv_compute.wgsl")
);

/// The storage image [`YUV_COMPUTE`] declares.
const YUV_COMPUTE_OUT: &str = "texture_storage_2d<rgba8unorm, write>";

/// [`YUV_COMPUTE`] writing a storage image of the WGSL storage format `format`: `rgb10a2unorm` or `rgba16float` for the
/// texture of a ten-bit buffer (`abgr2101010`, `argb2101010` and their padded forms, or P010), which eight bits would
/// round.
#[must_use]
pub fn yuv_compute(format: &str) -> String {
    YUV_COMPUTE.replace(YUV_COMPUTE_OUT, &format!("texture_storage_2d<{format}, write>"))
}

/// The colour functions of `crate::colour` on the GPU (`GnoblinColour` and `gnoblin_colour_convert`), for a pass to
/// include.
pub const COLOUR_FUNCTIONS: &str = include_str!("wgsl/colour.wgsl");

/// The pass that draws a texture into another colour space (`crate::colour::ColourTransform`): a surface's picture into
/// its output's working space once per commit, and an HDR output's working space into its HDR10 signal at scan-out. Its
/// one uniform block is the packed transform; the result keeps the source's memory row order.
pub const COLOUR: &str = concat!(include_str!("wgsl/colour.wgsl"), include_str!("wgsl/colour_pass.wgsl"));

/// The Vulkan compute form of [`COLOUR`]: the conversion written into a storage image, the transform and the region in
/// push constants. It writes `rgba8unorm`; [`colour_compute`] names another storage format.
pub const COLOUR_COMPUTE: &str = concat!(
    include_str!("wgsl/colour.wgsl"),
    include_str!("wgsl/colour_compute.wgsl")
);

/// The storage image [`COLOUR_COMPUTE`] declares.
const COLOUR_COMPUTE_OUT: &str = "texture_storage_2d<rgba8unorm, write>";

/// [`COLOUR_COMPUTE`] writing a storage image of the WGSL storage format `format`: `rgba8unorm` for an SDR working space,
/// `rgba16float` for an HDR one, `rgb10a2unorm` for an HDR10 signal.
#[must_use]
pub fn colour_compute(format: &str) -> String {
    COLOUR_COMPUTE.replace(COLOUR_COMPUTE_OUT, &format!("texture_storage_2d<{format}, write>"))
}

/// What goes in front of a user shader's source: the shared preamble, then the user pass's own uniform block, the backdrop's
/// bindings and the `backdrop` function. The text comes first so that a refusal's line number is the user's, counted from
/// the end of this prefix (`shader::user`).
pub const USER_PREFIX: &str = concat!(include_str!("wgsl/preamble.wgsl"), include_str!("wgsl/user_block.wgsl"),);

/// What goes after a user shader's source: the `shade` body that calls the plugin's `effect`, and the shared entry point.
pub const USER_SUFFIX: &str = concat!(include_str!("wgsl/user_shade.wgsl"), include_str!("wgsl/effect.wgsl"),);

/// What goes in front of a program pass's source: the shared preamble, then the program's own uniform block, the second
/// input's bindings and the functions a pass may call. As for [`USER_PREFIX`], the text comes first so a refusal's line number
/// is the plugin's (`shader::program`).
pub const PROGRAM_PREFIX: &str = concat!(
    include_str!("wgsl/preamble.wgsl"),
    include_str!("wgsl/program_block.wgsl"),
);

/// What goes after a program pass's source: the `shade` body that calls the plugin's `draw`, and the shared entry point.
pub const PROGRAM_SUFFIX: &str = concat!(
    include_str!("wgsl/program_shade.wgsl"),
    include_str!("wgsl/effect.wgsl"),
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pass_declares_the_entry_point() {
        let mut computes: Vec<String> = ["rgba8unorm", "rgba16float", "rgb10a2unorm"]
            .into_iter()
            .map(colour_compute)
            .collect();
        assert!(
            COLOUR_COMPUTE.contains(COLOUR_COMPUTE_OUT),
            "the pass declares what is replaced"
        );
        assert!(computes[1].contains("texture_storage_2d<rgba16float, write>"));
        assert!(
            YUV_COMPUTE.contains(YUV_COMPUTE_OUT),
            "the import pass declares what is replaced"
        );
        let wide = yuv_compute("rgb10a2unorm");
        assert!(wide.contains("texture_storage_2d<rgb10a2unorm, write>"));
        computes.extend([wide, yuv_compute("rgba16float")]);
        let mut passes = vec![
            (YUV, naga::ShaderStage::Fragment),
            (YUV_COMPUTE, naga::ShaderStage::Compute),
            (COLOUR, naga::ShaderStage::Fragment),
        ];
        passes.extend(computes.iter().map(|pass| (pass.as_str(), naga::ShaderStage::Compute)));
        for (pass, stage) in passes {
            let module = naga::front::wgsl::Frontend::new()
                .parse(pass)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(pass)));
            // The compute conversion takes its transform in push constants (naga's immediates), which every Vulkan device
            // has.
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::IMMEDIATES,
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{error:?}"));
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|entry| entry.name == super::super::ENTRY && entry.stage == stage),
                "the conversion passes enter through the shared entry point"
            );
        }
        for pass in [SOLID, SURFACE, SHADOW, INSET_SHADOW, BORDER, BLUR] {
            assert!(pass.contains("fn shade("), "a pass defines its body");
            assert!(pass.contains("fn gnoblin_entry("), "and the shared entry point");
        }
        assert!(VERTEX.contains("fn gnoblin_entry("));
    }

    #[test]
    fn the_preamble_block_is_the_packed_size() {
        let preamble = include_str!("wgsl/preamble.wgsl");
        assert!(preamble.contains("axes: vec2<f32>,"), "the fixed members are declared");
        assert!(
            preamble.contains("grade: vec4<f32>,"),
            "the grade is declared before the scalars"
        );
        assert_eq!(super::super::uniforms::BLOCK_BYTES, 112);
    }
}
