use std::borrow::Cow;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::slice;
use std::sync::Once;

type Raw = *mut c_void;

#[repr(C)]
struct Writer {
    write: unsafe extern "C" fn(Raw, *const u8, usize) -> bool,
    context: Raw,
}

type VisitCell = unsafe extern "C" fn(Raw, u16, u16, u32, u32, u8, *const u8, usize);
type VisitSearchSpan = unsafe extern "C" fn(Raw, u16, u16, u16, bool);
type VisitLogicalCell =
    unsafe extern "C" fn(Raw, i64, u16, bool, *const u8, usize, *const u8, usize);
type VisitImagePlacement = unsafe extern "C" fn(
    Raw,
    u32,
    u64,
    u8,
    i32,
    i32,
    i32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
);
type VisitImagePixels = unsafe extern "C" fn(Raw, u32, u32, u8, *const u8, usize);
type AllocFn = unsafe extern "C" fn(Raw, usize) -> *mut u8;
type PngDecodeFn = unsafe extern "C" fn(
    *const u8,
    usize,
    *mut u32,
    *mut u32,
    Raw,
    AllocFn,
    *mut *mut u8,
    *mut usize,
) -> bool;

unsafe extern "C" {
    fn hexu_ui_vt_set_png_decoder(decoder: Option<PngDecodeFn>);
    fn hexu_ui_vt_new(cols: u16, rows: u16) -> Raw;
    fn hexu_ui_vt_free(terminal: Raw);
    fn hexu_ui_vt_set_colors(terminal: Raw, foreground: u32, background: u32, ansi: *const u32);
    fn hexu_ui_vt_write(terminal: Raw, data: *const u8, len: usize);
    fn hexu_ui_vt_write_live(terminal: Raw, data: *const u8, len: usize, reply: Writer);
    fn hexu_ui_vt_resize(
        terminal: Raw,
        cols: u16,
        rows: u16,
        cell_width: u32,
        cell_height: u32,
    ) -> bool;
    fn hexu_ui_vt_scroll(terminal: Raw, delta: i32);
    fn hexu_ui_vt_scroll_to_bottom(terminal: Raw);
    fn hexu_ui_vt_tick_animations(terminal: Raw, now_ms: u64) -> i64;
    fn hexu_ui_vt_kitty_image(
        terminal: Raw,
        image_id: u32,
        visit: VisitImagePixels,
        context: Raw,
    ) -> bool;
    fn hexu_ui_vt_render(
        terminal: Raw,
        visit: VisitCell,
        cell_context: Raw,
        visit_image: VisitImagePlacement,
        image_context: Raw,
        background: &mut u32,
        cursor_x: &mut i32,
        cursor_y: &mut i32,
        cursor_style: &mut u8,
        kitty_storage_gen: &mut u64,
    ) -> bool;
    fn hexu_ui_vt_select(terminal: Raw, x1: u16, y1: u16, x2: u16, y2: u16) -> bool;
    fn hexu_ui_vt_clear_selection(terminal: Raw);
    fn hexu_ui_vt_select_all(terminal: Raw) -> bool;
    fn hexu_ui_vt_search_set(terminal: Raw, needle: *const u8, len: usize) -> bool;
    fn hexu_ui_vt_search_advance(terminal: Raw, max_steps: u32) -> u8;
    fn hexu_ui_vt_search_select(terminal: Raw, newer: bool) -> bool;
    fn hexu_ui_vt_search_results(
        terminal: Raw,
        cols: u16,
        visit: VisitSearchSpan,
        ctx: Raw,
        total_out: *mut usize,
        selected_out: *mut i64,
    ) -> bool;
    fn hexu_ui_vt_logical_line(
        terminal: Raw,
        cols: u16,
        rows: u16,
        col: u16,
        row: u16,
        visit: VisitLogicalCell,
        ctx: Raw,
    ) -> bool;
    fn hexu_ui_vt_copy(terminal: Raw, writer: Writer) -> bool;
    fn hexu_ui_vt_paste(terminal: Raw, data: *const u8, len: usize, writer: Writer) -> bool;
    fn hexu_ui_vt_pointer(terminal: Raw) -> u8;
    #[cfg(test)]
    fn hexu_ui_vt_kitty_flags(terminal: Raw) -> u8;
    fn hexu_ui_vt_mouse(
        terminal: Raw,
        action: u8,
        button: u8,
        mods: u8,
        x: u16,
        y: u16,
        cols: u16,
        rows: u16,
        out: *mut u8,
        cap: usize,
    ) -> usize;
    fn hexu_ui_vt_key(
        terminal: Raw,
        key: u16,
        action: u8,
        mods: u16,
        consumed_mods: u16,
        unshifted: u32,
        utf8: *const u8,
        utf8_len: usize,
        output: Writer,
    ) -> bool;
}

static PNG_DECODER_INIT: Once = Once::new();

unsafe extern "C" fn decode_png(
    data: *const u8,
    len: usize,
    out_width: *mut u32,
    out_height: *mut u32,
    alloc_ctx: Raw,
    alloc: AllocFn,
    out_pixels: *mut *mut u8,
    out_len: *mut usize,
) -> bool {
    if data.is_null() || len == 0 {
        return false;
    }
    let bytes = unsafe { slice::from_raw_parts(data, len) };
    let Ok(image) = image::load_from_memory_with_format(bytes, image::ImageFormat::Png) else {
        return false;
    };
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let raw = rgba.as_raw();
    if width == 0 || height == 0 || raw.is_empty() {
        return false;
    }
    let dst = unsafe { alloc(alloc_ctx, raw.len()) };
    if dst.is_null() {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), dst, raw.len());
        *out_width = width;
        *out_height = height;
        *out_pixels = dst;
        *out_len = raw.len();
    }
    true
}

fn ensure_png_decoder() {
    PNG_DECODER_INIT.call_once(|| unsafe {
        hexu_ui_vt_set_png_decoder(Some(decode_png));
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchStatus {
    Running,
    FeedRequired,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchSpan {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub total: usize,
    /// Zero-based index from the oldest match (0 = oldest, total - 1 = newest).
    pub current: Option<usize>,
    pub spans: Vec<SearchSpan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalCell {
    /// Row relative to the top of the viewport (negative above viewport).
    pub row: i64,
    pub col: u16,
    pub wide: bool,
    pub byte_start: usize,
    pub byte_end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogicalLine {
    pub text: String,
    pub cells: Vec<LogicalCell>,
    pub hyperlinks: Vec<crate::terminal_osc::Osc8Span>,
}

impl LogicalLine {
    /// Byte offset in `self.text` for the cell covering viewport `(col, row)`.
    pub fn byte_offset_at(&self, col: u16, row: u16) -> Option<usize> {
        let target_row = i64::from(row);
        for cell in &self.cells {
            let last_col = cell.col + u16::from(cell.wide);
            if cell.row == target_row && (cell.col..=last_col).contains(&col) {
                return Some(cell.byte_start);
            }
        }
        None
    }

    /// Viewport `(row, col_start..col_end_exclusive)` ranges for cells overlapping `byte_range`.
    pub fn viewport_cells_in(&self, byte_range: std::ops::Range<usize>, rows: u16) -> Vec<(u16, u16, u16)> {
        let mut out: Vec<(u16, u16, u16)> = Vec::new();
        for cell in &self.cells {
            if cell.byte_start < byte_range.end && cell.byte_end > byte_range.start {
                if let Ok(vp_row) = u16::try_from(cell.row)
                    && vp_row < rows
                {
                    let start = cell.col;
                    let end = cell.col + 1 + u16::from(cell.wide);
                    if let Some(last) = out.last_mut()
                        && last.0 == vp_row
                        && last.2 == start
                    {
                        last.2 = end;
                    } else {
                        out.push((vp_row, start, end));
                    }
                }
            }
        }
        out
    }
}

#[derive(Default)]
pub struct Frame {
    pub cells: Vec<Cell>,
    pub images: Vec<ImagePlacement>,
    pub background: u32,
    pub cursor: Option<(u16, u16, u8)>,
    pub kitty_storage_gen: u64,
}

pub struct Cell {
    pub x: u16,
    pub y: u16,
    pub foreground: u32,
    pub background: u32,
    pub flags: u8,
    pub text: Cow<'static, str>,
}

/// Ghostty lends its bytes only during the callback. Share the common single-byte cells.
fn cell_text(bytes: &[u8]) -> Cow<'static, str> {
    const ASCII: [u8; 128] = {
        let mut bytes = [0; 128];
        let mut i = 0;
        while i < bytes.len() {
            bytes[i] = i as u8;
            i += 1;
        }
        bytes
    };
    match bytes {
        [] => Cow::Borrowed(""),
        &[byte] if byte.is_ascii() => {
            const CHARS: &str = match str::from_utf8(&ASCII) {
                Ok(s) => s,
                Err(_) => unreachable!(),
            };
            let i = usize::from(byte);
            Cow::Borrowed(&CHARS[i..=i])
        }
        _ => Cow::Owned(String::from_utf8_lossy(bytes).into_owned()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum ImageLayer {
    BelowBackground = 0,
    BelowText = 1,
    AboveText = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImagePlacement {
    pub image_id: u32,
    pub generation: u64,
    pub layer: ImageLayer,
    pub z: i32,
    pub col: i32,
    pub row: i32,
    pub offset_x: u32,
    pub offset_y: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
}

pub struct KittyImagePixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The colours a program gets when it does not name an RGB value, each as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub foreground: u32,
    pub background: u32,
    pub ansi: [u32; 16],
}

/// Who takes the wheel and the buttons over the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// The wheel scrolls back, and a drag selects text.
    Shell,
    /// A full-screen program, such as `less`, scrolls with the arrow keys.
    Arrows,
    /// A program, such as `htop`, follows the mouse.
    Program,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MouseAction {
    Press = 0,
    Release = 1,
    Motion = 2,
}

/// The buttons as libghostty-vt counts them.
pub mod mouse_button {
    pub const NONE: u8 = 0;
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const MIDDLE: u8 = 3;
    pub const WHEEL_UP: u8 = 4;
    pub const WHEEL_DOWN: u8 = 5;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyAction {
    Release = 0,
    Press = 1,
    Repeat = 2,
}

/// Modifier bitmask matching `GhosttyMods`.
pub mod key_mods {
    pub const SHIFT: u16 = 1 << 0;
    pub const CTRL: u16 = 1 << 1;
    pub const ALT: u16 = 1 << 2;
    pub const SUPER: u16 = 1 << 3;
}

/// Bitmask matching `GhosttyKittyKeyFlags`.
#[cfg(test)]
pub mod kitty_flags {
    pub const DISAMBIGUATE: u8 = 1 << 0;
    pub const REPORT_EVENTS: u8 = 1 << 1;
    pub const REPORT_ALTERNATES: u8 = 1 << 2;
    pub const REPORT_ALL: u8 = 1 << 3;
    pub const REPORT_ASSOCIATED: u8 = 1 << 4;
}

/// Stable physical key codes mapped to `GhosttyKey` in `native/ghostty/hexu-ui.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum KeyCode {
    Unidentified = 0,
    Enter = 1,
    Backspace = 2,
    Tab = 3,
    Escape = 4,
    ArrowUp = 5,
    ArrowDown = 6,
    ArrowLeft = 7,
    ArrowRight = 8,
    Home = 9,
    End = 10,
    PageUp = 11,
    PageDown = 12,
    Insert = 13,
    Delete = 14,
    Space = 15,
    Backquote = 16,
    Minus = 17,
    Equal = 18,
    BracketLeft = 19,
    BracketRight = 20,
    Backslash = 21,
    Semicolon = 22,
    Quote = 23,
    Comma = 24,
    Period = 25,
    Slash = 26,
    IntlBackslash = 27,
    ShiftLeft = 28,
    ShiftRight = 29,
    ControlLeft = 30,
    ControlRight = 31,
    AltLeft = 32,
    AltRight = 33,
    MetaLeft = 34,
    MetaRight = 35,
    CapsLock = 36,
    NumLock = 37,
    ScrollLock = 38,
    PrintScreen = 39,
    Pause = 40,
    ContextMenu = 41,
    A = 64,
    B = 65,
    C = 66,
    D = 67,
    E = 68,
    F = 69,
    G = 70,
    H = 71,
    I = 72,
    J = 73,
    K = 74,
    L = 75,
    M = 76,
    N = 77,
    O = 78,
    P = 79,
    Q = 80,
    R = 81,
    S = 82,
    T = 83,
    U = 84,
    V = 85,
    W = 86,
    X = 87,
    Y = 88,
    Z = 89,
    Digit0 = 96,
    Digit1 = 97,
    Digit2 = 98,
    Digit3 = 99,
    Digit4 = 100,
    Digit5 = 101,
    Digit6 = 102,
    Digit7 = 103,
    Digit8 = 104,
    Digit9 = 105,
    F1 = 112,
    F2 = 113,
    F3 = 114,
    F4 = 115,
    F5 = 116,
    F6 = 117,
    F7 = 118,
    F8 = 119,
    F9 = 120,
    F10 = 121,
    F11 = 122,
    F12 = 123,
    F13 = 124,
    F14 = 125,
    F15 = 126,
    F16 = 127,
    F17 = 128,
    F18 = 129,
    F19 = 130,
    F20 = 131,
    F21 = 132,
    F22 = 133,
    F23 = 134,
    F24 = 135,
    F25 = 136,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyInput<'a> {
    pub key: KeyCode,
    pub action: KeyAction,
    pub mods: u16,
    pub consumed_mods: u16,
    pub unshifted: Option<char>,
    pub text: &'a str,
}

impl Default for KeyInput<'_> {
    fn default() -> Self {
        Self {
            key: KeyCode::Unidentified,
            action: KeyAction::Press,
            mods: 0,
            consumed_mods: 0,
            unshifted: None,
            text: "",
        }
    }
}

#[derive(Debug)]
pub struct Terminal {
    handle: NonNull<c_void>,
    colors: Option<Colors>,
    pub rows: u16,
    pub cols: u16,
    cell_width: u32,
    cell_height: u32,
}

impl Terminal {
    pub fn new(rows: u16, cols: u16) -> Option<Self> {
        ensure_png_decoder();
        Some(Self {
            handle: NonNull::new(unsafe { hexu_ui_vt_new(cols, rows) })?,
            colors: None,
            rows,
            cols,
            cell_width: 8,
            cell_height: 16,
        })
    }

    pub fn set_colors(&mut self, colors: Colors) {
        if self.colors.replace(colors) != Some(colors) {
            let Colors { foreground, background, ansi } = colors;
            unsafe {
                hexu_ui_vt_set_colors(self.handle.as_ptr(), foreground, background, ansi.as_ptr())
            }
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        unsafe { hexu_ui_vt_write(self.handle.as_ptr(), bytes.as_ptr(), bytes.len()) }
    }

    /// Feeds live PTY output and returns any Kitty graphics APC replies to write back to the PTY.
    pub fn write_live(&mut self, bytes: &[u8]) -> String {
        let mut replies = Vec::new();
        unsafe {
            hexu_ui_vt_write_live(
                self.handle.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                writer(&mut replies),
            )
        }
        String::from_utf8_lossy(&replies).into_owned()
    }

    pub fn resize(&mut self, rows: u16, cols: u16, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if unsafe { hexu_ui_vt_resize(self.handle.as_ptr(), cols, rows, width, height) } {
            self.rows = rows;
            self.cols = cols;
            self.cell_width = width;
            self.cell_height = height;
        }
    }

    /// Updates pixel cell dimensions for Kitty graphics without changing grid dimensions.
    pub fn set_cell_size(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (self.cell_width, self.cell_height) != (width, height) {
            self.resize(self.rows, self.cols, width, height);
        }
    }

    pub fn scroll(&mut self, lines: i32) {
        unsafe { hexu_ui_vt_scroll(self.handle.as_ptr(), lines) }
    }

    pub fn scroll_to_bottom(&mut self) {
        unsafe { hexu_ui_vt_scroll_to_bottom(self.handle.as_ptr()) }
    }

    /// Advances playing Kitty graphics animations and returns the delay in ms until the next frame.
    pub fn tick_animations(&mut self, now_ms: u64) -> Option<u64> {
        let delay = unsafe { hexu_ui_vt_tick_animations(self.handle.as_ptr(), now_ms) };
        u64::try_from(delay).ok()
    }

    /// Reads the decoded RGBA pixels for a Kitty graphics image by ID.
    pub fn kitty_image(&self, image_id: u32) -> Option<KittyImagePixels> {
        unsafe extern "C" fn visit(
            context: Raw,
            width: u32,
            height: u32,
            format: u8,
            pixels: *const u8,
            len: usize,
        ) {
            let slot = unsafe { &mut *context.cast::<Option<KittyImagePixels>>() };
            let src = unsafe { slice::from_raw_parts(pixels, len) };
            let pixel_count = (width as usize).saturating_mul(height as usize);
            let rgba = match format {
                // GHOSTTY_KITTY_IMAGE_FORMAT_RGB
                0 if src.len() >= pixel_count.saturating_mul(3) => {
                    let mut out = Vec::with_capacity(pixel_count * 4);
                    for chunk in src[..pixel_count * 3].chunks_exact(3) {
                        out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                    }
                    out
                }
                // GHOSTTY_KITTY_IMAGE_FORMAT_RGBA
                1 if src.len() >= pixel_count.saturating_mul(4) => {
                    src[..pixel_count * 4].to_vec()
                }
                // GHOSTTY_KITTY_IMAGE_FORMAT_GRAY_ALPHA
                3 if src.len() >= pixel_count.saturating_mul(2) => {
                    let mut out = Vec::with_capacity(pixel_count * 4);
                    for chunk in src[..pixel_count * 2].chunks_exact(2) {
                        out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
                    }
                    out
                }
                // GHOSTTY_KITTY_IMAGE_FORMAT_GRAY
                4 if src.len() >= pixel_count => {
                    let mut out = Vec::with_capacity(pixel_count * 4);
                    for &g in &src[..pixel_count] {
                        out.extend_from_slice(&[g, g, g, 255]);
                    }
                    out
                }
                _ => return,
            };
            *slot = Some(KittyImagePixels { width, height, rgba });
        }

        let mut out: Option<KittyImagePixels> = None;
        unsafe {
            hexu_ui_vt_kitty_image(
                self.handle.as_ptr(),
                image_id,
                visit,
                (&mut out as *mut Option<KittyImagePixels>).cast(),
            );
        }
        out
    }

    pub fn render(&mut self) -> Frame {
        unsafe extern "C" fn visit_cell(
            context: Raw,
            x: u16,
            y: u16,
            foreground: u32,
            background: u32,
            flags: u8,
            text: *const u8,
            len: usize,
        ) {
            // The bridge borrows the cell bytes for the duration of this call.
            let cells = unsafe { &mut *context.cast::<Vec<Cell>>() };
            let text = cell_text(unsafe { slice::from_raw_parts(text, len) });
            cells.push(Cell {
                x,
                y,
                foreground,
                background,
                flags,
                text,
            });
        }

        unsafe extern "C" fn visit_image(
            context: Raw,
            image_id: u32,
            generation: u64,
            layer: u8,
            z: i32,
            col: i32,
            row: i32,
            offset_x: u32,
            offset_y: u32,
            pixel_width: u32,
            pixel_height: u32,
            source_x: u32,
            source_y: u32,
            source_width: u32,
            source_height: u32,
        ) {
            let images = unsafe { &mut *context.cast::<Vec<ImagePlacement>>() };
            let layer = match layer {
                0 => ImageLayer::BelowBackground,
                1 => ImageLayer::BelowText,
                _ => ImageLayer::AboveText,
            };
            images.push(ImagePlacement {
                image_id,
                generation,
                layer,
                z,
                col,
                row,
                offset_x,
                offset_y,
                pixel_width,
                pixel_height,
                source_x,
                source_y,
                source_width,
                source_height,
            });
        }

        let mut frame = Frame {
            cells: Vec::with_capacity(usize::from(self.rows) * usize::from(self.cols)),
            ..Frame::default()
        };
        let (mut x, mut y, mut style) = (-1, -1, 0);
        unsafe {
            hexu_ui_vt_render(
                self.handle.as_ptr(),
                visit_cell,
                (&mut frame.cells as *mut Vec<Cell>).cast(),
                visit_image,
                (&mut frame.images as *mut Vec<ImagePlacement>).cast(),
                &mut frame.background,
                &mut x,
                &mut y,
                &mut style,
                &mut frame.kitty_storage_gen,
            );
        }
        frame.cursor = u16::try_from(x)
            .ok()
            .zip(u16::try_from(y).ok())
            .map(|(x, y)| (x, y, style));
        frame.images.sort_by_key(|image| (image.layer, image.z));
        frame
    }

    pub fn select(&mut self, (x1, y1): (u16, u16), (x2, y2): (u16, u16)) {
        unsafe { hexu_ui_vt_select(self.handle.as_ptr(), x1, y1, x2, y2) };
    }

    pub fn clear_selection(&mut self) {
        unsafe { hexu_ui_vt_clear_selection(self.handle.as_ptr()) }
    }

    pub fn select_all(&mut self) -> bool {
        unsafe { hexu_ui_vt_select_all(self.handle.as_ptr()) }
    }

    pub fn search_set(&mut self, query: &str) -> bool {
        let (ptr, len) = if query.is_empty() {
            (std::ptr::null(), 0)
        } else {
            (query.as_ptr(), query.len())
        };
        unsafe { hexu_ui_vt_search_set(self.handle.as_ptr(), ptr, len) }
    }

    pub fn search_advance(&mut self, max_steps: u32) -> SearchStatus {
        match unsafe { hexu_ui_vt_search_advance(self.handle.as_ptr(), max_steps) } {
            0 => SearchStatus::Running,
            1 => SearchStatus::FeedRequired,
            _ => SearchStatus::Complete,
        }
    }

    /// Selects the next match down toward newer output, wrapping around.
    pub fn search_select_newer(&mut self) -> bool {
        unsafe { hexu_ui_vt_search_select(self.handle.as_ptr(), true) }
    }

    /// Selects the previous match up into scrollback, wrapping around.
    pub fn search_select_older(&mut self) -> bool {
        unsafe { hexu_ui_vt_search_select(self.handle.as_ptr(), false) }
    }

    pub fn search_results(&mut self) -> SearchResults {
        unsafe extern "C" fn visit(
            ctx: Raw,
            row: u16,
            start_col: u16,
            end_col: u16,
            selected: bool,
        ) {
            let spans = unsafe { &mut *ctx.cast::<Vec<SearchSpan>>() };
            spans.push(SearchSpan {
                row,
                start_col,
                end_col,
                selected,
            });
        }
        let mut spans = Vec::new();
        let mut total = 0usize;
        let mut selected_from_newest = -1i64;
        unsafe {
            hexu_ui_vt_search_results(
                self.handle.as_ptr(),
                self.cols,
                visit,
                (&mut spans as *mut Vec<SearchSpan>).cast(),
                &mut total,
                &mut selected_from_newest,
            );
        }
        let current = usize::try_from(selected_from_newest)
            .ok()
            .filter(|&idx| idx < total)
            .map(|from_newest| total.saturating_sub(from_newest + 1));
        SearchResults { total, current, spans }
    }

    /// Reads the logical (soft-wrapped) line passing through viewport `(col, row)`, including
    /// any OSC 8 hyperlink URIs attached to its cells.
    pub fn logical_line(&self, col: u16, row: u16) -> Option<LogicalLine> {
        struct Builder {
            line: LogicalLine,
            trimmed_text_len: usize,
            trimmed_cell_count: usize,
        }
        unsafe extern "C" fn visit(
            ctx: Raw,
            rel_row: i64,
            col: u16,
            wide: bool,
            utf8_ptr: *const u8,
            utf8_len: usize,
            uri_ptr: *const u8,
            uri_len: usize,
        ) {
            let b = unsafe { &mut *ctx.cast::<Builder>() };
            let byte_start = b.line.text.len();
            let has_text = utf8_len > 0 && !utf8_ptr.is_null();
            if has_text {
                let bytes = unsafe { slice::from_raw_parts(utf8_ptr, utf8_len) };
                b.line.text.push_str(&String::from_utf8_lossy(bytes));
            } else {
                b.line.text.push(' ');
            }
            let byte_end = b.line.text.len();
            b.line.cells.push(LogicalCell {
                row: rel_row,
                col,
                wide,
                byte_start,
                byte_end,
            });
            let has_uri = uri_len > 0 && !uri_ptr.is_null();
            if has_uri {
                let uri_bytes = unsafe { slice::from_raw_parts(uri_ptr, uri_len) };
                let uri = String::from_utf8_lossy(uri_bytes);
                match b.line.hyperlinks.last_mut() {
                    Some(last) if last.range.end == byte_start && last.uri == uri => {
                        last.range.end = byte_end;
                    }
                    _ => {
                        b.line.hyperlinks.push(crate::terminal_osc::Osc8Span {
                            uri: uri.into_owned(),
                            range: byte_start..byte_end,
                        });
                    }
                }
            }
            if has_text || has_uri {
                b.trimmed_text_len = byte_end;
                b.trimmed_cell_count = b.line.cells.len();
            }
        }
        let mut builder = Builder {
            line: LogicalLine::default(),
            trimmed_text_len: 0,
            trimmed_cell_count: 0,
        };
        let ok = unsafe {
            hexu_ui_vt_logical_line(
                self.handle.as_ptr(),
                self.cols,
                self.rows,
                col,
                row,
                visit,
                (&mut builder as *mut Builder).cast(),
            )
        };
        if !ok {
            return None;
        }
        builder.line.text.truncate(builder.trimmed_text_len);
        builder.line.cells.truncate(builder.trimmed_cell_count);
        Some(builder.line)
    }

    pub fn copy(&mut self) -> Option<String> {
        let mut bytes = Vec::new();
        unsafe { hexu_ui_vt_copy(self.handle.as_ptr(), writer(&mut bytes)) }
            .then(|| String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn paste(&mut self, text: &str) -> Option<String> {
        let mut bytes = Vec::new();
        unsafe {
            hexu_ui_vt_paste(
                self.handle.as_ptr(),
                text.as_ptr(),
                text.len(),
                writer(&mut bytes),
            )
        }
        .then(|| String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn pointer(&self) -> Pointer {
        match unsafe { hexu_ui_vt_pointer(self.handle.as_ptr()) } {
            1 => Pointer::Arrows,
            2 => Pointer::Program,
            _ => Pointer::Shell,
        }
    }

    #[cfg(test)]
    pub fn kitty_flags(&self) -> u8 {
        unsafe { hexu_ui_vt_kitty_flags(self.handle.as_ptr()) }
    }

    /// What a program that follows the mouse reads, empty when it does not ask for this event.
    pub fn mouse(&mut self, action: MouseAction, button: u8, mods: u8, (x, y): (u16, u16)) -> String {
        let mut bytes = [0; 64];
        let len = unsafe {
            hexu_ui_vt_mouse(
                self.handle.as_ptr(),
                action as u8,
                button,
                mods,
                x,
                y,
                self.cols,
                self.rows,
                bytes.as_mut_ptr(),
                bytes.len(),
            )
        };
        String::from_utf8_lossy(&bytes[..len]).into_owned()
    }

    pub fn key(&mut self, input: KeyInput<'_>) -> String {
        let mut bytes = Vec::new();
        let (utf8_ptr, utf8_len) = if input.text.is_empty() {
            (std::ptr::null(), 0)
        } else {
            (input.text.as_ptr(), input.text.len())
        };
        unsafe {
            hexu_ui_vt_key(
                self.handle.as_ptr(),
                input.key as u16,
                input.action as u8,
                input.mods,
                input.consumed_mods,
                input.unshifted.map_or(0, u32::from),
                utf8_ptr,
                utf8_len,
                writer(&mut bytes),
            );
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn writer(bytes: &mut Vec<u8>) -> Writer {
    unsafe extern "C" fn append(context: Raw, bytes: *const u8, len: usize) -> bool {
        if len > 0 {
            unsafe { &mut *context.cast::<Vec<u8>>() }
                .extend_from_slice(unsafe { slice::from_raw_parts(bytes, len) });
        }
        true
    }
    Writer {
        write: append,
        context: (bytes as *mut Vec<u8>).cast(),
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe { hexu_ui_vt_free(self.handle.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_screen_needs_no_owned_cell_strings() {
        let mut terminal = Terminal::new(50, 200).unwrap();
        terminal.write(&[b'x'; 10_000]);
        let frame = terminal.render();
        assert_eq!(frame.cells.len(), 10_000);
        assert!(frame.cells.iter().all(|cell| matches!(cell.text, Cow::Borrowed("x"))));
    }

    #[test]
    fn cell_text_preserves_all_bytes_and_multibyte_graphemes() {
        for byte in 0..=u8::MAX {
            assert_eq!(cell_text(&[byte]), String::from_utf8_lossy(&[byte]));
        }
        for text in ["", "e\u{301}", "🎉", "👩🏽‍💻"] {
            assert_eq!(cell_text(text.as_bytes()), text);
        }
    }

    #[test]
    fn ghostty_renders_split_utf8_and_formats_selection() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        terminal.write(b"\x1b[31m\xf0\x9f");
        terminal.write(b"\x98\x80!\x1b[0m");
        let frame = terminal.render();
        assert_eq!(frame.cells[0].text, "😀");
        assert_eq!(frame.cells[2].text, "!");
        assert_ne!(frame.cells[0].foreground, frame.cells[3].foreground);
        terminal.select((0, 0), (2, 0));
        assert_eq!(terminal.copy().as_deref(), Some("😀!"));
        terminal.clear_selection();
        assert_eq!(terminal.copy(), None);
    }

    #[test]
    fn the_mouse_goes_to_the_program_that_asks_for_it() {
        let mut terminal = Terminal::new(10, 40).unwrap();
        assert_eq!(terminal.pointer(), Pointer::Shell);
        assert_eq!(terminal.mouse(MouseAction::Press, mouse_button::LEFT, 0, (4, 2)), "");
        terminal.write(b"\x1b[?1049h");
        assert_eq!(terminal.pointer(), Pointer::Arrows);
        terminal.write(b"\x1b[?1002h\x1b[?1006h");
        assert_eq!(terminal.pointer(), Pointer::Program);
        let mut at = |action, button, mods| terminal.mouse(action, button, mods, (4, 2));
        assert_eq!(at(MouseAction::Press, mouse_button::LEFT, 0), "\x1b[<0;5;3M");
        assert_eq!(at(MouseAction::Motion, mouse_button::LEFT, 0), "\x1b[<32;5;3M");
        assert_eq!(at(MouseAction::Release, mouse_button::LEFT, 0), "\x1b[<0;5;3m");
        assert_eq!(at(MouseAction::Press, mouse_button::WHEEL_UP, 0), "\x1b[<64;5;3M");
        assert_eq!(at(MouseAction::Press, mouse_button::WHEEL_DOWN, 2), "\x1b[<81;5;3M");
        assert_eq!(at(MouseAction::Motion, mouse_button::NONE, 0), "", "only drags are asked for");
        terminal.write(b"\x1b[?1002l\x1b[?1049l");
        assert_eq!(terminal.pointer(), Pointer::Shell);
    }

    #[test]
    fn text_on_screen_follows_the_theme() {
        let mut terminal = Terminal::new(2, 20).unwrap();
        terminal.write(b"a\x1b[31mb\x1b[38;5;196mc\x1b[38;2;1;2;3md");
        let mut ansi = [0; 16];
        ansi[1] = 0xdc2626;
        let light = Colors { foreground: 0x1a1a1e, background: 0xffffff, ansi };
        terminal.set_colors(light);
        let frame = terminal.render();
        let shown: Vec<u32> = frame.cells[..4].iter().map(|cell| cell.foreground).collect();
        assert_eq!(frame.background, 0xffffff);
        assert_eq!(shown, [0x1a1a1e, 0xdc2626, 0xff0000, 0x010203]);

        ansi[1] = 0xe07070;
        terminal.set_colors(Colors { foreground: 0xfafafa, background: 0x181b1a, ansi });
        let frame = terminal.render();
        assert_eq!(frame.background, 0x181b1a);
        assert_eq!(frame.cells[1].foreground, 0xe07070);
    }

    #[test]
    fn ghostty_encodes_terminal_keys_and_bracketed_paste() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        assert_eq!(
            terminal.key(KeyInput { key: KeyCode::Enter, ..Default::default() }),
            "\r"
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::C,
                mods: key_mods::CTRL,
                unshifted: Some('c'),
                text: "c",
                ..Default::default()
            }),
            "\x03"
        );
        assert_eq!(
            terminal.key(KeyInput { key: KeyCode::ArrowUp, ..Default::default() }),
            "\x1b[A"
        );
        terminal.write(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(
            terminal.key(KeyInput { key: KeyCode::ArrowUp, ..Default::default() }),
            "\x1bOA"
        );
        assert_eq!(
            terminal.paste("one\ntwo").as_deref(),
            Some("\x1b[200~one\ntwo\x1b[201~")
        );
        terminal.write(b"\x1b[?2004l");
        assert_eq!(terminal.paste("one\ntwo").as_deref(), Some("one\rtwo"));
    }

    #[test]
    fn kitty_keyboard_protocol_disambiguates_events_alternates_and_text() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        assert_eq!(terminal.kitty_flags(), 0);

        // Push disambiguate + report events (1 | 2 = 3).
        terminal.write(b"\x1b[>3u");
        assert_eq!(terminal.kitty_flags(), kitty_flags::DISAMBIGUATE | kitty_flags::REPORT_EVENTS);
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::Enter,
                mods: key_mods::SHIFT,
                ..Default::default()
            }),
            "\x1b[13;2u"
        );
        assert_eq!(
            terminal.key(KeyInput { key: KeyCode::Escape, ..Default::default() }),
            "\x1b[27u"
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::BracketLeft,
                mods: key_mods::CTRL,
                unshifted: Some('['),
                text: "[",
                ..Default::default()
            }),
            "\x1b[91;5u"
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::A,
                action: KeyAction::Repeat,
                mods: key_mods::CTRL,
                unshifted: Some('a'),
                text: "a",
                ..Default::default()
            }),
            "\x1b[97;5:2u"
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::A,
                action: KeyAction::Release,
                mods: key_mods::CTRL,
                unshifted: Some('a'),
                text: "a",
                ..Default::default()
            }),
            "\x1b[97;5:3u"
        );

        // Push all flags (31): report all keys, alternates, associated text, events, disambiguate.
        terminal.write(b"\x1b[>31u");
        assert_eq!(
            terminal.kitty_flags(),
            kitty_flags::DISAMBIGUATE
                | kitty_flags::REPORT_EVENTS
                | kitty_flags::REPORT_ALTERNATES
                | kitty_flags::REPORT_ALL
                | kitty_flags::REPORT_ASSOCIATED
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::A,
                mods: key_mods::SHIFT,
                consumed_mods: key_mods::SHIFT,
                unshifted: Some('a'),
                text: "A",
                ..Default::default()
            }),
            "\x1b[97:65;2;65u"
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::ShiftLeft,
                mods: key_mods::SHIFT,
                ..Default::default()
            }),
            "\x1b[57441;2u"
        );

        // Pop both stack entries back to legacy mode.
        terminal.write(b"\x1b[<2u");
        assert_eq!(terminal.kitty_flags(), 0);
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::Enter,
                mods: key_mods::SHIFT,
                ..Default::default()
            }),
            "\x1b[27;2;13~"
        );
        assert_eq!(
            terminal.key(KeyInput {
                key: KeyCode::Enter,
                ..Default::default()
            }),
            "\r"
        );
    }

    #[test]
    fn kitty_graphics_decodes_png_raw_virtual_placeholders_and_replies() {
        let mut terminal = Terminal::new(10, 40).unwrap();
        terminal.resize(10, 40, 8, 16);

        // Live write answers Kitty graphics query but does NOT echo DA1 or Kitty keyboard queries.
        let reply = terminal.write_live(
            b"\x1b[c\x1b[?u\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\",
        );
        assert_eq!(reply, "\x1b_Gi=31;OK\x1b\\");

        // 1x1 PNG (RGBA) transmitted and displayed at cell (0, 0).
        let png_cmd = concat!(
            "\x1b_Ga=T,f=100,i=1,q=1;",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAA",
            "DUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==",
            "\x1b\\"
        );
        let reply = terminal.write_live(png_cmd.as_bytes());
        assert_eq!(reply, "");
        let img = terminal.kitty_image(1).expect("PNG should decode into RGBA storage");
        assert_eq!((img.width, img.height), (1, 1));
        assert_eq!(img.rgba.len(), 4);

        // Virtual placement with Unicode placeholder cells (U+10EEEE) should render via images, not text.
        let virtual_cmd = concat!(
            "\x1b_Ga=T,U=1,f=32,i=3,s=1,v=1,c=2,r=1,q=2;AP8A/w==\x1b\\",
            "\r\n\x1b[38;5;3m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[39m"
        );
        terminal.write(virtual_cmd.as_bytes());
        let frame = terminal.render();
        assert!(frame.images.iter().any(|p| p.image_id == 1));
        assert!(frame.images.iter().any(|p| p.image_id == 3));
        assert!(
            !frame.cells.iter().any(|cell| cell.text.contains('\u{10EEEE}')),
            "placeholder cells should not render tofu glyphs"
        );
        let green = terminal.kitty_image(3).expect("RGBA image should be readable");
        assert_eq!(green.rgba, [0, 255, 0, 255]);
    }

    #[test]
    fn kitty_graphics_animation_ticks_frames() {
        let mut terminal = Terminal::new(5, 20).unwrap();
        let cmds = concat!(
            "\x1b_Ga=T,f=32,i=2,s=1,v=1,q=2;/wAA/w==\x1b\\",
            "\x1b_Ga=f,f=32,i=2,s=1,v=1,z=40,q=2;AAD//w==\x1b\\",
            "\x1b_Ga=a,i=2,r=1,z=30,q=2\x1b\\",
            "\x1b_Ga=a,i=2,s=3,q=2\x1b\\"
        );
        terminal.write(cmds.as_bytes());
        let delay = terminal.tick_animations(0).expect("animation should schedule next tick");
        assert!(delay >= 8);
        assert_eq!(terminal.kitty_image(2).unwrap().rgba, [255, 0, 0, 255]);
        assert!(terminal.tick_animations(delay).is_some());
        assert_eq!(terminal.kitty_image(2).unwrap().rgba, [0, 0, 255, 255]);
    }

    #[test]
    fn select_all_copies_scrollback_and_viewport() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        terminal.write(b"line one\r\nline two\r\nline three\r\nline four\r\nline five");
        assert!(terminal.select_all());
        let copied = terminal.copy().expect("select_all should produce copyable selection");
        assert!(copied.contains("line one"), "{copied:?}");
        assert!(copied.contains("line five"), "{copied:?}");
    }

    #[test]
    fn search_finds_scrollback_and_viewport_matches_and_steps() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        terminal.write(b"alpha first\r\nbeta\r\ngamma\r\ndelta\r\nalpha second\r\nALPHA third");
        assert!(terminal.search_set("alpha"));
        for _ in 0..32 {
            if terminal.search_advance(16) == SearchStatus::Complete {
                break;
            }
        }
        let res = terminal.search_results();
        assert_eq!(res.total, 3);
        assert_eq!(res.current, None);

        // Select older from idle selects the newest match (index 2 of 0..3).
        assert!(terminal.search_select_older());
        let res = terminal.search_results();
        assert_eq!(res.total, 3);
        assert_eq!(res.current, Some(2));
        assert!(res.spans.iter().any(|s| s.selected));

        // Previous (older) steps up into scrollback: 2 -> 1 -> 0 (oldest, scrolling into view).
        assert!(terminal.search_select_older());
        assert_eq!(terminal.search_results().current, Some(1));
        assert!(terminal.search_select_older());
        let oldest = terminal.search_results();
        assert_eq!(oldest.current, Some(0));
        assert!(
            oldest.spans.iter().any(|s| s.selected),
            "selecting scrollback match scrolls it into the viewport"
        );

        // Next (newer) moves back toward bottom: 0 -> 1.
        assert!(terminal.search_select_newer());
        assert_eq!(terminal.search_results().current, Some(1));

        // Clearing search resets totals and spans.
        assert!(terminal.search_set(""));
        let cleared = terminal.search_results();
        assert_eq!(cleared.total, 0);
        assert!(cleared.spans.is_empty());
    }

    #[test]
    fn logical_line_unwraps_soft_wraps_and_reads_osc8_hyperlinks() {
        let mut terminal = Terminal::new(5, 16).unwrap();
        terminal.write(
            b"see \x1b]8;;https://paseo.sh/docs/guide\x1b\\paseo docs link here\x1b]8;;\x1b\\ ok",
        );
        let line = terminal.logical_line(4, 0).expect("logical line at row 0");
        assert_eq!(line.text, "see paseo docs link here ok");
        assert_eq!(line.hyperlinks.len(), 1);
        assert_eq!(line.hyperlinks[0].uri, "https://paseo.sh/docs/guide");
        assert_eq!(&line.text[line.hyperlinks[0].range.clone()], "paseo docs link here");

        let cells = line.viewport_cells_in(line.hyperlinks[0].range.clone(), 5);
        assert_eq!(cells.len(), 2, "wrapped OSC 8 link spans two viewport rows: {cells:?}");
        assert_eq!(cells[0], (0, 4, 16));
        assert_eq!(cells[1], (1, 0, 8));
    }
}
