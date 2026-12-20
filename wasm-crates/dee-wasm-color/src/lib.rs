use std::alloc::{alloc as rust_alloc, dealloc as rust_dealloc, Layout};
use std::f64::consts::PI;
use std::fmt::Write as _;
use std::ptr::NonNull;
use std::slice;
use std::sync::Mutex;

const MAX_INPUT_BYTES: usize = 64 * 1024;
const GAMUT_EPS: f64 = 1e-6;
const ACHROMATIC_EPS: f64 = 1e-5;

const SCALE_STOPS: [(&str, f64, f64); 11] = [
    ("50", 0.97, 0.16),
    ("100", 0.93, 0.30),
    ("200", 0.86, 0.52),
    ("300", 0.77, 0.75),
    ("400", 0.66, 0.92),
    ("500", 0.55, 1.00),
    ("600", 0.46, 0.98),
    ("700", 0.38, 0.90),
    ("800", 0.30, 0.78),
    ("900", 0.23, 0.64),
    ("950", 0.16, 0.48),
];

static RESULT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------
// WASM ABI (zero imports)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return NonNull::dangling().as_ptr();
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    // SAFETY: layout has non-zero size and alignment 1.
    unsafe { rust_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 1) {
        // SAFETY: caller passes pointer and length previously returned by `alloc`.
        unsafe { rust_dealloc(ptr, layout) };
    }
}

#[no_mangle]
pub extern "C" fn result_ptr() -> *const u8 {
    let guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_empty() {
        NonNull::dangling().as_ptr()
    } else {
        guard.as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn result_len() -> usize {
    RESULT.lock().unwrap_or_else(|e| e.into_inner()).len()
}

#[no_mangle]
pub extern "C" fn wasm_run(ptr: *const u8, len: usize, opt_ptr: *const u8, opt_len: usize) {
    let json = match (read_input(ptr, len), read_input(opt_ptr, opt_len)) {
        (Ok(color_str), Ok(prefix_str)) => convert_color_to_json(color_str, prefix_str),
        (Err((code, msg)), _) | (_, Err((code, msg))) => error_json(code, msg),
    };
    let mut guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = json.into_bytes();
}

fn read_input<'a>(ptr: *const u8, len: usize) -> Result<&'a str, (&'static str, &'static str)> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(("invalid_color", "Null input pointer with non-zero length."));
    }
    if len > MAX_INPUT_BYTES {
        return Err(("invalid_color", "Input exceeds maximum supported size."));
    }
    // SAFETY: host allocated `len` valid bytes via `alloc`.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|_| ("invalid_color", "Input must be valid UTF-8."))
}

// ---------------------------------------------------------------------------
// Color types & exact Björn Ottosson / sRGB / HSL / WCAG math
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Srgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearRgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklch {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsl {
    pub h: f64, // 0..360
    pub s: f64, // 0..100
    pub l: f64, // 0..100
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParsedColor {
    pub srgb: Srgb,
    pub oklch: Oklch,
    pub source_oklch: Oklch,
    pub alpha: f64,
    pub gamut_mapped: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Swatch {
    pub label: &'static str,
    pub hex: String,
    pub oklch: String,
    pub oklch_val: Oklch,
    pub on_light: f64,
    pub on_dark: f64,
}

#[inline]
pub fn srgb_channel_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_channel_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn srgb_to_linear(c: Srgb) -> LinearRgb {
    LinearRgb {
        r: srgb_channel_to_linear(c.r),
        g: srgb_channel_to_linear(c.g),
        b: srgb_channel_to_linear(c.b),
    }
}

pub fn linear_to_srgb(c: LinearRgb) -> Srgb {
    Srgb {
        r: linear_channel_to_srgb(c.r),
        g: linear_channel_to_srgb(c.g),
        b: linear_channel_to_srgb(c.b),
    }
}

pub fn linear_srgb_to_oklab(c: LinearRgb) -> Oklab {
    let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
    let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
    let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    Oklab {
        l: 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        a: 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        b: 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    }
}

pub fn oklab_to_linear_srgb(c: Oklab) -> LinearRgb {
    let l_ = c.l + 0.3963377774 * c.a + 0.2158037573 * c.b;
    let m_ = c.l - 0.1055613458 * c.a - 0.0638541728 * c.b;
    let s_ = c.l - 0.0894841775 * c.a - 1.2914855480 * c.b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    LinearRgb {
        r: 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        g: -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        b: -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    }
}

pub fn oklab_to_oklch(lab: Oklab) -> Oklch {
    let c = (lab.a * lab.a + lab.b * lab.b).sqrt();
    if c < ACHROMATIC_EPS {
        Oklch {
            l: lab.l.clamp(0.0, 1.0),
            c: 0.0,
            h: 0.0,
        }
    } else {
        Oklch {
            l: lab.l.clamp(0.0, 1.0),
            c,
            h: lab.b.atan2(lab.a).to_degrees().rem_euclid(360.0),
        }
    }
}

pub fn oklch_to_oklab(lch: Oklch) -> Oklab {
    let h_rad = lch.h.to_radians();
    Oklab {
        l: lch.l,
        a: lch.c * h_rad.cos(),
        b: lch.c * h_rad.sin(),
    }
}

pub fn srgb_to_oklch(c: Srgb) -> Oklch {
    oklab_to_oklch(linear_srgb_to_oklab(srgb_to_linear(c)))
}

#[inline]
fn linear_in_gamut(c: LinearRgb, eps: f64) -> bool {
    c.r >= -eps
        && c.r <= 1.0 + eps
        && c.g >= -eps
        && c.g <= 1.0 + eps
        && c.b >= -eps
        && c.b <= 1.0 + eps
}

/// Smoothly maps an OKLCH color into sRGB gamut by binary-searching chroma
/// at fixed lightness and hue. Returns `(srgb, mapped_oklch, was_mapped)`.
pub fn gamut_map_oklch(input: Oklch) -> (Srgb, Oklch, bool) {
    let l = input.l.clamp(0.0, 1.0);
    let c = input.c.max(0.0);
    let h = input.h.rem_euclid(360.0);

    if l <= 0.0 {
        let mapped = Oklch { l: 0.0, c: 0.0, h: 0.0 };
        return (Srgb { r: 0.0, g: 0.0, b: 0.0 }, mapped, c > ACHROMATIC_EPS);
    }
    if l >= 1.0 {
        let mapped = Oklch { l: 1.0, c: 0.0, h: 0.0 };
        return (Srgb { r: 1.0, g: 1.0, b: 1.0 }, mapped, c > ACHROMATIC_EPS);
    }

    let raw = oklab_to_linear_srgb(oklch_to_oklab(Oklch { l, c, h }));
    if linear_in_gamut(raw, GAMUT_EPS) {
        let mapped = Oklch {
            l,
            c: if c < ACHROMATIC_EPS { 0.0 } else { c },
            h: if c < ACHROMATIC_EPS { 0.0 } else { h },
        };
        return (linear_to_srgb(raw), mapped, false);
    }

    let mut lo = 0.0_f64;
    let mut hi = c;
    for _ in 0..36 {
        let mid = 0.5 * (lo + hi);
        let candidate = oklab_to_linear_srgb(oklch_to_oklab(Oklch { l, c: mid, h }));
        if linear_in_gamut(candidate, 0.0) {
            lo = mid;
        } else {
            hi = mid;
        }
    }

    let final_lin = oklab_to_linear_srgb(oklch_to_oklab(Oklch { l, c: lo, h }));
    let mapped = Oklch {
        l,
        c: if lo < ACHROMATIC_EPS { 0.0 } else { lo },
        h: if lo < ACHROMATIC_EPS { 0.0 } else { h },
    };
    (linear_to_srgb(final_lin), mapped, true)
}

pub fn srgb_to_hsl(c: Srgb) -> Hsl {
    let max = c.r.max(c.g).max(c.b);
    let min = c.r.min(c.g).min(c.b);
    let d = max - min;
    let l = 0.5 * (max + min);

    if d < 1e-7 {
        return Hsl {
            h: 0.0,
            s: 0.0,
            l: l * 100.0,
        };
    }

    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let mut h = if (max - c.r).abs() < 1e-12 {
        60.0 * (((c.g - c.b) / d).rem_euclid(6.0))
    } else if (max - c.g).abs() < 1e-12 {
        60.0 * (((c.b - c.r) / d) + 2.0)
    } else {
        60.0 * (((c.r - c.g) / d) + 4.0)
    };
    h = h.rem_euclid(360.0);

    Hsl {
        h,
        s: (s * 100.0).clamp(0.0, 100.0),
        l: (l * 100.0).clamp(0.0, 100.0),
    }
}

pub fn hsl_to_srgb(hsl: Hsl) -> Srgb {
    let h = hsl.h.rem_euclid(360.0);
    let s = (hsl.s / 100.0).clamp(0.0, 1.0);
    let l = (hsl.l / 100.0).clamp(0.0, 1.0);

    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - 0.5 * c;

    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    Srgb {
        r: (r1 + m).clamp(0.0, 1.0),
        g: (g1 + m).clamp(0.0, 1.0),
        b: (b1 + m).clamp(0.0, 1.0),
    }
}

pub fn relative_luminance(c: Srgb) -> f64 {
    let lin = srgb_to_linear(c);
    0.2126 * lin.r + 0.7152 * lin.g + 0.0722 * lin.b
}

pub fn contrast_ratio(l1: f64, l2: f64) -> f64 {
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[inline]
pub fn srgb_to_u8(c: Srgb) -> (u8, u8, u8) {
    (
        (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

// ---------------------------------------------------------------------------
// CSS Color Parser (Hex, RGB, HSL, OKLCH, OKLab)
// ---------------------------------------------------------------------------

pub fn parse_color(input: &str) -> Result<ParsedColor, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Color input is empty.".to_string());
    }

    if let Some(hex_digits) = trimmed.strip_prefix('#') {
        return parse_hex(hex_digits);
    }

    if !trimmed.contains('(') && trimmed.len() == 6 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return parse_hex(trimmed);
    }

    let open = trimmed
        .find('(')
        .ok_or_else(|| format!("Unsupported color syntax: '{trimmed}'."))?;
    if !trimmed.ends_with(')') {
        return Err("Missing closing ')' in functional color syntax.".to_string());
    }

    let func = trimmed[..open].trim().to_ascii_lowercase();
    let args = trimmed[open + 1..trimmed.len() - 1].trim();
    if args.is_empty() {
        return Err(format!("Empty arguments in '{func}(...)'."));
    }

    match func.as_str() {
        "rgb" | "rgba" => parse_rgb(args),
        "hsl" | "hsla" => parse_hsl(args),
        "oklch" => parse_oklch(args),
        "oklab" => parse_oklab(args),
        _ => Err(format!("Unsupported color function '{func}'. Use hex, rgb, hsl, oklch, or oklab.")),
    }
}

fn parse_hex(digits: &str) -> Result<ParsedColor, String> {
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Hex color contains non-hexadecimal characters.".to_string());
    }

    let (r, g, b, a) = match digits.len() {
        3 => (
            hex_nibble(digits.as_bytes()[0]) * 17,
            hex_nibble(digits.as_bytes()[1]) * 17,
            hex_nibble(digits.as_bytes()[2]) * 17,
            255u8,
        ),
        4 => (
            hex_nibble(digits.as_bytes()[0]) * 17,
            hex_nibble(digits.as_bytes()[1]) * 17,
            hex_nibble(digits.as_bytes()[2]) * 17,
            hex_nibble(digits.as_bytes()[3]) * 17,
        ),
        6 => (
            hex_byte(&digits.as_bytes()[0..2]),
            hex_byte(&digits.as_bytes()[2..4]),
            hex_byte(&digits.as_bytes()[4..6]),
            255u8,
        ),
        8 => (
            hex_byte(&digits.as_bytes()[0..2]),
            hex_byte(&digits.as_bytes()[2..4]),
            hex_byte(&digits.as_bytes()[4..6]),
            hex_byte(&digits.as_bytes()[6..8]),
        ),
        _ => {
            return Err("Hex color must have 3, 4, 6, or 8 hex digits.".to_string());
        }
    };

    let srgb = Srgb {
        r: r as f64 / 255.0,
        g: g as f64 / 255.0,
        b: b as f64 / 255.0,
    };
    let oklch = srgb_to_oklch(srgb);
    Ok(ParsedColor {
        srgb,
        oklch,
        source_oklch: oklch,
        alpha: a as f64 / 255.0,
        gamut_mapped: false,
    })
}

#[inline]
fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}

#[inline]
fn hex_byte(pair: &[u8]) -> u8 {
    (hex_nibble(pair[0]) << 4) | hex_nibble(pair[1])
}

fn split_func_args(args: &str) -> Result<([&str; 3], Option<&str>), String> {
    if let Some((left, right)) = args.split_once('/') {
        if right.contains('/') {
            return Err("Too many '/' alpha separators.".to_string());
        }
        let alpha_tok = right.trim();
        if alpha_tok.is_empty() || alpha_tok.split_whitespace().count() != 1 {
            return Err("Invalid alpha value after '/'.".to_string());
        }
        let chans = split_channels(left)?;
        if chans.len() != 3 {
            return Err("Expected exactly 3 color channels before '/'.".to_string());
        }
        Ok(([chans[0], chans[1], chans[2]], Some(alpha_tok)))
    } else {
        let chans = split_channels(args)?;
        match chans.len() {
            3 => Ok(([chans[0], chans[1], chans[2]], None)),
            4 => Ok(([chans[0], chans[1], chans[2]], Some(chans[3]))),
            _ => Err("Expected 3 color channels (plus optional alpha).".to_string()),
        }
    }
}

fn split_channels(s: &str) -> Result<Vec<&str>, String> {
    if s.contains(',') {
        let mut out = Vec::with_capacity(4);
        for part in s.split(',') {
            let p = part.trim();
            if p.is_empty() {
                return Err("Empty argument between commas.".to_string());
            }
            out.push(p);
        }
        Ok(out)
    } else {
        Ok(s.split_whitespace().collect())
    }
}

fn parse_finite_f64(tok: &str, label: &str) -> Result<f64, String> {
    let v: f64 = tok
        .parse()
        .map_err(|_| format!("Invalid {label} value '{tok}'."))?;
    if !v.is_finite() {
        return Err(format!("Non-finite {label} value '{tok}'."));
    }
    Ok(v)
}

fn parse_alpha(tok: Option<&str>) -> Result<f64, String> {
    let Some(t) = tok else {
        return Ok(1.0);
    };
    let val = if let Some(pct) = t.strip_suffix('%') {
        parse_finite_f64(pct, "alpha")? / 100.0
    } else {
        parse_finite_f64(t, "alpha")?
    };
    if !(0.0..=1.0).contains(&val) {
        return Err("Alpha must be between 0 and 1 (or 0% and 100%).".to_string());
    }
    Ok(val)
}

fn parse_angle_deg(tok: &str) -> Result<f64, String> {
    let lower = tok.to_ascii_lowercase();
    if lower == "none" {
        return Ok(0.0);
    }
    let deg = if let Some(v) = lower.strip_suffix("deg") {
        parse_finite_f64(v, "hue")?
    } else if let Some(v) = lower.strip_suffix("grad") {
        parse_finite_f64(v, "hue")? * 0.9
    } else if let Some(v) = lower.strip_suffix("rad") {
        parse_finite_f64(v, "hue")? * (180.0 / PI)
    } else if let Some(v) = lower.strip_suffix("turn") {
        parse_finite_f64(v, "hue")? * 360.0
    } else {
        parse_finite_f64(&lower, "hue")?
    };
    // Unit scaling can overflow (1e308turn); rem_euclid(inf) is NaN, which breaks the JSON.
    if !deg.is_finite() {
        return Err(format!("Non-finite hue value '{tok}'."));
    }
    Ok(deg.rem_euclid(360.0))
}

fn parse_rgb_channel(tok: &str) -> Result<f64, String> {
    if let Some(pct) = tok.strip_suffix('%') {
        let v = parse_finite_f64(pct, "RGB percentage")?;
        if !(0.0..=100.0).contains(&v) {
            return Err("RGB percentage channel must be between 0% and 100%.".to_string());
        }
        Ok(v / 100.0)
    } else {
        let v = parse_finite_f64(tok, "RGB channel")?;
        if !(0.0..=255.0).contains(&v) {
            return Err("RGB channel must be between 0 and 255.".to_string());
        }
        Ok(v / 255.0)
    }
}

fn parse_rgb(args: &str) -> Result<ParsedColor, String> {
    let ([rt, gt, bt], at) = split_func_args(args)?;
    let srgb = Srgb {
        r: parse_rgb_channel(rt)?,
        g: parse_rgb_channel(gt)?,
        b: parse_rgb_channel(bt)?,
    };
    let alpha = parse_alpha(at)?;
    let oklch = srgb_to_oklch(srgb);
    Ok(ParsedColor {
        srgb,
        oklch,
        source_oklch: oklch,
        alpha,
        gamut_mapped: false,
    })
}

fn parse_hsl_percent(tok: &str, label: &str) -> Result<f64, String> {
    let raw = tok.strip_suffix('%').unwrap_or(tok);
    let v = parse_finite_f64(raw, label)?;
    if !(0.0..=100.0).contains(&v) {
        return Err(format!("HSL {label} must be between 0% and 100%."));
    }
    Ok(v)
}

fn parse_hsl(args: &str) -> Result<ParsedColor, String> {
    let ([ht, st, lt], at) = split_func_args(args)?;
    let hsl = Hsl {
        h: parse_angle_deg(ht)?,
        s: parse_hsl_percent(st, "saturation")?,
        l: parse_hsl_percent(lt, "lightness")?,
    };
    let alpha = parse_alpha(at)?;
    let srgb = hsl_to_srgb(hsl);
    let oklch = srgb_to_oklch(srgb);
    Ok(ParsedColor {
        srgb,
        oklch,
        source_oklch: oklch,
        alpha,
        gamut_mapped: false,
    })
}

fn parse_ok_lightness(tok: &str) -> Result<f64, String> {
    let v = if let Some(pct) = tok.strip_suffix('%') {
        parse_finite_f64(pct, "OK lightness")? / 100.0
    } else {
        parse_finite_f64(tok, "OK lightness")?
    };
    if !(0.0..=1.0).contains(&v) {
        return Err("OK lightness must be between 0 and 1 (or 0% and 100%).".to_string());
    }
    Ok(v)
}

fn parse_oklch(args: &str) -> Result<ParsedColor, String> {
    let ([lt, ct, ht], at) = split_func_args(args)?;
    let l = parse_ok_lightness(lt)?;
    let c = if let Some(pct) = ct.strip_suffix('%') {
        parse_finite_f64(pct, "OKLCH chroma")? * 0.004
    } else {
        parse_finite_f64(ct, "OKLCH chroma")?
    };
    if !(0.0..=2.0).contains(&c) {
        return Err("OKLCH chroma must be non-negative and finite.".to_string());
    }
    let h = parse_angle_deg(ht)?;
    let alpha = parse_alpha(at)?;

    let source_oklch = Oklch { l, c, h };
    let (srgb, mapped_oklch, gamut_mapped) = gamut_map_oklch(source_oklch);
    Ok(ParsedColor {
        srgb,
        oklch: mapped_oklch,
        source_oklch,
        alpha,
        gamut_mapped,
    })
}

fn parse_oklab_ab(tok: &str, label: &str) -> Result<f64, String> {
    let v = if let Some(pct) = tok.strip_suffix('%') {
        parse_finite_f64(pct, label)? * 0.004
    } else {
        parse_finite_f64(tok, label)?
    };
    if !(-2.0..=2.0).contains(&v) {
        return Err(format!("OKLab {label} is out of reasonable range."));
    }
    Ok(v)
}

fn parse_oklab(args: &str) -> Result<ParsedColor, String> {
    let ([lt, at_ch, bt_ch], alpha_tok) = split_func_args(args)?;
    let lab = Oklab {
        l: parse_ok_lightness(lt)?,
        a: parse_oklab_ab(at_ch, "a")?,
        b: parse_oklab_ab(bt_ch, "b")?,
    };
    let alpha = parse_alpha(alpha_tok)?;
    let source_oklch = oklab_to_oklch(lab);
    let (srgb, mapped_oklch, gamut_mapped) = gamut_map_oklch(source_oklch);
    Ok(ParsedColor {
        srgb,
        oklch: mapped_oklch,
        source_oklch,
        alpha,
        gamut_mapped,
    })
}

// ---------------------------------------------------------------------------
// Palette generation, harmonies & formatting
// ---------------------------------------------------------------------------

pub fn generate_scale(base: Oklch) -> Vec<Swatch> {
    let is_neutral = base.c < 0.002;
    // Gently normalize chroma if the base color sits at an extreme lightness stop,
    // while keeping muted colors calm.
    let base_env = interpolate_envelope(base.l).max(0.55);
    let peak_c = if is_neutral {
        0.0
    } else {
        (base.c / base_env).min(0.37)
    };

    let mut swatches = Vec::with_capacity(SCALE_STOPS.len());
    for &(label, target_l, chroma_factor) in &SCALE_STOPS {
        let target_c = peak_c * chroma_factor;
        let (srgb, mapped_oklch, _) = gamut_map_oklch(Oklch {
            l: target_l,
            c: target_c,
            h: base.h,
        });
        let lum = relative_luminance(srgb);
        let on_light = round2(contrast_ratio(1.0, lum));
        let on_dark = round2(contrast_ratio(lum, 0.0));
        swatches.push(Swatch {
            label,
            hex: format_hex(srgb, 1.0),
            oklch: format_oklch(mapped_oklch, 1.0),
            oklch_val: mapped_oklch,
            on_light,
            on_dark,
        });
    }
    swatches
}

fn interpolate_envelope(l: f64) -> f64 {
    if l >= SCALE_STOPS[0].1 {
        return SCALE_STOPS[0].2;
    }
    let last = SCALE_STOPS.len() - 1;
    if l <= SCALE_STOPS[last].1 {
        return SCALE_STOPS[last].2;
    }
    for w in SCALE_STOPS.windows(2) {
        let (_, l0, e0) = w[0];
        let (_, l1, e1) = w[1];
        if l <= l0 && l >= l1 {
            let t = (l0 - l) / (l0 - l1);
            return e0 + t * (e1 - e0);
        }
    }
    1.0
}

fn harmony_hex(base: Oklch, delta_deg: f64) -> String {
    let shifted = Oklch {
        l: base.l,
        c: base.c,
        h: (base.h + delta_deg).rem_euclid(360.0),
    };
    let (srgb, _, _) = gamut_map_oklch(shifted);
    format_hex(srgb, 1.0)
}

fn sanitize_prefix(raw: &str) -> String {
    let stripped = raw.trim().trim_start_matches('-');
    let mut out = String::with_capacity(stripped.len());
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "brand".to_string()
    } else {
        trimmed
    }
}

#[inline]
fn clean_zero(v: f64, eps: f64) -> f64 {
    if v.abs() < eps { 0.0 } else { v }
}

#[inline]
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn format_alpha_suffix(alpha: f64) -> String {
    let rounded = (alpha * 1000.0).round() / 1000.0;
    let s = format!("{rounded:.3}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!(" / {trimmed}")
}

pub fn format_hex(srgb: Srgb, alpha: f64) -> String {
    let (r, g, b) = srgb_to_u8(srgb);
    if alpha < 1.0 - 1e-4 {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

pub fn format_rgb(srgb: Srgb, alpha: f64) -> String {
    let (r, g, b) = srgb_to_u8(srgb);
    if alpha < 1.0 - 1e-4 {
        format!("rgb({r} {g} {b}{})", format_alpha_suffix(alpha))
    } else {
        format!("rgb({r}, {g}, {b})")
    }
}

pub fn format_hsl(hsl: Hsl, alpha: f64) -> String {
    let h_raw = hsl.h.round() as i32;
    let h = h_raw.rem_euclid(360);
    let s = hsl.s.round() as u32;
    let l = hsl.l.round() as u32;
    if alpha < 1.0 - 1e-4 {
        format!("hsl({h} {s}% {l}%{})", format_alpha_suffix(alpha))
    } else {
        format!("hsl({h}, {s}%, {l}%)")
    }
}

pub fn format_oklch(lch: Oklch, alpha: f64) -> String {
    let l = clean_zero(lch.l, 0.0005);
    let c = clean_zero(lch.c, 0.0005);
    let h = if c == 0.0 {
        0.0
    } else {
        let h_norm = lch.h.rem_euclid(360.0);
        if (360.0 - h_norm) < 0.05 || h_norm < 0.05 {
            0.0
        } else {
            h_norm
        }
    };
    if alpha < 1.0 - 1e-4 {
        format!("oklch({l:.3} {c:.3} {h:.1}{})", format_alpha_suffix(alpha))
    } else {
        format!("oklch({l:.3} {c:.3} {h:.1})")
    }
}

pub fn format_oklab(lab: Oklab, alpha: f64) -> String {
    let l = clean_zero(lab.l, 0.0005);
    let a = clean_zero(lab.a, 0.0005);
    let b = clean_zero(lab.b, 0.0005);
    if alpha < 1.0 - 1e-4 {
        format!("oklab({l:.3} {a:.3} {b:.3}{})", format_alpha_suffix(alpha))
    } else {
        format!("oklab({l:.3} {a:.3} {b:.3})")
    }
}

// ---------------------------------------------------------------------------
// Zero-dependency JSON assembly
// ---------------------------------------------------------------------------

pub fn convert_color_to_json(input: &str, prefix_opt: &str) -> String {
    let parsed = match parse_color(input) {
        Ok(c) => c,
        Err(msg) => return error_json("invalid_color", &msg),
    };

    let prefix = sanitize_prefix(prefix_opt);
    let hsl = srgb_to_hsl(parsed.srgb);
    let lab = oklch_to_oklab(parsed.oklch);

    let hex_str = format_hex(parsed.srgb, parsed.alpha);
    let rgb_str = format_rgb(parsed.srgb, parsed.alpha);
    let hsl_str = format_hsl(hsl, parsed.alpha);
    let oklch_str = format_oklch(parsed.oklch, parsed.alpha);
    let oklab_str = format_oklab(lab, parsed.alpha);

    let lum = relative_luminance(parsed.srgb);
    let vs_white = contrast_ratio(1.0, lum);
    let vs_black = contrast_ratio(lum, 0.0);
    let (rec_text, rec_ratio) = if vs_white >= vs_black {
        ("#FFFFFF", vs_white)
    } else {
        ("#000000", vs_black)
    };

    let swatches = generate_scale(parsed.source_oklch);

    let title = format!("{hex_str} · {oklch_str}");
    let description = format!(
        "{rgb_str} · {hsl_str} · Contrast vs white {vs_white:.2}:1, vs black {vs_black:.2}:1"
    );

    let mut css_out = String::with_capacity(768);
    css_out.push_str(":root {\n");
    for sw in &swatches {
        let _ = writeln!(css_out, "  --{prefix}-{}: {}; /* {} */", sw.label, sw.hex, sw.oklch);
    }
    css_out.push('}');

    let comp = harmony_hex(parsed.oklch, 180.0);
    let ana_neg = harmony_hex(parsed.oklch, -30.0);
    let ana_pos = harmony_hex(parsed.oklch, 30.0);
    let tri_pos = harmony_hex(parsed.oklch, 120.0);
    let tri_neg = harmony_hex(parsed.oklch, -120.0);

    let gamut_note = if parsed.gamut_mapped {
        format!(
            "Gamut: Gamut-mapped into sRGB (chroma {:.3} -> {:.3})",
            parsed.source_oklch.c, parsed.oklch.c
        )
    } else {
        "Gamut: In sRGB gamut".to_string()
    };

    let mut notes = vec![
        format!("HEX: {hex_str}"),
        format!("RGB: {rgb_str}"),
        format!("HSL: {hsl_str}"),
        format!("OKLCH: {oklch_str}"),
        format!("OKLab: {oklab_str}"),
        gamut_note,
        format!("Recommended text: {rec_text} ({rec_ratio:.2}:1)"),
        format!("Complementary (+180°): {comp}"),
        format!("Analogous (±30°): {ana_neg}, {ana_pos}"),
        format!("Triadic (±120°): {tri_pos}, {tri_neg}"),
    ];
    if parsed.alpha < 1.0 - 1e-4 {
        notes.push(format!("Alpha: {:.1}%", parsed.alpha * 100.0));
    }

    let mut json = String::with_capacity(2048);
    json.push_str("{\"ok\":true,\"item\":{\"title\":");
    push_json_str(&mut json, &title);
    json.push_str(",\"description\":");
    push_json_str(&mut json, &description);
    json.push_str(",\"output\":");
    push_json_str(&mut json, &css_out);
    json.push_str(",\"notes\":[");
    for (i, note) in notes.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        push_json_str(&mut json, note);
    }
    json.push_str("],\"swatches\":[");
    for (i, sw) in swatches.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        json.push_str("{\"label\":");
        push_json_str(&mut json, sw.label);
        json.push_str(",\"hex\":");
        push_json_str(&mut json, &sw.hex);
        json.push_str(",\"oklch\":");
        push_json_str(&mut json, &sw.oklch);
        let _ = write!(
            json,
            ",\"on_light\":{:.2},\"on_dark\":{:.2}}}",
            sw.on_light, sw.on_dark
        );
    }
    json.push_str("]}}");
    json
}

fn error_json(code: &str, message: &str) -> String {
    let mut s = String::with_capacity(code.len() + message.len() + 48);
    s.push_str("{\"ok\":false,\"error\":{\"code\":");
    push_json_str(&mut s, code);
    s.push_str(",\"message\":");
    push_json_str(&mut s, message);
    s.push_str("}}");
    s
}

fn push_json_str(out: &mut String, input: &str) {
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn roundtrip_2555a0_srgb_oklch_srgb() {
        let parsed = parse_color("#2555A0").expect("valid hex");
        assert_eq!(srgb_to_u8(parsed.srgb), (37, 85, 160));
        assert!(approx(parsed.oklch.l, 0.4586, 0.0005), "L={}", parsed.oklch.l);
        assert!(approx(parsed.oklch.c, 0.1325, 0.0005), "C={}", parsed.oklch.c);
        assert!(approx(parsed.oklch.h, 259.17, 0.1), "H={}", parsed.oklch.h);

        let (back, _, mapped) = gamut_map_oklch(parsed.oklch);
        assert!(!mapped);
        let (r, g, b) = srgb_to_u8(back);
        assert!((r as i16 - 37).abs() <= 1);
        assert!((g as i16 - 85).abs() <= 1);
        assert!((b as i16 - 160).abs() <= 1);
    }

    #[test]
    fn reference_oklch_primaries_white_black() {
        let white = parse_color("#ffffff").unwrap().oklch;
        assert!(approx(white.l, 1.0, 1e-4));
        assert!(approx(white.c, 0.0, 1e-4));

        let black = parse_color("#000000").unwrap().oklch;
        assert!(approx(black.l, 0.0, 1e-4));
        assert!(approx(black.c, 0.0, 1e-4));

        // Pure sRGB primaries against Björn Ottosson / CSS Color 4 reference values
        let red = parse_color("#ff0000").unwrap().oklch;
        assert!(approx(red.l, 0.62796, 0.001));
        assert!(approx(red.c, 0.25768, 0.001));
        assert!(approx(red.h, 29.23, 0.1));

        let green = parse_color("#00ff00").unwrap().oklch;
        assert!(approx(green.l, 0.86644, 0.001));
        assert!(approx(green.c, 0.29483, 0.001));
        assert!(approx(green.h, 142.50, 0.1));

        let blue = parse_color("#0000ff").unwrap().oklch;
        assert!(approx(blue.l, 0.45201, 0.001));
        assert!(approx(blue.c, 0.31321, 0.001));
        assert!(approx(blue.h, 264.05, 0.1));
    }

    #[test]
    fn out_of_gamut_oklch_maps_smoothly_preserving_l_and_h() {
        let parsed = parse_color("oklch(0.7 0.35 145)").expect("valid oklch");
        assert!(parsed.gamut_mapped);
        assert!(parsed.oklch.c < 0.35 && parsed.oklch.c > 0.15);
        assert!(approx(parsed.oklch.l, 0.7, 1e-6));
        assert!(approx(parsed.oklch.h, 145.0, 1e-6));

        // Mapped sRGB should roundtrip back to roughly the same L and H
        let back_lch = srgb_to_oklch(parsed.srgb);
        assert!(approx(back_lch.l, 0.7, 0.002));
        assert!(approx(back_lch.h, 145.0, 0.2));
    }

    #[test]
    fn parsers_hex_rgb_hsl_oklch_oklab() {
        // Hex variants
        assert_eq!(srgb_to_u8(parse_color("#0f8").unwrap().srgb), (0, 255, 136));
        let hex4 = parse_color("#0f8c").unwrap();
        assert_eq!(srgb_to_u8(hex4.srgb), (0, 255, 136));
        assert!(approx(hex4.alpha, 0xcc as f64 / 255.0, 1e-4));
        assert_eq!(srgb_to_u8(parse_color("2555a0").unwrap().srgb), (37, 85, 160));
        let hex8 = parse_color("#2555a080").unwrap();
        assert!(approx(hex8.alpha, 128.0 / 255.0, 1e-4));

        // RGB legacy & modern with alpha
        assert_eq!(srgb_to_u8(parse_color("rgb(37, 85, 160)").unwrap().srgb), (37, 85, 160));
        let rgb_mod = parse_color("rgb(37 85 160 / 0.8)").unwrap();
        assert_eq!(srgb_to_u8(rgb_mod.srgb), (37, 85, 160));
        assert!(approx(rgb_mod.alpha, 0.8, 1e-6));

        // HSL legacy & modern with deg unit
        let hsl1 = parse_color("hsl(217, 62%, 39%)").unwrap();
        let hsl2 = parse_color("hsl(217deg 62% 39%)").unwrap();
        assert_eq!(srgb_to_u8(hsl1.srgb), srgb_to_u8(hsl2.srgb));
        let (r, g, b) = srgb_to_u8(hsl1.srgb);
        assert!((r as i16 - 38).abs() <= 2);
        assert!((g as i16 - 85).abs() <= 2);
        assert!((b as i16 - 161).abs() <= 2);

        // OKLCH decimal and percentage lightness
        let lch1 = parse_color("oklch(0.47 0.13 257)").unwrap();
        let lch2 = parse_color("oklch(47% 0.13 257)").unwrap();
        assert_eq!(srgb_to_u8(lch1.srgb), srgb_to_u8(lch2.srgb));

        // OKLab
        let lab = parse_color("oklab(0.47 -0.03 -0.12)").unwrap();
        assert!(approx(lab.oklch.l, 0.47, 0.002));
        assert!(!lab.gamut_mapped);

        // Invalid inputs
        assert!(parse_color("").is_err());
        assert!(parse_color("not-a-color").is_err());
        assert!(parse_color("bad").is_err());
        assert!(parse_color("#12345").is_err());
        assert!(parse_color("rgb(300, 0, 0)").is_err());
        assert!(parse_color("oklch(1.5 0.1 200)").is_err());
    }

    #[test]
    fn scale_has_11_monotonic_lightness_steps() {
        let base = parse_color("#2555A0").unwrap();
        let scale = generate_scale(base.source_oklch);
        assert_eq!(scale.len(), 11);
        let expected_labels = ["50", "100", "200", "300", "400", "500", "600", "700", "800", "900", "950"];
        for (sw, lbl) in scale.iter().zip(expected_labels) {
            assert_eq!(sw.label, lbl);
            assert_eq!(sw.hex.len(), 7);
            assert!(sw.hex.starts_with('#'));
            assert!(sw.oklch.starts_with("oklch("));
        }
        // Strictly monotonic decreasing OKLCH lightness and strictly monotonic increasing contrast vs white
        for pair in scale.windows(2) {
            assert!(pair[0].oklch_val.l > pair[1].oklch_val.l);
            assert!(pair[0].on_light < pair[1].on_light);
            assert!(pair[0].on_dark > pair[1].on_dark);
        }
    }

    #[test]
    fn json_output_contract_and_prefix() {
        let json = convert_color_to_json("#2555A0", "accent");
        assert!(json.starts_with("{\"ok\":true,\"item\":{"));
        assert!(json.contains("#2555A0 · oklch(0.459 0.132 259.2)"));
        assert!(json.contains("rgb(37, 85, 160) · hsl(217, 62%, 39%)"));
        assert!(json.contains("--accent-50:"));
        assert!(json.contains("--accent-950:"));
        assert!(json.contains("Complementary (+180°):"));
        assert!(json.contains("Analogous (±30°):"));
        assert!(json.contains("Triadic (±120°):"));

        let default_prefix = convert_color_to_json("#2555A0", "");
        assert!(default_prefix.contains("--brand-50:"));

        let err = convert_color_to_json("notacolor", "");
        assert!(err.starts_with("{\"ok\":false,\"error\":{\"code\":\"invalid_color\""));
    }

    #[test]
    fn wcag_contrast_and_neutral_scale() {
        let white_lum = relative_luminance(Srgb { r: 1.0, g: 1.0, b: 1.0 });
        let black_lum = relative_luminance(Srgb { r: 0.0, g: 0.0, b: 0.0 });
        assert!(approx(contrast_ratio(white_lum, black_lum), 21.0, 1e-6));

        let blue_lum = relative_luminance(parse_color("#2555A0").unwrap().srgb);
        assert!(approx(contrast_ratio(1.0, blue_lum), 7.28, 0.01));
        assert!(approx(contrast_ratio(blue_lum, 0.0), 2.89, 0.01));

        let gray_scale = generate_scale(parse_color("#808080").unwrap().source_oklch);
        assert_eq!(gray_scale.len(), 11);
        for sw in &gray_scale {
            assert!(approx(sw.oklch_val.c, 0.0, 1e-6));
        }
    }

    #[test]
    fn overflowing_hue_units_are_rejected_without_nan() {
        for input in ["oklch(0.5 0.1 1e308turn)", "hsl(1e308turn 50% 50%)", "oklch(0.5 0.1 1e308rad)"] {
            let json = convert_color_to_json(input, "ink");
            assert!(!json.contains("NaN"), "{input}: {json}");
            assert!(json.contains("\"ok\":false"), "{input}: {json}");
        }
        assert!(convert_color_to_json("oklch(0.5 0.1 0.5turn)", "ink").contains("\"ok\":true"));
    }
}
