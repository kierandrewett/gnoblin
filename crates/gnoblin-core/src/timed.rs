//! Timed writes and effects: the two things a node write carries that a plain [`Value`] cannot.
//!
//! [`Node::set_animated`] plays a change over some seconds along a straight line. A [`Timing`] adds what a desktop library needs:
//! the curve (a list of progress samples), a delay, and the `tween` node whose `progress`, `paused` and `reverse` drive the track
//! ([`Node::set_timed`]). [`Effect`] is one entry of a node's `effects` list (a backdrop blur, a shadow, a border), written whole with
//! [`Node::set_effects`]; the list replaces the node's.
#![allow(unsafe_code)]

use core::ffi::c_void;

use gnoblin_core_abi::{self as abi, GnoblinEffect, GnoblinStr, GnoblinTiming, GnoblinValue};

use crate::error::{CoreError, ErrorKind, Result, check};
use crate::owned::Value;
use crate::tree::Node;
use crate::value::{MemberKind, NodeId};

/// How a timed write plays.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// The duration in seconds, above zero.
    pub seconds: f64,
    /// Seconds the start value is held before the animation begins, from 0 to 3600.
    pub delay: f64,
    /// The `tween` node that drives the track, if any.
    pub tween: Option<NodeId>,
    /// The curve: at least two progress values from 0 to 1, spread evenly over the duration.
    pub samples: Vec<f64>,
}

impl Timing {
    /// A straight line over `seconds`, with no delay and no tween.
    pub fn linear(seconds: f64) -> Timing {
        Timing {
            seconds,
            delay: 0.0,
            tween: None,
            samples: vec![0.0, 1.0],
        }
    }
}

/// The kind of an [`Effect`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    /// A blur of what is behind the node.
    Blur,
    /// A shadow behind the node, or with [`Effect::inset`] inside its edge.
    Shadow,
    /// A stroke around the node.
    Border,
    /// A shader the plugin wrote, in WGSL.
    Shader,
    /// One colour filling the node's rounded shape, below its content and above a backdrop blur.
    Background,
    /// A blur and a grade of everything the node paints, not of what is behind it.
    Filter,
    /// An effect program: passes the plugin wrote, over offscreen pictures, that draw the node's glass.
    Program,
}

/// One pass of a [`EffectKind::Program`] effect, with the schema's field names (`effect_pass`).
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramPass {
    /// The WGSL source: it defines `fn draw(uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32>`, at most 16 KiB.
    pub source: String,
    /// What `first(uv)` reads: `backdrop`, `content` or `pass:N` (an earlier pass, counted from 0).
    pub first: String,
    /// What `second(uv)` reads, as `first`; empty for none.
    pub second: String,
    /// The pass's picture is drawn at `1 / downscale` of full resolution: 1, 2, 4 or 8.
    pub downscale: u32,
    /// The numbers the source reads as `p[0]` to `p[7]`, at most 8.
    pub params: Vec<f64>,
}

impl ProgramPass {
    /// A pass of `source` reading `first`, at full resolution, with no second input and no params.
    pub fn new(source: &str, first: &str) -> ProgramPass {
        ProgramPass {
            source: source.to_owned(),
            first: first.to_owned(),
            second: String::new(),
            downscale: 1,
            params: Vec::new(),
        }
    }

    /// The ABI record, borrowing this pass's text and numbers for as long as the record is read.
    fn raw(&self) -> abi::GnoblinEffectPass {
        abi::GnoblinEffectPass {
            size: size_of::<abi::GnoblinEffectPass>() as u32,
            downscale: self.downscale,
            source: text(&self.source),
            first: text(&self.first),
            second: text(&self.second),
            params: if self.params.is_empty() {
                core::ptr::null()
            } else {
                self.params.as_ptr()
            },
            n_params: self.params.len(),
        }
    }
}

/// `text` as the ABI borrows it: null when empty.
fn text(text: &str) -> GnoblinStr {
    GnoblinStr {
        ptr: if text.is_empty() {
            core::ptr::null()
        } else {
            text.as_ptr()
        },
        len: text.len(),
    }
}

/// One entry of a node's `effects` list, with the schema's field names. A field the kind does not use is ignored by the
/// compositor; [`Effect::new`] gives every field the schema's documented default.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    /// What the effect is.
    pub kind: EffectKind,
    /// Blur: the backdrop is sampled at `1 / downscale` of full resolution.
    pub downscale: u32,
    /// Blur: the number of passes.
    pub passes: u32,
    /// Blur: the kernel name.
    pub algorithm: String,
    /// Blur: grain from 0 to 1.
    pub noise: f64,
    /// Blur and filter: brightness multiplier.
    pub brightness: f64,
    /// Blur and filter: contrast multiplier.
    pub contrast: f64,
    /// Blur and filter: saturation multiplier.
    pub saturation: f64,
    /// Blur: the tint, or empty for none.
    pub tint: String,
    /// Shadow: horizontal offset in logical pixels.
    pub offset_x: f64,
    /// Shadow: vertical offset in logical pixels.
    pub offset_y: f64,
    /// Shadow: blur radius in logical pixels. Filter: the blur of everything the node paints, 0 for none.
    pub blur_radius: f64,
    /// Shadow: how far the shadow grows before blurring.
    pub spread: f64,
    /// Shadow, border and background: the colour as `#rrggbb` or `#rrggbbaa`.
    pub colour: String,
    /// Border: stroke width in logical pixels.
    pub width: f64,
    /// Border: distance from the silhouette's edge.
    pub offset: f64,
    /// Border: the stroke lies inside the silhouette. Shadow: the shadow lies inside the node's shape.
    pub inset: bool,
    /// Shadow: the shadow follows the whole frame.
    pub frame: bool,
    /// Shader: the WGSL source, at most 16 KiB.
    pub source: String,
    /// Shader: the numbers the source reads as `p[0]` to `p[7]`, at most 8.
    pub params: Vec<f64>,
    /// Program: the passes, run in order, at most 20.
    pub program: Vec<ProgramPass>,
    /// Program: how far around the node the passes read, in logical pixels.
    pub pad: f64,
}

impl Effect {
    /// An effect of `kind` with the schema's documented defaults for every parameter. The blur radius defaults to 12 pixels for a
    /// shadow and to 0 for a [`EffectKind::Filter`], which then only grades.
    pub fn new(kind: EffectKind) -> Effect {
        Effect {
            kind,
            downscale: 2,
            passes: 3,
            algorithm: "kawase".to_owned(),
            noise: 0.0,
            brightness: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            tint: String::new(),
            offset_x: 0.0,
            offset_y: 0.0,
            blur_radius: if kind == EffectKind::Filter { 0.0 } else { 12.0 },
            spread: 0.0,
            colour: "#00000080".to_owned(),
            width: 0.0,
            offset: 0.0,
            inset: false,
            frame: false,
            source: String::new(),
            params: Vec::new(),
            program: Vec::new(),
            pad: 0.0,
        }
    }

    /// A shader effect: `source` is WGSL that defines `fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) ->
    /// vec4<f32>`, and `params` (at most 8) is what it reads as `p`. The compositor refuses it, and the whole list with it,
    /// when `compositor.user-shaders` is switched off (the seat's `user_shaders` says) or the source does not validate.
    pub fn shader(source: &str, params: &[f64]) -> Effect {
        Effect {
            source: source.to_owned(),
            params: params.to_vec(),
            ..Effect::new(EffectKind::Shader)
        }
    }

    /// A program effect: `passes` run in order over pictures of the node's rectangle grown by `pad` logical pixels, and the
    /// last one's picture is the node's glass. The compositor refuses it, and the whole list with it, when
    /// `compositor.user-shaders` is switched off or a pass does not validate.
    pub fn program(passes: Vec<ProgramPass>, pad: f64) -> Effect {
        Effect {
            program: passes,
            pad,
            ..Effect::new(EffectKind::Program)
        }
    }

    /// The ABI record, borrowing this effect's text, and `passes` (this effect's [`ProgramPass::raw`] records), for as long as
    /// the record is read.
    fn raw(&self, passes: &[abi::GnoblinEffectPass]) -> GnoblinEffect {
        GnoblinEffect {
            size: size_of::<GnoblinEffect>() as u32,
            kind: match self.kind {
                EffectKind::Blur => abi::EFFECT_BLUR,
                EffectKind::Shadow => abi::EFFECT_SHADOW,
                EffectKind::Border => abi::EFFECT_BORDER,
                EffectKind::Shader => abi::EFFECT_SHADER,
                EffectKind::Background => abi::EFFECT_BACKGROUND,
                EffectKind::Filter => abi::EFFECT_FILTER,
                EffectKind::Program => abi::EFFECT_PROGRAM,
            },
            downscale: self.downscale,
            passes: self.passes,
            inset: u32::from(self.inset),
            frame: u32::from(self.frame),
            noise: self.noise,
            brightness: self.brightness,
            contrast: self.contrast,
            saturation: self.saturation,
            offset_x: self.offset_x,
            offset_y: self.offset_y,
            blur_radius: self.blur_radius,
            spread: self.spread,
            width: self.width,
            offset: self.offset,
            algorithm: text(&self.algorithm),
            tint: text(&self.tint),
            colour: text(&self.colour),
            source: text(&self.source),
            params: if self.params.is_empty() {
                core::ptr::null()
            } else {
                self.params.as_ptr()
            },
            n_params: self.params.len(),
            program: if passes.is_empty() {
                core::ptr::null()
            } else {
                passes.as_ptr()
            },
            n_program: passes.len(),
            pad: self.pad,
        }
    }
}

impl Node {
    /// Writes a property as a timed write: the compositor plays the change over `timing.seconds` along `timing.samples`, after
    /// `timing.delay`, as part of `timing.tween` when one is given. Only a property the schema marks animated takes one.
    pub fn set_timed(&self, property: &str, value: impl Into<Value>, timing: &Timing) -> Result<()> {
        let class = self.class()?;
        let member = self.gnoblin().member(class, MemberKind::Property, property)?;
        let value = value.into();
        let raw_timing = GnoblinTiming {
            size: size_of::<GnoblinTiming>() as u32,
            reserved: 0,
            seconds: timing.seconds,
            delay: timing.delay,
            tween: timing.tween.map_or(0, |tween| tween.0),
            samples: timing.samples.as_ptr(),
            n_samples: timing.samples.len(),
        };
        let g = self.gnoblin();
        // SAFETY: `write_set_timed` reads the value and the timing for the call; both outlive it.
        value.with_raw(|raw| {
            check(unsafe { (g.api().write_set_timed)(g.ctx(), self.id().0, member.id, raw, &raw_timing) })
        })
    }

    /// The serial of the last write of this node's `effects` that this plugin made: zero when it made none. Every write of the list
    /// (`set_effects`) takes the next serial of the plugin, so a caller that read the serial after its own
    /// write knows later whether the list is still its own: the same serial says nothing wrote it since, another says something did.
    /// The effects themselves are not read back; this is the only read of them. A write a failed reload's stage made is not counted.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Unsupported`](crate::host::ErrorKind) on a core built before the call, and [`ErrorKind::NoSuchNode`](crate::host::ErrorKind)
    /// for a node the tree does not hold.
    pub fn effects_serial(&self) -> Result<u64> {
        let g = self.gnoblin();
        let end = core::mem::offset_of!(abi::GnoblinApi, node_effects_serial) + size_of::<usize>();
        if !abi::table_has(g.api().size, end) {
            return Err(CoreError::new(
                ErrorKind::Unsupported,
                "the installed core predates the effects serial, so a node's effects cannot be told from another write's",
            ));
        }
        let mut serial = 0u64;
        // SAFETY: `node_effects_serial` takes the context, a node id and a writable `u64`.
        check(unsafe { (g.api().node_effects_serial)(g.ctx(), self.id().0, &raw mut serial) })?;
        Ok(serial)
    }

    /// Replaces the node's `effects` list with `effects`, in paint order.
    pub fn set_effects(&self, effects: &[Effect]) -> Result<()> {
        let class = self.class()?;
        let member = self.gnoblin().member(class, MemberKind::Property, "effects")?;
        // The pass records first: each effect's record points into them, so they outlive the call with it.
        let passes: Vec<Vec<abi::GnoblinEffectPass>> = effects
            .iter()
            .map(|effect| effect.program.iter().map(ProgramPass::raw).collect())
            .collect();
        let records: Vec<GnoblinEffect> = effects
            .iter()
            .zip(&passes)
            .map(|(effect, passes)| effect.raw(passes))
            .collect();
        let raw = GnoblinValue {
            size: size_of::<GnoblinValue>() as u32,
            kind: abi::VALUE_EFFECTS,
            flags: 0,
            reserved: 0,
            bits: 0,
            ptr: if records.is_empty() {
                core::ptr::null::<c_void>()
            } else {
                records.as_ptr().cast()
            },
            len: records.len(),
        };
        let g = self.gnoblin();
        // SAFETY: `write_set` reads the effects and the text they point at for the call, and `effects` outlives it.
        check(unsafe { (g.api().write_set)(g.ctx(), self.id().0, member.id, &raw, 0.0) })
    }
}
