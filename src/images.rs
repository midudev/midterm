//! Inline terminal images: the Kitty graphics protocol (`APC G … ST`) and Sixel (`DCS … q … ST`).
//!
//! An image occupies real cells: they are written as spaces whose hyperlink says which image and
//! row they show (`midterm:g<image>:<row>:<column>`), like the marks of the command blocks. So the
//! text that follows goes below it, and scrolling, clearing, resizing or switching screens treat it
//! like any other content. Drawing only looks at the cells.
//!
//! Anything can write to a terminal (a log, a downloaded file, a server over SSH), so what arrives
//! here is untrusted:
//! - Images only come inside the sequence itself. The protocol also lets a program name a file for
//!   the terminal to read: a remote server could name one of yours. Those are answered with an
//!   error, and programs fall back to sending the data.
//! - Every size is checked before reserving memory, and decoding work is bounded.
//! - Each pane keeps at most `MAX_SHOWN` bytes of placed images and `MAX_STORED` of sent ones.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Arc;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, StdSyncHandler};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::Engine as _;

use crate::guard;

/// A 4K screenshot fits. 33 MB once decoded.
const MAX_PIXELS: usize = 3840 * 2160;
const MAX_SIDE: u32 = 8192;
/// Longest side kept for drawing: it must fit in the glyph atlas next to others.
const MAX_FITTED: u32 = 2000;
const MAX_SHOWN: usize = 32 * 1024 * 1024;
const MAX_STORED: usize = 48 * 1024 * 1024;
/// Also bounded by count: thousands of 1×1 images weigh nothing.
const MAX_IMAGES: usize = 512;
/// Encoded bytes of an image sent in pieces.
const MAX_PENDING: usize = 32 * 1024 * 1024;
/// Rows one image may take, whatever it asks for.
const MAX_ROWS: usize = 400;
/// Sixel can repaint the same pixels forever: pixels one image may write.
const SIXEL_WORK: usize = 8 * MAX_PIXELS;

/// Programs disagree on whether to pad the base64 of each piece.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// RGBA with premultiplied alpha, as the renderer expects.
#[derive(Debug, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Pixels {
    fn new(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Pixels> {
        if rgba.len() != size_of_rgba(width, height)? {
            return None;
        }
        for px in rgba.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] != 255) {
            let a = u16::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
        Some(Pixels { width, height, rgba })
    }

    /// Reduced to fit within `w`×`h`, averaging the pixels that fall on each one. Never enlarges.
    fn fitted(&self, w: f32, h: f32) -> Option<Pixels> {
        let target = |size: u32, max: f32| (max.ceil().max(1.0) as u32).min(size).min(MAX_FITTED);
        let (tw, th) = (target(self.width, w), target(self.height, h));
        if (tw, th) == (self.width, self.height) {
            return None;
        }
        let stride = self.width as usize * 4;
        let edge = |i: u32, size: u32, of: u32| (u64::from(i) * u64::from(size) / u64::from(of)) as usize;
        let mut rgba = Vec::with_capacity(tw as usize * th as usize * 4);
        for y in 0..th {
            let rows = edge(y, self.height, th)..edge(y + 1, self.height, th);
            for x in 0..tw {
                let cols = edge(x, self.width, tw) * 4..edge(x + 1, self.width, tw) * 4;
                let mut sum = [0u32; 4];
                for row in rows.clone() {
                    for px in self.rgba[row * stride..][cols.clone()].as_chunks::<4>().0 {
                        for (s, c) in sum.iter_mut().zip(px) {
                            *s += u32::from(*c);
                        }
                    }
                }
                let n = (rows.len() * cols.len() / 4) as u32;
                rgba.extend(sum.map(|s| ((s + n / 2) / n) as u8));
            }
        }
        Some(Pixels { width: tw, height: th, rgba })
    }
}

/// Bytes of a `w`×`h` image, or `None` if it is empty or larger than what is accepted.
fn size_of_rgba(w: u32, h: u32) -> Option<usize> {
    if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
        return None;
    }
    let pixels = w as usize * h as usize;
    (pixels <= MAX_PIXELS).then_some(pixels * 4)
}

// ───────────────────────── What the cells refer to ─────────────────────────

pub struct Placement {
    pub uid: u64,
    /// Id given by the program, 0 if none.
    kitty: u32,
    pub pixels: Arc<Pixels>,
    /// Size on screen in cells. The last row and column may be partially covered.
    pub cols: f32,
    pub rows: f32,
}

/// Images placed in a pane's cells, oldest first.
#[derive(Default)]
pub struct ImageStore {
    placed: VecDeque<Placement>,
    bytes: usize,
}

impl ImageStore {
    pub fn is_empty(&self) -> bool {
        self.placed.is_empty()
    }

    pub fn clear(&mut self) {
        *self = ImageStore::default();
    }

    /// Frees the images that no cell of the screen shows. Only valid without scrollback.
    pub fn sweep<T>(&mut self, term: &Term<T>) {
        if self.is_empty() {
            return;
        }
        let mut used: Vec<u64> = term.grid().display_iter().filter_map(|c| cell_of(&c)).map(|(uid, ..)| uid).collect();
        used.dedup();
        self.placed.retain(|p| used.contains(&p.uid));
        self.recount();
    }

    pub fn get(&self, uid: u64) -> Option<&Placement> {
        self.placed.iter().rev().find(|p| p.uid == uid)
    }

    fn forget(&mut self, kitty: u32) {
        self.placed.retain(|p| p.kitty != kitty);
        self.recount();
    }

    fn recount(&mut self) {
        self.bytes = self.placed.iter().map(|p| p.pixels.rgba.len()).sum();
    }

    fn push(&mut self, p: Placement) {
        self.bytes += p.pixels.rgba.len();
        self.placed.push_back(p);
        while self.placed.len() > 1 && (self.bytes > MAX_SHOWN || self.placed.len() > MAX_IMAGES) {
            if let Some(old) = self.placed.pop_front() {
                self.bytes -= old.pixels.rgba.len();
            }
        }
    }

    /// Places `show` at the cursor and returns what to write to the terminal to reserve its cells.
    pub fn place(&mut self, show: &Show, screen: Screen) -> Vec<u8> {
        let (cw, ch) = (screen.cell.0.max(1.0), screen.cell.1.max(1.0));
        let px = &*show.pixels;
        let (w, h) = (px.width as f32 / cw, px.height as f32 / ch);
        let given = |n: u32| (n > 0).then_some(n as f32);
        let (mut cols, mut rows) = match (given(show.cols), given(show.rows)) {
            (Some(c), Some(r)) => (c, r),
            (Some(c), None) => (c, h * c / w),
            (None, Some(r)) => (w * r / h, r),
            (None, None) => (w, h),
        };
        // Whatever does not fit is reduced, keeping the proportions. Without moving the cursor
        // there is no scrolling either, so it must also fit below.
        let room_w = screen.columns.saturating_sub(screen.column).max(1) as f32;
        let room_h = if show.still { screen.below.clamp(1, MAX_ROWS) } else { MAX_ROWS } as f32;
        let k = (room_w / cols).min(room_h / rows).min(1.0);
        (cols, rows) = (cols * k, rows * k);

        let pixels = px.fitted(cols * cw, rows * ch).map_or_else(|| show.pixels.clone(), Arc::new);
        let uid = next_uid();
        self.push(Placement { uid, kitty: show.kitty, pixels, cols, rows });

        // Tolerance for an exact division that rounds up.
        let cells = |n: f32| ((n - 0.01).ceil() as usize).max(1);
        let (cols, rows) = (cells(cols).min(room_w as usize), cells(rows));
        let mut out = String::with_capacity(rows * (cols + 64));
        let column = screen.column;
        for row in 0..rows {
            if row > 0 {
                out.push_str("\n\r");
                if column > 0 {
                    let _ = write!(out, "\x1b[{column}C");
                }
            }
            let _ = write!(out, "\x1b]8;id=mtg{uid}.{row};{}g{uid}:{row}:{column}\x1b\\", crate::scanner::MARK_SCHEME);
            out.extend(std::iter::repeat_n(' ', cols));
        }
        out.push_str("\x1b]8;;\x1b\\");
        // Kitty leaves the cursor after the last row; Sixel, at its start. `\r` also cancels the
        // pending wrap of an image that reaches the right edge.
        if show.still || show.sixel {
            out.push('\r');
            if column > 0 {
                let _ = write!(out, "\x1b[{column}C");
            }
            if show.still && rows > 1 {
                let _ = write!(out, "\x1b[{}A", rows - 1);
            }
        }
        out.into_bytes()
    }
}

/// Where an image is about to be placed.
#[derive(Clone, Copy)]
pub struct Screen {
    /// Cell size in pixels.
    pub cell: (f32, f32),
    pub columns: usize,
    pub column: usize,
    /// Rows from the cursor to the bottom, its own included.
    pub below: usize,
}

/// Like `cell_image`, for a cell of the grid.
pub fn cell_of(cell: &Cell) -> Option<(u64, usize, usize)> {
    cell.extra.as_ref()?;
    cell_image(cell.hyperlink()?.uri())
}

/// Which part of which image a cell shows: image, row, and the column where the image starts.
pub fn cell_image(uri: &str) -> Option<(u64, usize, usize)> {
    let mut parts = uri.strip_prefix(crate::scanner::MARK_SCHEME)?.strip_prefix('g')?.split(':');
    let out = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some(out)
}

/// Unique in the whole app: the renderer also uses it to cache the image.
fn next_uid() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// ───────────────────────── What programs send ─────────────────────────

/// An image to place where the cursor is.
#[derive(Debug)]
pub struct Show {
    pixels: Arc<Pixels>,
    kitty: u32,
    /// Size in cells, 0 to follow the image.
    cols: u32,
    rows: u32,
    /// Leave the cursor where it was (`C=1`).
    still: bool,
    sixel: bool,
    /// Sent again with the same id: the previous ones go away.
    replaces: bool,
}

#[derive(Debug)]
pub enum Order {
    Show(Show),
    DeleteAll,
    Delete(u32),
}

impl Order {
    /// Applies the order to `images`. Returns what to write to the terminal.
    pub fn apply(&self, images: &mut ImageStore, screen: Screen) -> Vec<u8> {
        match self {
            Order::Show(show) => {
                if show.replaces {
                    images.forget(show.kitty);
                }
                return images.place(show, screen);
            },
            Order::DeleteAll => images.clear(),
            Order::Delete(id) => images.forget(*id),
        }
        Vec::new()
    }
}

/// Decodes what one pane receives. Lives in its reader thread: decoding does not block drawing.
#[derive(Default)]
pub struct Decoder {
    /// Images sent with an id, which the program may place later, oldest first.
    stored: VecDeque<(u32, Arc<Pixels>)>,
    pending: Option<Command>,
}

/// Keys of a Kitty command.
#[derive(Clone, Default)]
struct Command {
    action: u8,
    format: u32,
    medium: u8,
    width: u32,
    height: u32,
    cols: u32,
    rows: u32,
    id: u32,
    more: bool,
    deflated: bool,
    quiet: u32,
    still: bool,
    /// Placed through special characters in the text, which are not supported.
    virtual_: bool,
    delete: u8,
    /// Has keys other than `m` and `q`, so it is not another piece of the previous one.
    first: bool,
    data: Vec<u8>,
}

impl Command {
    fn parse(payload: &[u8]) -> Option<Command> {
        let (keys, data) = match payload.iter().position(|&b| b == b';') {
            Some(i) => (&payload[..i], &payload[i + 1..]),
            None => (payload, &[][..]),
        };
        let mut c = Command { action: b't', format: 32, medium: b'd', delete: b'a', ..Default::default() };
        for (key, value) in std::str::from_utf8(keys).ok()?.split(',').filter_map(|p| p.split_once('=')) {
            let number = || value.parse().unwrap_or(0);
            let letter = || value.bytes().next().unwrap_or(0);
            c.first |= !matches!(key, "m" | "q");
            match key {
                "a" => c.action = letter(),
                "f" => c.format = number(),
                "t" => c.medium = letter(),
                "s" => c.width = number(),
                "v" => c.height = number(),
                "c" => c.cols = number(),
                "r" => c.rows = number(),
                "i" => c.id = number(),
                "m" => c.more = value == "1",
                "o" => c.deflated = value == "z",
                "q" => c.quiet = number(),
                "C" => c.still = value == "1",
                "U" => c.virtual_ = value == "1",
                "d" => c.delete = letter(),
                _ => {},
            }
        }
        if !data.is_empty() {
            c.data = BASE64.decode(data).ok()?;
        }
        Some(c)
    }

    fn pixels(&self) -> Option<Pixels> {
        let channels = match self.format {
            100 => return decode_png(&self.data),
            24 => 3,
            32 => 4,
            _ => return None,
        };
        let size = size_of_rgba(self.width, self.height)? / 4 * channels;
        let inflated = if self.deflated { Some(zlib(&self.data, size)?) } else { None };
        let bytes = inflated.as_deref().unwrap_or(&self.data).get(..size)?;
        let rgba = match channels {
            3 => bytes.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
            _ => bytes.to_vec(),
        };
        Pixels::new(self.width, self.height, rgba)
    }

    /// Programs only expect an answer about images with an id.
    fn reply(&self, result: Result<(), &str>) -> Option<Vec<u8>> {
        let silent = if result.is_ok() { 1 } else { 2 };
        (self.id != 0 && self.quiet < silent)
            .then(|| format!("\x1b_Gi={};{}\x1b\\", self.id, result.err().unwrap_or("OK")).into_bytes())
    }

    fn show(&self, pixels: Arc<Pixels>) -> Option<Order> {
        let &Command { id: kitty, cols, rows, still, .. } = self;
        (!self.virtual_).then_some(Order::Show(Show {
            pixels,
            kitty,
            cols,
            rows,
            still,
            sixel: false,
            replaces: self.action == b'T' && kitty != 0,
        }))
    }
}

impl Decoder {
    /// `payload`: what comes after `APC G`. Returns what to do and what to answer.
    pub fn kitty(&mut self, payload: &[u8]) -> (Option<Order>, Option<Vec<u8>>) {
        let pending = self.pending.take();
        let Some(mut c) = Command::parse(payload) else { return (None, None) };
        if let Some(mut whole) = pending.filter(|_| !c.first) {
            if whole.data.len() + c.data.len() > MAX_PENDING {
                return (None, whole.reply(Err("EFBIG:image too large")));
            }
            whole.data.append(&mut c.data);
            whole.more = c.more;
            c = whole;
        }
        match c.action {
            b'd' => {
                // The rest (by position, number or range) is not supported.
                let one = match c.delete.to_ascii_lowercase() {
                    b'i' => true,
                    b'a' => false,
                    _ => return (None, None),
                };
                // Uppercase also frees the image, not just what is on screen.
                if c.delete.is_ascii_uppercase() {
                    self.stored.retain(|(id, _)| one && *id != c.id);
                }
                (Some(if one { Order::Delete(c.id) } else { Order::DeleteAll }), None)
            },
            b'p' => match self.stored.iter().find(|(id, _)| *id == c.id) {
                Some((_, px)) => (c.show(px.clone()), c.reply(Ok(()))),
                None => (None, c.reply(Err("ENOENT:no such image"))),
            },
            b't' | b'T' | b'q' => {
                if c.medium != b'd' {
                    return (None, c.reply(Err("ENOTSUP:only direct transmission")));
                }
                if c.more {
                    self.pending = Some(c);
                    return (None, None);
                }
                let Some(pixels) = c.pixels() else {
                    return (None, c.reply(Err("EINVAL:not a valid image")));
                };
                let reply = c.reply(Ok(()));
                if c.action == b'q' {
                    return (None, reply);
                }
                let pixels = Arc::new(pixels);
                if c.id != 0 {
                    self.store(c.id, pixels.clone());
                }
                let order = match c.action {
                    b'T' => c.show(pixels),
                    _ => (c.id != 0).then_some(Order::Delete(c.id)),
                };
                (order, reply)
            },
            // Animations.
            _ => (None, c.reply(Err("ENOTSUP:unknown action"))),
        }
    }

    /// `data`: what comes after the `q`.
    pub fn sixel(&mut self, data: &[u8]) -> Option<Order> {
        let pixels = Arc::new(decode_sixel(data)?);
        Some(Order::Show(Show { pixels, kitty: 0, cols: 0, rows: 0, still: false, sixel: true, replaces: false }))
    }

    fn store(&mut self, id: u32, pixels: Arc<Pixels>) {
        self.stored.retain(|(i, _)| *i != id);
        self.stored.push_back((id, pixels));
        let bytes = |s: &VecDeque<(u32, Arc<Pixels>)>| s.iter().map(|(_, p)| p.rgba.len()).sum::<usize>();
        while self.stored.len() > 1 && (self.stored.len() > MAX_IMAGES || bytes(&self.stored) > MAX_STORED) {
            self.stored.pop_front();
        }
    }
}

/// What to do with the images of one PTY read, in order, with the offset in the output where each
/// goes. A few compressed bytes may be a huge image, so only the last `MAX_SHOWN` bytes are kept:
/// the earlier ones would leave the pane anyway.
#[derive(Default)]
pub struct Queue {
    orders: VecDeque<(usize, Order)>,
    bytes: usize,
}

impl Order {
    fn bytes(&self) -> usize {
        if let Order::Show(show) = self {
            show.pixels.rgba.len()
        } else {
            0
        }
    }
}

impl Queue {
    pub fn push(&mut self, at: usize, order: Option<Order>) {
        let Some(order) = order else { return };
        self.bytes += order.bytes();
        self.orders.push_back((at, order));
        while self.orders.len() > 1 && self.bytes > MAX_SHOWN {
            self.pop();
        }
    }

    fn pop(&mut self) -> Option<(usize, Order)> {
        let (at, order) = self.orders.pop_front()?;
        self.bytes -= order.bytes();
        Some((at, order))
    }

    /// Writes to the terminal the cells of the images that go in `range` of `out`, each where it
    /// arrived in the text, and the text before them. Returns how far `out` has been written.
    pub fn write<T: EventListener>(
        &mut self,
        parser: &mut Processor<StdSyncHandler>,
        (term, images): (&mut Term<T>, &mut ImageStore),
        cell: (f32, f32),
        out: &[u8],
        range: std::ops::Range<usize>,
    ) -> usize {
        let mut from = range.start;
        while self.orders.front().is_some_and(|(at, _)| *at <= range.end) {
            let Some((at, order)) = self.pop() else { break };
            guard::advance(parser, term, &out[from..at]);
            from = at;
            // Inside a synchronized update the text is still on hold: without it, the cursor is
            // not where the image goes.
            if parser.sync_timeout().sync_timeout().is_some() {
                guard::stop_sync(parser, term);
            }
            let point = term.grid().cursor.point;
            let below = (term.screen_lines() as i32 - point.line.0).max(1) as usize;
            let screen = Screen { cell, columns: term.columns(), column: point.column.0, below };
            let cells = order.apply(images, screen);
            if cells.is_empty() {
                continue;
            }
            let cursor = &mut term.grid_mut().cursor;
            cursor.input_needs_wrap = false;
            // With a color of their own, blank cells count as content: otherwise clearing the
            // screen or resizing would drop the rows they occupy.
            let pen = Cell { fg: Color::Named(NamedColor::White), ..Cell::default() };
            let previous = std::mem::replace(&mut cursor.template, pen);
            guard::advance(parser, term, &cells);
            term.grid_mut().cursor.template = previous;
        }
        from
    }
}

// ───────────────────────── Sixel ─────────────────────────

/// Six-pixel-high bands: each character paints one column of the current color (`#n`), `!n`
/// repeats it, `$` goes back to the start of the band and `-` to the next one.
fn decode_sixel(data: &[u8]) -> Option<Pixels> {
    /// VT340 defaults.
    const DEFAULTS: [[u8; 3]; 16] = [
        [0, 0, 0],
        [51, 51, 204],
        [204, 33, 33],
        [51, 204, 51],
        [204, 51, 204],
        [51, 204, 204],
        [204, 204, 51],
        [135, 135, 135],
        [66, 66, 66],
        [84, 84, 255],
        [255, 84, 84],
        [84, 255, 84],
        [255, 84, 255],
        [84, 255, 255],
        [255, 255, 84],
        [255, 255, 255],
    ];
    let mut palette = vec![[200u8, 200, 200]; 1024];
    palette[..DEFAULTS.len()].copy_from_slice(&DEFAULTS);

    let mut i = 0;
    let number = |i: &mut usize| {
        let mut n: u32 = 0;
        while let Some(d) = data.get(*i).filter(|b| b.is_ascii_digit()) {
            n = n.saturating_mul(10).saturating_add(u32::from(d - b'0'));
            *i += 1;
        }
        n
    };
    // One row of pixels per entry, each as long as what has been painted on it.
    let mut rows: Vec<Vec<[u8; 4]>> = Vec::new();
    let (mut x, mut band, mut width, mut color, mut work) = (0usize, 0usize, 0usize, 0usize, 0usize);
    while let Some(&b) = data.get(i) {
        i += 1;
        let mut count = 1;
        let mut ch = b;
        match b {
            b'$' => x = 0,
            b'-' => (x, band) = (0, band + 6),
            b'"' => {
                while data.get(i).is_some_and(|b| b.is_ascii_digit() || *b == b';') {
                    i += 1;
                }
            },
            b'#' => {
                color = (number(&mut i) as usize).min(palette.len() - 1);
                let mut args = [0u32; 4];
                let mut n = 0;
                while data.get(i) == Some(&b';') {
                    i += 1;
                    let value = number(&mut i);
                    if let Some(arg) = args.get_mut(n) {
                        *arg = value;
                    }
                    n += 1;
                }
                match args {
                    [1, h, l, s] if n == 4 => palette[color] = hls(h, l, s),
                    [2, r, g, b] if n == 4 => palette[color] = [r, g, b].map(|c| (c.min(100) * 255 / 100) as u8),
                    _ => {},
                }
            },
            b'!' => {
                count = (number(&mut i) as usize).clamp(1, MAX_SIDE as usize);
                ch = data.get(i).copied()?;
                i += 1;
            },
            _ => {},
        }
        if !(63..=126).contains(&ch) {
            continue;
        }
        let end = (x + count).min(MAX_SIDE as usize);
        let bits = ch - 63;
        if bits != 0 && x < end {
            work += (end - x) * bits.count_ones() as usize;
            width = width.max(end);
            let height = band + 8 - bits.leading_zeros() as usize;
            if work > SIXEL_WORK || width * height > MAX_PIXELS || height > MAX_SIDE as usize {
                return None;
            }
            if rows.len() < height {
                rows.resize_with(height, Vec::new);
            }
            let [r, g, b] = palette[color];
            for bit in (0..6).filter(|bit| bits & (1 << bit) != 0) {
                let row = &mut rows[band + bit];
                if row.len() < end {
                    row.resize(end, [0; 4]);
                }
                row[x..end].fill([r, g, b, 255]);
            }
        }
        x = end;
    }
    let size = size_of_rgba(width as u32, rows.len() as u32)?;
    let mut rgba = Vec::with_capacity(size);
    for row in &rows {
        rgba.extend(row.iter().flatten());
        rgba.resize(rgba.len() + (width - row.len()) * 4, 0);
    }
    Pixels::new(width as u32, rows.len() as u32, rgba)
}

/// Sixel's color wheel starts at blue.
fn hls(h: u32, l: u32, s: u32) -> [u8; 3] {
    let (h, l, s) = ((h + 240) % 360, l.min(100) as f32 / 100.0, s.min(100) as f32 / 100.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h as f32 / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match h / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + l - c / 2.0) * 255.0).round() as u8)
}

// ───────────────────────── PNG ─────────────────────────

fn decode_png(bytes: &[u8]) -> Option<Pixels> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut header = None;
    let mut palette: &[[u8; 3]] = &[];
    let mut alpha: &[u8] = &[];
    let mut idat: Vec<u8> = Vec::new();
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let len = u32::from_be_bytes(*len) as usize;
        let (kind, tail) = tail.split_first_chunk::<4>()?;
        let (chunk, tail) = tail.split_at_checked(len)?;
        match kind {
            b"IHDR" => header = Some(*chunk.first_chunk::<13>()?),
            b"PLTE" => palette = chunk.as_chunks::<3>().0,
            b"tRNS" => alpha = chunk,
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {},
        }
        rest = tail.get(4..)?; // CRC
    }
    let header = header?;
    let [w, h] = [0, 4].map(|i| u32::from_be_bytes([header[i], header[i + 1], header[i + 2], header[i + 3]]));
    let (depth, kind, interlaced) = (header[8], header[9], header[12] != 0);
    let channels = match (kind, depth) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (4, 8 | 16) => 2,
        (2, 8 | 16) => 3,
        (6, 8 | 16) => 4,
        _ => return None,
    };
    let size = size_of_rgba(w, h)?;
    // Interlaced ones are rare, and no terminal tool writes them.
    if interlaced {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let bits = channels * depth as usize;
    let stride = (w * bits).div_ceil(8);
    let mut raw = zlib(&idat, h * (1 + stride))?;
    if raw.len() != h * (1 + stride) {
        return None;
    }
    let mut rgba = Vec::with_capacity(size);
    let mut samples = vec![0u8; w * channels];
    let bpp = (bits / 8).max(1);
    let mut above = vec![0u8; stride];
    for line in raw.chunks_exact_mut(1 + stride) {
        let (filter, line) = line.split_first_mut()?;
        unfilter(*filter, line, &above, bpp)?;
        above.copy_from_slice(line);
        for (i, s) in samples.iter_mut().enumerate() {
            *s = match depth {
                8 => line[i],
                16 => line[i * 2],
                _ => {
                    let at = i * depth as usize;
                    let v = line[at / 8] >> (8 - depth as usize - at % 8) & ((1 << depth) - 1);
                    // A palette index is used as is; a gray level fills the whole range.
                    if kind == 3 {
                        v
                    } else {
                        v * (255 / ((1 << depth) - 1))
                    }
                },
            };
        }
        match channels {
            1 if kind == 3 => rgba.extend(samples.iter().flat_map(|&i| {
                let [r, g, b] = palette.get(i as usize).copied().unwrap_or_default();
                [r, g, b, alpha.get(i as usize).copied().unwrap_or(255)]
            })),
            1 => rgba.extend(samples.iter().flat_map(|&g| [g, g, g, 255])),
            2 => rgba.extend(samples.as_chunks::<2>().0.iter().flat_map(|&[g, a]| [g, g, g, a])),
            3 => rgba.extend(samples.as_chunks::<3>().0.iter().flat_map(|&[r, g, b]| [r, g, b, 255])),
            _ => rgba.extend_from_slice(&samples),
        }
    }
    Pixels::new(w as u32, h as u32, rgba)
}

fn unfilter(filter: u8, line: &mut [u8], above: &[u8], bpp: usize) -> Option<()> {
    for i in 0..line.len() {
        let (a, c) = if i >= bpp { (line[i - bpp], above[i - bpp]) } else { (0, 0) };
        let b = above[i];
        let add = match filter {
            0 => return Some(()),
            1 => a,
            2 => b,
            3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
            4 => paeth(a, b, c),
            _ => return None,
        };
        line[i] = line[i].wrapping_add(add);
    }
    Some(())
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let [pa, pb, pc] = [a, b, c].map(|v| (p - i16::from(v)).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

// ───────────────────────── zlib ─────────────────────────

/// Inflates zlib data (RFC 1950 and 1951), up to `max` bytes: what the image needs. The checksum
/// is not verified.
fn zlib(data: &[u8], max: usize) -> Option<Vec<u8>> {
    let &[cmf, flg, ref rest @ ..] = data else { return None };
    let dictionary = flg & 0x20 != 0;
    if cmf & 0x0f != 8 || (u16::from(cmf) << 8 | u16::from(flg)) % 31 != 0 || dictionary {
        return None;
    }
    inflate(rest, max)
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    count: u8,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, buf: 0, count: 0 }
    }

    fn read(&mut self, n: u8) -> Option<u32> {
        while self.count < n {
            if self.pos >= self.data.len() {
                return None;
            }
            self.buf |= (self.data[self.pos] as u32) << self.count;
            self.pos += 1;
            self.count += 8;
        }
        let val = self.buf & ((1u32 << n) - 1);
        self.buf >>= n;
        self.count -= n;
        Some(val)
    }

    fn align_byte(&mut self) {
        let drop = self.count % 8;
        self.buf >>= drop;
        self.count -= drop;
    }

    fn read_u16_aligned(&mut self) -> Option<u16> {
        let lo = self.read(8)? as u16;
        let hi = self.read(8)? as u16;
        Some(lo | (hi << 8))
    }
}

struct Huff {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huff {
    fn build(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l as usize >= 16 {
                return None;
            }
            if l > 0 {
                counts[l as usize] += 1;
            }
        }
        let mut offsets = [0usize; 16];
        let mut total = 0usize;
        for bits in 1..16 {
            offsets[bits] = total;
            total += counts[bits] as usize;
        }
        let mut symbols = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                symbols[offsets[l as usize]] = sym as u16;
                offsets[l as usize] += 1;
            }
        }
        Some(Self { counts, symbols })
    }

    fn decode(&self, bits: &mut Bits<'_>) -> Option<u16> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= bits.read(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return self.symbols.get((index + (code - first)) as usize).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

fn inflate(src: &[u8], max: usize) -> Option<Vec<u8>> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227,
        258,
    ];
    const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097,
        6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] =
        [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
    const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

    let mut bits = Bits::new(src);
    let mut out = Vec::new();

    loop {
        let bfinal = bits.read(1)?;
        let btype = bits.read(2)?;
        match btype {
            0 => {
                bits.align_byte();
                let len = bits.read_u16_aligned()? as usize;
                let nlen = bits.read_u16_aligned()?;
                if (len as u16) != !nlen || out.len() + len > max {
                    return None;
                }
                for _ in 0..len {
                    out.push(bits.read(8)? as u8);
                }
            },
            1 | 2 => {
                let (lit_huff, dist_huff) = if btype == 1 {
                    let mut ll = [0u8; 288];
                    ll[..144].fill(8);
                    ll[144..256].fill(9);
                    ll[256..280].fill(7);
                    ll[280..288].fill(8);
                    let dl = [5u8; 32];
                    (Huff::build(&ll)?, Huff::build(&dl)?)
                } else {
                    let hlit = bits.read(5)? as usize + 257;
                    let hdist = bits.read(5)? as usize + 1;
                    let hclen = bits.read(4)? as usize + 4;
                    let mut cl = [0u8; 19];
                    for &idx in CL_ORDER.iter().take(hclen) {
                        cl[idx] = bits.read(3)? as u8;
                    }
                    let cl_huff = Huff::build(&cl)?;
                    let total = hlit + hdist;
                    let mut lengths = Vec::with_capacity(total);
                    while lengths.len() < total {
                        let sym = cl_huff.decode(&mut bits)?;
                        match sym {
                            0..=15 => lengths.push(sym as u8),
                            16 => {
                                let prev = *lengths.last()?;
                                let rep = bits.read(2)? as usize + 3;
                                for _ in 0..rep {
                                    lengths.push(prev);
                                }
                            },
                            17 => {
                                let rep = bits.read(3)? as usize + 3;
                                lengths.resize(lengths.len() + rep, 0);
                            },
                            18 => {
                                let rep = bits.read(7)? as usize + 11;
                                lengths.resize(lengths.len() + rep, 0);
                            },
                            _ => return None,
                        }
                    }
                    (Huff::build(&lengths[..hlit])?, Huff::build(&lengths[hlit..total])?)
                };

                loop {
                    let sym = lit_huff.decode(&mut bits)? as usize;
                    if sym < 256 {
                        if out.len() >= max {
                            return None;
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = sym.checked_sub(257)?;
                        if li >= LEN_BASE.len() {
                            return None;
                        }
                        let length = LEN_BASE[li] as usize + bits.read(LEN_EXTRA[li])? as usize;
                        let di = dist_huff.decode(&mut bits)? as usize;
                        if di >= DIST_BASE.len() {
                            return None;
                        }
                        let dist = DIST_BASE[di] as usize + bits.read(DIST_EXTRA[di])? as usize;
                        if dist == 0 || dist > out.len() || out.len() + length > max {
                            return None;
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            },
            _ => return None,
        }
        if bfinal != 0 {
            break;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Screen = Screen { cell: (10.0, 20.0), columns: 80, column: 0, below: 24 };

    fn b64(data: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(data)
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0; 4]);
    }

    /// zlib with one uncompressed block.
    fn stored(raw: &[u8]) -> Vec<u8> {
        let len = raw.len() as u16;
        let mut z = vec![0x78, 0x01, 0x01];
        z.extend(len.to_le_bytes());
        z.extend((!len).to_le_bytes());
        z.extend_from_slice(raw);
        z
    }

    fn png(w: u32, h: u32, depth: u8, kind: u8, extra: &[(&[u8; 4], &[u8])], raw: &[u8]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = [w.to_be_bytes(), h.to_be_bytes()].concat();
        ihdr.extend([depth, kind, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        for (kind, data) in extra {
            chunk(&mut out, kind, data);
        }
        chunk(&mut out, b"IDAT", &stored(raw));
        chunk(&mut out, b"IEND", &[]);
        out
    }

    fn shown(order: Option<Order>) -> Show {
        match order {
            Some(Order::Show(show)) => show,
            other => panic!("{other:?}"),
        }
    }

    fn text(b: Option<Vec<u8>>) -> String {
        String::from_utf8(b.unwrap_or_default()).unwrap()
    }

    #[test]
    fn answers_whether_it_supports_the_protocol() {
        let mut d = Decoder::default();
        let (order, reply) = d.kitty(b"i=42,a=q,f=24,s=1,v=1;AAAA");
        assert!(order.is_none());
        assert_eq!(text(reply), "\x1b_Gi=42;OK\x1b\\");
        // `q` silences the good answers, then also the errors.
        assert!(d.kitty(b"i=42,a=q,f=24,s=1,v=1,q=1;AAAA").1.is_none());
        assert!(text(d.kitty(b"i=42,a=q,f=24,s=9,v=9,q=1;AAAA").1).contains("EINVAL"));
        assert!(d.kitty(b"i=42,a=q,f=24,s=9,v=9,q=2;AAAA").1.is_none());
    }

    /// A remote server could name a file of this computer, or a device that never ends.
    #[test]
    fn never_reads_files() {
        let path = b64(b"/dev/zero");
        for medium in ["f", "t", "s"] {
            for action in ["q", "t", "T"] {
                let (order, reply) =
                    Decoder::default().kitty(format!("i=1,a={action},t={medium},f=24,s=1,v=1;{path}").as_bytes());
                assert!(order.is_none());
                assert!(text(reply).contains("ENOTSUP"));
            }
        }
    }

    #[test]
    fn sends_in_pieces_and_places_later() {
        let mut d = Decoder::default();
        let data = b64(&[255, 0, 0, 255, 0, 255, 0, 255]);
        let (a, b) = data.split_at(4);
        // Without `a` it is only stored.
        assert!(matches!(d.kitty(format!("i=7,s=2,v=1,m=1;{a}").as_bytes()), (None, None)));
        let (order, reply) = d.kitty(format!("m=0;{b}").as_bytes());
        assert!(!matches!(order, Some(Order::Show(_))));
        assert_eq!(text(reply), "\x1b_Gi=7;OK\x1b\\");
        let show = shown(d.kitty(b"a=p,i=7,c=4,r=2").0);
        assert_eq!((show.pixels.width, show.pixels.height, show.cols, show.rows), (2, 1, 4, 2));
        assert_eq!(show.pixels.rgba, [255, 0, 0, 255, 0, 255, 0, 255]);
        assert!(text(d.kitty(b"a=p,i=8").1).contains("ENOENT"));
        // Uppercase deletion frees it.
        d.kitty(b"a=d,d=I,i=7");
        assert!(text(d.kitty(b"a=p,i=7").1).contains("ENOENT"));
    }

    #[test]
    fn refuses_impossible_sizes() {
        let mut d = Decoder::default();
        for size in ["s=0,v=0", "s=4294967295,v=4294967295", "s=100000,v=1", "s=4000,v=4000", "s=3,v=1"] {
            let (order, reply) = d.kitty(format!("a=T,i=1,f=32,{size};AAAAAA==").as_bytes());
            assert!(order.is_none(), "{size}");
            assert!(text(reply).contains("EINVAL"), "{size}");
        }
        assert!(decode_png(&png(60_000, 60_000, 8, 6, &[], &[])).is_none());
    }

    #[test]
    fn keeps_what_is_sent_bounded() {
        let mut d = Decoder::default();
        let px = || Arc::new(Pixels { width: 1, height: 1, rgba: vec![0; MAX_STORED / 4] });
        (1..=8).for_each(|id| d.store(id, px()));
        assert_eq!(d.stored.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [5, 6, 7, 8]);

        let mut store = ImageStore::default();
        let tiny = Arc::new(Pixels { width: 1, height: 1, rgba: vec![0; 4] });
        for _ in 0..MAX_IMAGES * 2 {
            let pixels = tiny.clone();
            let show = Show { pixels, kitty: 0, cols: 1, rows: 1, still: false, sixel: false, replaces: false };
            store.place(&show, SCREEN);
        }
        assert_eq!((store.placed.len(), store.bytes), (MAX_IMAGES, MAX_IMAGES * 4));
    }

    #[test]
    fn occupies_cells_below_each_other() {
        let mut store = ImageStore::default();
        let pixels = Arc::new(Pixels { width: 25, height: 40, rgba: vec![9; 25 * 40 * 4] });
        let show =
            |still, sixel| Show { pixels: pixels.clone(), kitty: 3, cols: 0, rows: 0, still, sixel, replaces: false };
        let at = Screen { column: 5, ..SCREEN };
        let out = text(Some(store.place(&show(false, false), at)));
        let uid = store.placed[0].uid;
        let row = |r| format!("\x1b]8;id=mtg{uid}.{r};midterm:g{uid}:{r}:5\x1b\\   ");
        assert_eq!(out, format!("{}\n\r\x1b[5C{}\x1b]8;;\x1b\\", row(0), row(1)));
        assert_eq!(cell_image(&format!("midterm:g{uid}:1:5")), Some((uid, 1, 5)));
        assert!(text(Some(store.place(&show(false, true), at))).ends_with("\r\x1b[5C"));
        assert!(text(Some(store.place(&show(true, false), at))).ends_with("\r\x1b[5C\x1b[1A"));
        // Without moving the cursor it fits in the rows that remain.
        store.place(&show(true, false), Screen { below: 1, ..at });
        let last = store.placed.back().unwrap();
        assert_eq!((last.rows, last.pixels.height), (1.0, 20));
        store.forget(3);
        assert_eq!((store.is_empty(), store.bytes), (true, 0));
        // Block marks are not images, nor the reverse.
        assert_eq!(cell_image("midterm:12:branch"), None);
        assert_eq!(crate::scanner::parse_mark("midterm:g1:2:3"), None);
    }

    #[test]
    fn a_wide_image_shrinks_to_the_pane() {
        let mut store = ImageStore::default();
        let pixels = Arc::new(Pixels { width: 1600, height: 800, rgba: vec![7; 1600 * 800 * 4] });
        let show = Show { pixels, kitty: 0, cols: 0, rows: 0, still: false, sixel: false, replaces: false };
        store.place(&show, SCREEN);
        let p = &store.placed[0];
        assert_eq!((p.cols, p.rows), (80.0, 20.0));
        assert_eq!((p.pixels.width, p.pixels.height, p.pixels.rgba[0]), (800, 400, 7));
    }

    #[test]
    fn reads_every_png_kind() {
        let px = |w, h, depth, kind, extra: &[(&[u8; 4], &[u8])], raw: &[u8]| {
            decode_png(&png(w, h, depth, kind, extra, raw)).unwrap().rgba
        };
        assert_eq!(px(1, 1, 8, 6, &[], &[0, 255, 0, 0, 255]), [255, 0, 0, 255]);
        // Alpha comes out premultiplied.
        assert_eq!(px(1, 1, 8, 6, &[], &[0, 255, 100, 0, 128]), [128, 50, 0, 128]);
        assert_eq!(px(1, 1, 16, 2, &[], &[0, 9, 99, 8, 99, 7, 99]), [9, 8, 7, 255]);
        assert_eq!(px(2, 1, 8, 4, &[], &[0, 5, 255, 6, 255]), [5, 5, 5, 255, 6, 6, 6, 255]);
        assert_eq!(px(3, 1, 1, 0, &[], &[0, 0b1010_0000]), [255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255]);
        let palette: &[u8] = &[1, 2, 3, 4, 5, 6];
        let indexed = px(2, 1, 4, 3, &[(b"PLTE", palette), (b"tRNS", &[255, 0])], &[0, 0x01]);
        assert_eq!(indexed, [1, 2, 3, 255, 0, 0, 0, 0]);
        // "Up" filter: each row adds to the one above.
        assert_eq!(px(1, 2, 8, 0, &[], &[0, 10, 2, 5]), [10, 10, 10, 255, 15, 15, 15, 255]);
    }

    #[test]
    fn inflate_stops_at_the_expected_size() {
        // 1000 zeros compressed with fixed codes (one literal and copies of it).
        let z = [0x78, 0x9c, 0x63, 0x60, 0x18, 0x05, 0xa3, 0x60, 0xa8, 0x03, 0x00];
        assert!(zlib(&z, 10).is_none());
        assert!(zlib(&stored(&[1; 20]), 10).is_none());
        assert_eq!(zlib(&stored(&[1; 20]), 20).unwrap(), [1; 20]);
    }

    #[test]
    fn draws_sixel() {
        let px = decode_sixel(b"\"1;1;3;6#0;2;100;0;0#0!3~-#1;2;0;0;100#1@").unwrap();
        assert_eq!((px.width, px.height), (3, 7));
        assert_eq!(px.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(px.rgba[3 * 6 * 4..], [0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Same pixels again and again, and impossible sizes.
        assert!(decode_sixel(&b"!8192~$".repeat(20_000)).is_none());
        assert!(decode_sixel(&[&b"-".repeat(9000)[..], b"~"].concat()).is_none());
        assert!(decode_sixel(b"!99999999999999~").is_some_and(|p| p.width == MAX_SIDE));
        assert!(decode_sixel(b"").is_none());
    }

    /// A 20×40 image (2×2 cells) among text, as it goes through the reader thread.
    #[test]
    fn stays_with_its_cells() {
        use crate::scanner::Scanner;
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::index::{Column, Line};

        #[derive(Clone, Copy)]
        struct Size(usize, usize);
        impl Dimensions for Size {
            fn total_lines(&self) -> usize {
                self.1
            }
            fn screen_lines(&self) -> usize {
                self.1
            }
            fn columns(&self) -> usize {
                self.0
            }
        }
        let mut term = Term::new(Default::default(), &Size(20, 6), VoidListener);
        let (mut parser, mut images) = (Processor::new(), ImageStore::default());
        let (mut scanner, mut decoder) = (Scanner::default(), Decoder::default());
        let mut write = |term: &mut Term<VoidListener>, images: &mut ImageStore, bytes: &[u8]| {
            let (mut scratch, mut events, mut queue) = (Vec::new(), Vec::new(), Queue::default());
            let out = scanner.filtered(bytes, &mut scratch, &mut events);
            for ev in &events {
                match ev {
                    crate::scanner::ScanEvent::KittyGraphic { data, at } => queue.push(*at, decoder.kitty(data).0),
                    crate::scanner::ScanEvent::Sixel { data, at } => queue.push(*at, decoder.sixel(data)),
                    _ => {},
                }
            }
            let from = queue.write(&mut parser, (term, images), (10.0, 20.0), out, 0..out.len());
            guard::advance(&mut parser, term, &out[from..]);
        };
        let at = |term: &Term<VoidListener>, line: i32, col: usize| cell_of(&term.grid()[Line(line)][Column(col)]);
        let image = format!("\x1b_Ga=T,s=20,v=40;{}\x1b\\", b64(&[9; 20 * 40 * 4]));

        write(&mut term, &mut images, format!("\x1b[31mab{image}cd\r\nend").as_bytes());
        let uid = images.placed[0].uid;
        assert_eq!(at(&term, 0, 1), None);
        assert_eq!(at(&term, 0, 2), Some((uid, 0, 2)));
        assert_eq!(at(&term, 1, 3), Some((uid, 1, 2)));
        assert_eq!(at(&term, 1, 4), None);
        // The text goes on next to the last row, with its color.
        let c = &term.grid()[Line(1)][Column(4)];
        assert_eq!((c.c, c.fg), ('c', Color::Named(NamedColor::Red)));
        assert_eq!(term.grid()[Line(2)][Column(0)].c, 'e');

        // It moves up with the text, and clearing the screen keeps it in the scrollback.
        write(&mut term, &mut images, b"\r\n\r\n\r\n\r\n");
        assert_eq!(at(&term, -1, 2), Some((uid, 0, 2)));
        assert_eq!(at(&term, 0, 2), Some((uid, 1, 2)));
        // An image alone at the bottom is content too: clearing the screen scrolls it away.
        write(&mut term, &mut images, format!("\x1b[2J\x1b[H{image}").as_bytes());
        let other = images.placed[1].uid;
        write(&mut term, &mut images, b"\x1b[2J");
        assert_eq!(at(&term, -2, 0), Some((other, 0, 0)));
        // Without scrollback, what no cell shows is freed.
        term.grid_mut().clear_history();
        write(&mut term, &mut images, format!("\x1b[H{image}").as_bytes());
        images.sweep(&term);
        assert_eq!(images.placed.len(), 1);

        // Inside a synchronized update, it also goes where the text says.
        write(&mut term, &mut images, format!("\x1b[?2026h\x1b[H\x1b[2J\x1b[3;5H{image}\x1b[?2026l").as_bytes());
        let last = images.placed.back().unwrap().uid;
        assert_eq!(at(&term, 2, 4), Some((last, 0, 4)));
        assert_eq!(at(&term, 3, 5), Some((last, 1, 4)));
    }

    /// Nothing that arrives may panic or take long.
    #[test]
    fn survives_garbage() {
        let mut seed = 1u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let good = png(4, 4, 8, 6, &[], &[0; 68]);
        for _ in 0..3000 {
            let mut bad = good.clone();
            for _ in 0..1 + next() % 4 {
                let i = next() % bad.len();
                bad[i] = next() as u8;
            }
            decode_png(&bad);
            let noise: Vec<u8> = (0..next() % 200).map(|_| next() as u8).collect();
            inflate(&noise, 10_000);
            decode_sixel(&noise.iter().map(|b| b"#!$-;0159~?@"[*b as usize % 12]).collect::<Vec<_>>());
            Decoder::default().kitty(&noise);
        }
    }
}
