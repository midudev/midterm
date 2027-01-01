//! Logos de los agentes y familias de modelos, respaldados por el rasterizador SVG de `midterm-icons`.

use crate::agents::Agent;
use midterm_icons::logos::*;
pub use midterm_icons::logos::{rasterize, svg, Logo};

pub fn of(agent: Agent) -> &'static Logo {
    match agent {
        Agent::Claude => &CLAUDE_LOGO,
        Agent::Codex => &CODEX_LOGO,
        Agent::Antigravity => &ANTIGRAVITY_LOGO,
        Agent::Gemini => &GEMINI_LOGO,
        Agent::Copilot => &COPILOT_LOGO,
        Agent::OpenCode => &OPENCODE_LOGO,
        Agent::Amp => &AMP_LOGO,
        Agent::Grok => &GROK_LOGO,
        Agent::Qwen => &QWEN_LOGO,
        Agent::Kiro => &KIRO_LOGO,
        Agent::Vibe => &MISTRAL_LOGO,
        Agent::Goose => &GOOSE_LOGO,
        Agent::Cline => &CLINE_LOGO,
        Agent::Kimi => &KIMI_LOGO,
        Agent::Junie => &JUNIE_LOGO,
        Agent::Kilo => &KILO_LOGO,
        Agent::MiniMax => &MINIMAX_LOGO,
        Agent::Pi => &PI_LOGO,
        Agent::Hermes => &HERMES_LOGO,
        Agent::OpenClaw => &OPENCLAW_LOGO,
    }
}

pub fn of_family(family: crate::stats::summary::Family) -> Option<&'static Logo> {
    use crate::stats::summary::Family;
    Some(match family {
        Family::Anthropic => &CLAUDE_LOGO,
        Family::OpenAi => &CODEX_LOGO,
        Family::Google => &GEMINI_LOGO,
        Family::Xai => &GROK_LOGO,
        Family::DeepSeek => &DEEPSEEK_LOGO,
        Family::Qwen => &QWEN_LOGO,
        Family::Mistral => &MISTRAL_LOGO,
        Family::Moonshot => &KIMI_LOGO,
        Family::Meta => &META_LOGO,
        Family::MiniMax => &MINIMAX_LOGO,
        Family::Other => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_has_a_logo() {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(6);
        std::thread::scope(|scope| {
            for batch in Agent::ALL.chunks(Agent::ALL.len().div_ceil(threads)) {
                scope.spawn(move || {
                    for &agent in batch {
                        let art = rasterize(of(agent), 24);
                        let ink = art.ink.as_ref().map_or(0, |v| v.iter().filter(|&&a| a > 128).count());
                        let color = art
                            .color
                            .as_ref()
                            .map_or(0, |v| v.as_chunks::<4>().0.iter().filter(|px| px[3] > 128).count());
                        let total = ink + color;
                        // Se ve, pero no es un cuadrado lleno (salvo los logos que lo son de por sí).
                        assert!(total > 32 && total < 24 * 24 - 32, "{agent:?}: {total}");
                        match agent {
                            Agent::Codex => assert!(art.color.is_none()),
                            Agent::Claude => assert!(art.ink.is_none()),
                            Agent::Kimi => assert!(ink > 0 && color > 0),
                            Agent::MiniMax => check_minimax_gradient(art.color.as_deref().unwrap()),
                            Agent::Antigravity => check_colored_arch(art.color.as_deref().unwrap()),
                            _ => {},
                        }
                    }
                });
            }
        });
    }

    /// Rosa a la izquierda y naranja a la derecha, en los trazos verticales de cada extremo.
    fn check_minimax_gradient(art: &[u8]) {
        let px = |x: usize, y: usize| &art[(y * 24 + x) * 4..][..4];
        let (left, right) = (px(3, 11), px(23, 11));
        assert!(left[3] == 255 && right[3] == 255, "{left:?} {right:?}");
        // Rosa: más azul que verde; naranja: más verde que azul.
        assert!(left[2] > left[1] && right[1] > right[2], "{left:?} {right:?}");
    }

    fn check_colored_arch(art: &[u8]) {
        let px = |x: usize, y: usize| &art[(y * 24 + x) * 4..][..4];
        // Dentro del arco, opaco; debajo de él y en las esquinas, nada.
        for (x, y) in [(12, 2), (12, 8), (3, 20), (21, 20)] {
            assert_eq!(px(x, y)[3], 255, "{x} {y}");
        }
        assert_eq!(px(12, 21)[3], 0);
        assert_eq!(px(1, 2)[3], 0);
        // Premultiplicado: ningún canal pasa del alfa.
        assert!(art.as_chunks::<4>().0.iter().all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        // Cálido arriba (amarillo, naranja) y azul en las patas.
        let (top, l, r) = (px(12, 2), px(3, 20), px(21, 20));
        assert!(top[0] > top[2] && l[2] > l[0] && r[2] > r[0], "{top:?} {l:?} {r:?}");
    }

    #[test]
    fn every_model_family_logo_rasterizes() {
        use crate::stats::summary::Family;
        for f in Family::ALL {
            let Some(l) = of_family(f) else {
                assert_eq!(f, Family::Other);
                continue;
            };
            let art = rasterize(l, 24);
            let ink = art.ink.as_ref().map_or(0, |v| v.iter().filter(|&&a| a > 128).count());
            let color = art.color.as_ref().map_or(0, |v| v.as_chunks::<4>().0.iter().filter(|px| px[3] > 128).count());
            let total = ink + color;
            assert!(total > 32 && total < 24 * 24 - 32, "{f:?}: {total}");
        }
    }
}
