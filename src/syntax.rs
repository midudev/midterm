//! Resaltado de sintaxis respaldado por `midterm-syntax`, convertido al tipo `Color` de la app.

pub use midterm_syntax::{advance, detect, highlight, Lang, Tok, NORMAL, PLAIN};

const _: () = {
    assert!(midterm_syntax::REGULAR == crate::font::REGULAR);
    assert!(midterm_syntax::BOLD == crate::font::BOLD);
    assert!(midterm_syntax::ITALIC == crate::font::ITALIC);
};

pub fn paint(lang: &Lang, tok: Tok, dark: bool) -> (crate::config::Color, u8) {
    let (v, style) = midterm_syntax::paint_rgb(lang, tok, dark);
    (crate::config::Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8), style)
}
