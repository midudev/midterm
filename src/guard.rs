//! Limits between the ANSI parser and the terminal emulator: a few bytes cannot expand into
//! millions of characters or pile unlimited combining marks onto a single cell.
//!
//! `CSI Ps b` (REP) repeats the last character up to 65535 times from eight bytes, and after a
//! zero-width mark all of them land on the same cell, which is then iterated in full on render,
//! copy, and session save. `CSI Ps Z` with no tabstops scans the whole row just as many times,
//! and a 16 KB hyperlink (OSC 8) carries that size on every cell referencing it.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::cursor_icon::CursorIcon;
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, PrivateMode, Processor, Rgb, ScpCharPath,
    ScpUpdateMode, StandardCharset, StdSyncHandler, TabulationClearMode,
};
use unicode_width::UnicodeWidthChar;

/// Maximum zero-width marks allowed per cell: stacked accents, emoji ZWJ sequences, flags…
/// Unicode's Stream-Safe Text Format (UAX #15) caps consecutive marks at 30.
pub const MAX_ZEROWIDTH: usize = 32;

/// Characters allowed per received byte, on top of `FREE`. Only REP exceeds one, and an entire
/// row of dashes is already ten bytes for hundreds of columns.
const PER_BYTE: usize = 128;
const FREE: usize = 65_536;

/// Maximum length of a hyperlink (OSC 8) and its id. Same limits as VTE (GNOME Terminal):
/// longer ones fall back to plain text.
const MAX_URI: usize = 2083;
const MAX_LINK_ID: usize = 250;

/// Window title limit. `CSI 22 t` stores up to 4096 copies.
const MAX_TITLE: usize = 1024;

/// `parser.advance` with guard limits applied.
pub fn advance<T: EventListener>(parser: &mut Processor<StdSyncHandler>, term: &mut Term<T>, bytes: &[u8]) {
    let budget = budget(bytes.len() + parser.sync_bytes_count());
    parser.advance(&mut Guard { term, budget }, bytes);
}

/// `parser.stop_sync` with guard limits applied.
pub fn stop_sync<T: EventListener>(parser: &mut Processor<StdSyncHandler>, term: &mut Term<T>) {
    let budget = budget(parser.sync_bytes_count());
    parser.stop_sync(&mut Guard { term, budget });
}

fn budget(bytes: usize) -> usize {
    bytes.saturating_mul(PER_BYTE).saturating_add(FREE)
}

struct Guard<'a, T: EventListener> {
    term: &'a mut Term<T>,
    /// Remaining characters allowed to be written in this batch.
    budget: usize,
}

impl<T: EventListener> Guard<'_, T> {
    /// True if `c` is a zero-width mark and the target cell already holds the maximum allowed.
    /// Uses the same cell lookup as `Term::input`.
    #[inline(never)]
    fn refuses(&self, c: char) -> bool {
        let grid = self.term.grid();
        let cursor = &grid.cursor;
        let mut column = cursor.point.column;
        if !cursor.input_needs_wrap {
            column.0 = column.0.saturating_sub(1);
        }
        let row = &grid[cursor.point.line];
        if row[column].flags.contains(Flags::WIDE_CHAR_SPACER) {
            column.0 = column.0.saturating_sub(1);
        }
        row[column].zerowidth().is_some_and(|z| z.len() >= MAX_ZEROWIDTH) && c.width() == Some(0)
    }
}

/// Forwards each call verbatim to the emulator. `Handler` methods have empty default bodies, so
/// any method missing here would be silently dropped (guarded by `everything_reaches_the_terminal`).
macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        $(
            #[inline]
            fn $name(&mut self, $($arg: $ty),*) {
                Handler::$name(&mut *self.term, $($arg),*)
            }
        )*
    };
}

impl<T: EventListener> Handler for Guard<'_, T> {
    #[inline]
    fn input(&mut self, c: char) {
        if self.budget == 0 {
            return;
        }
        self.budget -= 1;
        // Below U+0300 there are no combining marks: plain text pays no extra cost.
        if c >= '\u{300}' && self.refuses(c) {
            return;
        }
        self.term.input(c);
    }

    /// Moves backward one tabstop at a time, stopping once the cursor stops moving.
    fn move_backward_tabs(&mut self, n: u16) {
        for _ in 0..n {
            let before = self.term.grid().cursor.point.column;
            self.term.move_backward_tabs(1);
            if self.term.grid().cursor.point.column == before {
                break;
            }
        }
    }

    fn set_hyperlink(&mut self, link: Option<Hyperlink>) {
        self.term.set_hyperlink(
            link.filter(|l| l.uri.len() <= MAX_URI && l.id.as_ref().is_none_or(|i| i.len() <= MAX_LINK_ID)),
        );
    }

    fn set_title(&mut self, title: Option<String>) {
        self.term.set_title(title.map(|mut t| {
            let end = (0..=MAX_TITLE.min(t.len())).rev().find(|&i| t.is_char_boundary(i));
            t.truncate(end.unwrap_or(0));
            t
        }));
    }

    forward! {
        set_cursor_style(style: Option<CursorStyle>);
        set_cursor_shape(shape: CursorShape);
        goto(line: i32, col: usize);
        goto_line(line: i32);
        goto_col(col: usize);
        insert_blank(n: usize);
        move_up(n: usize);
        move_down(n: usize);
        identify_terminal(intermediate: Option<char>);
        device_status(n: usize);
        move_forward(n: usize);
        move_backward(n: usize);
        move_down_and_cr(n: usize);
        move_up_and_cr(n: usize);
        put_tab(n: u16);
        backspace();
        carriage_return();
        linefeed();
        bell();
        substitute();
        newline();
        set_horizontal_tabstop();
        scroll_up(n: usize);
        scroll_down(n: usize);
        insert_blank_lines(n: usize);
        delete_lines(n: usize);
        erase_chars(n: usize);
        delete_chars(n: usize);
        move_forward_tabs(n: u16);
        save_cursor_position();
        restore_cursor_position();
        clear_line(mode: LineClearMode);
        clear_screen(mode: ClearMode);
        clear_tabs(mode: TabulationClearMode);
        set_tabs(interval: u16);
        reset_state();
        reverse_index();
        terminal_attribute(attr: Attr);
        set_mode(mode: Mode);
        unset_mode(mode: Mode);
        report_mode(mode: Mode);
        set_private_mode(mode: PrivateMode);
        unset_private_mode(mode: PrivateMode);
        report_private_mode(mode: PrivateMode);
        set_scrolling_region(top: usize, bottom: Option<usize>);
        set_keypad_application_mode();
        unset_keypad_application_mode();
        set_active_charset(index: CharsetIndex);
        configure_charset(index: CharsetIndex, charset: StandardCharset);
        set_color(index: usize, color: Rgb);
        dynamic_color_sequence(prefix: String, index: usize, terminator: &str);
        reset_color(index: usize);
        clipboard_store(clipboard: u8, data: &[u8]);
        clipboard_load(clipboard: u8, terminator: &str);
        decaln();
        push_title();
        pop_title();
        text_area_size_pixels();
        text_area_size_chars();
        set_mouse_cursor_icon(icon: CursorIcon);
        report_keyboard_mode();
        push_keyboard_mode(mode: KeyboardModes);
        pop_keyboard_modes(n: u16);
        set_keyboard_mode(mode: KeyboardModes, behavior: KeyboardModesApplyBehavior);
        set_modify_other_keys(mode: ModifyOtherKeys);
        report_modify_other_keys();
        set_scp(path: ScpCharPath, update: ScpUpdateMode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::Dims;
    use alacritty_terminal::event::Event;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::{Config, Osc52};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Log(Rc<RefCell<Vec<String>>>);

    impl EventListener for Log {
        fn send_event(&self, event: Event) {
            self.0.borrow_mut().push(format!("{event:?}"));
        }
    }

    const DIMS: Dims = Dims { cols: 20, rows: 6 };

    fn config() -> Config {
        Config { scrolling_history: 50, osc52: Osc52::CopyPaste, kitty_keyboard: true, ..Config::default() }
    }

    /// Full observable emulator state after feeding `chunks`, with or without guard limits.
    fn state(guarded: bool, chunks: &[&[u8]]) -> String {
        let log = Log::default();
        let mut term = Term::new(config(), &DIMS, log.clone());
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        for bytes in chunks {
            if guarded {
                advance(&mut parser, &mut term, bytes);
            } else {
                parser.advance(&mut term, bytes);
            }
        }
        if guarded {
            stop_sync(&mut parser, &mut term);
        } else {
            parser.stop_sync(&mut term);
        }
        let colors: Vec<_> = (0..269).filter_map(|i| term.colors()[i].map(|c| (i, c))).collect();
        let (mode, style) = (term.mode(), term.cursor_style());
        format!("{:?}\n{mode:?} {style:?} {colors:?}\n{:?}", term.grid(), log.0.borrow())
    }

    /// One sequence per `Handler` method. If any is not forwarded, the two screens diverge.
    #[test]
    fn everything_reaches_the_terminal() {
        let before = b"\x1b]2;uno\x07\x1b[22t\x1b]2;dos\x07uno dos\r\ntres\tcuatro\r\ncinco \x1b[31mseis\x1b[m\x1b7\r\nsiete\x1b[3;5H";
        // Exposes state not visible in the grid: tabstops, saved cursor, charset…
        let after = b"q\tr\x1b[1G\tt\x1b[1Gjq\x0eq\x1b[?u\x1b[6n\x1b8s\n\n\n\nz";
        let seqs: &[&str] = &[
            "x",
            "\x08",
            "\t",
            "\r",
            "\n",
            "\x07",
            "\x1a",
            "\x0e",
            "\x0f",
            "\x1bD",
            "\x1bE",
            "\x1bH",
            "\x1bM",
            "\x1bZ",
            "\x1bc",
            "\x1b7",
            "\x1b8",
            "\x1b#8",
            "\x1b=",
            "\x1b>",
            "\x1b(0",
            "\x1b)0",
            "\x1b(B",
            "\x1b[2@",
            "\x1b[A",
            "\x1b[B",
            "\x1b[2C",
            "\x1b[2D",
            "\x1b[E",
            "\x1b[F",
            "\x1b[7G",
            "\x1b[2d",
            "\x1b[2;2H",
            "\x1b[2I",
            "\x1b[2Z",
            "\x1b[3g\x1b[?5W",
            "\x1b[g",
            "\x1b[3g",
            "\x1b[J",
            "\x1b[1J",
            "\x1b[2J",
            "\x1b[3J",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[2K",
            "\x1b[L",
            "\x1b[M",
            "\x1b[2P",
            "\x1b[5X",
            "\x1b[S",
            "\x1b[T",
            "\x1b[s",
            "\x1b[u",
            "\x1b[1;4r",
            "\x1b[c",
            "\x1b[>c",
            "\x1b[5n",
            "\x1b[6n",
            "\x1b[4h",
            "\x1b[4h\x1b[4l",
            "\x1b[20h",
            "\x1b[4$p",
            "\x1b[?25l",
            "\x1b[?25l\x1b[?25h",
            "\x1b[?1049h",
            "\x1b[?2004h",
            "\x1b[?2004$p",
            "\x1b[1;3;4;9;38;5;200;48;2;1;2;3m",
            "\x1b[58:2::9:8:7;4:3m",
            "\x1b[3 q",
            "\x1b[0 q",
            "\x1b[14t",
            "\x1b[18t",
            "\x1b[22t\x1b]2;tres\x07\x1b[23t",
            "\x1b[23t",
            "\x1b[?u",
            "\x1b[=5u",
            "\x1b[=5;2u",
            "\x1b[>1u",
            "\x1b[>1u\x1b[<u",
            "\x1b[>4;2m",
            "\x1b[?4m",
            "\x1b[1;2 k",
            "x\x1b[5b",
            "\x1b]2;nuevo\x07",
            "\x1b]0;otro\x1b\\",
            "\x1b]4;5;#010203\x07",
            "\x1b]4;5;?\x07",
            "\x1b]4;5;#010203\x07\x1b]104;5\x07",
            "\x1b]104\x07",
            "\x1b]10;#0a0b0c\x07",
            "\x1b]11;?\x1b\\",
            "\x1b]11;#010101\x07\x1b]111\x07",
            "\x1b]8;id=a;https://midu.dev\x1b\\enlace\x1b]8;;\x1b\\",
            "\x1b]22;pointer\x07",
            "\x1b]50;CursorShape=1\x07",
            "\x1b]52;c;aG9sYQ==\x07",
            "\x1b]52;c;?\x07",
            "\x1b[?2026hdentro\x1b[?2026l",
            "\x1b[?2026hsin cerrar",
            "e\u{301}",
            "漢字",
            "👨\u{200d}👩\u{200d}👧",
            "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
            "z\u{316}\u{317}\u{318}\u{319}\u{300}\u{301}\u{302}\u{303}\u{304}\u{305}",
            "\u{301}",
        ];
        for seq in seqs {
            let chunks = [before.as_slice(), seq.as_bytes(), after.as_slice()];
            assert_eq!(state(true, &chunks), state(false, &chunks), "{seq:?}");
        }
        // And all of them back-to-back, in chunks that split escape sequences.
        let all = seqs.concat().into_bytes();
        for size in [1, 7, 4096] {
            let chunks: Vec<&[u8]> = all.chunks(size).collect();
            assert_eq!(state(true, &chunks), state(false, &chunks), "{size}");
        }
    }

    fn zerowidth(term: &Term<Log>, line: i32, col: usize) -> Vec<char> {
        term.grid()[Line(line)][Column(col)].zerowidth().unwrap_or_default().to_vec()
    }

    fn run(chunks: &[&[u8]]) -> Term<Log> {
        let mut term = Term::new(config(), &DIMS, Log::default());
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        for bytes in chunks {
            advance(&mut parser, &mut term, bytes);
        }
        term
    }

    /// The scanner writes this when a command ends (`KEYBOARD_RESET`).
    #[test]
    fn a_finished_command_leaves_no_keyboard_mode() {
        use alacritty_terminal::term::TermMode;
        for set in ["\x1b[>1u", "\x1b[>1u\x1b[>31u", "\x1b[=5u", "\x1b[>1u\x1b[=3;2u"] {
            assert!(run(&[set.as_bytes()]).mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL), "{set:?}");
            let term = run(&[set.as_bytes(), b"\x1b[<99u\x1b[=0u"]);
            assert!(!term.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL), "{set:?}");
        }
    }

    #[test]
    fn a_cell_keeps_a_bounded_number_of_marks() {
        // Repeated via REP, typed directly, and returning to the same cell from another.
        let typed = format!("a{}", "\u{301}".repeat(500));
        let back = "\x1b[1;2H\u{302}".repeat(500);
        for bytes in ["a\u{301}\x1b[65535b", &typed, &format!("a{back}")] {
            assert_eq!(zerowidth(&run(&[bytes.as_bytes()]), 0, 0).len(), MAX_ZEROWIDTH);
        }
        // After a wide character and at the last column, where cell addressing changes.
        let wide = run(&["漢\u{301}\x1b[999b".as_bytes()]);
        assert_eq!((zerowidth(&wide, 0, 0).len(), zerowidth(&wide, 0, 1).len()), (MAX_ZEROWIDTH, 0));
        let last = run(&["\x1b[1;20Ha\u{301}\x1b[999bb".as_bytes()]);
        assert_eq!(zerowidth(&last, 0, 19).len(), MAX_ZEROWIDTH);
        assert_eq!(last.grid()[Line(1)][Column(0)].c, 'b');
        // Once one character is full, the next still accepts its own marks.
        let next = run(&["a\u{301}\x1b[999bo\u{308}".as_bytes()]);
        assert_eq!(zerowidth(&next, 0, 1), ['\u{308}']);
    }

    /// A few KB cannot keep the reader (which holds the pane lock) busy for more than a moment.
    #[test]
    fn few_bytes_cannot_keep_the_reader_busy() {
        const WIDE: Dims = Dims { cols: 400, rows: 6 };
        let feed = |bytes: String| {
            let mut term = Term::new(config(), &WIDE, Log::default());
            let mut parser: Processor<StdSyncHandler> = Processor::new();
            let start = std::time::Instant::now();
            advance(&mut parser, &mut term, bytes.as_bytes());
            assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
            term
        };
        // Without tabstops, each one scans the whole row. Without the limit it takes almost a minute in debug.
        let term = feed(format!("\x1b[3g\x1b[999C{}", "\x1b[65535Z".repeat(200)));
        assert_eq!(term.grid().cursor.point.column, 399);
        let term = feed(format!("a{}{}", "\u{301}".repeat(MAX_ZEROWIDTH), "\x1b[65535b".repeat(100)));
        assert_eq!(zerowidth(&term, 0, 0).len(), MAX_ZEROWIDTH);
        // With tabstops, moves back the requested count.
        assert_eq!(feed("\x1b[1;30H\x1b[2Z".into()).grid().cursor.point.column, 16);
    }

    #[test]
    fn links_and_titles_have_a_size() {
        let link = |id: usize, uri: usize| {
            let text = format!("\x1b]8;id={};http://{}\x1b\\x", "i".repeat(id), "a".repeat(uri - 7));
            run(&[text.as_bytes()]).grid()[Line(0)][Column(0)].hyperlink().is_some()
        };
        assert!(link(MAX_LINK_ID, MAX_URI));
        assert!(!link(MAX_LINK_ID + 1, 20) && !link(1, MAX_URI + 1));
        let log = Log::default();
        let mut term = Term::new(config(), &DIMS, log.clone());
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        advance(&mut parser, &mut term, format!("\x1b]2;{}\x07", "ñ".repeat(5000)).as_bytes());
        assert!(log.0.borrow().iter().all(|e| e.len() < MAX_TITLE + 50), "{}", log.0.borrow().len());
    }

    #[test]
    fn repeats_cannot_outgrow_the_bytes_that_ask_for_them() {
        let config = Config { scrolling_history: 1_000_000, ..config() };
        let mut term = Term::new(config, &DIMS, Log::default());
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let bytes = format!("a{}", "\x1b[65535b".repeat(100));
        advance(&mut parser, &mut term, bytes.as_bytes());
        // Six and a half million characters requested from 800 bytes.
        assert!(term.grid().history_size() * DIMS.cols <= budget(bytes.len()));
        // A full screen of repeated rows, as ncurses draws them, completes intact. And text
        // arriving inside a synchronized update does not run out of budget from arriving all at once.
        let row = "-\x1b[19b";
        let term = run(&[row.repeat(6).as_bytes()]);
        assert!((0..6).all(|l| (0..20).all(|c| term.grid()[Line(l)][Column(c)].c == '-')));
        let text = "x".repeat(200_000);
        let chunks: Vec<&[u8]> =
            std::iter::once(b"\x1b[?2026h".as_slice()).chain(text.as_bytes().chunks(50_000)).collect();
        let end = [chunks, vec![b"\x1b[2J\x1b[Hfin\x1b[?2026l".as_slice()]].concat();
        assert_eq!(state(true, &end), state(false, &end));
    }
}
