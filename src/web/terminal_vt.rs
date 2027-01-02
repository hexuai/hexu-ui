//! Pure-Rust VT100/ANSI terminal emulator for `wasm32` (and builds without `libghostty-vt`).
//!
//! Supports SGR 16/256/truecolor styling, cursor positioning, line/screen erase, OSC skipping,
//! scrollback history, plain-text copy extraction, and keyboard-to-VT byte encoding.

use crate::theme::TerminalPalette;
use egui::{Color32, Key, Modifiers};
use std::collections::VecDeque;

const MAX_SCROLLBACK: usize = 2000;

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
    Osc(bool),
    SkipOne,
}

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
        for line in &mut self.screen {
            line.resize(cols, VtCell::default());
        }
        while self.screen.len() > rows {
            if self.cursor_row == 0 {
                self.screen.pop();
            } else {
                let top = self.screen.remove(0);
                self.push_scrollback(top);
                self.cursor_row = self.cursor_row.saturating_sub(1);
            }
        }
        while self.screen.len() < rows {
            self.screen.push(vec![VtCell::default(); cols]);
        }
        self.rows = rows;
        self.cols = cols;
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
                if !self.utf8_buf.is_empty() {
                    self.utf8_buf.push(b);
                    if let Ok(s) = std::str::from_utf8(&self.utf8_buf) {
                        let chars: Vec<char> = s.chars().collect();
                        self.utf8_buf.clear();
                        for ch in chars {
                            self.put_char(ch);
                        }
                    } else if self.utf8_buf.len() >= 4 {
                        self.utf8_buf.clear();
                    }
                    return;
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
                    0x80..=0xff => self.utf8_buf.push(b),
                    _ => {}
                }
            }
            ParseState::Escape => match b {
                b'[' => self.parse = ParseState::Csi(Vec::new()),
                b']' => self.parse = ParseState::Osc(false),
                b'(' | b')' | b'*' | b'+' => self.parse = ParseState::SkipOne,
                b'c' => {
                    self.reset();
                    self.parse = ParseState::Ground;
                }
                _ => self.parse = ParseState::Ground,
            },
            ParseState::SkipOne => {
                self.parse = ParseState::Ground;
            }
            ParseState::Osc(saw_esc) => {
                if b == 0x07 || (*saw_esc && b == b'\\') {
                    self.parse = ParseState::Ground;
                } else {
                    *saw_esc = b == 0x1b;
                }
            }
            ParseState::Csi(buf) => {
                if (0x40..=0x7e).contains(&b) {
                    let params = std::mem::take(buf);
                    self.parse = ParseState::Ground;
                    self.dispatch_csi(&params, b);
                } else if buf.len() < 64 {
                    buf.push(b);
                }
            }
        }
    }

    fn reset(&mut self) {
        self.style = VtStyle::default();
        self.cursor_row = 0;
        self.cursor_col = 0;
        for row in &mut self.screen {
            row.fill(VtCell::default());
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
    }

    fn line_feed(&mut self) {
        if self.cursor_row + 1 >= self.rows {
            let top = self.screen.remove(0);
            self.push_scrollback(top);
            self.screen.push(vec![VtCell::default(); self.cols]);
        } else {
            self.cursor_row += 1;
        }
    }

    fn push_scrollback(&mut self, line: Vec<VtCell>) {
        if self.scrollback.len() >= MAX_SCROLLBACK {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }

    fn dispatch_csi(&mut self, raw_params: &[u8], final_byte: u8) {
        let param_str = std::str::from_utf8(raw_params).unwrap_or("");
        if param_str.starts_with('?') {
            // Private modes (e.g. cursor visibility, alt-screen) - handle alt screen clear cleanly.
            if (final_byte == b'h' || final_byte == b'l') && param_str.contains("1049") {
                self.cursor_row = 0;
                self.cursor_col = 0;
                for row in &mut self.screen {
                    row.fill(VtCell::default());
                }
            }
            return;
        }
        let nums: Vec<u16> = if param_str.is_empty() {
            Vec::new()
        } else {
            param_str
                .split(';')
                .map(|part| part.parse::<u16>().unwrap_or(0))
                .collect()
        };
        let n1 = |idx: usize| nums.get(idx).copied().unwrap_or(0).max(1) as usize;

        match final_byte {
            b'A' => self.cursor_row = self.cursor_row.saturating_sub(n1(0)),
            b'B' => self.cursor_row = (self.cursor_row + n1(0)).min(self.rows.saturating_sub(1)),
            b'C' => self.cursor_col = (self.cursor_col + n1(0)).min(self.cols.saturating_sub(1)),
            b'D' => self.cursor_col = self.cursor_col.saturating_sub(n1(0)),
            b'G' => self.cursor_col = n1(0).saturating_sub(1).min(self.cols.saturating_sub(1)),
            b'H' | b'f' => {
                self.cursor_row = n1(0).saturating_sub(1).min(self.rows.saturating_sub(1));
                self.cursor_col = n1(1).saturating_sub(1).min(self.cols.saturating_sub(1));
            }
            b'J' => {
                let mode = nums.first().copied().unwrap_or(0);
                match mode {
                    2 | 3 => {
                        for row in &mut self.screen {
                            row.fill(VtCell::default());
                        }
                    }
                    0 => {
                        if let Some(row) = self.screen.get_mut(self.cursor_row) {
                            for cell in row.iter_mut().skip(self.cursor_col) {
                                *cell = VtCell::default();
                            }
                        }
                        for row in self.screen.iter_mut().skip(self.cursor_row + 1) {
                            row.fill(VtCell::default());
                        }
                    }
                    1 => {
                        for row in self.screen.iter_mut().take(self.cursor_row) {
                            row.fill(VtCell::default());
                        }
                        if let Some(row) = self.screen.get_mut(self.cursor_row) {
                            let end = (self.cursor_col + 1).min(row.len());
                            for cell in &mut row[..end] {
                                *cell = VtCell::default();
                            }
                        }
                    }
                    _ => {}
                }
            }
            b'K' => {
                let mode = nums.first().copied().unwrap_or(0);
                if let Some(row) = self.screen.get_mut(self.cursor_row) {
                    match mode {
                        0 => {
                            for cell in row.iter_mut().skip(self.cursor_col) {
                                *cell = VtCell::default();
                            }
                        }
                        1 => {
                            let end = (self.cursor_col + 1).min(row.len());
                            for cell in &mut row[..end] {
                                *cell = VtCell::default();
                            }
                        }
                        2 => row.fill(VtCell::default()),
                        _ => {}
                    }
                }
            }
            b'm' => self.apply_sgr(&nums),
            _ => {}
        }
    }

    fn apply_sgr(&mut self, nums: &[u16]) {
        if nums.is_empty() {
            self.style = VtStyle::default();
            return;
        }
        let mut i = 0;
        while i < nums.len() {
            match nums[i] {
                0 => self.style = VtStyle::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                30..=37 => self.style.fg = VtColor::Indexed((nums[i] - 30) as u8),
                39 => self.style.fg = VtColor::Default,
                40..=47 => self.style.bg = VtColor::Indexed((nums[i] - 40) as u8),
                49 => self.style.bg = VtColor::Default,
                90..=97 => self.style.fg = VtColor::Indexed((nums[i] - 90 + 8) as u8),
                100..=107 => self.style.bg = VtColor::Indexed((nums[i] - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = nums[i] == 38;
                    if let Some(&mode) = nums.get(i + 1) {
                        if mode == 5 && let Some(&idx) = nums.get(i + 2) {
                            let color = VtColor::Indexed(idx as u8);
                            if is_fg { self.style.fg = color; } else { self.style.bg = color; }
                            i += 2;
                        } else if mode == 2
                            && let (Some(&r), Some(&g), Some(&b)) =
                                (nums.get(i + 2), nums.get(i + 3), nums.get(i + 4))
                        {
                            let color = VtColor::Rgb(r as u8, g as u8, b as u8);
                            if is_fg { self.style.fg = color; } else { self.style.bg = color; }
                            i += 4;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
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

/// Encodes an egui key press into standard VT/xterm terminal input bytes.
pub fn encode_key_input(key: Key, mods: Modifiers) -> Option<String> {
    if mods.ctrl && !mods.alt {
        let ctrl_byte = match key {
            Key::A => Some(0x01u8),
            Key::B => Some(0x02),
            Key::C => Some(0x03),
            Key::D => Some(0x04),
            Key::E => Some(0x05),
            Key::F => Some(0x06),
            Key::G => Some(0x07),
            Key::H => Some(0x08),
            Key::K => Some(0x0b),
            Key::L => Some(0x0c),
            Key::N => Some(0x0e),
            Key::P => Some(0x10),
            Key::R => Some(0x12),
            Key::U => Some(0x15),
            Key::W => Some(0x17),
            Key::Z => Some(0x1a),
            _ => None,
        };
        if let Some(byte) = ctrl_byte {
            return Some((byte as char).to_string());
        }
    }
    let seq = match key {
        Key::Enter => "\r",
        Key::Backspace => "\x7f",
        Key::Tab => "\t",
        Key::Escape => "\x1b",
        Key::ArrowUp => "\x1b[A",
        Key::ArrowDown => "\x1b[B",
        Key::ArrowRight => "\x1b[C",
        Key::ArrowLeft => "\x1b[D",
        Key::Home => "\x1b[H",
        Key::End => "\x1b[F",
        Key::PageUp => "\x1b[5~",
        Key::PageDown => "\x1b[6~",
        Key::Delete => "\x1b[3~",
        _ => return None,
    };
    Some(seq.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(encode_key_input(Key::Enter, Modifiers::NONE).as_deref(), Some("\r"));
        assert_eq!(encode_key_input(Key::ArrowUp, Modifiers::NONE).as_deref(), Some("\x1b[A"));
        assert_eq!(encode_key_input(Key::C, Modifiers::CTRL).as_deref(), Some("\x03"));
    }
}
