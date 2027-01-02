//! Pure-Rust VT100/ANSI terminal emulator for `wasm32` (and builds without `libghostty-vt`).
//!
//! Supports SGR 16/256/truecolor styling, cursor positioning, erasing and inserting characters and
//! lines, scroll regions, the alternate screen, scrollback history, plain-text copy extraction, and
//! keyboard-to-VT byte encoding. Strings for the terminal (OSC, DCS, APC, PM and SOS) are skipped.
//! Every character takes one column, and there is no mouse reporting.

use crate::theme::TerminalPalette;
use egui::{Color32, Key, Modifiers};
use std::collections::VecDeque;

const MAX_SCROLLBACK: usize = 2000;
/// A longer control sequence is ignored.
const MAX_CSI_BYTES: usize = 64;
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VtColor {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VtStyle {
    pub fg: VtColor,
    pub bg: VtColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

impl Default for VtStyle {
    fn default() -> Self {
        Self {
            fg: VtColor::Default,
            bg: VtColor::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            inverse: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VtCell {
    pub ch: char,
    pub style: VtStyle,
}

impl Default for VtCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: VtStyle::default(),
        }
    }
}

#[derive(Clone, Debug)]
enum ParseState {
    Ground,
    Escape,
    Csi(Vec<u8>),
    /// Text for the terminal up to ST, or up to BEL in an OSC.
    String { osc: bool },
    SkipOne,
}

type SavedCursor = (usize, usize, VtStyle);

/// Pure-Rust ANSI terminal grid with scrollback buffer.
#[derive(Clone, Debug)]
pub struct WebTerminal {
    pub rows: usize,
    pub cols: usize,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub style: VtStyle,
    pub screen: Vec<Vec<VtCell>>,
    pub scrollback: VecDeque<Vec<VtCell>>,
    pub scroll_offset: usize,
    pub cursor_visible: bool,
    /// The arrow keys send SS3 sequences (DECCKM).
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    /// First and last line of the scroll region.
    region: (usize, usize),
    saved_cursor: SavedCursor,
    /// The main screen and its cursor, while a program shows the alternate one.
    main_screen: Option<(Vec<Vec<VtCell>>, SavedCursor)>,
    last_char: char,
    parse: ParseState,
    utf8_buf: Vec<u8>,
}

impl WebTerminal {
    pub fn new(rows: u16, cols: u16) -> Self {
        let rows = usize::from(rows.clamp(2, 256));
        let cols = usize::from(cols.clamp(2, 512));
        Self {
            rows,
            cols,
            cursor_row: 0,
            cursor_col: 0,
            style: VtStyle::default(),
            screen: vec![vec![VtCell::default(); cols]; rows],
            scrollback: VecDeque::new(),
            scroll_offset: 0,
            cursor_visible: true,
            application_cursor: false,
            bracketed_paste: false,
            region: (0, rows - 1),
            saved_cursor: (0, 0, VtStyle::default()),
            main_screen: None,
            last_char: ' ',
            parse: ParseState::Ground,
            utf8_buf: Vec::new(),
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = usize::from(rows.clamp(2, 256));
        let cols = usize::from(cols.clamp(2, 512));
        if self.rows == rows && self.cols == cols {
            return;
        }
        let gone = resize_screen(&mut self.screen, &mut self.cursor_row, rows, cols);
        let gone = match &mut self.main_screen {
            Some((screen, cursor)) => resize_screen(screen, &mut cursor.0, rows, cols),
            None => gone,
        };
        for line in gone {
            self.push_scrollback(line);
        }
        self.rows = rows;
        self.cols = cols;
        self.region = (0, rows - 1);
        self.cursor_row = self.cursor_row.min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.step_byte(b);
        }
    }

    fn step_byte(&mut self, b: u8) {
        match &mut self.parse {
            ParseState::Ground => {
                if !self.utf8_buf.is_empty() && !(0x80..0xc0).contains(&b) {
                    self.utf8_buf.clear();
                    self.put_char(char::REPLACEMENT_CHARACTER);
                }
                match b {
                    0x1b => self.parse = ParseState::Escape,
                    b'\r' => self.cursor_col = 0,
                    b'\n' => self.line_feed(),
                    0x08 => self.cursor_col = self.cursor_col.saturating_sub(1),
                    b'\t' => {
                        let next = ((self.cursor_col / 8) + 1) * 8;
                        self.cursor_col = next.min(self.cols.saturating_sub(1));
                    }
                    0x07 | 0x00 => {}
                    0x20..=0x7e => self.put_char(b as char),
                    0x80..=0xff => {
                        self.utf8_buf.push(b);
                        let ch = match std::str::from_utf8(&self.utf8_buf) {
                            Ok(text) => text.chars().next(),
                            Err(error) if error.error_len().is_none() => return,
                            Err(_) => Some(char::REPLACEMENT_CHARACTER),
                        };
                        self.utf8_buf.clear();
                        if let Some(ch) = ch {
                            self.put_char(ch);
                        }
                    }
                    _ => {}
                }
            }
            ParseState::Escape => {
                self.parse = match b {
                    0x1b => ParseState::Escape,
                    b'[' => ParseState::Csi(Vec::new()),
                    b']' => ParseState::String { osc: true },
                    b'P' | b'X' | b'^' | b'_' => ParseState::String { osc: false },
                    // A charset, a line size or an encoding, which has one more byte.
                    0x20..=0x2f => ParseState::SkipOne,
                    _ => ParseState::Ground,
                };
                match b {
                    b'7' => self.save_cursor(),
                    b'8' => self.restore_cursor(),
                    b'D' => self.line_feed(),
                    b'E' => {
                        self.cursor_col = 0;
                        self.line_feed();
                    }
                    b'M' => self.reverse_line_feed(),
                    b'c' => self.reset(),
                    _ => {}
                }
            }
            ParseState::SkipOne => {
                self.parse = ParseState::Ground;
            }
            ParseState::String { osc } => match b {
                // The `\` of ST does nothing as an escape sequence.
                0x1b => self.parse = ParseState::Escape,
                0x18 | 0x1a => self.parse = ParseState::Ground,
                0x07 if *osc => self.parse = ParseState::Ground,
                _ => {}
            },
            ParseState::Csi(buf) => {
                match b {
                    0x1b => self.parse = ParseState::Escape,
                    0x18 | 0x1a => self.parse = ParseState::Ground,
                    0x40..=0x7e => {
                        let params = std::mem::take(buf);
                        self.parse = ParseState::Ground;
                        if params.len() <= MAX_CSI_BYTES {
                            self.dispatch_csi(&params, b);
                        }
                    }
                    0x20..=0x3f if buf.len() <= MAX_CSI_BYTES => buf.push(b),
                    _ => {}
                }
            }
        }
    }

    fn reset(&mut self) {
        let scrollback = std::mem::take(&mut self.scrollback);
        *self = Self { scrollback, ..Self::new(self.rows as u16, self.cols as u16) };
    }

    fn save_cursor(&mut self) {
        self.saved_cursor = (self.cursor_row, self.cursor_col, self.style);
    }

    fn restore_cursor(&mut self) {
        let (row, col, style) = self.saved_cursor;
        self.cursor_row = row.min(self.rows - 1);
        self.cursor_col = col.min(self.cols);
        self.style = style;
    }

    /// An erased cell keeps the background colour.
    fn blank(&self) -> VtCell {
        VtCell { ch: ' ', style: VtStyle { bg: self.style.bg, ..VtStyle::default() } }
    }

    fn erase(&mut self, row: usize, cols: std::ops::Range<usize>) {
        let blank = self.blank();
        let end = cols.end.min(self.cols);
        self.screen[row][cols.start.min(end)..end].fill(blank);
    }

    fn show_alternate_screen(&mut self, on: bool) {
        if on == self.main_screen.is_some() {
            return;
        }
        if let Some((screen, (row, col, style))) = self.main_screen.take() {
            self.screen = screen;
            self.cursor_row = row.min(self.rows - 1);
            self.cursor_col = col.min(self.cols);
            self.style = style;
        } else {
            let empty = vec![vec![VtCell::default(); self.cols]; self.rows];
            let cursor = (self.cursor_row, self.cursor_col, self.style);
            self.main_screen = Some((std::mem::replace(&mut self.screen, empty), cursor));
        }
        self.region = (0, self.rows - 1);
        self.scroll_offset = 0;
    }

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.application_cursor = on,
            25 => self.cursor_visible = on,
            47 | 1047 | 1049 => self.show_alternate_screen(on),
            1048 if on => self.save_cursor(),
            1048 => self.restore_cursor(),
            2004 => self.bracketed_paste = on,
            _ => {}
        }
    }

    fn put_char(&mut self, ch: char) {
        if self.cursor_col >= self.cols {
            self.cursor_col = 0;
            self.line_feed();
        }
        if let Some(row) = self.screen.get_mut(self.cursor_row)
            && let Some(cell) = row.get_mut(self.cursor_col)
        {
            *cell = VtCell { ch, style: self.style };
        }
        self.cursor_col += 1;
        self.last_char = ch;
    }

    fn line_feed(&mut self) {
        if self.cursor_row == self.region.1 {
            self.scroll_up(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    fn reverse_line_feed(&mut self) {
        if self.cursor_row == self.region.0 {
            self.insert_lines(self.region.0, 1);
        } else {
            self.cursor_row = self.cursor_row.saturating_sub(1);
        }
    }

    fn scroll_up(&mut self, count: usize) {
        for line in self.delete_lines(self.region.0, count) {
            if self.region.0 == 0 && self.main_screen.is_none() {
                self.push_scrollback(line);
            }
        }
    }

    /// Takes lines out at `top`. Those below, up to the end of the scroll region, move up.
    fn delete_lines(&mut self, top: usize, count: usize) -> Vec<Vec<VtCell>> {
        let bottom = self.region.1;
        let count = count.min(bottom + 1 - top);
        self.screen[top..=bottom].rotate_left(count);
        let blank = vec![self.blank(); self.cols];
        self.screen[bottom + 1 - count..=bottom]
            .iter_mut()
            .map(|line| std::mem::replace(line, blank.clone()))
            .collect()
    }

    /// Puts empty lines in at `top`. Those below, up to the end of the scroll region, move down.
    fn insert_lines(&mut self, top: usize, count: usize) {
        let bottom = self.region.1;
        let count = count.min(bottom + 1 - top);
        self.screen[top..=bottom].rotate_right(count);
        let blank = vec![self.blank(); self.cols];
        self.screen[top..top + count].fill(blank);
    }

    fn push_scrollback(&mut self, line: Vec<VtCell>) {
        if self.scrollback.len() >= MAX_SCROLLBACK {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }

    fn dispatch_csi(&mut self, raw_params: &[u8], final_byte: u8) {
        let (private, params) = match raw_params.split_first() {
            Some((&prefix @ b'<'..=b'?', rest)) => (Some(prefix), rest),
            _ => (None, raw_params),
        };
        // Bytes before the last one make another sequence of it, such as the cursor style.
        if params.iter().any(|b| !matches!(b, b'0'..=b'9' | b';' | b':')) {
            return;
        }
        let params = std::str::from_utf8(params).unwrap_or("");
        if final_byte == b'm' && private.is_none() {
            self.apply_sgr(params);
            return;
        }
        let nums: Vec<u16> = params.split(';').map(number).collect();
        if let Some(prefix) = private {
            if prefix == b'?' && matches!(final_byte, b'h' | b'l') {
                for mode in nums {
                    self.set_private_mode(mode, final_byte == b'h');
                }
            }
            return;
        }
        let first = nums[0];
        let count = usize::from(first.max(1));
        let second = usize::from(nums.get(1).copied().unwrap_or(0));
        let (last_row, last_col) = (self.rows - 1, self.cols - 1);
        let (top, bottom) = self.region;
        let in_region = (top..=bottom).contains(&self.cursor_row);
        // After the last column the cursor waits for the next character to go to the next line.
        let col = self.cursor_col.min(last_col);

        match final_byte {
            b'A' | b'F' => {
                let limit = if self.cursor_row >= top { top } else { 0 };
                self.cursor_row = self.cursor_row.saturating_sub(count).max(limit);
                self.cursor_col = if final_byte == b'F' { 0 } else { col };
            }
            b'B' | b'E' | b'e' => {
                let limit = if self.cursor_row <= bottom { bottom } else { last_row };
                self.cursor_row = (self.cursor_row + count).min(limit);
                self.cursor_col = if final_byte == b'E' { 0 } else { col };
            }
            b'C' | b'a' => self.cursor_col = (col + count).min(last_col),
            b'D' => self.cursor_col = col.saturating_sub(count),
            b'G' | b'`' => self.cursor_col = (count - 1).min(last_col),
            b'd' => self.cursor_row = (count - 1).min(last_row),
            b'H' | b'f' => {
                self.cursor_row = (count - 1).min(last_row);
                self.cursor_col = second.saturating_sub(1).min(last_col);
            }
            b'J' => match first {
                0 => {
                    self.erase(self.cursor_row, col..self.cols);
                    for row in self.cursor_row + 1..self.rows {
                        self.erase(row, 0..self.cols);
                    }
                }
                1 => {
                    for row in 0..self.cursor_row {
                        self.erase(row, 0..self.cols);
                    }
                    self.erase(self.cursor_row, 0..col + 1);
                }
                2 => {
                    for row in 0..self.rows {
                        self.erase(row, 0..self.cols);
                    }
                }
                3 => {
                    self.scrollback.clear();
                    self.scroll_offset = 0;
                }
                _ => {}
            },
            b'K' => match first {
                0 => self.erase(self.cursor_row, col..self.cols),
                1 => self.erase(self.cursor_row, 0..col + 1),
                2 => self.erase(self.cursor_row, 0..self.cols),
                _ => {}
            },
            b'L' if in_region => {
                self.insert_lines(self.cursor_row, count);
                self.cursor_col = 0;
            }
            b'M' if in_region => {
                self.delete_lines(self.cursor_row, count);
                self.cursor_col = 0;
            }
            b'@' | b'P' => {
                let count = count.min(self.cols - col);
                let line = &mut self.screen[self.cursor_row][col..];
                if final_byte == b'@' {
                    line.rotate_right(count);
                    self.erase(self.cursor_row, col..col + count);
                } else {
                    line.rotate_left(count);
                    self.erase(self.cursor_row, self.cols - count..self.cols);
                }
            }
            b'X' => self.erase(self.cursor_row, col..col + count),
            b'S' => self.scroll_up(count),
            b'T' => self.insert_lines(top, count),
            b'b' => {
                for _ in 0..count.min(self.cols) {
                    self.put_char(self.last_char);
                }
            }
            b'r' => {
                let end = if second == 0 { self.rows } else { second.min(self.rows) };
                if count < end {
                    self.region = (count - 1, end - 1);
                    (self.cursor_row, self.cursor_col) = (0, 0);
                }
            }
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &str) {
        let mut params = params.split(';');
        while let Some(param) = params.next() {
            // A style of underline, or a colour in one parameter: `4:3` and `38:2::255:0:0`.
            let (kind, parts) = param.split_once(':').unwrap_or((param, ""));
            let mut parts = parts.split(':').filter(|part| !part.is_empty());
            let code = number(kind);
            match code {
                0 => self.style = VtStyle::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = parts.next() != Some("0"),
                7 => self.style.inverse = true,
                21 => self.style.underline = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                30..=37 => self.style.fg = VtColor::Indexed((code - 30) as u8),
                39 => self.style.fg = VtColor::Default,
                40..=47 => self.style.bg = VtColor::Indexed((code - 40) as u8),
                49 => self.style.bg = VtColor::Default,
                90..=97 => self.style.fg = VtColor::Indexed((code - 90 + 8) as u8),
                100..=107 => self.style.bg = VtColor::Indexed((code - 100 + 8) as u8),
                38 | 48 | 58 => {
                    let color = if param.contains(':') {
                        let parts: Vec<&str> = parts.collect();
                        // The id of the colour space may be between the kind and the three channels.
                        let skip = usize::from(parts.len() > 4);
                        extended_color(&mut parts.iter().take(1).chain(parts.iter().skip(1 + skip)).copied())
                    } else {
                        extended_color(&mut params)
                    };
                    match (code, color) {
                        (38, Some(color)) => self.style.fg = color,
                        (48, Some(color)) => self.style.bg = color,
                        // The line below the text has the colour of the text.
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    /// Returns visible lines taking `scroll_offset` into account.
    pub fn visible_lines(&self) -> Vec<&[VtCell]> {
        let total_sb = self.scrollback.len();
        let clamped_off = self.scroll_offset.min(total_sb);
        let mut lines = Vec::with_capacity(self.rows);
        if clamped_off > 0 {
            let start = total_sb - clamped_off;
            for idx in start..total_sb {
                if lines.len() >= self.rows {
                    break;
                }
                lines.push(self.scrollback[idx].as_slice());
            }
        }
        let need = self.rows.saturating_sub(lines.len());
        for row in self.screen.iter().take(need) {
            lines.push(row.as_slice());
        }
        lines
    }

    /// Extracts all scrollback + screen text trimmed of trailing whitespace per line.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for row in self.scrollback.iter().chain(self.screen.iter()) {
            let line: String = row.iter().map(|c| c.ch).collect();
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out.trim_end().to_owned()
    }
}

/// Fits a screen to a new size and returns the lines that left it at the top.
fn resize_screen(
    screen: &mut Vec<Vec<VtCell>>,
    cursor_row: &mut usize,
    rows: usize,
    cols: usize,
) -> Vec<Vec<VtCell>> {
    for line in screen.iter_mut() {
        line.resize(cols, VtCell::default());
    }
    let surplus = screen.len().saturating_sub(rows);
    // Lines below the cursor are empty on most screens, so those above it go first.
    let top = surplus.min(*cursor_row);
    *cursor_row -= top;
    let gone = screen.drain(..top).collect();
    screen.resize(rows, vec![VtCell::default(); cols]);
    gone
}

/// An empty parameter is a zero, and a longer one than any terminal needs is the largest.
fn number(param: &str) -> u16 {
    if param.is_empty() { 0 } else { param.parse().unwrap_or(u16::MAX) }
}

/// The colour after `38`: `5` and its index or `2` and its channels.
fn extended_color<'a>(params: &mut impl Iterator<Item = &'a str>) -> Option<VtColor> {
    let mut channel = || params.next().map(|param| number(param).min(255) as u8);
    match channel()? {
        5 => channel().map(VtColor::Indexed),
        2 => Some(VtColor::Rgb(channel()?, channel()?, channel()?)),
        _ => None,
    }
}

/// Resolves a `VtColor` against the active `TerminalPalette`.
pub fn resolve_vt_color(color: VtColor, palette: &TerminalPalette, default: Color32) -> Color32 {
    match color {
        VtColor::Default => default,
        VtColor::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        VtColor::Indexed(idx) => {
            if (idx as usize) < 16 {
                palette.ansi[idx as usize]
            } else if idx < 232 {
                let n = idx - 16;
                let r = (n / 36) % 6;
                let g = (n / 6) % 6;
                let b = n % 6;
                let scale = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
                Color32::from_rgb(scale(r), scale(g), scale(b))
            } else {
                let v = 8 + (idx - 232) * 10;
                Color32::from_rgb(v, v, v)
            }
        }
    }
}

/// Encodes pasted text, which ends in `bracketed` mode only where this says so.
pub fn encode_paste(text: &str, bracketed: bool) -> String {
    if bracketed {
        format!("{PASTE_START}{}{PASTE_END}", text.replace('\x1b', ""))
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r")
    }
}

/// Encodes an egui key press into standard VT/xterm terminal input bytes.
pub fn encode_key_input(key: Key, mods: Modifiers, application_cursor: bool) -> Option<String> {
    if mods.ctrl && !mods.alt {
        let ctrl_byte = match (key, key.name().as_bytes()) {
            (_, &[letter @ b'A'..=b'Z']) => Some(letter & 0x1f),
            (Key::Space, _) => Some(0),
            (Key::OpenBracket, _) => Some(0x1b),
            (Key::Backslash, _) => Some(0x1c),
            (Key::CloseBracket, _) => Some(0x1d),
            _ => None,
        };
        if let Some(byte) = ctrl_byte {
            return Some((byte as char).to_string());
        }
    }
    let modifiers = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let cursor_key = |last: char| match modifiers {
        1 if application_cursor => format!("\x1bO{last}"),
        1 => format!("\x1b[{last}"),
        _ => format!("\x1b[1;{modifiers}{last}"),
    };
    let editing_key = |number: u8| match modifiers {
        1 => format!("\x1b[{number}~"),
        _ => format!("\x1b[{number};{modifiers}~"),
    };
    Some(match key {
        Key::Enter => "\r".into(),
        Key::Backspace => "\x7f".into(),
        Key::Tab if mods.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::ArrowUp => cursor_key('A'),
        Key::ArrowDown => cursor_key('B'),
        Key::ArrowRight => cursor_key('C'),
        Key::ArrowLeft => cursor_key('D'),
        Key::Home => cursor_key('H'),
        Key::End => cursor_key('F'),
        Key::Insert => editing_key(2),
        Key::Delete => editing_key(3),
        Key::PageUp => editing_key(5),
        Key::PageDown => editing_key(6),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(vt: &WebTerminal) -> Vec<String> {
        vt.screen.iter().map(|row| row.iter().map(|cell| cell.ch).collect::<String>().trim_end().to_owned()).collect()
    }

    fn fed(rows: u16, cols: u16, bytes: &str) -> WebTerminal {
        let mut vt = WebTerminal::new(rows, cols);
        vt.feed(bytes.as_bytes());
        vt
    }

    #[test]
    fn parses_ansi_sgr_cursor_and_scrollback() {
        let mut vt = WebTerminal::new(4, 24);
        vt.feed(b"\x1b[1;32mhexu\x1b[0m $ echo hi\r\nhi\r\nline3\r\nline4\r\nline5");
        assert!(vt.scrollback.len() >= 1);
        let text = vt.plain_text();
        assert!(text.contains("hexu $ echo hi"));
        assert!(text.contains("line5"));
        assert_eq!(vt.scrollback[0][0].style.fg, VtColor::Indexed(2));
        assert!(vt.scrollback[0][0].style.bold);
    }

    #[test]
    fn encodes_control_and_arrow_keys() {
        assert_eq!(encode_key_input(Key::Enter, Modifiers::NONE, false).as_deref(), Some("\r"));
        assert_eq!(encode_key_input(Key::ArrowUp, Modifiers::NONE, false).as_deref(), Some("\x1b[A"));
        assert_eq!(encode_key_input(Key::ArrowUp, Modifiers::NONE, true).as_deref(), Some("\x1bOA"));
        assert_eq!(encode_key_input(Key::ArrowLeft, Modifiers::CTRL, true).as_deref(), Some("\x1b[1;5D"));
        assert_eq!(encode_key_input(Key::Tab, Modifiers::SHIFT, false).as_deref(), Some("\x1b[Z"));
        for (index, letter) in ('A'..='Z').enumerate() {
            let key = Key::from_name(&letter.to_string()).unwrap();
            let sent = encode_key_input(key, Modifiers::CTRL, false).unwrap();
            assert_eq!(sent.as_bytes(), [index as u8 + 1], "Ctrl+{letter}");
            assert_eq!(encode_key_input(key, Modifiers::NONE, false), None);
        }
    }

    #[test]
    fn a_paste_cannot_leave_its_brackets() {
        assert_eq!(encode_paste("a\nb\x1b[201~c", true), "\x1b[200~a\nb[201~c\x1b[201~");
        assert_eq!(encode_paste("a\r\nb\nc", false), "a\rb\rc");
        let mut vt = fed(2, 9, "\x1b[?2004h");
        assert!(vt.bracketed_paste);
        vt.feed(b"\x1b[?2004l");
        assert!(!vt.bracketed_paste);
    }

    #[test]
    fn only_plain_sgr_changes_the_style() {
        for other in ["\x1b[>4;2m", "\x1b[?4m", "\x1b[>4m", "\x1b[4 q"] {
            assert_eq!(fed(2, 9, other).style, VtStyle::default(), "{other:?}");
        }
        let style = fed(2, 9, "\x1b[1m\x1b[4:3;38:2::1:2:3;58;5;1;48;5;7m").style;
        assert!(style.bold && style.underline && !style.dim);
        assert_eq!((style.fg, style.bg), (VtColor::Rgb(1, 2, 3), VtColor::Indexed(7)));
        assert!(!fed(2, 9, "\x1b[4m\x1b[4:0m").style.underline);
    }

    #[test]
    fn strings_for_the_terminal_are_not_shown() {
        let strings = ["\x1b]0;title\x07", "\x1b]8;;http://x\x1b\\", "\x1bP1$r0m\x1b\\", "\x1b_Gf=32;AAAA\x1b\\", "\x1b^pm\x1b\\", "\x1bXsos\x1b\\"];
        for string in strings {
            assert_eq!(screen(&fed(2, 20, &format!("{string}ok"))), ["ok", ""], "{string:?}");
        }
    }

    #[test]
    fn broken_utf8_does_not_eat_what_follows() {
        let mut vt = WebTerminal::new(2, 9);
        vt.feed("é\u{1f600}".as_bytes());
        vt.feed(b"\xe2\x1b[1mx\xffy");
        assert_eq!(screen(&vt)[0], "é\u{1f600}\u{fffd}x\u{fffd}y");
        assert!(vt.style.bold);
    }

    #[test]
    fn lines_scroll_only_in_their_region() {
        let mut vt = fed(4, 9, "one\r\ntwo\r\nthree\r\nbar\x1b[1;3r\x1b[3;1H\nnew");
        assert_eq!(screen(&vt), ["two", "three", "new", "bar"]);
        assert_eq!(vt.scrollback.len(), 1);
        vt.feed(b"\x1b[H\x1bM");
        assert_eq!(screen(&vt), ["", "two", "three", "bar"]);
        vt.feed(b"\x1b[2;3r\x1b[2;1H\x1b[L");
        assert_eq!(screen(&vt), ["", "", "two", "bar"]);
        vt.feed(b"\x1b[M");
        assert_eq!(screen(&vt), ["", "two", "", "bar"]);
        vt.feed(b"\x1b[r\x1b[H\x1b[M");
        assert_eq!(screen(&vt), ["two", "", "bar", ""]);
        assert_eq!(vt.scrollback.len(), 1, "deleted lines are not history");
    }

    #[test]
    fn characters_are_inserted_deleted_erased_and_repeated() {
        for (bytes, line) in [
            ("abcdef\x1b[3G\x1b[2@", "ab  cdef"),
            ("abcdef\x1b[3G\x1b[2P", "abef"),
            ("abcdef\x1b[3G\x1b[2X", "ab  ef"),
            ("ab\x1b[3b", "abbbb"),
            ("abcdef\x1b[3G\x1b[1K", "   def"),
        ] {
            assert_eq!(screen(&fed(2, 9, bytes))[0], line, "{bytes:?}");
        }
        let vt = fed(3, 9, "\x1b7ab\x1b[3d\x1b8x\x1b[s\x1b[3;3H\x1b[u!");
        assert_eq!(screen(&vt)[0], "x!");
    }

    #[test]
    fn the_main_screen_is_back_after_the_alternate_one() {
        for mode in [47, 1047, 1049] {
            let mut vt = fed(3, 9, &format!("shell\x1b[?{mode}h\x1b[2J\x1b[Hvim\r\n1\r\n2\r\n3"));
            assert_eq!(screen(&vt), ["1", "2", "3"]);
            assert!(vt.scrollback.is_empty());
            vt.resize(4, 9);
            vt.feed(format!("\x1b[?{mode}l$").as_bytes());
            assert_eq!(screen(&vt), ["shell$", "", "", ""]);
        }
    }

    #[test]
    fn clearing_the_history_keeps_the_screen() {
        let mut vt = fed(2, 9, "1\r\n2\r\n3");
        vt.feed(b"\x1b[3J");
        assert!(vt.scrollback.is_empty());
        assert_eq!(screen(&vt), ["2", "3"]);
    }

    /// Any bytes, with sequences that are almost right, keep the sizes within their limits.
    #[test]
    fn random_bytes_never_panic_or_grow_without_end() {
        const PIECES: &[&str] = &["\x1b[", "\x1b]", "\x1bP", "\x1b\\", ";", "?", ">", ":", "65535", "0", "1", "99999999999", "\n", "\x1bM",
            "\x1b[?1049h", "\x1b[?1049l", "\x1b7", "\x1b8", "é", "\x1bc"];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 24) as usize
        };
        for _ in 0..200 {
            let mut vt = WebTerminal::new(random() as u16 % 12, random() as u16 % 30);
            let mut bytes = Vec::new();
            for _ in 0..600 {
                match random() % 4 {
                    0 => bytes.push(random() as u8),
                    1 => bytes.push(b'@' + random() as u8 % 63),
                    _ => bytes.extend_from_slice(PIECES[random() % PIECES.len()].as_bytes()),
                }
            }
            for chunk in bytes.chunks(64) {
                vt.feed(chunk);
                if random() % 4 == 0 {
                    vt.resize(random() as u16 % 12, random() as u16 % 30);
                }
                assert_eq!(vt.screen.len(), vt.rows);
                assert!(vt.screen.iter().all(|line| line.len() == vt.cols));
                assert!(vt.cursor_row < vt.rows && vt.cursor_col <= vt.cols);
                assert!(vt.scrollback.len() <= MAX_SCROLLBACK && vt.utf8_buf.len() < 4);
                assert!(!matches!(&vt.parse, ParseState::Csi(buf) if buf.len() > MAX_CSI_BYTES + 1));
                assert!(vt.visible_lines().len() <= vt.rows);
            }
        }
    }
}
