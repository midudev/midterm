//! Is there a question on screen? For agents that do not report their state (`OSC 7501`):
//! without this, a message sent from mobile while opencode or Kimi is asking for permission
//! would answer it with its Enter.
//!
//! This is a heuristic based on what is visible, so the caller lets the user insist (see
//! `App::prompt_agent`).

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::Term;

/// Non-empty rows inspected from the bottom up: the permission prompt appears at the end, with help below it.
const ROWS: usize = 16;
/// Distance between the first and last option of the same menu.
const MENU: usize = 8;
/// A `[y/n]` higher up has already been answered.
const INLINE: usize = 4;
/// Anything longer is a sentence, not an option.
const OPTION_LEN: usize = 90;

const YES: [&str; 15] = [
    "yes",
    "allow",
    "always",
    "approve",
    "accept",
    "confirm",
    "proceed",
    "run",
    "trust",
    "apply",
    "sí",
    "permitir",
    "aprobar",
    "aceptar",
    "confirmar",
];
const NO: [&str; 12] =
    ["no", "reject", "deny", "don't", "don’t", "cancel", "decline", "skip", "exit", "rechazar", "denegar", "cancelar"];

pub fn on_screen<T>(term: &Term<T>) -> bool {
    question(&crate::blocks::rows_text(term, 0, term.screen_lines() as i32 - 1))
}

/// A menu with an accepting option and a rejecting option, or a `[y/n]` at the end.
fn question(screen: &str) -> bool {
    let rows: Vec<&str> = screen.lines().rev().filter(|l| !l.trim().is_empty()).take(ROWS).collect();
    if rows.iter().take(INLINE).any(|l| inline(l)) {
        return true;
    }
    let (mut yes, mut no, mut marks) = (None, None, None);
    for (i, row) in rows.iter().enumerate() {
        let options = || row.split("  ").flat_map(|c| c.split(['│', '┃', '║', '|'])).filter_map(option);
        // Buttons on the same row.
        if options().any(|o| o.yes) && options().any(|o| !o.yes) {
            return true;
        }
        for o in options() {
            *(if o.yes { &mut yes } else { &mut no }) = Some(i);
            if o.marked {
                marks = Some(i);
            }
        }
        if [yes, no, marks].iter().all(|at| at.is_some_and(|at| i - at < MENU)) {
            return true;
        }
    }
    false
}

struct Choice {
    yes: bool,
    /// Has a number or selection marker: without any in the whole menu, it may just be prose.
    marked: bool,
}

/// Parses `❯ 1. Yes, allow once`, `○ Deny`, `Reject`…
fn option(cell: &str) -> Option<Choice> {
    let cell = cell.trim();
    let text = cell.trim_start_matches(|c: char| "❯›>▶▸→●○◉◯◆◇ ".contains(c));
    let digits = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let (text, number) = match digits.strip_prefix(['.', ')']) {
        Some(rest) if digits.len() < text.len() => (rest.trim_start(), true),
        _ => (text, false),
    };
    if text.chars().nth(OPTION_LEN).is_some() {
        return None;
    }
    let word = text.split(|c: char| !(c.is_alphabetic() || "'’".contains(c))).next()?.to_lowercase();
    let yes = YES.contains(&word.as_str());
    (yes || NO.contains(&word.as_str())).then(|| Choice { yes, marked: number || !cell.starts_with(text) })
}

/// `[y/n]`, `(Y/n/t)`, `(yes/no)`…
fn inline(row: &str) -> bool {
    row.split(['[', '(']).skip(1).any(|rest| {
        let Some((choices, _)) = rest.split_once([']', ')']) else { return false };
        let choices = choices.to_lowercase();
        let has = |a: &str, b: &str| choices.split('/').any(|c| c.trim() == a || c.trim() == b);
        has("y", "yes") && has("n", "no")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_requests_are_recognized() {
        for screen in [
            // opencode: buttons, with a sidebar.
            "  △ Permission required\n\n  $ rm -rf build\n\n   Allow once   Always allow   Reject        ctrl+f fullscreen\n",
            // Kimi: only the selected option has a marker.
            "│ Shell is requesting approval\n│ → Approve once\n│   Approve for this session\n│   Reject\n│   Reject with feedback\n",
            // Gemini and Qwen.
            "│ Allow execution of: 'rm'?   │\n│ ● 1. Yes, allow once        │\n│   2. Yes, allow always      │\n│   3. No, suggest changes (esc) │\n╰─────╯\n",
            // Copilot, with help below.
            "Do you want to run this command?\n❯ 1. Yes\n  2. Yes, and don't ask again for `git push`\n  3. No, and tell Copilot what to do differently (Esc)\n\n↑↓ to navigate · Enter to select\n",
            // Goose and Kiro.
            "◆  Do you approve?\n│  ● Allow\n│  ○ Always Allow\n│  ○ Deny\n└\n",
            "Allow this action? Use 't' to trust this tool for the session. [y/n/t]:\n\n> \n",
            "¿Continuar? (yes/no)",
        ] {
            assert!(question(screen), "{screen}");
        }
    }

    #[test]
    fn ordinary_screens_are_not_questions() {
        for screen in [
            "",
            // Agent input field, with a reply above.
            "He cambiado el botón.\n\nNo he tocado los tests.\n\n┃ Escribe un mensaje…\n┃\n  build  claude-opus  ctrl+p commands\n",
            "Yes, that works.\nNo changes were needed in the parser.\n> \n",
            "1. Run the tests\n2. Commit the result\n\n> \n",
            "- Yes: se guarda\n- Nothing else\n",
            "Los permisos [rw] (n/a) y/o nada\n> ",
            // Answered a while ago.
            "Allow? [y/n] y\nuno\ndos\ntres\ncuatro\n> \n",
        ] {
            assert!(!question(screen), "{screen}");
        }
    }
}
