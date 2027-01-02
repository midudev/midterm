//! Programming font ligature sequence matcher (longest-match first, 2–4 ASCII operator chars).
//! Actual shaping and rasterization happen in the platform font engine (`font::Fonts::rasterize_ligature`)
//! so ligatures only draw when the active font genuinely defines them (e.g. JetBrains Mono,
//! Fira Code, Cascadia Code, Monaspace, Iosevka) and `config.ligatures` is enabled (true by default).

/// Fast check for whether `c` can begin any supported programming ligature.
#[inline]
pub fn is_starter(c: char) -> bool {
    matches!(
        c,
        '-' | '=' | '!' | '<' | '>' | ':' | '&' | '|' | '+' | '*' | '/' | '.' | '?' | '~' | '#' | '$' | '^' | '%'
    )
}

/// Returns the length (2..=4) of the longest programming ligature prefix in `slice`, or `0`.
pub fn match_len(slice: &[char]) -> usize {
    if slice.len() < 2 || !is_starter(slice[0]) {
        return 0;
    }
    let max = slice.len().min(4);
    for len in (2..=max).rev() {
        let mut buf = [0u8; 4];
        let mut ascii = true;
        for (i, &c) in slice[..len].iter().enumerate() {
            if c.is_ascii() {
                buf[i] = c as u8;
            } else {
                ascii = false;
                break;
            }
        }
        if ascii {
            if let Ok(s) = std::str::from_utf8(&buf[..len]) {
                if is_ligature(s) {
                    return len;
                }
            }
        }
    }
    0
}

fn is_ligature(s: &str) -> bool {
    matches!(
        s,
        // 4-char ligatures
        "<!--" | "<-->" | "<==>" | "====" | "----" | "////" | "::==" | "<||>" | "||=>"
        // 3-char ligatures
        | "===" | "!==" | "==>" | "<==" | "<=>" | "<->" | "-->" | "<--" | "->-" | "-<-"
        | "<<<" | ">>>" | "<<=" | ">>=" | "..." | "..=" | "..<" | "??=" | "&&&" | "|||"
        | "/**" | "**/" | "///" | ":-:" | ":::" | "::<" | "::=" | "<|>" | "<~>"
        | "~~>" | "<~~" | "<*>" | "<$>" | "<+>" | "|->" | "<-|" | "=<<"
        // 2-char ligatures
        | "->" | "<-" | "=>" | "<=" | ">=" | "!=" | "==" | "::" | "&&" | "||" | "|>" | "<|"
        | ">>" | "<<" | "++" | "--" | "**" | "//" | "/*" | "*/" | ".." | "?:" | "?." | "??"
        | ":=" | "|=" | "&=" | "+=" | "-=" | "*=" | "/=" | "%=" | "~=" | "~~" | "<>" | "=~"
        | "!~" | "~>" | "<~" | "=<" | ":>" | "<:" | "#!" | "##" | "!!" | "^^"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_longest_ligatures() {
        let cs = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(match_len(&cs("!== x")), 3);
        assert_eq!(match_len(&cs("== x")), 2);
        assert_eq!(match_len(&cs("<!-- hi")), 4);
        assert_eq!(match_len(&cs("-> foo")), 2);
        assert_eq!(match_len(&cs("=> bar")), 2);
        assert_eq!(match_len(&cs("abc")), 0);
        assert_eq!(match_len(&cs("-a")), 0);
    }
}
