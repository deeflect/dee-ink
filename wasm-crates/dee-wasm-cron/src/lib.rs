use std::alloc::{alloc as rust_alloc, dealloc as rust_dealloc, Layout};
use std::fmt::Write as _;
use std::ptr::NonNull;
use std::slice;
use std::sync::Mutex;

const DEFAULT_EPOCH: i64 = 1_767_225_600; // 2026-01-01 00:00:00 UTC
const MIN_EPOCH: i64 = -62_135_596_800; // 0001-01-01 00:00:00 UTC
const MAX_EPOCH: i64 = 250_000_000_000; // ~9891 CE (leaves 100y search headroom)
const MAX_INPUT_BYTES: usize = 4096;
const NEXT_RUNS_COUNT: usize = 10;
const SEARCH_YEARS: i32 = 100;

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
        // SAFETY: caller passes pointer and length returned by `alloc`.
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
        (Ok(expr), Ok(opt)) => evaluate_to_json(expr, opt),
        (Err(msg), _) | (_, Err(msg)) => error_json("invalid_cron", msg),
    };
    let mut guard = RESULT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = json.into_bytes();
}

fn read_input<'a>(ptr: *const u8, len: usize) -> Result<&'a str, &'static str> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err("Null input pointer with non-zero length.");
    }
    if len > MAX_INPUT_BYTES {
        return Err("Input exceeds maximum supported length (4096 bytes).");
    }
    // SAFETY: host allocated `len` valid bytes via `alloc`.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|_| "Input must be valid UTF-8.")
}

// ---------------------------------------------------------------------------
// Cron model & parser (standard 5-field Vixie cron)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BitSet64(u64);

impl BitSet64 {
    const EMPTY: Self = Self(0);

    #[inline]
    fn set(&mut self, v: u8) {
        if v < 64 {
            self.0 |= 1u64 << v;
        }
    }

    #[inline]
    fn has(self, v: u8) -> bool {
        v < 64 && (self.0 & (1u64 << v)) != 0
    }

    #[inline]
    fn count(self) -> u32 {
        self.0.count_ones()
    }

    #[inline]
    fn first(self) -> u8 {
        self.0.trailing_zeros() as u8
    }

    #[inline]
    fn next_from(self, v: u8) -> Option<u8> {
        if v >= 64 {
            return None;
        }
        let shifted = self.0 >> v;
        if shifted == 0 {
            None
        } else {
            Some(v + shifted.trailing_zeros() as u8)
        }
    }

    fn values(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.count() as usize);
        let mut bits = self.0;
        while bits != 0 {
            let v = bits.trailing_zeros() as u8;
            out.push(v);
            bits &= bits - 1;
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Minute,
    Hour,
    Dom,
    Month,
    Dow,
}

impl FieldKind {
    fn name(self) -> &'static str {
        match self {
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Dom => "day-of-month",
            Self::Month => "month",
            Self::Dow => "day-of-week",
        }
    }

    fn range_desc(self) -> &'static str {
        match self {
            Self::Minute => "0-59",
            Self::Hour => "0-23",
            Self::Dom => "1-31",
            Self::Month => "1-12 or JAN-DEC",
            Self::Dow => "0-7 or SUN-SAT (0 and 7 = Sunday)",
        }
    }

    fn bounds(self) -> (u8, u8) {
        match self {
            Self::Minute => (0, 59),
            Self::Hour => (0, 23),
            Self::Dom => (1, 31),
            Self::Month => (1, 12),
            Self::Dow => (0, 7),
        }
    }

    /// Upper bound used for `*` and `a/n` stepping (for dow, 0..=6 avoids duplicating Sunday).
    fn step_max(self) -> u8 {
        match self {
            Self::Dow => 6,
            _ => self.bounds().1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    bits: BitSet64,
    is_star: bool,
    raw: String,
    step_from_star: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    pub minute: Field,
    pub hour: Field,
    pub dom: Field,
    pub month: Field,
    pub dow: Field,
    pub normalized: String,
    pub macro_name: Option<String>,
}

impl CronSchedule {
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("Cron expression is empty. Expected 5 fields (minute hour day-of-month month day-of-week) or a macro like @daily.".into());
        }

        let (expr, macro_name) = if trimmed.starts_with('@') {
            if trimmed.split_whitespace().count() > 1 {
                return Err(format!(
                    "Unexpected extra tokens after macro '{trimmed}'. Macros take no additional fields."
                ));
            }
            let lower = trimmed.to_ascii_lowercase();
            let expanded = match lower.as_str() {
                "@yearly" | "@annually" => "0 0 1 1 *",
                "@monthly" => "0 0 1 * *",
                "@weekly" => "0 0 * * 0",
                "@daily" | "@midnight" => "0 0 * * *",
                "@hourly" => "0 * * * *",
                _ => {
                    return Err(format!(
                        "Unknown cron macro '{trimmed}'. Supported macros: @yearly, @annually, @monthly, @weekly, @daily, @midnight, @hourly."
                    ));
                }
            };
            (expanded, Some(lower))
        } else {
            (trimmed, None)
        };

        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            let hint = if parts.len() == 6 {
                " Standard 5-field Vixie cron does not include seconds or year."
            } else {
                ""
            };
            return Err(format!(
                "Expected 5 fields (minute hour day-of-month month day-of-week), found {}.{}",
                parts.len(),
                hint
            ));
        }

        let minute = parse_field(parts[0], FieldKind::Minute)?;
        let hour = parse_field(parts[1], FieldKind::Hour)?;
        let dom = parse_field(parts[2], FieldKind::Dom)?;
        let month = parse_field(parts[3], FieldKind::Month)?;
        let dow = parse_field(parts[4], FieldKind::Dow)?;
        let normalized = format!(
            "{} {} {} {} {}",
            minute.raw, hour.raw, dom.raw, month.raw, dow.raw
        );

        Ok(Self {
            minute,
            hour,
            dom,
            month,
            dow,
            normalized,
            macro_name,
        })
    }

    /// Exact Vixie cron day matching:
    /// - Both DOM and DOW restricted (neither is `*`): match if EITHER matches.
    /// - Only one restricted: match that one.
    /// - Neither restricted: match every day.
    #[inline]
    fn matches_day(&self, day: u8, dow: u8) -> bool {
        match (self.dom.is_star, self.dow.is_star) {
            (true, true) => true,
            (false, true) => self.dom.bits.has(day),
            (true, false) => self.dow.bits.has(dow),
            (false, false) => self.dom.bits.has(day) || self.dow.bits.has(dow),
        }
    }

    pub fn next_runs(&self, now_epoch: i64, count: usize) -> Vec<DateTimeUtc> {
        let start_epoch = (now_epoch.div_euclid(60) + 1) * 60;
        let mut dt = DateTimeUtc::from_epoch(start_epoch);
        let max_year = dt.year.saturating_add(SEARCH_YEARS);
        let mut runs = Vec::with_capacity(count);

        while runs.len() < count {
            let Some(found) = self.next_from(dt, max_year) else {
                break;
            };
            runs.push(found);
            // Advance by 1 minute for the subsequent search.
            dt = found;
            dt.minute += 1;
            if dt.minute >= 60 {
                dt.minute = 0;
                dt.hour += 1;
                if dt.hour >= 24 {
                    dt.hour = 0;
                    dt.day += 1;
                }
            }
        }
        runs
    }

    fn next_from(&self, mut dt: DateTimeUtc, max_year: i32) -> Option<DateTimeUtc> {
        let first_month = self.month.bits.first();
        let first_hour = self.hour.bits.first();
        let first_minute = self.minute.bits.first();

        loop {
            if dt.year > max_year {
                return None;
            }

            // 1. Month jump
            if !self.month.bits.has(dt.month) {
                if let Some(next_m) = self.month.bits.next_from(dt.month.saturating_add(1)) {
                    dt.month = next_m;
                } else {
                    dt.year += 1;
                    dt.month = first_month;
                }
                dt.day = 1;
                dt.hour = first_hour;
                dt.minute = first_minute;
                continue;
            }

            // 2. Day jump
            let dim = days_in_month(dt.year, dt.month);
            if dt.day > dim {
                if let Some(next_m) = self.month.bits.next_from(dt.month.saturating_add(1)) {
                    dt.month = next_m;
                } else {
                    dt.year += 1;
                    dt.month = first_month;
                }
                dt.day = 1;
                dt.hour = first_hour;
                dt.minute = first_minute;
                continue;
            }

            let dow = weekday_from_days(days_from_civil(dt.year, dt.month, dt.day));
            if !self.matches_day(dt.day, dow) {
                if self.dow.is_star {
                    // Only DOM is restricted: jump directly to the next matching DOM value.
                    dt.day = match self.dom.bits.next_from(dt.day.saturating_add(1)) {
                        Some(next_d) if next_d <= dim => next_d,
                        _ => dim + 1,
                    };
                } else {
                    dt.day += 1;
                }
                dt.hour = first_hour;
                dt.minute = first_minute;
                continue;
            }

            // 3. Hour jump
            if !self.hour.bits.has(dt.hour) {
                if let Some(next_h) = self.hour.bits.next_from(dt.hour.saturating_add(1)) {
                    dt.hour = next_h;
                    dt.minute = first_minute;
                } else {
                    dt.day += 1;
                    dt.hour = first_hour;
                    dt.minute = first_minute;
                }
                continue;
            }

            // 4. Minute jump
            if !self.minute.bits.has(dt.minute) {
                if let Some(next_min) = self.minute.bits.next_from(dt.minute.saturating_add(1)) {
                    dt.minute = next_min;
                } else {
                    dt.hour += 1;
                    dt.minute = first_minute;
                }
                continue;
            }

            return Some(dt);
        }
    }
}

fn parse_field(raw: &str, kind: FieldKind) -> Result<Field, String> {
    if raw.is_empty() {
        return Err(format!(
            "Invalid {} field: empty (valid range: {}).",
            kind.name(),
            kind.range_desc()
        ));
    }

    let (min, max) = kind.bounds();
    let step_max = kind.step_max();
    let is_star = raw == "*";
    let mut bits = BitSet64::EMPTY;
    let mut step_from_star = None;

    let items: Vec<&str> = raw.split(',').collect();
    for item in &items {
        if item.is_empty() {
            return Err(format!(
                "Invalid {} field '{}': empty list item (valid range: {}).",
                kind.name(),
                raw,
                kind.range_desc()
            ));
        }

        let mut slash_parts = item.split('/');
        let base = slash_parts.next().unwrap();
        let step_str = slash_parts.next();
        if slash_parts.next().is_some() {
            return Err(format!(
                "Invalid {} field '{}': multiple '/' in '{}' (valid range: {}).",
                kind.name(),
                raw,
                item,
                kind.range_desc()
            ));
        }

        let step: u8 = match step_str {
            None => 1,
            Some(s) => {
                if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!(
                        "Invalid {} field '{}': invalid step '{}' (step must be a positive integer; valid range: {}).",
                        kind.name(),
                        raw,
                        s,
                        kind.range_desc()
                    ));
                }
                let parsed: u32 = s.parse().map_err(|_| {
                    format!(
                        "Invalid {} field '{}': step '{}' is out of range (valid range: {}).",
                        kind.name(),
                        raw,
                        s,
                        kind.range_desc()
                    )
                })?;
                if parsed == 0 || parsed > 60 {
                    return Err(format!(
                        "Invalid {} field '{}': step '{}' must be between 1 and 60 (valid range: {}).",
                        kind.name(),
                        raw,
                        s,
                        kind.range_desc()
                    ));
                }
                parsed as u8
            }
        };

        if items.len() == 1 && base == "*" && step_str.is_some() {
            step_from_star = Some(step);
        }

        let (start, end) = if base == "*" {
            (min, step_max)
        } else if let Some((left, right)) = base.split_once('-') {
            if left.is_empty() || right.is_empty() || right.contains('-') {
                return Err(format!(
                    "Invalid {} field '{}': malformed range '{}' (valid range: {}).",
                    kind.name(),
                    raw,
                    base,
                    kind.range_desc()
                ));
            }
            let (s_val, _) = parse_atom(left, kind, raw)?;
            let (mut e_val, e_named) = parse_atom(right, kind, raw)?;
            // Allow named weekday ranges ending on Sunday (e.g. FRI-SUN -> 5..=7).
            if kind == FieldKind::Dow && e_named && e_val == 0 && s_val > 0 {
                e_val = 7;
            }
            if s_val > e_val {
                return Err(format!(
                    "Invalid {} field '{}': range start {} exceeds end {} (valid range: {}).",
                    kind.name(),
                    raw,
                    s_val,
                    e_val,
                    kind.range_desc()
                ));
            }
            (s_val, e_val)
        } else {
            let (val, _) = parse_atom(base, kind, raw)?;
            if step_str.is_some() {
                let hi = if kind == FieldKind::Dow && val == 7 {
                    7
                } else {
                    step_max.max(val)
                };
                (val, hi)
            } else {
                (val, val)
            }
        };

        let mut v = start;
        while v <= end {
            let mapped = if kind == FieldKind::Dow && v == 7 {
                0
            } else {
                v
            };
            bits.set(mapped);
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }

    // Sanity guarantee: valid non-empty field always has at least one bit set.
    if bits.count() == 0 {
        return Err(format!(
            "Invalid {} field '{}': matches no values (valid range: {}).",
            kind.name(),
            raw,
            kind.range_desc()
        ));
    }

    let _ = max; // bounds checked in parse_atom
    Ok(Field {
        bits,
        is_star,
        raw: raw.to_string(),
        step_from_star,
    })
}

fn parse_atom(atom: &str, kind: FieldKind, raw: &str) -> Result<(u8, bool), String> {
    let (min, max) = kind.bounds();
    if atom.bytes().all(|b| b.is_ascii_digit()) && !atom.is_empty() {
        let val: u32 = atom.parse().map_err(|_| {
            format!(
                "Invalid {} field '{}': '{}' is out of range (valid range: {}).",
                kind.name(),
                raw,
                atom,
                kind.range_desc()
            )
        })?;
        if val < min as u32 || val > max as u32 {
            return Err(format!(
                "Invalid {} field '{}': value {} is out of range (valid range: {}).",
                kind.name(),
                raw,
                val,
                kind.range_desc()
            ));
        }
        return Ok((val as u8, false));
    }

    let upper = atom.to_ascii_uppercase();
    let named = match kind {
        FieldKind::Month => match upper.as_str() {
            "JAN" => Some(1),
            "FEB" => Some(2),
            "MAR" => Some(3),
            "APR" => Some(4),
            "MAY" => Some(5),
            "JUN" => Some(6),
            "JUL" => Some(7),
            "AUG" => Some(8),
            "SEP" => Some(9),
            "OCT" => Some(10),
            "NOV" => Some(11),
            "DEC" => Some(12),
            _ => None,
        },
        FieldKind::Dow => match upper.as_str() {
            "SUN" => Some(0),
            "MON" => Some(1),
            "TUE" => Some(2),
            "WED" => Some(3),
            "THU" => Some(4),
            "FRI" => Some(5),
            "SAT" => Some(6),
            _ => None,
        },
        _ => None,
    };

    match named {
        Some(v) => Ok((v, true)),
        None => Err(format!(
            "Invalid {} field '{}': unrecognized value '{}' (valid range: {}).",
            kind.name(),
            raw,
            atom,
            kind.range_desc()
        )),
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust UTC calendar math (Howard Hinnant's civil/days algorithms)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeUtc {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

impl DateTimeUtc {
    pub fn from_epoch(epoch: i64) -> Self {
        let days = epoch.div_euclid(86_400);
        let secs_of_day = epoch.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        let hour = (secs_of_day / 3600) as u8;
        let minute = ((secs_of_day % 3600) / 60) as u8;
        Self {
            year,
            month,
            day,
            hour,
            minute,
        }
    }

    pub fn to_epoch(self) -> i64 {
        let days = days_from_civil(self.year, self.month, self.day);
        days * 86_400 + (self.hour as i64) * 3600 + (self.minute as i64) * 60
    }

    pub fn weekday(self) -> u8 {
        weekday_from_days(days_from_civil(self.year, self.month, self.day))
    }

    pub fn format_run(self, now_epoch: i64) -> String {
        let dow_short = DOW_SHORT[self.weekday() as usize];
        let diff = self.to_epoch() - now_epoch;
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02} UTC ({}) — {}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            dow_short,
            format_relative(diff)
        )
    }
}

#[inline]
pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

#[inline]
pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Maximum days a month can ever have (29 for Feb).
fn max_days_in_month(month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 29,
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = (year as i64) - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Civil date (year, month, day) from days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u8, d as u8)
}

/// 0 = Sun, 1 = Mon, ..., 6 = Sat (1970-01-01 was Thursday = 4).
#[inline]
pub fn weekday_from_days(days: i64) -> u8 {
    (days + 4).rem_euclid(7) as u8
}

fn format_relative(diff_secs: i64) -> String {
    if diff_secs <= 0 {
        return "now".into();
    }
    if diff_secs < 60 {
        return format!("in {}s", diff_secs);
    }
    let total_mins = diff_secs / 60;
    let days = total_mins / 1440;
    let hours = (total_mins % 1440) / 60;
    let mins = total_mins % 60;

    let mut parts = Vec::with_capacity(3);
    if days > 0 {
        parts.push(format!("{}d", days));
    }
    if hours > 0 {
        parts.push(format!("{}h", hours));
    }
    if mins > 0 {
        parts.push(format!("{}m", mins));
    }
    format!("in {}", parts.join(" "))
}

// ---------------------------------------------------------------------------
// Human-readable English explanation & notes
// ---------------------------------------------------------------------------

const MONTH_NAMES: [&str; 13] = [
    "",
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const MONTH_SHORT: [&str; 13] = [
    "", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const DOW_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

const DOW_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn ordinal(n: u8) -> String {
    let rem100 = n % 100;
    let suffix = if (11..=13).contains(&rem100) {
        "th"
    } else {
        match n % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        }
    };
    format!("{n}{suffix}")
}

fn join_english(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} and {}", items[0], items[1]),
        _ => {
            let last = items.last().unwrap();
            let head = items[..items.len() - 1].join(", ");
            format!("{head}, and {last}")
        }
    }
}

/// Group sorted values into contiguous runs `(start, end)`.
fn contiguous_runs(vals: &[u8]) -> Vec<(u8, u8)> {
    let mut runs = Vec::new();
    let mut iter = vals.iter().copied();
    let Some(mut start) = iter.next() else {
        return runs;
    };
    let mut end = start;
    for v in iter {
        if v == end + 1 {
            end = v;
        } else {
            runs.push((start, end));
            start = v;
            end = v;
        }
    }
    runs.push((start, end));
    runs
}

fn format_runs<F: Fn(u8) -> String>(vals: &[u8], fmt_val: F) -> String {
    let runs = contiguous_runs(vals);
    let parts: Vec<String> = runs
        .into_iter()
        .map(|(a, b)| {
            if a == b {
                fmt_val(a)
            } else if b == a + 1 {
                format!("{} and {}", fmt_val(a), fmt_val(b))
            } else {
                format!("{} through {}", fmt_val(a), fmt_val(b))
            }
        })
        .collect();
    join_english(&parts)
}

fn describe_numeric_field(field: &Field, singular: &str, plural: &str, total: u32) -> String {
    if field.is_star || field.bits.count() == total {
        return format!("every {singular}");
    }
    if let Some(step) = field.step_from_star {
        return if step == 1 {
            format!("every {singular}")
        } else {
            format!("every {} {singular}", ordinal(step))
        };
    }
    let vals = field.bits.values();
    if vals.len() == 1 {
        format!("{singular} {}", vals[0])
    } else {
        format!("{plural} {}", format_runs(&vals, |v| v.to_string()))
    }
}

fn describe_dom_phrase(field: &Field) -> String {
    if let Some(step) = field.step_from_star {
        return if step == 1 {
            "every day of the month".into()
        } else {
            format!("every {} day of the month", ordinal(step))
        };
    }
    let vals = field.bits.values();
    if vals.len() == 1 {
        format!("day {} of the month", vals[0])
    } else {
        format!("days {} of the month", format_runs(&vals, |v| v.to_string()))
    }
}

fn describe_month_phrase(field: &Field) -> String {
    if let Some(step) = field.step_from_star {
        return if step == 1 {
            "every month".into()
        } else {
            format!("every {} month", ordinal(step))
        };
    }
    let vals = field.bits.values();
    format_runs(&vals, |m| MONTH_NAMES[m as usize].to_string())
}

fn describe_dow_phrase(field: &Field) -> String {
    if let Some(step) = field.step_from_star {
        return if step == 1 {
            "every day of the week".into()
        } else {
            format!("every {} day of the week", ordinal(step))
        };
    }
    let vals = field.bits.values();
    // Detect wrap-around weekend/tail ranges like SAT-SUN ({0, 6}) or FRI-SUN ({0, 5, 6}).
    if vals == [0, 6] {
        return "Saturday and Sunday".into();
    }
    if vals == [0, 5, 6] {
        return "Friday through Sunday".into();
    }
    format_runs(&vals, |d| DOW_NAMES[d as usize].to_string())
}

pub fn explain_schedule(sched: &CronSchedule) -> String {
    let min_all = sched.minute.is_star || sched.minute.bits.count() == 60;
    let hour_all = sched.hour.is_star || sched.hour.bits.count() == 24;
    let min_vals = sched.minute.bits.values();
    let hour_vals = sched.hour.bits.values();

    let mut out = if min_all && hour_all {
        "Every minute".to_string()
    } else if hour_all {
        if let Some(step) = sched.minute.step_from_star {
            if step == 1 {
                "Every minute".into()
            } else {
                format!("At every {} minute", ordinal(step))
            }
        } else if min_vals == [0] {
            "Every hour at minute 0".into()
        } else {
            format!(
                "At {} past every hour",
                describe_numeric_field(&sched.minute, "minute", "minutes", 60)
            )
        }
    } else if min_vals.len() == 1 && hour_vals.len() == 1 {
        format!("At {:02}:{:02}", hour_vals[0], min_vals[0])
    } else {
        let min_part = describe_numeric_field(&sched.minute, "minute", "minutes", 60);
        let hour_part = describe_numeric_field(&sched.hour, "hour", "hours", 24);
        format!("At {min_part} past {hour_part}")
    };

    let dom_restricted = !sched.dom.is_star;
    let dow_restricted = !sched.dow.is_star;
    let month_restricted = !sched.month.is_star && sched.month.bits.count() < 12;

    match (dom_restricted, dow_restricted) {
        (true, true) => {
            let _ = write!(
                out,
                " on {} or {}",
                describe_dom_phrase(&sched.dom),
                describe_dow_phrase(&sched.dow)
            );
        }
        (true, false) => {
            let _ = write!(out, " on {}", describe_dom_phrase(&sched.dom));
        }
        (false, true) => {
            let _ = write!(out, " on {}", describe_dow_phrase(&sched.dow));
        }
        (false, false) => {
            if !month_restricted && min_vals.len() == 1 && hour_vals.len() == 1 {
                out.push_str(" every day");
            }
        }
    }

    if month_restricted {
        let _ = write!(out, " in {}", describe_month_phrase(&sched.month));
    }

    out.push_str(" (UTC)");
    out
}

fn field_breakdown_notes(sched: &CronSchedule, runs: &[DateTimeUtc]) -> Vec<String> {
    let mut notes = Vec::with_capacity(8);

    notes.push(format!(
        "Minute: {} ({})",
        describe_numeric_field(&sched.minute, "minute", "minutes", 60),
        sched.minute.raw
    ));
    notes.push(format!(
        "Hour: {} ({})",
        describe_numeric_field(&sched.hour, "hour", "hours", 24),
        sched.hour.raw
    ));
    notes.push(format!(
        "Day of month: {} ({})",
        if sched.dom.is_star {
            "every day of the month".into()
        } else {
            describe_dom_phrase(&sched.dom)
        },
        sched.dom.raw
    ));
    notes.push(format!(
        "Month: {} ({})",
        if sched.month.is_star || sched.month.bits.count() == 12 {
            "every month".into()
        } else {
            describe_month_phrase(&sched.month)
        },
        sched.month.raw
    ));
    notes.push(format!(
        "Day of week: {} ({})",
        if sched.dow.is_star || sched.dow.bits.count() == 7 {
            "every day of the week".into()
        } else {
            describe_dow_phrase(&sched.dow)
        },
        sched.dow.raw
    ));

    if !sched.dom.is_star && !sched.dow.is_star {
        notes.push(
            "Note: Both day-of-month and day-of-week are restricted; Vixie cron runs when EITHER matches."
                .into(),
        );
    }

    // Calendar feasibility warnings when DOM is restricted and DOW is unrestricted.
    if !sched.dom.is_star && sched.dow.is_star {
        let dom_vals = sched.dom.bits.values();
        let min_dom = dom_vals[0];
        let max_dom = *dom_vals.last().unwrap();
        let months = sched.month.bits.values();

        if runs.is_empty() {
            let month_list: Vec<String> = months
                .iter()
                .map(|&m| MONTH_SHORT[m as usize].to_string())
                .collect();
            let day_desc = if dom_vals.len() == 1 {
                format!("day {min_dom}")
            } else {
                format!("days {}", sched.dom.raw)
            };
            notes.push(format!(
                "Warning: Impossible calendar date — {day_desc} never occurs in {}; this schedule will never fire.",
                join_english(&month_list)
            ));
        } else {
            let mut skipped_months = Vec::new();
            for &m in &months {
                if max_dom > max_days_in_month(m) {
                    skipped_months.push(MONTH_SHORT[m as usize].to_string());
                }
            }
            if !skipped_months.is_empty() {
                notes.push(format!(
                    "Warning: Day {} never occurs in {} and will be skipped for those months.",
                    max_dom,
                    join_english(&skipped_months)
                ));
            }
            if months == [2] && dom_vals == [29] {
                notes.push("Note: Feb 29 only occurs in leap years.".into());
            }
        }
    }

    notes
}

fn cadence_description(sched: &CronSchedule, runs: &[DateTimeUtc], now_epoch: i64) -> String {
    let mut desc = format!("Normalized: {}", sched.normalized);
    if let Some(m) = &sched.macro_name {
        let _ = write!(desc, " (from {m})");
    }
    match runs {
        [] => desc.push_str(" · Never fires (impossible calendar date)"),
        [first] => {
            let _ = write!(desc, " · Next run {}", format_relative(first.to_epoch() - now_epoch));
        }
        [first, second, ..] => {
            let first_rel = format_relative(first.to_epoch() - now_epoch);
            let gap = second.to_epoch() - first.to_epoch();
            let uniform = runs
                .windows(2)
                .all(|w| w[1].to_epoch() - w[0].to_epoch() == gap);
            if uniform {
                let _ = write!(
                    desc,
                    " · Every {} · Next run {}",
                    format_duration(gap),
                    first_rel
                );
            } else {
                let _ = write!(desc, " · Variable cadence · Next run {}", first_rel);
            }
        }
    }
    desc
}

fn format_duration(secs: i64) -> String {
    let mins = secs / 60;
    if mins % 1440 == 0 {
        let d = mins / 1440;
        if d == 1 { "day".into() } else { format!("{d} days") }
    } else if mins % 60 == 0 {
        let h = mins / 60;
        if h == 1 { "hour".into() } else { format!("{h} hours") }
    } else if mins == 1 {
        "minute".into()
    } else if mins < 60 {
        format!("{mins} minutes")
    } else {
        let h = mins / 60;
        let m = mins % 60;
        format!("{h}h {m}m")
    }
}

// ---------------------------------------------------------------------------
// Entrypoint & JSON output
// ---------------------------------------------------------------------------

fn parse_epoch(opt: &str) -> Result<i64, String> {
    let trimmed = opt.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_EPOCH);
    }
    let epoch: i64 = trimmed.parse().map_err(|_| {
        format!("Invalid reference UTC epoch seconds '{trimmed}': expected an ASCII integer.")
    })?;
    if !(MIN_EPOCH..=MAX_EPOCH).contains(&epoch) {
        return Err(format!(
            "Reference UTC epoch seconds '{trimmed}' is out of supported range ({MIN_EPOCH}..={MAX_EPOCH})."
        ));
    }
    Ok(epoch)
}

pub fn evaluate_to_json(expr: &str, opt: &str) -> String {
    let now_epoch = match parse_epoch(opt) {
        Ok(ts) => ts,
        Err(msg) => return error_json("invalid_cron", &msg),
    };
    let sched = match CronSchedule::parse(expr) {
        Ok(s) => s,
        Err(msg) => return error_json("invalid_cron", &msg),
    };

    let runs = sched.next_runs(now_epoch, NEXT_RUNS_COUNT);
    let title = explain_schedule(&sched);
    let description = cadence_description(&sched, &runs, now_epoch);
    let output = if runs.is_empty() {
        "No upcoming runs (impossible calendar date).".to_string()
    } else {
        runs.iter()
            .map(|dt| dt.format_run(now_epoch))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let notes = field_breakdown_notes(&sched, &runs);

    let mut out = String::with_capacity(512);
    out.push_str("{\"ok\":true,\"item\":{\"title\":");
    push_json_str(&mut out, &title);
    out.push_str(",\"description\":");
    push_json_str(&mut out, &description);
    out.push_str(",\"output\":");
    push_json_str(&mut out, &output);
    out.push_str(",\"notes\":[");
    for (i, note) in notes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, note);
    }
    out.push_str("]}}");
    out
}

fn error_json(code: &str, message: &str) -> String {
    let mut out = String::with_capacity(128);
    out.push_str("{\"ok\":false,\"error\":{\"code\":");
    push_json_str(&mut out, code);
    out.push_str(",\"message\":");
    push_json_str(&mut out, message);
    out.push_str("}}");
    out
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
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

    #[test]
    fn calendar_roundtrip_and_weekdays() {
        // 1970-01-01 = Thursday (4), day 0
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(weekday_from_days(0), 4);

        // 2026-01-01 00:00:00 UTC = 1767225600, Thursday (4)
        let dt = DateTimeUtc::from_epoch(DEFAULT_EPOCH);
        assert_eq!((dt.year, dt.month, dt.day, dt.hour, dt.minute), (2026, 1, 1, 0, 0));
        assert_eq!(dt.to_epoch(), DEFAULT_EPOCH);
        assert_eq!(dt.weekday(), 4);

        // 2028-02-29 is leap Tuesday (2)
        assert!(is_leap_year(2028));
        assert!(!is_leap_year(2100));
        assert!(is_leap_year(2000));
        let leap = DateTimeUtc { year: 2028, month: 2, day: 29, hour: 0, minute: 0 };
        assert_eq!(DateTimeUtc::from_epoch(leap.to_epoch()), leap);
        assert_eq!(leap.weekday(), 2);
    }

    #[test]
    fn macros_expand_correctly() {
        let cases = [
            ("@yearly", "0 0 1 1 *"),
            ("@annually", "0 0 1 1 *"),
            ("@monthly", "0 0 1 * *"),
            ("@weekly", "0 0 * * 0"),
            ("@daily", "0 0 * * *"),
            ("@midnight", "0 0 * * *"),
            ("@hourly", "0 * * * *"),
            ("@DAILY", "0 0 * * *"),
        ];
        for (input, expected) in cases {
            let s = CronSchedule::parse(input).unwrap_or_else(|e| panic!("{input}: {e}"));
            assert_eq!(s.normalized, expected);
            assert!(s.macro_name.is_some());
        }
        let err = CronSchedule::parse("@biweekly").unwrap_err();
        assert!(err.contains("Unknown cron macro"));
    }

    #[test]
    fn named_months_and_weekdays_and_sunday_0_and_7() {
        let s = CronSchedule::parse("0 9 * jan-mar,DEC mon-fri").unwrap();
        assert_eq!(s.month.bits.values(), vec![1, 2, 3, 12]);
        assert_eq!(s.dow.bits.values(), vec![1, 2, 3, 4, 5]);

        let sun0 = CronSchedule::parse("0 0 * * 0").unwrap();
        let sun7 = CronSchedule::parse("0 0 * * 7").unwrap();
        let sun_name = CronSchedule::parse("0 0 * * SUN").unwrap();
        assert_eq!(sun0.dow.bits, sun7.dow.bits);
        assert_eq!(sun0.dow.bits, sun_name.dow.bits);
        assert_eq!(sun0.dow.bits.values(), vec![0]);

        let fri_sun = CronSchedule::parse("0 0 * * FRI-SUN").unwrap();
        assert_eq!(fri_sun.dow.bits.values(), vec![0, 5, 6]);

        let range_5_7 = CronSchedule::parse("0 0 * * 5-7").unwrap();
        assert_eq!(range_5_7.dow.bits.values(), vec![0, 5, 6]);
    }

    #[test]
    fn step_and_range_syntax() {
        let s = CronSchedule::parse("5/15 9-17/2 1,15 */3 1-5").unwrap();
        assert_eq!(s.minute.bits.values(), vec![5, 20, 35, 50]);
        assert_eq!(s.hour.bits.values(), vec![9, 11, 13, 15, 17]);
        assert_eq!(s.dom.bits.values(), vec![1, 15]);
        assert_eq!(s.month.bits.values(), vec![1, 4, 7, 10]);
        assert_eq!(s.dow.bits.values(), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn feb_29_leap_year_jump_ahead() {
        let s = CronSchedule::parse("0 0 29 2 *").unwrap();
        let runs = s.next_runs(DEFAULT_EPOCH, 10);
        let years: Vec<i32> = runs.iter().map(|r| r.year).collect();
        assert_eq!(years, vec![2028, 2032, 2036, 2040, 2044, 2048, 2052, 2056, 2060, 2064]);
        assert!(runs.iter().all(|r| r.month == 2 && r.day == 29 && r.hour == 0 && r.minute == 0));

        // Century non-leap year 2100 must be skipped!
        let from_2095 = DateTimeUtc { year: 2095, month: 1, day: 1, hour: 0, minute: 0 }.to_epoch();
        let century_runs = s.next_runs(from_2095, 3);
        let century_years: Vec<i32> = century_runs.iter().map(|r| r.year).collect();
        assert_eq!(century_years, vec![2096, 2104, 2108]);
    }

    #[test]
    fn vixie_dom_dow_union_semantics() {
        // 2026-01-01 is Thu. Next Monday is 2026-01-05, 15th is Thu 2026-01-15.
        let s = CronSchedule::parse("0 12 15 * MON").unwrap();
        let runs = s.next_runs(DEFAULT_EPOCH, 5);
        let dates: Vec<(i32, u8, u8)> = runs.iter().map(|r| (r.year, r.month, r.day)).collect();
        assert_eq!(
            dates,
            vec![
                (2026, 1, 5),  // Mon
                (2026, 1, 12), // Mon
                (2026, 1, 15), // 15th (Thu)
                (2026, 1, 19), // Mon
                (2026, 1, 26), // Mon
            ]
        );

        // Only DOM restricted -> matches ONLY 15th
        let dom_only = CronSchedule::parse("0 12 15 * *").unwrap();
        let dom_runs = dom_only.next_runs(DEFAULT_EPOCH, 2);
        assert_eq!(
            dom_runs.iter().map(|r| (r.year, r.month, r.day)).collect::<Vec<_>>(),
            vec![(2026, 1, 15), (2026, 2, 15)]
        );
    }

    #[test]
    fn impossible_dates_produce_warning_and_zero_runs() {
        let json = evaluate_to_json("0 0 31 2 *", "");
        assert!(json.starts_with("{\"ok\":true,"));
        assert!(json.contains("Impossible calendar date"));
        assert!(json.contains("No upcoming runs"));

        let s = CronSchedule::parse("0 0 30 2 *").unwrap();
        assert!(s.next_runs(DEFAULT_EPOCH, 10).is_empty());
    }

    #[test]
    fn human_english_description() {
        let s = CronSchedule::parse("*/15 9-17 * * 1-5").unwrap();
        assert_eq!(
            explain_schedule(&s),
            "At every 15th minute past hours 9 through 17 on Monday through Friday (UTC)"
        );
    }

    #[test]
    fn invalid_syntax_names_exact_field_and_range() {
        let bad_cases = [
            ("60 * * * *", "minute", "0-59"),
            ("* 24 * * *", "hour", "0-23"),
            ("* * 0 * *", "day-of-month", "1-31"),
            ("* * 32 * *", "day-of-month", "1-31"),
            ("* * * 13 *", "month", "1-12"),
            ("* * * FOO *", "month", "JAN-DEC"),
            ("* * * * 8", "day-of-week", "0-7"),
            ("*/0 * * * *", "minute", "0-59"),
            ("10-5 * * * *", "minute", "0-59"),
            ("1,,2 * * * *", "minute", "0-59"),
        ];
        for (expr, field, range) in bad_cases {
            let err = CronSchedule::parse(expr).unwrap_err();
            assert!(
                err.contains(field) && err.contains(range),
                "expr `{expr}` error `{err}` missing `{field}` or `{range}`"
            );
        }

        assert!(CronSchedule::parse("").is_err());
        assert!(CronSchedule::parse("* * * *").is_err());
        assert!(CronSchedule::parse("0 * * * * *").is_err());

        let err_json = evaluate_to_json("60 * * * *", "");
        assert!(err_json.contains("\"ok\":false"));
        assert!(err_json.contains("\"code\":\"invalid_cron\""));
    }

    #[test]
    fn wasm_abi_roundtrip_and_notes_format() {
        let expr = b"*/15 9-17 * * 1-5";
        let opt = b"1767225600";
        let p1 = alloc(expr.len());
        let p2 = alloc(opt.len());
        unsafe {
            std::ptr::copy_nonoverlapping(expr.as_ptr(), p1, expr.len());
            std::ptr::copy_nonoverlapping(opt.as_ptr(), p2, opt.len());
        }
        wasm_run(p1, expr.len(), p2, opt.len());
        let out = unsafe { slice::from_raw_parts(result_ptr(), result_len()) };
        let text = std::str::from_utf8(out).unwrap();
        assert!(text.starts_with("{\"ok\":true,\"item\":{"));
        assert!(text.contains("\"Minute: "));
        assert!(text.contains("\"Hour: "));
        assert!(text.contains("\"Day of month: "));
        assert!(text.contains("\"Month: "));
        assert!(text.contains("\"Day of week: "));
        assert!(text.contains("2026-01-01 09:00 UTC (Thu) — in 9h"));
        dealloc(p1, expr.len());
        dealloc(p2, opt.len());
    }
}
