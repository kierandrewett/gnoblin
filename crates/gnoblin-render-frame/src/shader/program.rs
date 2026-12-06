//! The validator of a program pass: one pass of a plugin's `program` effect, its WGSL source in, a refusal with a line and a
//! column, or the module the renderers compile out.
//!
//! The checks are the user shader's ([`super::user`]): the same loops, the same read and expression limits, no declared
//! variable, texture, buffer, override or entry point. Only the wrapper differs.
//!
//! # The contract
//!
//! The plugin writes one function and may write constants, helper functions and structs:
//!
//! ```wgsl
//! fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32>
//! ```
//!
//! - `uv` is the point of the program's area this pixel shows: the node's rectangle grown by the program's `pad`, `(0, 0)` at
//!   its top-left and `(1, 1)` at its bottom-right, whatever the scale of the pass's picture;
//! - `p` is the pass's numbers (at most eight, the ones not written are zero);
//! - `t` is the program's time in seconds;
//! - the result is a premultiplied colour, which the wrapper clamps to a valid one.
//!
//! The wrapper adds what the plugin may call:
//!
//! | function | answers |
//! | -------- | ------- |
//! | `first(uv)`, `second(uv)` | the premultiplied colour of the pass's first or second input at `uv`, the nearest edge pixel outside `0..1` |
//! | `first_texel()`, `second_texel()` | one pixel of that input, in `uv` units |
//! | `target_texel()` | one pixel of the picture the pass draws, in `uv` units |
//! | `logical_pixel()` | one logical pixel, in `uv` units |
//! | `node_rect()` | the node's rectangle in `uv`: left, top, right, bottom |
//!
//! An input is the backdrop (the layers below the node, every secure layer drawn black, as a user shader's `backdrop` reads
//! them), the node's own pixels, or the picture an earlier pass of the program drew. Nothing a pass computes leaves the frame:
//! its picture is read by later passes and the last one is drawn as the node's glass.
//!
//! The limits are the user shader's; the number of passes, their scales and their inputs are checked where the program enters
//! the scene (`gnoblin_render::Program`).

use super::ShaderError;
use super::sources::{PROGRAM_PREFIX, PROGRAM_SUFFIX};
use super::user::{Contract, Validated, validate_with};

/// The function a program pass's source must define.
pub const DRAW_SIGNATURE: &str = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32>";

/// A program pass: `fn draw`, its two inputs and the program's geometry.
const PROGRAM: Contract = Contract {
    pass: "program pass",
    prefix: PROGRAM_PREFIX,
    suffix: PROGRAM_SUFFIX,
    function: "draw",
    signature: DRAW_SIGNATURE,
    globals: &[
        "gnoblin",
        "gnoblin_program",
        "gnoblin_tex",
        "gnoblin_sampler",
        "gnoblin_backdrop_tex",
        "gnoblin_backdrop_sampler",
    ],
    reserved: "`shade`, `first`, `second`, `first_texel`, `second_texel`, `target_texel`, `logical_pixel`, `node_rect`, `GnoblinEffectOut`",
};

/// Checks a program pass's `source` and returns the module, or the first thing wrong with it, at the line and column of the
/// plugin's own text. [`Validated::second`] says whether the pass reads its second input.
///
/// # Errors
///
/// A [`ShaderError`] whose line and column count the plugin's source (the first line is 1), or are 0 when the refusal has no
/// place in it: a source that is empty or too long, or a missing or mistyped `draw`.
pub fn validate(source: &str) -> Result<Validated, ShaderError> {
    validate_with(&PROGRAM, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COPY: &str =
        "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return first(uv) * p[0];\n}\n";

    #[test]
    fn a_pass_that_reads_its_first_input_validates_and_reads_no_second() {
        let checked = validate(COPY).expect("a valid pass");
        assert!(!checked.second(), "it never calls `second`");
        assert_eq!(checked.samples(), 1);
        assert!(
            checked.wgsl().contains("fn gnoblin_entry("),
            "the wrapper's entry point"
        );
    }

    #[test]
    fn a_pass_that_mixes_two_inputs_reads_its_second() {
        let source = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return mix(first(uv), second(uv + target_texel()), p[0]);\n}\n";
        let checked = validate(source).expect("a valid pass");
        assert!(checked.second());
        assert_eq!(checked.samples(), 2);
    }

    #[test]
    fn a_separable_sweep_of_nine_taps_fits_the_read_limit() {
        let source = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    var total = vec4<f32>(0.0);\n    for (var i = -4; i <= 4; i++) {\n        total += first(uv + vec2<f32>(p[0], p[1]) * f32(i)) / 9.0;\n    }\n    return total;\n}\n";
        assert_eq!(validate(source).expect("a valid pass").samples(), 9);
    }

    #[test]
    fn a_pass_over_the_read_limit_is_refused_at_draw() {
        let source = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    var total = vec4<f32>(0.0);\n    for (var i = 0; i < 17; i++) {\n        total += first(uv * f32(i));\n    }\n    return total;\n}\n";
        let error = validate(source).expect_err("seventeen reads").to_string();
        assert!(error.contains("`draw` reads a texture up to 17 times"), "{error}");
        assert!(
            error.contains("program pass"),
            "a refusal names the kind of pass: {error}"
        );
    }

    #[test]
    fn a_user_shader_is_not_a_program_pass_and_the_refusal_says_what_is() {
        let shader =
            "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return c;\n}\n";
        let error = validate(shader).expect_err("no `draw`").to_string();
        assert!(error.contains(DRAW_SIGNATURE), "{error}");
    }

    #[test]
    fn a_pass_that_declares_a_binding_or_loops_without_bound_is_refused_with_its_line() {
        let texture = "@group(3) @binding(0) var stolen: texture_2d<f32>;\nfn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return first(uv);\n}\n";
        let error = validate(texture).expect_err("a binding").to_string();
        assert!(error.contains("line 1"), "{error}");
        let endless = "fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    var x = 0.0;\n    loop {\n        x += 1.0;\n    }\n    return vec4<f32>(x);\n}\n";
        let error = validate(endless).expect_err("an unbounded loop").to_string();
        assert!(error.contains("line 3"), "{error}");
    }
}
