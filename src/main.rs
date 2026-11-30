#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

#[cfg(any(unix, windows))]
use core::mem::MaybeUninit;
use core::str::FromStr;

const BRAILLE: [&str; 8] = [" ", "⣀", "⣄", "⣤", "⣦", "⣶", "⣷", "⣿"];
const R: &str = "\x1b[0m";
const DIM: &str = "\x1b[2m";
const SEP: &str = " \x1b[2m│\x1b[0m ";
const JP_DOW: [&str; 7] = ["月", "火", "水", "木", "金", "土", "日"];

#[cfg(not(test))]
const IN_CAP: usize = 16384;
const OUT_CAP: usize = 1024;
const MAX_SEGMENTS: usize = 5;
/// Columns kept free for the padding Claude Code puts around the status line
#[cfg(not(test))]
const MARGIN: usize = 4;

#[derive(Clone, Copy)]
struct Style {
    bar_width: usize,
    reset_date: bool,
}

/// Tried in order until the status fits on one line
const STYLES: [Style; 4] = [
    Style {
        bar_width: 8,
        reset_date: true,
    },
    Style {
        bar_width: 8,
        reset_date: false,
    },
    Style {
        bar_width: 4,
        reset_date: false,
    },
    Style {
        bar_width: 0,
        reset_date: false,
    },
];

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    // SAFETY: abort has no preconditions
    unsafe { libc::abort() }
}

/// Silently drops anything written past OUT_CAP
struct Out {
    buffer: [u8; OUT_CAP],
    len: usize,
}

impl Out {
    fn new() -> Self {
        Out {
            buffer: [0; OUT_CAP],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buffer[..self.len]
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        let end = (self.len + bytes.len()).min(OUT_CAP);
        let written = end - self.len;
        self.buffer[self.len..end].copy_from_slice(&bytes[..written]);
        self.len = end;
    }

    fn push_str(&mut self, text: &str) {
        self.push_bytes(text.as_bytes());
    }

    fn push(&mut self, byte: u8) {
        if self.len < OUT_CAP {
            self.buffer[self.len] = byte;
            self.len += 1;
        }
    }

    fn push_uint(&mut self, mut value: u64) {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        self.push_bytes(&digits[at..]);
    }

    fn push_int(&mut self, value: i64) {
        if value < 0 {
            self.push(b'-');
            self.push_uint(value.unsigned_abs());
        } else {
            self.push_uint(value as u64);
        }
    }

    fn push_two_digit(&mut self, value: i64) {
        if value < 10 {
            self.push(b'0');
        }
        self.push_int(value);
    }
}

/// Status fields written back to back, joined later with SEP or line breaks
struct Segments {
    text: Out,
    bounds: [usize; MAX_SEGMENTS + 1],
    count: usize,
}

impl Segments {
    fn new() -> Self {
        Segments {
            text: Out::new(),
            bounds: [0; MAX_SEGMENTS + 1],
            count: 0,
        }
    }

    /// Drops the segment if fill writes nothing
    fn push(&mut self, fill: impl FnOnce(&mut Out)) {
        let start = self.text.len;
        fill(&mut self.text);
        if self.text.len > start {
            self.count += 1;
            self.bounds[self.count] = self.text.len;
        }
    }

    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.bounds[..=self.count]
            .windows(2)
            .map(|bound| &self.text.as_bytes()[bound[0]..bound[1]])
    }

    /// Columns taken when joined on one line
    fn width(&self) -> usize {
        let seps = self.count.saturating_sub(1) * display_width(SEP.as_bytes());
        self.iter().map(display_width).sum::<usize>() + seps
    }
}

struct Parser<'a> {
    input: &'a [u8],
    at: usize,
    failed: bool,
}

impl<'a> Parser<'a> {
    fn new(input: &'a [u8]) -> Self {
        Parser {
            input,
            at: 0,
            failed: false,
        }
    }

    fn fail(&mut self) {
        self.failed = true;
        self.at = self.input.len();
    }

    fn peek(&mut self) -> u8 {
        while self.at < self.input.len()
            && matches!(self.input[self.at], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.at += 1;
        }
        self.input.get(self.at).copied().unwrap_or(0)
    }

    fn eat_null(&mut self) -> bool {
        if self.peek() == b'n' && self.input[self.at..].starts_with(b"null") {
            self.at += 4;
            return true;
        }
        false
    }

    /// Byte range of a string body, escapes left undecoded
    fn string_range(&mut self) -> Option<(usize, usize)> {
        if self.peek() != b'"' {
            self.fail();
            return None;
        }
        self.at += 1;
        let start = self.at;
        while self.at < self.input.len() {
            match self.input[self.at] {
                b'\\' => self.at += 2,
                b'"' => {
                    let end = self.at;
                    self.at += 1;
                    return Some((start, end));
                }
                _ => self.at += 1,
            }
        }
        self.fail();
        None
    }

    fn skip_value(&mut self) {
        match self.peek() {
            0 => self.fail(),
            b'"' => {
                self.string_range();
            }
            open @ (b'{' | b'[') => {
                self.at += 1;
                let close = if open == b'{' { b'}' } else { b']' };
                loop {
                    match self.peek() {
                        0 => return self.fail(),
                        c if c == close => {
                            self.at += 1;
                            return;
                        }
                        b',' | b':' => self.at += 1,
                        _ => {
                            self.skip_value();
                            if self.failed {
                                return;
                            }
                        }
                    }
                }
            }
            _ => {
                while self.at < self.input.len()
                    && !matches!(
                        self.input[self.at],
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
                    )
                {
                    self.at += 1;
                }
            }
        }
    }

    fn enter_object(&mut self) -> bool {
        if self.eat_null() {
            return false;
        }
        if self.peek() == b'{' {
            self.at += 1;
            return true;
        }
        self.fail();
        false
    }

    fn next_key(&mut self) -> Option<&'a [u8]> {
        loop {
            match self.peek() {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return None;
                }
                b'"' => {
                    let (start, end) = self.string_range()?;
                    if self.peek() != b':' {
                        self.fail();
                        return None;
                    }
                    self.at += 1;
                    return Some(&self.input[start..end]);
                }
                _ => {
                    self.fail();
                    return None;
                }
            }
        }
    }

    fn number_range(&mut self) -> Option<(usize, usize)> {
        if self.eat_null() {
            return None;
        }
        let first = self.peek();
        if first != b'-' && !first.is_ascii_digit() {
            self.fail();
            return None;
        }
        let start = self.at;
        while self.at < self.input.len()
            && matches!(
                self.input[self.at],
                b'-' | b'+' | b'.' | b'0'..=b'9' | b'e' | b'E'
            )
        {
            self.at += 1;
        }
        Some((start, self.at))
    }

    fn number_text(&mut self) -> Option<&'a str> {
        let (start, end) = self.number_range()?;
        match core::str::from_utf8(&self.input[start..end]) {
            Ok(text) => Some(text),
            Err(_) => {
                self.fail();
                None
            }
        }
    }

    fn f64_value(&mut self) -> Option<f64> {
        let text = self.number_text()?;
        match f64::from_str(text) {
            Ok(value) => Some(value),
            Err(_) => {
                self.fail();
                None
            }
        }
    }

    fn i64_value(&mut self) -> Option<i64> {
        let text = self.number_text()?;
        if let Ok(value) = i64::from_str(text) {
            return Some(value);
        }
        match f64::from_str(text) {
            Ok(value) => Some(value as i64),
            Err(_) => {
                self.fail();
                None
            }
        }
    }

    fn str_value(&mut self) -> Option<&'a [u8]> {
        if self.eat_null() {
            return None;
        }
        let (start, end) = self.string_range()?;
        Some(&self.input[start..end])
    }
}

fn hex4(bytes: &[u8], at: usize) -> Option<u32> {
    let mut value = 0u32;
    for offset in 0..4 {
        let digit = (*bytes.get(at + offset)?).to_ascii_lowercase();
        value = value * 16
            + match digit {
                b'0'..=b'9' => (digit - b'0') as u32,
                b'a'..=b'f' => (digit - b'a' + 10) as u32,
                _ => return None,
            };
    }
    Some(value)
}

/// Writes a JSON string body, decoding escapes
fn push_json_str(out: &mut Out, body: &[u8]) {
    let mut at = 0;
    while at < body.len() {
        if body[at] != b'\\' {
            out.push(body[at]);
            at += 1;
            continue;
        }
        at += 1;
        let Some(&escape) = body.get(at) else { return };
        at += 1;
        match escape {
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'u' => {
                let Some(mut code_point) = hex4(body, at) else {
                    return;
                };
                at += 4;
                if (0xd800..0xdc00).contains(&code_point)
                    && body.get(at) == Some(&b'\\')
                    && body.get(at + 1) == Some(&b'u')
                    && let Some(low) = hex4(body, at + 2)
                    && (0xdc00..0xe000).contains(&low)
                {
                    code_point = 0x10000 + ((code_point - 0xd800) << 10) + (low - 0xdc00);
                    at += 6;
                }
                // A code point left unpaired by the surrogate check has no encoding
                if let Some(decoded) = char::from_u32(code_point) {
                    out.push_str(decoded.encode_utf8(&mut [0u8; 4]));
                }
            }
            other => out.push(other),
        }
    }
}

/// f64::round lives in std, so round half away from zero by hand
fn round_i64(value: f64) -> i64 {
    if value < 0.0 {
        -((-value + 0.5) as i64)
    } else {
        (value + 0.5) as i64
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct LocalDate {
    year_since_1900: i32,
    day_of_year: i32,
}

struct LocalDateTime {
    date: LocalDate,
    month: i32,
    day: i32,
    weekday: usize,
    hour: i32,
    minute: i32,
}

#[cfg(any(unix, windows))]
fn local_date_time_from_tm(time: libc::tm) -> LocalDateTime {
    LocalDateTime {
        date: LocalDate {
            year_since_1900: time.tm_year,
            day_of_year: time.tm_yday,
        },
        month: time.tm_mon + 1,
        day: time.tm_mday,
        weekday: (time.tm_wday + 6).rem_euclid(7) as usize,
        hour: time.tm_hour,
        minute: time.tm_min,
    }
}

#[cfg(unix)]
fn local_date_time(epoch_secs: i64) -> Option<LocalDateTime> {
    let timestamp = libc::time_t::try_from(epoch_secs).ok()?;
    let mut time = MaybeUninit::<libc::tm>::uninit();
    // SAFETY: time points to writable storage and is only read after localtime_r succeeds
    let result = unsafe { libc::localtime_r(&timestamp, time.as_mut_ptr()) };
    if result.is_null() {
        return None;
    }
    // SAFETY: localtime_r initialized time when it returned a non-null pointer
    Some(local_date_time_from_tm(unsafe { time.assume_init() }))
}

#[cfg(windows)]
fn local_date_time(epoch_secs: i64) -> Option<LocalDateTime> {
    let timestamp = libc::time_t::try_from(epoch_secs).ok()?;
    let mut time = MaybeUninit::<libc::tm>::uninit();
    // SAFETY: time points to writable storage and is only read after localtime_s succeeds
    let result = unsafe { libc::localtime_s(time.as_mut_ptr(), &timestamp) };
    if result != 0 {
        return None;
    }
    // SAFETY: localtime_s initialized time when it returned zero
    Some(local_date_time_from_tm(unsafe { time.assume_init() }))
}

#[cfg(not(any(unix, windows)))]
fn local_date_time(_epoch_secs: i64) -> Option<LocalDateTime> {
    None
}

fn local_today() -> Option<LocalDate> {
    // SAFETY: time accepts a null argument
    let now = unsafe { libc::time(core::ptr::null_mut()) };
    Some(local_date_time(now as i64)?.date)
}

fn gradient(pct: f64) -> (i32, i32, i32) {
    if pct < 50.0 {
        ((pct * 5.1) as i32, 200, 80)
    } else {
        (255, (200.0 - (pct - 50.0) * 4.0).max(0.0) as i32, 60)
    }
}

fn push_cost(out: &mut Out, usd: f64) {
    let cents = round_i64(usd * 100.0);
    out.push_str(DIM);
    out.push(b'$');
    out.push_str(R);
    out.push_int(cents / 100);
    out.push(b'.');
    out.push_two_digit(cents % 100);
}

fn push_tokens(out: &mut Out, tokens: u64) {
    out.push_str(DIM);
    if tokens < 1000 {
        out.push_uint(tokens);
    } else {
        let tenths = (tokens + 50) / 100;
        out.push_uint(tenths / 10);
        out.push(b'.');
        out.push_uint(tenths % 10);
        out.push(b'k');
    }
    out.push_str(R);
}

fn push_braille_bar(out: &mut Out, pct: f64, width: usize) {
    let filled = (pct / 100.0 * width as f64).clamp(0.0, width as f64);
    let full = filled as usize;
    for _ in 0..full {
        out.push_str(BRAILLE[BRAILLE.len() - 1]);
    }
    if full < width {
        let partial = ((filled - full as f64) * (BRAILLE.len() - 1) as f64) as usize;
        out.push_str(BRAILLE[partial]);
        for _ in full + 1..width {
            out.push(b' ');
        }
    }
}

/// Without a bar the percentage itself takes the gradient color
fn push_pct(out: &mut Out, label: &str, pct: f64, bar_width: usize) {
    let (r, g, b) = gradient(pct);
    out.push_str(DIM);
    out.push_str(label);
    out.push_str(R);
    out.push_str(" \x1b[38;2;");
    out.push_int(r as i64);
    out.push(b';');
    out.push_int(g as i64);
    out.push(b';');
    out.push_int(b as i64);
    out.push(b'm');
    if bar_width > 0 {
        push_braille_bar(out, pct, bar_width);
        out.push_str(R);
        out.push(b' ');
    }
    out.push_int(round_i64(pct));
    out.push(b'%');
    if bar_width == 0 {
        out.push_str(R);
    }
}

fn push_reset(out: &mut Out, epoch_secs: i64, today: LocalDate, show_date: bool) -> bool {
    let Some(reset) = local_date_time(epoch_secs) else {
        return false;
    };
    if reset.date != today {
        if show_date {
            out.push_int(reset.month as i64);
            out.push(b'/');
            out.push_int(reset.day as i64);
        }
        out.push_str("（");
        out.push_str(JP_DOW[reset.weekday]);
        out.push_str("）");
    }
    out.push_int(reset.hour as i64);
    out.push(b':');
    out.push_two_digit(reset.minute as i64);
    true
}

#[derive(Default)]
struct Limit {
    used_percentage: Option<f64>,
    resets_at: Option<i64>,
}

impl Limit {
    fn shows_reset(&self) -> bool {
        self.used_percentage.is_some() && self.resets_at.is_some()
    }
}

fn push_limit(out: &mut Out, limit: &Limit, label: &str, today: Option<LocalDate>, style: Style) {
    let Some(pct) = limit.used_percentage else {
        return;
    };
    push_pct(out, label, pct, style.bar_width);
    if let (Some(epoch_secs), Some(today)) = (limit.resets_at, today) {
        let prefix_start = out.len;
        out.push_str(" \x1b[2m→ ");
        if push_reset(out, epoch_secs, today, style.reset_date) {
            out.push_str(R);
        } else {
            out.len = prefix_start;
        }
    }
}

#[derive(Default)]
struct StatusInput<'a> {
    name: Option<&'a [u8]>,
    effort: Option<&'a [u8]>,
    cost: Option<f64>,
    ctx_pct: Option<f64>,
    tokens: Option<i64>,
    five_hour: Limit,
    seven_day: Limit,
}

fn parse_limit(parser: &mut Parser<'_>) -> Limit {
    let mut limit = Limit::default();
    if parser.enter_object() {
        while let Some(key) = parser.next_key() {
            match key {
                b"used_percentage" => limit.used_percentage = parser.f64_value(),
                b"resets_at" => limit.resets_at = parser.i64_value(),
                _ => parser.skip_value(),
            }
        }
    }
    limit
}

fn parse(input: &[u8]) -> Option<StatusInput<'_>> {
    let mut parser = Parser::new(input);
    let mut data = StatusInput::default();

    if !parser.enter_object() {
        return None;
    }
    while let Some(key) = parser.next_key() {
        match key {
            b"model" => {
                if parser.enter_object() {
                    while let Some(key) = parser.next_key() {
                        match key {
                            b"display_name" => data.name = parser.str_value(),
                            _ => parser.skip_value(),
                        }
                    }
                }
            }
            b"effort" => {
                if parser.enter_object() {
                    while let Some(key) = parser.next_key() {
                        match key {
                            b"level" => data.effort = parser.str_value(),
                            _ => parser.skip_value(),
                        }
                    }
                }
            }
            b"cost" => {
                if parser.enter_object() {
                    while let Some(key) = parser.next_key() {
                        match key {
                            b"total_cost_usd" => data.cost = parser.f64_value(),
                            _ => parser.skip_value(),
                        }
                    }
                }
            }
            b"context_window" => {
                if parser.enter_object() {
                    while let Some(key) = parser.next_key() {
                        match key {
                            b"used_percentage" => data.ctx_pct = parser.f64_value(),
                            b"total_input_tokens" => data.tokens = parser.i64_value(),
                            _ => parser.skip_value(),
                        }
                    }
                }
            }
            b"rate_limits" => {
                if parser.enter_object() {
                    while let Some(key) = parser.next_key() {
                        match key {
                            b"five_hour" => data.five_hour = parse_limit(&mut parser),
                            b"seven_day" => data.seven_day = parse_limit(&mut parser),
                            _ => parser.skip_value(),
                        }
                    }
                }
            }
            _ => parser.skip_value(),
        }
    }

    if parser.failed { None } else { Some(data) }
}

/// East Asian Wide and Fullwidth ranges, roughly; ambiguous-width characters count as 1
fn char_width(c: char) -> usize {
    match c as u32 {
        0x1100..=0x115f
        | 0x2e80..=0x303e
        | 0x3041..=0x33ff
        | 0x3400..=0x4dbf
        | 0x4e00..=0x9fff
        | 0xa000..=0xa4cf
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe4f
        | 0xff00..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f300..=0x1f64f
        | 0x1f900..=0x1f9ff
        | 0x20000..=0x3fffd => 2,
        _ if c.is_control() => 0,
        _ => 1,
    }
}

/// Terminal columns taken by text, skipping ANSI escape sequences
fn display_width(text: &[u8]) -> usize {
    let mut width = 0;
    let mut in_escape = false;
    for chunk in text.utf8_chunks() {
        for c in chunk.valid().chars() {
            if in_escape {
                in_escape = !c.is_ascii_alphabetic();
            } else if c == '\x1b' {
                in_escape = true;
            } else {
                width += char_width(c);
            }
        }
    }
    width
}

/// Breaks the line before a segment that would overflow max_width
fn join(segments: &Segments, max_width: usize, out: &mut Out) {
    let sep_width = display_width(SEP.as_bytes());
    let mut line_width = 0;
    for (i, segment) in segments.iter().enumerate() {
        let width = display_width(segment);
        if i > 0 {
            if line_width + sep_width + width > max_width {
                out.push(b'\n');
                line_width = 0;
            } else {
                out.push_str(SEP);
                line_width += sep_width;
            }
        }
        out.push_bytes(segment);
        line_width += width;
    }
}

fn segments(data: &StatusInput<'_>, style: Style, today: Option<LocalDate>) -> Segments {
    let mut segments = Segments::new();
    segments.push(|out| {
        match data.name {
            Some(name) => push_json_str(out, name),
            None => out.push_str("Claude"),
        }
        if let Some(effort) = data.effort {
            out.push(b' ');
            out.push_str(DIM);
            push_json_str(out, effort);
            out.push_str(R);
        }
    });

    if let Some(usd) = data.cost {
        segments.push(|out| push_cost(out, usd));
    }

    if let Some(pct) = data.ctx_pct {
        segments.push(|out| {
            push_pct(out, "ctx", pct, style.bar_width);
            if let Some(tokens) = data.tokens {
                out.push(b' ');
                push_tokens(out, tokens as u64);
            }
        });
    }

    segments.push(|out| push_limit(out, &data.five_hour, "5h", today, style));
    segments.push(|out| push_limit(out, &data.seven_day, "7d", today, style));
    segments
}

fn render(input: &[u8], max_width: usize, out: &mut Out) -> bool {
    let Some(data) = parse(input) else {
        return false;
    };

    let has_reset = data.five_hour.shows_reset() || data.seven_day.shows_reset();
    let today = has_reset.then(local_today).flatten();

    let fits = |&style: &Style| segments(&data, style, today).width() <= max_width;
    let style = STYLES
        .into_iter()
        .find(fits)
        .unwrap_or(STYLES[STYLES.len() - 1]);
    join(&segments(&data, style, today), max_width, out);
    true
}

#[cfg(not(test))]
fn max_width() -> Option<usize> {
    // SAFETY: the name is a NUL-terminated literal and nothing modifies the environment
    let value = unsafe { libc::getenv(c"COLUMNS".as_ptr()) };
    if value.is_null() {
        return None;
    }
    // SAFETY: getenv returned a non-null pointer to a NUL-terminated string
    let columns = unsafe { core::ffi::CStr::from_ptr(value) }.to_str().ok()?;
    Some(
        core::num::NonZeroUsize::from_str(columns)
            .ok()?
            .get()
            .saturating_sub(MARGIN),
    )
}

#[cfg(not(test))]
#[unsafe(no_mangle)]
pub extern "C" fn main(_argc: i32, _argv: *const *const u8) -> i32 {
    let mut input = [0u8; IN_CAP];
    let mut len = 0;
    while len < IN_CAP {
        // SAFETY: the destination is the unfilled tail of a live stack buffer
        let read =
            unsafe { libc::read(0, input.as_mut_ptr().add(len).cast(), (IN_CAP - len) as _) };
        if read <= 0 {
            break;
        }
        len += read as usize;
    }

    let mut out = Out::new();
    if render(&input[..len], max_width().unwrap_or(usize::MAX), &mut out) {
        // SAFETY: the source is out.len initialized bytes of a live stack buffer
        unsafe { libc::write(1, out.as_bytes().as_ptr().cast(), out.len as _) };
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(fill: impl FnOnce(&mut Out)) -> String {
        let mut out = Out::new();
        fill(&mut out);
        core::str::from_utf8(out.as_bytes()).unwrap().to_string()
    }

    const FULL_INPUT: &str = r#"{
        "model": {"display_name": "Claude Sonnet"},
        "effort": {"level": "high"},
        "context_window": {"used_percentage": 42.6, "total_input_tokens": 85200},
        "rate_limits": {
            "five_hour": {"used_percentage": 12.7, "resets_at": 1755000000},
            "seven_day": {"used_percentage": 88.0}
        },
        "cost": {"total_cost_usd": 1.234}
    }"#;

    fn braille_bar(pct: f64) -> String {
        collect(|out| push_braille_bar(out, pct, 8))
    }

    fn fmt_pct(label: &str, pct: f64) -> String {
        collect(|out| push_pct(out, label, pct, 8))
    }

    fn fmt_cost(usd: f64) -> String {
        collect(|out| push_cost(out, usd))
    }

    fn fmt_tokens(tokens: u64) -> String {
        collect(|out| push_tokens(out, tokens))
    }

    fn fmt_reset(epoch_secs: i64, today: LocalDate, show_date: bool) -> Option<String> {
        let mut out = Out::new();
        push_reset(&mut out, epoch_secs, today, show_date)
            .then(|| core::str::from_utf8(out.as_bytes()).unwrap().to_string())
    }

    fn fmt_limit(limit: &Limit, label: &str, today: LocalDate) -> String {
        collect(|out| push_limit(out, limit, label, Some(today), STYLES[0]))
    }

    fn fmt_render_width(input: &str, max_width: usize) -> Option<String> {
        let mut out = Out::new();
        render(input.as_bytes(), max_width, &mut out)
            .then(|| core::str::from_utf8(out.as_bytes()).unwrap().to_string())
    }

    fn fmt_render(input: &str) -> Option<String> {
        fmt_render_width(input, usize::MAX)
    }

    fn width(text: &str) -> usize {
        display_width(text.as_bytes())
    }

    #[test]
    fn braille_bar_empty_and_full() {
        assert_eq!(braille_bar(0.0), "        ");
        assert_eq!(braille_bar(100.0), "⣿⣿⣿⣿⣿⣿⣿⣿");
        assert_eq!(braille_bar(50.0), "⣿⣿⣿⣿    ");
    }

    #[test]
    fn braille_bar_clamps_out_of_range() {
        assert_eq!(braille_bar(-10.0), braille_bar(0.0));
        assert_eq!(braille_bar(150.0), braille_bar(100.0));
    }

    #[test]
    fn braille_bar_partial_segment() {
        assert_eq!(braille_bar(6.25), "⣤       ");
    }

    #[test]
    fn gradient_endpoints() {
        assert_eq!(gradient(0.0), (0, 200, 80));
        assert_eq!(gradient(25.0), (127, 200, 80));
        assert_eq!(gradient(50.0), (255, 200, 60));
        assert_eq!(gradient(100.0), (255, 0, 60));
    }

    #[test]
    fn fmt_pct_rounds_and_labels() {
        let s = fmt_pct("ctx", 42.6);
        assert!(s.contains("ctx"));
        assert!(s.ends_with(" 43%"));
    }

    #[test]
    fn fmt_pct_without_bar_colors_percentage() {
        let s = collect(|out| push_pct(out, "ctx", 42.6, 0));
        assert!(!s.contains('⣿'));
        assert!(s.ends_with("m43%\x1b[0m"));
        assert_eq!(width(&s), 7);
    }

    #[test]
    fn display_width_skips_escapes_and_counts_wide_chars() {
        assert_eq!(width(SEP), 3);
        assert_eq!(width("\x1b[38;2;0;200;80m⣿⣿\x1b[0m 5%"), 5);
        assert_eq!(width("8/12（火）21:00"), 15);
        assert_eq!(width("🦀 crab"), 7);
    }

    #[test]
    fn fmt_cost_formats_dollars_and_cents() {
        assert_eq!(fmt_cost(1.5), "\x1b[2m$\x1b[0m1.50");
        assert_eq!(fmt_cost(0.049), "\x1b[2m$\x1b[0m0.05");
        assert_eq!(fmt_cost(12.0), "\x1b[2m$\x1b[0m12.00");
    }

    #[test]
    fn fmt_tokens_scales_to_thousands() {
        assert_eq!(fmt_tokens(0), "\x1b[2m0\x1b[0m");
        assert_eq!(fmt_tokens(999), "\x1b[2m999\x1b[0m");
        assert_eq!(fmt_tokens(1000), "\x1b[2m1.0k\x1b[0m");
        assert_eq!(fmt_tokens(86_449), "\x1b[2m86.4k\x1b[0m");
        assert_eq!(fmt_tokens(86_450), "\x1b[2m86.5k\x1b[0m");
        assert_eq!(fmt_tokens(430_200), "\x1b[2m430.2k\x1b[0m");
    }

    #[test]
    fn fmt_reset_today_omits_date() {
        let epoch = 1_755_000_000;
        let today = local_date_time(epoch).unwrap().date;
        let s = fmt_reset(epoch, today, true).unwrap();
        assert!(!s.contains('('));
        assert!(s.contains(':'));
    }

    #[test]
    fn fmt_reset_other_day_includes_date_and_dow() {
        let epoch = 1_755_000_000;
        let reset = local_date_time(epoch).unwrap();
        let today = LocalDate {
            year_since_1900: reset.date.year_since_1900,
            day_of_year: reset.date.day_of_year - 1,
        };
        let dow = JP_DOW[reset.weekday];
        let s = fmt_reset(epoch, today, true).unwrap();
        assert!(s.contains(&format!("（{dow}）")));
        assert!(s.contains('/'));
        let s = fmt_reset(epoch, today, false).unwrap();
        assert!(s.starts_with(&format!("（{dow}）")));
        assert!(!s.contains('/'));
    }

    #[test]
    fn fmt_reset_invalid_epoch_is_none() {
        let today = local_today().unwrap();
        assert_eq!(fmt_reset(i64::MAX, today, true), None);
    }

    #[test]
    fn fmt_limit_requires_percentage() {
        let today = local_today().unwrap();
        let limit = Limit {
            used_percentage: None,
            resets_at: Some(1_755_000_000),
        };
        assert_eq!(fmt_limit(&limit, "5h", today), "");
    }

    #[test]
    fn fmt_limit_appends_reset_time() {
        let epoch = 1_755_000_000;
        let today = local_date_time(epoch).unwrap().date;
        let limit = Limit {
            used_percentage: Some(12.7),
            resets_at: Some(epoch),
        };
        let s = fmt_limit(&limit, "5h", today);
        assert!(s.contains("5h"));
        assert!(s.contains("13%"));
        assert!(s.contains('→'));
    }

    #[test]
    fn fmt_limit_without_reset_omits_arrow() {
        let today = local_today().unwrap();
        let limit = Limit {
            used_percentage: Some(88.0),
            resets_at: None,
        };
        let s = fmt_limit(&limit, "7d", today);
        assert!(s.contains("7d"));
        assert!(!s.contains('→'));
    }

    fn assert_keeps_all_fields(output: &str) {
        for field in [
            "Claude Sonnet",
            "high",
            "$",
            "1.23",
            "ctx",
            "85.2k",
            "5h",
            "→",
            "7d",
        ] {
            assert!(output.contains(field), "{field} missing from {output:?}");
        }
    }

    #[test]
    fn render_full_input() {
        let output = fmt_render(FULL_INPUT).unwrap();
        assert!(output.starts_with("Claude Sonnet \x1b[2mhigh\x1b[0m"));
        assert_keeps_all_fields(&output);
    }

    #[test]
    fn render_keeps_full_style_when_it_fits() {
        let full = fmt_render(FULL_INPUT).unwrap();
        assert_eq!(fmt_render_width(FULL_INPUT, width(&full)), Some(full));
    }

    #[test]
    fn render_compacts_to_fit_width() {
        let full_width = width(&fmt_render(FULL_INPUT).unwrap());
        for max_width in [full_width - 1, 80] {
            let output = fmt_render_width(FULL_INPUT, max_width).unwrap();
            assert!(!output.contains('\n'));
            assert!(!output.contains('/'));
            assert!(width(&output) <= max_width);
            assert_keeps_all_fields(&output);
        }
    }

    #[test]
    fn render_wraps_when_most_compact_style_overflows() {
        let output = fmt_render_width(FULL_INPUT, 40).unwrap();
        assert!(output.contains('\n'));
        assert!(output.lines().all(|line| width(line) <= 40));
        assert!(!output.contains('⣿'));
        assert_keeps_all_fields(&output);
    }

    #[test]
    fn render_handles_missing_and_null_fields() {
        assert_eq!(fmt_render("{}").as_deref(), Some("Claude"));
        let input = r#"{
            "effort": null,
            "context_window": {"used_percentage": null, "total_input_tokens": null},
            "rate_limits": null,
            "cost": {"total_cost_usd": null}
        }"#;
        assert_eq!(fmt_render(input).as_deref(), Some("Claude"));
    }

    #[test]
    fn render_handles_escaped_strings() {
        let input = r#"{
            "model": {"display_name": "Claude ☺"},
            "effort": {"level": "high"}
        }"#;
        assert_eq!(
            fmt_render(input).as_deref(),
            Some("Claude ☺ \x1b[2mhigh\x1b[0m")
        );
    }

    #[test]
    fn render_decodes_surrogate_pairs() {
        let input = r#"{"model": {"display_name": "🦀 crab"}}"#;
        assert_eq!(fmt_render(input).as_deref(), Some("🦀 crab"));
    }

    #[test]
    fn render_drops_unpaired_surrogates() {
        let input = r#"{"model": {"display_name": "a\ud800b"}}"#;
        assert_eq!(fmt_render(input).as_deref(), Some("ab"));
    }

    #[test]
    fn render_rejects_malformed_input() {
        assert_eq!(fmt_render(""), None);
        assert_eq!(fmt_render("not json"), None);
        assert_eq!(
            fmt_render(r#"{"model": {"display_name": "unterminated}"#),
            None
        );
        assert_eq!(fmt_render(r#"{"cost": {"total_cost_usd": "free"}}"#), None);
    }

    #[test]
    fn render_skips_unknown_keys() {
        let input =
            r#"{"extra": [1, {"a": [null, "b"]}], "model": {"id": "x", "display_name": "M"}}"#;
        assert_eq!(fmt_render(input).as_deref(), Some("M"));
    }
}
