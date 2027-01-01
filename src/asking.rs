//! ¿Hay una pregunta en pantalla? Para los agentes que no cuentan su estado (`OSC 7501`): sin esto,
//! un mensaje mandado desde el móvil mientras opencode o Kimi piden un permiso lo contestaría con
//! su Enter.
//!
//! Es una suposición a partir de lo que se ve, así que quien pregunta deja insistir (ver
//! `App::prompt_agent`).

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::Term;

/// Filas con texto que se miran, desde abajo: el permiso sale al final, con su ayuda debajo.
const ROWS: usize = 16;
/// Entre la primera y la última opción de un mismo menú.
const MENU: usize = 8;
/// Un `[y/n]` más arriba ya está contestado.
const INLINE: usize = 4;
/// Más largo es una frase, no una opción.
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

/// Un menú con una opción que acepta y otra que rechaza, o un `[y/n]` al final.
fn question(screen: &str) -> bool {
    let rows: Vec<&str> = screen.lines().rev().filter(|l| !l.trim().is_empty()).take(ROWS).collect();
    if rows.iter().take(INLINE).any(|l| inline(l)) {
        return true;
    }
    let (mut yes, mut no, mut marks) = (None, None, None);
    for (i, row) in rows.iter().enumerate() {
        let options = || row.split("  ").flat_map(|c| c.split(['│', '┃', '║', '|'])).filter_map(option);
        // Botones en una misma fila.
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
    /// Lleva número o el señalador de la elegida: sin ninguno en todo el menú, puede ser texto.
    marked: bool,
}

/// Lee `❯ 1. Yes, allow once`, `○ Deny`, `Reject`…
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
            // opencode: botones, con una barra lateral.
            "  △ Permission required\n\n  $ rm -rf build\n\n   Allow once   Always allow   Reject        ctrl+f fullscreen\n",
            // Kimi: solo la elegida lleva señal.
            "│ Shell is requesting approval\n│ → Approve once\n│   Approve for this session\n│   Reject\n│   Reject with feedback\n",
            // Gemini y Qwen.
            "│ Allow execution of: 'rm'?   │\n│ ● 1. Yes, allow once        │\n│   2. Yes, allow always      │\n│   3. No, suggest changes (esc) │\n╰─────╯\n",
            // Copilot, con la ayuda debajo.
            "Do you want to run this command?\n❯ 1. Yes\n  2. Yes, and don't ask again for `git push`\n  3. No, and tell Copilot what to do differently (Esc)\n\n↑↓ to navigate · Enter to select\n",
            // Goose y Kiro.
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
            // El campo del agente, con una respuesta encima.
            "He cambiado el botón.\n\nNo he tocado los tests.\n\n┃ Escribe un mensaje…\n┃\n  build  claude-opus  ctrl+p commands\n",
            "Yes, that works.\nNo changes were needed in the parser.\n> \n",
            "1. Run the tests\n2. Commit the result\n\n> \n",
            "- Yes: se guarda\n- Nothing else\n",
            "Los permisos [rw] (n/a) y/o nada\n> ",
            // Contestada hace rato.
            "Allow? [y/n] y\nuno\ndos\ntres\ncuatro\n> \n",
        ] {
            assert!(!question(screen), "{screen}");
        }
    }
}
