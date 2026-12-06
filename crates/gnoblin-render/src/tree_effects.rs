//! A node's `effects` list on the wire and as render passes.
//!
//! This is the only place an `effect` entry becomes a [`Pass`] and back. A plugin sets the list
//! with a `list_effect` value; each entry is checked here, and a snapshot or a change batch
//! echoes the passes the scene kept. The `window.add_effect` call and the window's `effect`
//! objects this replaced are gone.
//!
//! `blur`, `shadow` (outer, or inset with `inset`), `border`, `background`, `filter`, `shader` and `program` exist. Any other
//! kind is an error with a reason, as is a `shader` or a `program` while the `compositor.user-shaders` setting is off or when
//! a source does not validate, and the caller refuses the whole list rather than draw part of it. A value outside the
//! renderer's documented range is refused by [`Pass::validate`], and its text is the reason.
//!
//! A shader's or a program pass's source is checked by a [`ShaderCheck`] the caller passes: the compositor's compiles the
//! source with the renderers' validator and asks the frame-cost watchdog, which this crate cannot name. [`UserShadersOff`] is
//! the check of a session that takes no user shaders.

use gnoblin_proto::tree::{effect, effect_pass};
use gnoblin_types::{Color, Vec3};

use crate::{
    BlurParams, Border, FilterParams, MAX_PROGRAM_PASSES, MAX_SHADER_PARAMS, Pass, PassInput, Program, ProgramPass,
    ShaderKey, ShaderPass, Shadow,
};

/// What a write of a `shader` or `program` entry is checked against besides its params, in this order: whether the session
/// takes user shaders at all (the `compositor.user-shaders` setting), whether the source (or the program) was refused for the
/// session, and whether each source validates.
pub trait ShaderCheck {
    /// Whether a `shader` or `program` entry is accepted at all.
    fn accepts_shaders(&self) -> bool;
    /// Why `source` is refused for the session before it is compiled, or `None` when it is not.
    fn refused(&self, source: &str) -> Option<String>;
    /// Why the program or shader of `key` is refused for the session, or `None` when it is not.
    fn refused_key(&self, key: ShaderKey) -> Option<String>;
    /// Whether `source`, which validates, samples the backdrop; the reason it does not validate otherwise, naming its line
    /// and column.
    ///
    /// # Errors
    ///
    /// The validator's reason.
    fn validate(&self, source: &str) -> Result<bool, String>;
    /// Whether `source`, a program pass that validates, reads its second input; the reason it does not validate otherwise,
    /// naming its line and column.
    ///
    /// # Errors
    ///
    /// The validator's reason.
    fn validate_pass(&self, source: &str) -> Result<bool, String>;
}

/// The [`ShaderCheck`] of a session with user shaders switched off: every `shader` and `program` entry is refused, and no
/// source is looked at.
#[derive(Clone, Copy, Debug, Default)]
pub struct UserShadersOff;

impl ShaderCheck for UserShadersOff {
    fn accepts_shaders(&self) -> bool {
        false
    }

    fn refused(&self, _source: &str) -> Option<String> {
        None
    }

    fn refused_key(&self, _key: ShaderKey) -> Option<String> {
        None
    }

    fn validate(&self, _source: &str) -> Result<bool, String> {
        Err("user shaders are switched off".to_owned())
    }

    fn validate_pass(&self, _source: &str) -> Result<bool, String> {
        Err("user shaders are switched off".to_owned())
    }
}

/// The blur radius, in logical pixels, every blur effect draws with.
///
/// The `effect` record has no radius property, so the compositor fixes one. It sits inside the
/// renderer's accepted range and is the single value to change if the record gains a radius.
const BLUR_RADIUS: f32 = 12.0;

/// The render pass one wire entry draws as.
///
/// `shaders` says whether a `shader` entry is accepted (the `compositor.user-shaders` setting), which sources are refused
/// for the session and whether a source validates.
///
/// # Errors
///
/// The reason the entry is refused: an unknown kind, a `shader` while user shaders are off, whose source is refused for the
/// session, or whose source or params the validator refuses (its reason names the line and column), a colour that is not `#rrggbb`
/// or `#rrggbbaa`, or a value the renderer's range check rejects.
pub fn pass_from_wire(entry: &effect::Properties, shaders: &dyn ShaderCheck) -> Result<Pass, String> {
    match entry.kind.as_str() {
        "blur" => blur_pass(entry),
        "shadow" => shadow_pass(entry),
        "border" => border_pass(entry),
        "background" => background_pass(entry),
        "filter" => filter_pass(entry),
        "shader" => shader_pass(entry, shaders),
        "program" => program_pass(entry, shaders),
        other => Err(format!("unknown effect kind `{other}`")),
    }
}

/// The wire entry a render pass echoes as. A blur's colour is the tint and a shadow's is its
/// colour; each channel is quantised to eight bits, the form the compositor accepts.
pub fn wire_from_pass(pass: &Pass) -> effect::Properties {
    match pass {
        Pass::Blur(blur) => effect::Properties {
            kind: "blur".to_owned(),
            downscale: u64::from(blur.downscale.recip().round().clamp(1.0, f32::MAX) as u32),
            passes: u64::from(blur.passes),
            blur_radius: f64::from(blur.radius),
            brightness: f64::from(blur.brightness),
            contrast: f64::from(blur.contrast),
            saturation: f64::from(blur.saturation),
            noise: f64::from(blur.noise),
            tint: hex_colour(blur.tint),
            ..effect::Properties::default()
        },
        Pass::Shadow(shadow) => effect::Properties {
            kind: "shadow".to_owned(),
            offset_x: shadow.offset.x,
            offset_y: shadow.offset.y,
            blur_radius: f64::from(shadow.blur),
            spread: f64::from(shadow.spread),
            colour: hex_colour(shadow.color),
            frame: shadow.frame,
            inset: shadow.inset,
            ..effect::Properties::default()
        },
        Pass::Border(border) => effect::Properties {
            kind: "border".to_owned(),
            width: f64::from(border.width),
            offset: f64::from(border.offset),
            inset: border.inset,
            colour: hex_colour(border.color),
            ..effect::Properties::default()
        },
        Pass::Background { color } => effect::Properties {
            kind: "background".to_owned(),
            colour: hex_colour(*color),
            ..effect::Properties::default()
        },
        Pass::Filter(filter) => effect::Properties {
            kind: "filter".to_owned(),
            blur_radius: f64::from(filter.blur),
            saturation: f64::from(filter.saturate),
            brightness: f64::from(filter.brightness),
            contrast: f64::from(filter.contrast),
            ..effect::Properties::default()
        },
        Pass::Shader(shader) => effect::Properties {
            kind: "shader".to_owned(),
            source: shader.source().to_owned(),
            params: shader.params().iter().map(|value| f64::from(*value)).collect(),
            ..effect::Properties::default()
        },
        Pass::Program(program) => effect::Properties {
            kind: "program".to_owned(),
            program: program
                .passes()
                .iter()
                .map(|pass| effect_pass::Properties {
                    source: pass.source().to_owned(),
                    first: pass.first().spelling(),
                    second: pass.second().map(PassInput::spelling).unwrap_or_default(),
                    downscale: u64::from(pass.downscale()),
                    params: pass.params().iter().map(|value| f64::from(*value)).collect(),
                })
                .collect(),
            pad: f64::from(program.pad()),
            ..effect::Properties::default()
        },
    }
}

/// The program an entry asks for: refused while user shaders are off, then when a source or the program is refused for the
/// session, then each pass's inputs and params checked and its source validated by `shaders` (a refusal names the pass, its
/// line and its column), then the program's shape checked by [`Pass::validate`].
fn program_pass(entry: &effect::Properties, shaders: &dyn ShaderCheck) -> Result<Pass, String> {
    if !shaders.accepts_shaders() {
        return Err(
            "user shaders are switched off (`compositor.user-shaders`), and a program is made of them".to_owned(),
        );
    }
    if entry.program.is_empty() || entry.program.len() > MAX_PROGRAM_PASSES {
        return Err(format!(
            "a program has 1 to {MAX_PROGRAM_PASSES} passes, got {}",
            entry.program.len()
        ));
    }
    let mut passes = Vec::with_capacity(entry.program.len());
    for (index, wire) in entry.program.iter().enumerate() {
        let input = |text: &str| {
            PassInput::parse(text)
                .ok_or_else(|| format!("pass {index} reads `{text}`; an input is `backdrop`, `content` or `pass:N`"))
        };
        let first = input(&wire.first)?;
        let second = if wire.second.is_empty() {
            None
        } else {
            Some(input(&wire.second)?)
        };
        if wire.params.len() > MAX_SHADER_PARAMS {
            return Err(format!(
                "pass {index} takes at most {MAX_SHADER_PARAMS} params, got {}",
                wire.params.len()
            ));
        }
        let reads_second = shaders
            .validate_pass(&wire.source)
            .map_err(|reason| format!("pass {index}: {reason}"))?;
        if reads_second && second.is_none() {
            return Err(format!("pass {index} calls `second` but names no `second` input"));
        }
        // A downscale left at zero is full resolution, the documented default.
        let downscale = u32::try_from(wire.downscale.max(1)).unwrap_or(u32::MAX);
        let params: Vec<f32> = wire.params.iter().map(|value| *value as f32).collect();
        passes.push(ProgramPass::new(&wire.source, first, second, downscale, &params));
    }
    let program = Program::new(passes, entry.pad as f32);
    if let Some(reason) = shaders.refused_key(program.key()) {
        return Err(reason);
    }
    let pass = Pass::Program(program);
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// The shader pass an entry asks for: refused while user shaders are off, then when its source is refused for the session,
/// then its params checked, then its source validated by `shaders`. The reason of a refused source names its line and
/// column.
fn shader_pass(entry: &effect::Properties, shaders: &dyn ShaderCheck) -> Result<Pass, String> {
    if !shaders.accepts_shaders() {
        return Err(
            "user shaders are switched off (`compositor.user-shaders`): use a `blur`, `shadow`, `border`, `background` or `filter` effect, or draw a `Canvas`"
                .to_owned(),
        );
    }
    if let Some(reason) = shaders.refused(&entry.source) {
        return Err(reason);
    }
    if entry.params.len() > MAX_SHADER_PARAMS {
        return Err(format!(
            "a shader takes at most {MAX_SHADER_PARAMS} params, got {}",
            entry.params.len()
        ));
    }
    let backdrop = shaders.validate(&entry.source)?;
    let params: Vec<f32> = entry.params.iter().map(|value| *value as f32).collect();
    let pass = Pass::Shader(ShaderPass::new(&entry.source, &params, backdrop));
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// The blur pass an entry asks for, validated against the renderer's ranges.
///
/// `downscale` on the wire is the divisor (`1 / downscale` of full resolution), so the pass's
/// fraction is its reciprocal. A divisor of zero gives a non-finite fraction and is refused by
/// the range check rather than here.
fn blur_pass(entry: &effect::Properties) -> Result<Pass, String> {
    let tint = if entry.tint.is_empty() {
        Color::TRANSPARENT
    } else {
        parse_colour(&entry.tint)?
    };
    let pass = Pass::Blur(BlurParams {
        radius: BLUR_RADIUS,
        passes: u32::try_from(entry.passes).unwrap_or(u32::MAX),
        downscale: 1.0 / u32::try_from(entry.downscale).unwrap_or(u32::MAX) as f32,
        tint,
        brightness: entry.brightness as f32,
        contrast: entry.contrast as f32,
        saturation: entry.saturation as f32,
        noise: entry.noise as f32,
    });
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// The shadow pass an entry asks for, validated against the renderer's ranges.
fn shadow_pass(entry: &effect::Properties) -> Result<Pass, String> {
    let pass = Pass::Shadow(Shadow {
        offset: Vec3 {
            x: entry.offset_x,
            y: entry.offset_y,
            z: 0.0,
        },
        // The wire's blur radius is in logical pixels; the pass stores f32.
        blur: entry.blur_radius as f32,
        spread: entry.spread as f32,
        // The renderer multiplies the colour's alpha by this, so full opacity here leaves the
        // colour's own alpha in control.
        opacity: 1.0,
        color: parse_colour(&entry.colour)?,
        frame: entry.frame,
        inset: entry.inset,
    });
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// The border pass an entry asks for, validated against the renderer's ranges.
fn border_pass(entry: &effect::Properties) -> Result<Pass, String> {
    let pass = Pass::Border(Border {
        width: entry.width as f32,
        offset: entry.offset as f32,
        inset: entry.inset,
        color: parse_colour(&entry.colour)?,
    });
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// The background pass an entry asks for: its `colour`, validated against the renderer's range.
fn background_pass(entry: &effect::Properties) -> Result<Pass, String> {
    let pass = Pass::Background {
        color: parse_colour(&entry.colour)?,
    };
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// The filter pass an entry asks for: `blur_radius` is the blur of everything the node paints, and `saturation`, `brightness`
/// and `contrast` grade it. Validated against the renderer's ranges.
fn filter_pass(entry: &effect::Properties) -> Result<Pass, String> {
    let pass = Pass::Filter(FilterParams {
        blur: entry.blur_radius as f32,
        saturate: entry.saturation as f32,
        brightness: entry.brightness as f32,
        contrast: entry.contrast as f32,
    });
    pass.validate().map_err(|error| error.to_string())?;
    Ok(pass)
}

/// Parses `#rrggbb` or `#rrggbbaa` into a colour.
///
/// Any other text, the empty string included, is an error, so an effect that needs a colour
/// refuses it instead of drawing in a guessed one.
fn parse_colour(text: &str) -> Result<Color, String> {
    let refused = || format!("`{text}` is not a #rrggbb or #rrggbbaa colour");
    let hex = text.strip_prefix('#').ok_or_else(refused)?;
    let channel = |range: std::ops::Range<usize>| -> Option<u8> { u8::from_str_radix(hex.get(range)?, 16).ok() };
    let parsed = match hex.len() {
        6 => channel(0..2)
            .zip(channel(2..4))
            .zip(channel(4..6))
            .map(|((red, green), blue)| Color::from_rgba8(red, green, blue, 255)),
        8 => channel(0..2)
            .zip(channel(2..4))
            .zip(channel(4..6))
            .zip(channel(6..8))
            .map(|(((red, green), blue), alpha)| Color::from_rgba8(red, green, blue, alpha)),
        _ => None,
    };
    parsed.ok_or_else(refused)
}

/// `#rrggbbaa` for a colour, each channel rounded to eight bits.
fn hex_colour(colour: Color) -> String {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        channel(colour.r),
        channel(colour.g),
        channel(colour.b),
        channel(colour.a),
    )
}

#[cfg(test)]
mod tests {
    //! The wire entry to pass mapping, ported from the window effect stack this replaced, and the shader kind. The shader
    //! tests that need the renderers' validator are the compositor's (`ipc::tree_effects`), which owns that check.

    use super::*;

    /// An entry with the record's documented defaults for the given kind.
    fn entry(kind: &str) -> effect::Properties {
        effect::Properties {
            kind: kind.to_owned(),
            downscale: 2,
            passes: 3,
            algorithm: "kawase".to_owned(),
            brightness: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            blur_radius: 12.0,
            colour: "#00000080".to_owned(),
            ..effect::Properties::default()
        }
    }

    /// The pass of an entry in a session with user shaders off, the default.
    fn pass(entry: &effect::Properties) -> Result<Pass, String> {
        pass_from_wire(entry, &UserShadersOff)
    }

    /// A session that takes every shader source: the setting on and nothing refused, for a test about what the setting
    /// does not decide.
    struct EverySource;

    impl ShaderCheck for EverySource {
        fn accepts_shaders(&self) -> bool {
            true
        }

        fn refused(&self, _source: &str) -> Option<String> {
            None
        }

        fn refused_key(&self, _key: ShaderKey) -> Option<String> {
            None
        }

        fn validate(&self, _source: &str) -> Result<bool, String> {
            Ok(false)
        }

        /// Every source validates; it reads its second input when its text calls `second`.
        fn validate_pass(&self, source: &str) -> Result<bool, String> {
            Ok(source.contains("second("))
        }
    }

    fn program_entry(passes: &[(&str, &str, &str, u64)], pad: f64) -> effect::Properties {
        effect::Properties {
            kind: "program".to_owned(),
            program: passes
                .iter()
                .map(|(source, first, second, downscale)| effect_pass::Properties {
                    source: (*source).to_owned(),
                    first: (*first).to_owned(),
                    second: (*second).to_owned(),
                    downscale: *downscale,
                    params: vec![1.0, 2.0],
                })
                .collect(),
            pad,
            ..effect::Properties::default()
        }
    }

    #[test]
    fn a_program_is_a_pass_and_echoes_as_the_entry_that_made_it() {
        let entry = program_entry(
            &[
                ("fn draw() {} // reduce", "backdrop", "", 2),
                ("fn draw() {} // sweep", "pass:0", "", 2),
                ("fn draw() {} // mix second(", "pass:1", "content", 0),
            ],
            40.0,
        );
        let Ok(Pass::Program(program)) = pass_from_wire(&entry, &EverySource) else {
            panic!("a program");
        };
        assert_eq!(program.passes().len(), 3);
        assert_eq!(program.passes()[1].first(), PassInput::Pass(0));
        assert_eq!(program.passes()[2].second(), Some(PassInput::Content));
        assert_eq!(
            program.passes()[2].downscale(),
            1,
            "a downscale left at zero is full resolution"
        );
        assert!(program.reads(PassInput::Backdrop) && program.reads(PassInput::Content));
        let echoed = wire_from_pass(&Pass::Program(program.clone()));
        assert_eq!(echoed.kind, "program");
        assert_eq!(echoed.pad, 40.0);
        assert_eq!(echoed.program[2].first, "pass:1");
        assert_eq!(echoed.program[2].second, "content");
        assert_eq!(echoed.program[0].params, [1.0, 2.0]);
        assert_eq!(
            pass_from_wire(&echoed, &EverySource),
            Ok(Pass::Program(program)),
            "the echo writes the same program"
        );
    }

    #[test]
    fn a_program_whose_passes_do_not_fit_together_is_refused_with_the_pass_named() {
        let refused = |entry: effect::Properties| pass_from_wire(&entry, &EverySource).expect_err("refused");
        let forward = refused(program_entry(
            &[("fn draw() {}", "pass:1", "", 1), ("fn draw() {}", "backdrop", "", 1)],
            0.0,
        ));
        assert!(forward.contains("pass 0 reads pass 1"), "{forward}");
        let own = refused(program_entry(&[("fn draw() {}", "pass:0", "", 1)], 0.0));
        assert!(own.contains("pass 0 reads pass 0"), "{own}");
        let scale = refused(program_entry(&[("fn draw() {}", "backdrop", "", 3)], 0.0));
        assert!(scale.contains("1, 2, 4 or 8"), "{scale}");
        let input = refused(program_entry(&[("fn draw() {}", "screen", "", 1)], 0.0));
        assert!(input.contains("pass 0 reads `screen`"), "{input}");
        let unnamed = refused(program_entry(&[("fn draw() { second(uv); }", "backdrop", "", 1)], 0.0));
        assert!(unnamed.contains("names no `second`"), "{unnamed}");
        let pad = refused(program_entry(&[("fn draw() {}", "backdrop", "", 1)], 5000.0));
        assert!(pad.contains("program.pad"), "{pad}");
        let none = refused(program_entry(&[], 0.0));
        assert!(none.contains("1 to 20 passes"), "{none}");
        let many: Vec<(&str, &str, &str, u64)> = (0..21).map(|_| ("fn draw() {}", "backdrop", "", 1)).collect();
        assert!(refused(program_entry(&many, 0.0)).contains("got 21"));
        let off = pass_from_wire(
            &program_entry(&[("fn draw() {}", "backdrop", "", 1)], 0.0),
            &UserShadersOff,
        )
        .expect_err("refused while user shaders are off");
        assert!(off.contains("compositor.user-shaders"), "{off}");
    }

    const TINT: &str =
        "fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> {\n    return c * p[0];\n}\n";

    fn shader(source: &str, params: &[f64]) -> effect::Properties {
        effect::Properties {
            kind: "shader".to_owned(),
            source: source.to_owned(),
            params: params.to_vec(),
            ..effect::Properties::default()
        }
    }

    #[test]
    fn parses_six_and_eight_digit_colours() {
        assert_eq!(parse_colour("#ff0000"), Ok(Color::from_rgba8(255, 0, 0, 255)));
        assert_eq!(parse_colour("#00000080"), Ok(Color::from_rgba8(0, 0, 0, 128)));
        for bad in ["", "ff0000", "#ff00", "#gg0000", "#ff0000f"] {
            assert!(parse_colour(bad).is_err(), "`{bad}` is not a colour");
        }
    }

    #[test]
    fn blur_and_shadow_map_to_their_passes() {
        assert_eq!(pass(&entry("blur")).map(|pass| pass.name()), Ok("blur"));
        assert_eq!(pass(&entry("shadow")).map(|pass| pass.name()), Ok("shadow"));
    }

    #[test]
    fn blur_carries_the_wire_values_into_the_pass() {
        let mut blur = entry("blur");
        blur.downscale = 4;
        blur.passes = 5;
        blur.tint = "#ff000080".to_owned();
        blur.brightness = 1.5;
        blur.noise = 0.25;
        let Ok(Pass::Blur(params)) = pass(&blur) else {
            panic!("a valid blur maps to a blur pass");
        };
        assert_eq!(params.radius, BLUR_RADIUS);
        assert_eq!(params.passes, 5);
        assert_eq!(params.downscale, 0.25);
        assert_eq!(params.tint, Color::from_rgba8(255, 0, 0, 128));
        assert_eq!(params.brightness, 1.5);
        assert_eq!(params.noise, 0.25);
    }

    #[test]
    fn shadow_carries_its_spread_into_the_pass() {
        let mut shadow = entry("shadow");
        shadow.spread = 4.0;
        let Ok(Pass::Shadow(held)) = pass(&shadow) else {
            panic!("a valid shadow maps to a shadow pass");
        };
        assert_eq!(held.spread, 4.0);
    }

    #[test]
    fn out_of_range_values_are_refused_with_the_renderers_reason() {
        let mut blur = entry("blur");
        blur.passes = 0;
        let reason = pass(&blur).expect_err("zero passes is refused");
        assert!(reason.contains("blur.passes"), "{reason}");

        let mut zero = entry("blur");
        zero.downscale = 0;
        assert!(pass(&zero).is_err(), "a zero divisor is not a fraction");

        let mut tinted = entry("blur");
        tinted.tint = "red".to_owned();
        assert!(pass(&tinted).is_err_and(|reason| reason.contains("colour")));
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        let reason = pass(&entry("glow")).expect_err("no such kind");
        assert!(reason.contains("glow"), "{reason}");
        assert!(
            pass_from_wire(&entry("glow"), &EverySource).is_err(),
            "the setting does not make a kind up"
        );
    }

    #[test]
    fn a_bad_shadow_colour_is_refused() {
        let mut shadow = entry("shadow");
        shadow.colour = "red".to_owned();
        assert!(pass(&shadow).is_err());
    }

    #[test]
    fn a_pass_echoes_as_the_entry_that_makes_it() {
        let mut blur = entry("blur");
        blur.tint = "#10203040".to_owned();
        blur.passes = 2;
        let held = pass(&blur).expect("a blur");
        let echoed = wire_from_pass(&held);
        assert_eq!(echoed.kind, "blur");
        assert_eq!((echoed.downscale, echoed.passes), (2, 2));
        assert_eq!(echoed.tint, "#10203040");
        assert_eq!(pass(&echoed), Ok(held), "the echo sets back to the same pass");

        let mut shadow = entry("shadow");
        shadow.offset_y = 6.0;
        let held = pass(&shadow).expect("a shadow");
        let echoed = wire_from_pass(&held);
        assert_eq!((echoed.kind.as_str(), echoed.offset_y), ("shadow", 6.0));
        assert_eq!(echoed.colour, "#00000080");
        assert_eq!(pass(&echoed), Ok(held));
    }

    #[test]
    fn a_border_carries_its_stroke_into_the_pass_and_echoes_back() {
        let mut border = entry("border");
        border.width = 2.0;
        border.offset = -1.0;
        border.inset = true;
        border.colour = "#ff8800cc".to_owned();
        let Ok(Pass::Border(stroke)) = pass(&border) else {
            panic!("a valid border maps to a border pass");
        };
        assert_eq!((stroke.width, stroke.offset, stroke.inset), (2.0, -1.0, true));
        assert_eq!(stroke.color, Color::from_rgba8(255, 136, 0, 204));
        let held = pass(&border).expect("a border");
        let echoed = wire_from_pass(&held);
        assert_eq!(
            (echoed.kind.as_str(), echoed.width, echoed.inset),
            ("border", 2.0, true)
        );
        assert_eq!(echoed.colour, "#ff8800cc");
        assert_eq!(pass(&echoed), Ok(held), "the echo sets back to the same border");
    }

    #[test]
    fn a_border_refuses_a_negative_width_and_a_missing_colour() {
        let mut border = entry("border");
        border.width = -1.0;
        assert!(pass(&border).is_err_and(|reason| reason.contains("border.width")));
        let mut plain = entry("border");
        plain.colour = String::new();
        assert!(pass(&plain).is_err_and(|reason| reason.contains("colour")));
    }

    #[test]
    fn a_shadow_keeps_its_frame_flag_through_the_wire() {
        let mut shadow = entry("shadow");
        shadow.frame = true;
        let held = pass(&shadow).expect("a shadow");
        assert!(matches!(&held, Pass::Shadow(shadow) if shadow.frame));
        assert!(wire_from_pass(&held).frame);
    }

    #[test]
    fn a_shadow_with_inset_is_an_inset_shadow_and_echoes_back_as_one() {
        let mut shadow = entry("shadow");
        shadow.inset = true;
        shadow.offset_x = 2.0;
        shadow.spread = 3.0;
        let held = pass(&shadow).expect("an inset shadow");
        assert!(matches!(&held, Pass::Shadow(held) if held.inset));
        assert_eq!(held.name(), "inset-shadow");
        let echoed = wire_from_pass(&held);
        assert_eq!((echoed.kind.as_str(), echoed.inset), ("shadow", true));
        assert_eq!((echoed.offset_x, echoed.spread), (2.0, 3.0));
        assert_eq!(pass(&echoed), Ok(held), "the echo sets back to the same shadow");
        assert_eq!(
            pass(&entry("shadow")).map(|held| held.name()),
            Ok("shadow"),
            "without the flag it is the outer shadow"
        );
    }

    #[test]
    fn a_background_takes_its_colour_and_echoes_back() {
        let mut background = entry("background");
        background.colour = "#10203080".to_owned();
        let held = pass(&background).expect("a background");
        assert!(
            matches!(&held, Pass::Background { color } if *color == Color::from_rgba8(0x10, 0x20, 0x30, 0x80)),
            "{held:?}"
        );
        let echoed = wire_from_pass(&held);
        assert_eq!(
            (echoed.kind.as_str(), echoed.colour.as_str()),
            ("background", "#10203080")
        );
        assert_eq!(pass(&echoed), Ok(held));
        background.colour = "red".to_owned();
        assert!(pass(&background).is_err_and(|reason| reason.contains("colour")));
        background.colour = String::new();
        assert!(pass(&background).is_err(), "a background has no colour to guess");
    }

    #[test]
    fn a_filter_carries_its_blur_and_grades_and_refuses_what_is_out_of_range() {
        let mut filter = entry("filter");
        filter.blur_radius = 6.0;
        filter.saturation = 0.5;
        filter.brightness = 1.25;
        filter.contrast = 1.5;
        let held = pass(&filter).expect("a filter");
        let Pass::Filter(params) = &held else {
            panic!("a filter entry is a filter pass: {held:?}");
        };
        assert_eq!(
            (params.blur, params.saturate, params.brightness, params.contrast),
            (6.0, 0.5, 1.25, 1.5)
        );
        let echoed = wire_from_pass(&held);
        assert_eq!(
            (
                echoed.kind.as_str(),
                echoed.blur_radius,
                echoed.saturation,
                echoed.brightness,
                echoed.contrast
            ),
            ("filter", 6.0, 0.5, 1.25, 1.5)
        );
        assert_eq!(pass(&echoed), Ok(held));
        filter.saturation = 9.0;
        assert!(pass(&filter).is_err_and(|reason| reason.contains("filter.saturate")));
        filter.saturation = 1.0;
        filter.blur_radius = f64::NAN;
        assert!(pass(&filter).is_err_and(|reason| reason.contains("filter.blur")));
    }

    #[test]
    fn a_shader_is_refused_while_user_shaders_are_off_and_the_reason_points_at_a_canvas() {
        let reason = pass(&shader(TINT, &[0.5])).expect_err("the setting is off");
        assert!(reason.contains("compositor.user-shaders"), "{reason}");
        assert!(reason.contains("Canvas"), "{reason}");
    }
}
