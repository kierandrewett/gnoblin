// The colour conversion of one pixel from a surface's image description into its output's working space (or from an
// HDR output's working space into the HDR10 signal), the GPU twin of `ColourTransform::apply` in
// `gnoblin-render-frame/src/colour.rs`, which the tests hold it to.
//
// Layout of `GnoblinColour` (`ColourTransform::pack`): `codes` is the decode function's code, the encode function's
// code, the scale to the source's reference white and the scale from the target's; `peaks.xy` are the source's and the
// target's peak over reference white; `red`, `green`, `blue` are the rows of the primaries matrix.
//
// Function codes (`TransferFunction::code`): 0 sRGB, 1 extended sRGB, 2 gamma 2.2, 3 BT.1886, 4 extended linear,
// 5 PQ, 6 HLG.

struct GnoblinColour {
    codes: vec4<f32>,
    peaks: vec4<f32>,
    red: vec4<f32>,
    green: vec4<f32>,
    blue: vec4<f32>,
}

const GNOBLIN_PQ_M1: f32 = 0.1593017578125;
const GNOBLIN_PQ_M2: f32 = 78.84375;
const GNOBLIN_PQ_C1: f32 = 0.8359375;
const GNOBLIN_PQ_C2: f32 = 18.8515625;
const GNOBLIN_PQ_C3: f32 = 18.6875;
const GNOBLIN_HLG_A: f32 = 0.17883277;
const GNOBLIN_HLG_B: f32 = 0.28466892;
const GNOBLIN_HLG_C: f32 = 0.55991073;
const GNOBLIN_HDR_WHITE_OVER_PQ_PEAK: f32 = 0.0203;

fn gnoblin_srgb_decode(v: f32) -> f32 {
    if v <= 0.04045 {
        return v / 12.92;
    }
    return pow((v + 0.055) / 1.055, 2.4);
}

fn gnoblin_srgb_encode(v: f32) -> f32 {
    if v <= 0.0031308 {
        return v * 12.92;
    }
    return 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

fn gnoblin_pq_decode(v: f32) -> f32 {
    let p = pow(clamp(v, 0.0, 1.0), 1.0 / GNOBLIN_PQ_M2);
    return pow(max(p - GNOBLIN_PQ_C1, 0.0) / (GNOBLIN_PQ_C2 - GNOBLIN_PQ_C3 * p), 1.0 / GNOBLIN_PQ_M1);
}

fn gnoblin_pq_encode(y: f32) -> f32 {
    let p = pow(clamp(y, 0.0, 1.0), GNOBLIN_PQ_M1);
    return pow((GNOBLIN_PQ_C1 + GNOBLIN_PQ_C2 * p) / (1.0 + GNOBLIN_PQ_C3 * p), GNOBLIN_PQ_M2);
}

fn gnoblin_hlg_decode(v: f32) -> f32 {
    let c = clamp(v, 0.0, 1.0);
    var scene = c * c / 3.0;
    if c > 0.5 {
        scene = (exp((c - GNOBLIN_HLG_C) / GNOBLIN_HLG_A) + GNOBLIN_HLG_B) / 12.0;
    }
    return pow(scene, 1.2);
}

fn gnoblin_hlg_encode(display: f32) -> f32 {
    let e = pow(clamp(display, 0.0, 1.0), 1.0 / 1.2);
    if e <= 1.0 / 12.0 {
        return sqrt(3.0 * e);
    }
    return GNOBLIN_HLG_A * log(12.0 * e - GNOBLIN_HLG_B) + GNOBLIN_HLG_C;
}

fn gnoblin_decode(code: f32, v: f32) -> f32 {
    if code < 0.5 {
        return gnoblin_srgb_decode(clamp(v, 0.0, 1.0));
    } else if code < 1.5 {
        return sign(v) * gnoblin_srgb_decode(abs(v));
    } else if code < 2.5 {
        return pow(clamp(v, 0.0, 1.0), 2.2);
    } else if code < 3.5 {
        return pow(clamp(v, 0.0, 1.0), 2.4);
    } else if code < 4.5 {
        return v;
    } else if code < 5.5 {
        return gnoblin_pq_decode(v);
    }
    return gnoblin_hlg_decode(v);
}

fn gnoblin_encode(code: f32, v: f32) -> f32 {
    if code < 0.5 {
        return gnoblin_srgb_encode(clamp(v, 0.0, 1.0));
    } else if code < 1.5 {
        return sign(v) * gnoblin_srgb_encode(abs(v));
    } else if code < 2.5 {
        return pow(clamp(v, 0.0, 1.0), 1.0 / 2.2);
    } else if code < 3.5 {
        return pow(clamp(v, 0.0, 1.0), 1.0 / 2.4);
    } else if code < 4.5 {
        return v;
    } else if code < 5.5 {
        return gnoblin_pq_encode(v);
    }
    return gnoblin_hlg_encode(v);
}

// BT.2390's EETF on a relative luminance, in PQ space normalised to the source's range (`eetf` in `colour.rs`).
fn gnoblin_eetf(value: f32, source_peak: f32, target_peak: f32) -> f32 {
    let source_max = gnoblin_pq_encode(source_peak * GNOBLIN_HDR_WHITE_OVER_PQ_PEAK);
    let e1 = gnoblin_pq_encode(value * GNOBLIN_HDR_WHITE_OVER_PQ_PEAK) / source_max;
    let max_lum = gnoblin_pq_encode(target_peak * GNOBLIN_HDR_WHITE_OVER_PQ_PEAK) / source_max;
    let knee = 1.5 * max_lum - 0.5;
    var e2 = e1;
    if e1 >= knee {
        let t = (e1 - knee) / (1.0 - knee);
        let t2 = t * t;
        let t3 = t2 * t;
        e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (-2.0 * t3 + 3.0 * t2) * max_lum;
    }
    return min(gnoblin_pq_decode(min(e2, max_lum) * source_max) / GNOBLIN_HDR_WHITE_OVER_PQ_PEAK, target_peak);
}

// One straight-alpha pixel converted; alpha is kept.
fn gnoblin_colour_convert(c: GnoblinColour, rgb: vec3<f32>) -> vec3<f32> {
    let linear = vec3<f32>(gnoblin_decode(c.codes.x, rgb.r), gnoblin_decode(c.codes.x, rgb.g), gnoblin_decode(c.codes.x, rgb.b)) * c.codes.z;
    var mapped = vec3<f32>(dot(c.red.xyz, linear), dot(c.green.xyz, linear), dot(c.blue.xyz, linear));
    if c.peaks.x > c.peaks.y {
        let largest = max(mapped.r, max(mapped.g, mapped.b));
        if largest > 0.0 {
            mapped = mapped * (gnoblin_eetf(largest, c.peaks.x, c.peaks.y) / largest);
        }
    }
    let scaled = mapped * c.codes.w;
    return vec3<f32>(gnoblin_encode(c.codes.y, scaled.r), gnoblin_encode(c.codes.y, scaled.g), gnoblin_encode(c.codes.y, scaled.b));
}

// One premultiplied pixel converted: unpremultiplied, converted, premultiplied again.
fn gnoblin_colour_convert_premultiplied(c: GnoblinColour, sample: vec4<f32>) -> vec4<f32> {
    if sample.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(gnoblin_colour_convert(c, sample.rgb / sample.a) * sample.a, sample.a);
}
