//! The values a style holds, their limits, and the checkers that accept one or fail with the property path.
//!
//! The removed TypeScript library's style values, borders, shadows, filters and lists: the same limits and the same texts, so a
//! bad value is refused here as it is there (`Client#42.style.opacity: must be finite and between 0 and 1`).
#![allow(unsafe_code)]

use gnoblin_std_abi as abi;

use crate::error::{Fail, Res};

/// How many entries a style list holds, and how many effects a window's node carries.
pub(crate) const MAX_STYLE_LIST: usize = 8;

/// The renderer's own limits: a blur or shadow radius, a spread.
const MAX_RADIUS: f64 = 100.0;

/// The largest `amount` a saturate, brightness or contrast filter takes.
pub(crate) const MAX_GRADE: f64 = 2.0;

/// The renderer's limits on a shader (`gnoblin-render`'s `MAX_SHADER_SOURCE_BYTES`, `MAX_SHADER_PARAMS` and `MAX_SHADERS`): the
/// source's size in bytes, the numbers it reads as `p`, and the shader passes one window's node carries.
pub(crate) const MAX_SHADER_SOURCE_BYTES: usize = 16 * 1024;
pub(crate) const MAX_SHADER_PARAMS: usize = 8;
pub(crate) const MAX_SHADERS: usize = 4;

/// The renderer's limits on a program (`gnoblin-render`'s `MAX_PROGRAM_PASSES`, `MAX_PROGRAM_PAD` and `PROGRAM_DOWNSCALES`): the
/// passes one program runs, how far around the window it reads in logical pixels, and the scales a pass's picture is drawn at.
pub(crate) const MAX_PROGRAM_PASSES: usize = 20;
pub(crate) const MAX_PROGRAM_PAD: f64 = 2048.0;
pub(crate) const PROGRAM_DOWNSCALES: [u64; 6] = [1, 2, 4, 8, 16, 32];

/// A colour as `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
pub(crate) type Color = String;

/// Fails with `path: message`.
pub(crate) fn fail(path: &str, message: &str) -> Fail {
    Fail::type_error(format!("{path}: {message}"))
}

/// A finite number from `min` to `max`, both included.
pub(crate) fn finite_in(path: &str, value: f64, min: f64, max: f64) -> Res<f64> {
    if value.is_finite() && value >= min && value <= max {
        return Ok(value);
    }
    Err(if min == f64::NEG_INFINITY && max == f64::INFINITY {
        fail(path, "must be a finite number")
    } else if max == f64::INFINITY {
        fail(path, &format!("must be finite and >= {min}"))
    } else {
        fail(path, &format!("must be finite and between {min} and {max}"))
    })
}

/// Any finite number.
pub(crate) fn finite(path: &str, value: f64) -> Res<f64> {
    finite_in(path, value, f64::NEG_INFINITY, f64::INFINITY)
}

/// A finite number that is not below zero.
pub(crate) fn non_negative(path: &str, value: f64) -> Res<f64> {
    finite_in(path, value, 0.0, f64::INFINITY)
}

/// A finite radius from zero to the largest one.
pub(crate) fn radius(path: &str, value: f64) -> Res<f64> {
    finite_in(path, value, 0.0, MAX_RADIUS)
}

/// A finite spread, within the largest radius either way.
pub(crate) fn spread(path: &str, value: f64) -> Res<f64> {
    finite_in(path, value, -MAX_RADIUS, MAX_RADIUS)
}

/// A finite filter amount from zero to the largest.
pub(crate) fn grade(path: &str, value: f64) -> Res<f64> {
    finite_in(path, value, 0.0, MAX_GRADE)
}

/// A finite number from zero to one.
pub(crate) fn unit(path: &str, value: f64) -> Res<f64> {
    finite_in(path, value, 0.0, 1.0)
}

/// A colour: a CSS hex string of 3, 4, 6 or 8 digits after the `#`.
pub(crate) fn colour(path: &str, value: &str) -> Res<Color> {
    let digits = value.strip_prefix('#').unwrap_or("");
    if matches!(digits.len(), 3 | 4 | 6 | 8) && digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(value.to_owned())
    } else {
        Err(fail(path, "must be a #rgb, #rgba, #rrggbb or #rrggbbaa colour"))
    }
}

/// One corner radius per corner, or one for all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Radii {
    All(f64),
    /// Top left, top right, bottom right, bottom left.
    Corners([f64; 4]),
}

/// One element of a style list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Entry {
    Border {
        width: f64,
        color: Color,
        offset: f64,
        inset: bool,
    },
    Shadow {
        x: f64,
        y: f64,
        blur: f64,
        spread: f64,
        color: Color,
        inset: bool,
    },
    Blur(f64),
    Saturate(f64),
    Brightness(f64),
    Contrast(f64),
    /// A shader the plugin wrote: `source` defines `fn effect(c, uv, p, t)` and `params` is what it reads as `p`.
    Shader {
        source: String,
        params: Vec<f64>,
    },
    /// A program the plugin wrote: its passes, run in order, and how far around the window they read.
    Program {
        passes: Vec<Pass>,
        pad: f64,
    },
}

/// One pass of a program filter, checked.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pass {
    pub(crate) source: String,
    pub(crate) first: String,
    pub(crate) second: String,
    pub(crate) downscale: u32,
    pub(crate) params: Vec<f64>,
}

/// The lists a style has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ListProp {
    Borders,
    Shadows,
    Filter,
    BackdropFilter,
}

/// The scalars a style has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ScalarProp {
    Opacity,
    CornerRadius,
    Background,
}

/// A style property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prop {
    Scalar(ScalarProp),
    List(ListProp),
}

impl Prop {
    pub(crate) fn from_abi(value: u32) -> Option<Prop> {
        Some(match value {
            abi::STD_STYLE_OPACITY => Prop::Scalar(ScalarProp::Opacity),
            abi::STD_STYLE_CORNER_RADIUS => Prop::Scalar(ScalarProp::CornerRadius),
            abi::STD_STYLE_BACKGROUND => Prop::Scalar(ScalarProp::Background),
            abi::STD_STYLE_BORDERS => Prop::List(ListProp::Borders),
            abi::STD_STYLE_SHADOWS => Prop::List(ListProp::Shadows),
            abi::STD_STYLE_FILTER => Prop::List(ListProp::Filter),
            abi::STD_STYLE_BACKDROP_FILTER => Prop::List(ListProp::BackdropFilter),
            _ => return None,
        })
    }

    /// Every property, in the order the TypeScript style lists them.
    pub(crate) const ALL: [Prop; 7] = [
        Prop::Scalar(ScalarProp::Opacity),
        Prop::Scalar(ScalarProp::CornerRadius),
        Prop::Scalar(ScalarProp::Background),
        Prop::List(ListProp::Borders),
        Prop::List(ListProp::Shadows),
        Prop::List(ListProp::Filter),
        Prop::List(ListProp::BackdropFilter),
    ];

    /// The name a script and an error path call it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Prop::Scalar(ScalarProp::Opacity) => "opacity",
            Prop::Scalar(ScalarProp::CornerRadius) => "cornerRadius",
            Prop::Scalar(ScalarProp::Background) => "background",
            Prop::List(ListProp::Borders) => "borders",
            Prop::List(ListProp::Shadows) => "shadows",
            Prop::List(ListProp::Filter) => "filter",
            Prop::List(ListProp::BackdropFilter) => "backdropFilter",
        }
    }
}

/// A list element as it arrives, before it is checked: what the wire form of an entry carries, whichever way it came (the table's
/// `GnoblinStdStyleEntry` or a record of the object protocol).
pub(crate) struct Draft<'a> {
    pub(crate) kind: u32,
    pub(crate) inset: bool,
    pub(crate) a: f64,
    pub(crate) b: f64,
    pub(crate) c: f64,
    pub(crate) d: f64,
    pub(crate) color: &'a str,
    pub(crate) source: &'a str,
    pub(crate) params: &'a [f64],
    /// A program's passes; none for any other kind.
    pub(crate) passes: Vec<PassDraft<'a>>,
}

/// One pass of a program as it arrives, before it is checked.
pub(crate) struct PassDraft<'a> {
    pub(crate) source: &'a str,
    pub(crate) first: &'a str,
    pub(crate) second: &'a str,
    pub(crate) downscale: u64,
    pub(crate) params: &'a [f64],
}

/// Text a raw entry points at, or the failure for text that is not UTF-8.
///
/// # Safety
///
/// `ptr` must be null (with `len` zero) or point at `len` readable bytes that stay valid for the returned borrow.
unsafe fn raw_text<'a>(ptr: *const u8, len: usize, path: &str, what: &str) -> Res<&'a str> {
    if ptr.is_null() || len == 0 {
        return Ok("");
    }
    // SAFETY: forwarded from the caller.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) })
        .map_err(|_| fail(&format!("{path}.{what}"), "must be UTF-8 text"))
}

/// The element a raw list entry stands for, checked, with `path` at the front of every failure.
pub(crate) fn entry_in(list: ListProp, raw: &abi::GnoblinStdStyleEntry, path: &str) -> Res<Entry> {
    let uses_colour = matches!(raw.kind, abi::STD_ENTRY_BORDER | abi::STD_ENTRY_SHADOW);
    let color = if uses_colour {
        // SAFETY: the caller of the table function guarantees the colour is `len` readable bytes.
        unsafe { raw_text(raw.color.ptr, raw.color.len, path, "color") }?
    } else {
        ""
    };
    let shader = raw.kind == abi::STD_ENTRY_SHADER;
    let source = if shader {
        // SAFETY: the caller of the table function guarantees the source is `len` readable bytes.
        unsafe { raw_text(raw.source.ptr, raw.source.len, path, "source") }?
    } else {
        ""
    };
    if shader && (raw.n_params > MAX_SHADER_PARAMS || (raw.n_params > 0 && raw.params.is_null())) {
        return Err(fail(
            &format!("{path}.params"),
            &format!("holds at most {MAX_SHADER_PARAMS} numbers, got {}", raw.n_params),
        ));
    }
    let params: &[f64] = if !shader || raw.n_params == 0 {
        &[]
    } else {
        // SAFETY: the caller of the table function guarantees `n_params` readable numbers at `params`.
        unsafe { std::slice::from_raw_parts(raw.params, raw.n_params) }
    };
    let passes = if raw.kind == abi::STD_ENTRY_PROGRAM {
        // SAFETY: the caller of the table function guarantees the entry is `size` readable bytes, and the passes it names.
        unsafe { raw_passes(raw, path) }?
    } else {
        Vec::new()
    };
    entry_from(
        list,
        &Draft {
            kind: raw.kind,
            inset: raw.inset != 0,
            a: raw.a,
            b: raw.b,
            c: raw.c,
            d: raw.d,
            color,
            source,
            params,
            passes,
        },
        path,
    )
}

/// The passes of a raw program entry, before they are checked.
///
/// # Safety
///
/// `raw` must be `raw.size` readable bytes; when that covers `passes` and `n_passes`, `passes` must be null (with `n_passes` zero) or
/// point at `n_passes` readable passes, each with its text and numbers readable as their lengths say.
unsafe fn raw_passes<'a>(raw: &'a abi::GnoblinStdStyleEntry, path: &str) -> Res<Vec<PassDraft<'a>>> {
    let end = core::mem::offset_of!(abi::GnoblinStdStyleEntry, n_passes) + size_of::<usize>();
    if (raw.size as usize) < end || raw.passes.is_null() || raw.n_passes == 0 {
        return Ok(Vec::new());
    }
    if raw.n_passes > MAX_PROGRAM_PASSES {
        return Err(fail(
            &format!("{path}.passes"),
            &format!("holds 1 to {MAX_PROGRAM_PASSES} passes, got {}", raw.n_passes),
        ));
    }
    // SAFETY: forwarded from the caller.
    let passes = unsafe { std::slice::from_raw_parts(raw.passes, raw.n_passes) };
    passes
        .iter()
        .enumerate()
        .map(|(at, pass)| {
            let path = format!("{path}.passes[{at}]");
            if pass.n_params > MAX_SHADER_PARAMS || (pass.n_params > 0 && pass.params.is_null()) {
                return Err(fail(
                    &format!("{path}.params"),
                    &format!("holds at most {MAX_SHADER_PARAMS} numbers, got {}", pass.n_params),
                ));
            }
            Ok(PassDraft {
                // SAFETY: forwarded from the caller.
                source: unsafe { raw_text(pass.source.ptr, pass.source.len, &path, "source") }?,
                // SAFETY: forwarded from the caller.
                first: unsafe { raw_text(pass.first.ptr, pass.first.len, &path, "first") }?,
                // SAFETY: forwarded from the caller.
                second: unsafe { raw_text(pass.second.ptr, pass.second.len, &path, "second") }?,
                downscale: u64::from(pass.downscale),
                params: if pass.n_params == 0 {
                    &[]
                } else {
                    // SAFETY: forwarded from the caller; checked non-null above.
                    unsafe { std::slice::from_raw_parts(pass.params, pass.n_params) }
                },
            })
        })
        .collect()
}

/// The element a draft stands for, checked, with `path` at the front of every failure.
pub(crate) fn entry_from(list: ListProp, draft: &Draft<'_>, path: &str) -> Res<Entry> {
    let color = || colour(&format!("{path}.color"), draft.color);
    let field = |name: &str| format!("{path}.{name}");
    match (list, draft.kind) {
        (ListProp::Borders, abi::STD_ENTRY_BORDER) => Ok(Entry::Border {
            width: non_negative(&field("width"), draft.a)?,
            color: color()?,
            offset: finite(&field("offset"), draft.b)?,
            inset: draft.inset,
        }),
        (ListProp::Shadows, abi::STD_ENTRY_SHADOW) => Ok(Entry::Shadow {
            x: finite(&field("x"), draft.a)?,
            y: finite(&field("y"), draft.b)?,
            blur: radius(&field("blur"), draft.c)?,
            spread: spread(&field("spread"), draft.d)?,
            color: color()?,
            inset: draft.inset,
        }),
        (ListProp::Filter | ListProp::BackdropFilter, abi::STD_ENTRY_BLUR) => {
            Ok(Entry::Blur(radius(&field("radius"), draft.a)?))
        }
        (ListProp::Filter | ListProp::BackdropFilter, abi::STD_ENTRY_SATURATE) => {
            Ok(Entry::Saturate(grade(&field("amount"), draft.a)?))
        }
        (ListProp::Filter | ListProp::BackdropFilter, abi::STD_ENTRY_BRIGHTNESS) => {
            Ok(Entry::Brightness(grade(&field("amount"), draft.a)?))
        }
        (ListProp::Filter | ListProp::BackdropFilter, abi::STD_ENTRY_CONTRAST) => {
            Ok(Entry::Contrast(grade(&field("amount"), draft.a)?))
        }
        (ListProp::Filter | ListProp::BackdropFilter, abi::STD_ENTRY_SHADER) => shader_from(draft, path),
        (ListProp::BackdropFilter, abi::STD_ENTRY_PROGRAM) => program_from(draft, path),
        (ListProp::Filter, abi::STD_ENTRY_PROGRAM) => Err(fail(
            path,
            "a ProgramFilter draws the glass behind the window, so only backdropFilter takes it",
        )),
        (ListProp::Borders, _) => Err(fail(path, "must be a Border")),
        (ListProp::Shadows, _) => Err(fail(path, "must be a Shadow")),
        _ => Err(fail(
            path,
            "must be a filter: a blur, saturate, brightness, contrast, shader or program filter",
        )),
    }
}

/// WGSL source of 1 to [`MAX_SHADER_SOURCE_BYTES`] bytes.
fn wgsl(path: &str, source: &str) -> Res<String> {
    if source.trim().is_empty() || source.len() > MAX_SHADER_SOURCE_BYTES {
        return Err(fail(
            &format!("{path}.source"),
            &format!("must be WGSL of 1 to {MAX_SHADER_SOURCE_BYTES} bytes"),
        ));
    }
    Ok(source.to_owned())
}

/// At most [`MAX_SHADER_PARAMS`] finite numbers.
fn shader_params(path: &str, params: &[f64]) -> Res<Vec<f64>> {
    if params.len() > MAX_SHADER_PARAMS {
        return Err(fail(
            &format!("{path}.params"),
            &format!("holds at most {MAX_SHADER_PARAMS} numbers, got {}", params.len()),
        ));
    }
    params
        .iter()
        .enumerate()
        .map(|(at, value)| finite(&format!("{path}.params[{at}]"), *value))
        .collect()
}

/// A shader filter: WGSL source of at most [`MAX_SHADER_SOURCE_BYTES`] and at most [`MAX_SHADER_PARAMS`] finite numbers. Whether the
/// source is valid WGSL is the compositor's to say (it checks the source before it accepts it); the library cannot, for it has no
/// shader compiler.
fn shader_from(draft: &Draft<'_>, path: &str) -> Res<Entry> {
    Ok(Entry::Shader {
        source: wgsl(path, draft.source)?,
        params: shader_params(path, draft.params)?,
    })
}

/// A program filter: 1 to [`MAX_PROGRAM_PASSES`] passes and a pad from 0 to [`MAX_PROGRAM_PAD`]. Each pass is WGSL as a shader's is,
/// reads `backdrop`, `content` or an earlier pass's picture (`pass:N`), and is drawn at a scale of [`PROGRAM_DOWNSCALES`]. As for a
/// shader, whether a source is valid WGSL is the compositor's to say.
fn program_from(draft: &Draft<'_>, path: &str) -> Res<Entry> {
    if draft.passes.is_empty() || draft.passes.len() > MAX_PROGRAM_PASSES {
        return Err(fail(
            &format!("{path}.passes"),
            &format!("holds 1 to {MAX_PROGRAM_PASSES} passes, got {}", draft.passes.len()),
        ));
    }
    let pad = finite_in(&format!("{path}.pad"), draft.a, 0.0, MAX_PROGRAM_PAD)?;
    let passes = draft
        .passes
        .iter()
        .enumerate()
        .map(|(at, pass)| {
            let path = format!("{path}.passes[{at}]");
            if !PROGRAM_DOWNSCALES.contains(&pass.downscale) {
                return Err(fail(
                    &format!("{path}.downscale"),
                    &format!("must be 1, 2, 4, 8, 16 or 32, got {}", pass.downscale),
                ));
            }
            Ok(Pass {
                source: wgsl(&path, pass.source)?,
                first: program_input(&format!("{path}.first"), pass.first, at, false)?,
                second: program_input(&format!("{path}.second"), pass.second, at, true)?,
                downscale: pass.downscale as u32,
                params: shader_params(&path, pass.params)?,
            })
        })
        .collect::<Res<Vec<Pass>>>()?;
    Ok(Entry::Program { passes, pad })
}

/// What a pass of a program reads: `backdrop`, `content` or `pass:N` of a pass before `at`; empty for none where `none` allows it.
fn program_input(path: &str, input: &str, at: usize, none: bool) -> Res<String> {
    let fits = match input {
        "" => none,
        "backdrop" | "content" => true,
        other => other
            .strip_prefix("pass:")
            .and_then(|index| index.parse::<usize>().ok())
            .is_some_and(|index| index < at),
    };
    if !fits {
        return Err(fail(
            path,
            &format!(
                "must be `backdrop`, `content` or `pass:N` of an earlier pass{}, got {input:?}",
                if none { ", or empty for none" } else { "" }
            ),
        ));
    }
    Ok(input.to_owned())
}

/// The source and numbers of a shader entry as the wire carries them; empty for any other kind.
pub(crate) fn entry_shader(entry: &Entry) -> (&str, &[f64]) {
    match entry {
        Entry::Shader { source, params } => (source, params),
        _ => ("", &[]),
    }
}

/// The wire form of a list element, for `style_list`: `(kind, inset, a, b, c, d, colour)`.
pub(crate) fn entry_out(entry: &Entry) -> (u32, bool, [f64; 4], Option<&str>) {
    match entry {
        Entry::Border {
            width,
            color,
            offset,
            inset,
        } => (abi::STD_ENTRY_BORDER, *inset, [*width, *offset, 0.0, 0.0], Some(color)),
        Entry::Shadow {
            x,
            y,
            blur,
            spread,
            color,
            inset,
        } => (abi::STD_ENTRY_SHADOW, *inset, [*x, *y, *blur, *spread], Some(color)),
        Entry::Blur(radius) => (abi::STD_ENTRY_BLUR, false, [*radius, 0.0, 0.0, 0.0], None),
        Entry::Saturate(amount) => (abi::STD_ENTRY_SATURATE, false, [*amount, 0.0, 0.0, 0.0], None),
        Entry::Brightness(amount) => (abi::STD_ENTRY_BRIGHTNESS, false, [*amount, 0.0, 0.0, 0.0], None),
        Entry::Contrast(amount) => (abi::STD_ENTRY_CONTRAST, false, [*amount, 0.0, 0.0, 0.0], None),
        Entry::Shader { .. } => (abi::STD_ENTRY_SHADER, false, [0.0; 4], None),
        Entry::Program { pad, .. } => (abi::STD_ENTRY_PROGRAM, false, [*pad, 0.0, 0.0, 0.0], None),
    }
}

/// A corner radius: one number for every corner, or a value per corner.
pub(crate) fn corner_radius(path: &str, value: Radii) -> Res<Radii> {
    match value {
        Radii::All(radius) => non_negative(path, radius).map(Radii::All),
        Radii::Corners(corners) => {
            let names = ["topLeft", "topRight", "bottomRight", "bottomLeft"];
            let mut checked = [0.0; 4];
            for (at, corner) in corners.iter().enumerate() {
                checked[at] = non_negative(&format!("{path}.{}", names[at]), *corner)?;
            }
            Ok(Radii::Corners(checked))
        }
    }
}
