//! Logos de los agentes (Claude Code, Codex, Antigravity…) que salen en su pestaña. Son los
//! trazados SVG oficiales en una caja de 24×24 (los de lobe-icons), rellenados aquí mismo con
//! antialiasing para no añadir dependencias: un lector de `d` (M L H V C S Q T A Z), un relleno
//! por barrido con subfilas, degradados lineales y desenfoque gaussiano (el de Antigravity).
//!
//! Cada logo da hasta dos mapas: la tinta, un alfa que se tiñe con el color del título (los
//! logos monocromos, que así siguen al tema), y el color, RGBA premultiplicado.

use crate::agents::Agent;

/// Cómo se pinta una capa.
#[derive(Clone, Copy)]
pub(crate) enum Paint {
    /// Color del título de la pestaña.
    Ink,
    /// Color fijo (0xRRGGBB).
    Solid(u32),
    /// Un color que se desvanece de `from` (opaco) hacia `to`; en `fade` (de 0 a 1 sobre el
    /// recorrido) ya es transparente.
    Fade { from: (f32, f32), to: (f32, f32), color: u32, fade: f32 },
}

#[derive(Clone, Copy)]
pub(crate) struct Layer {
    d: &'static str,
    evenodd: bool,
    paint: Paint,
    /// Desviación del desenfoque gaussiano, en unidades de la caja.
    blur: f32,
}

pub struct Logo {
    layers: &'static [Layer],
    /// Máscara que recorta todas las capas. Dentro de ella el color es opaco: las manchas
    /// desenfocadas de Antigravity no llegan a tapar del todo y el logo se transparentaría.
    clip: Option<&'static str>,
}

/// Los logos monocromos de lobe-icons se rellenan con `evenodd`.
const fn ink(d: &'static str) -> Layer {
    Layer { d, evenodd: true, paint: Paint::Ink, blur: 0.0 }
}

const fn solid(d: &'static str, rgb: u32) -> Layer {
    Layer { d, evenodd: true, paint: Paint::Solid(rgb), blur: 0.0 }
}

/// Capa de las versiones en color, que usan la regla por defecto (`nonzero`).
pub(crate) const fn colored(d: &'static str, paint: Paint, blur: f32) -> Layer {
    Layer { d, evenodd: false, paint, blur }
}

pub(crate) const fn logo(layers: &'static [Layer]) -> Logo {
    Logo { layers, clip: None }
}

/// Un trazado monocromo con la regla por defecto (`nonzero`), teñido con el color de quien lo
/// dibuja: los logos de Simple Icons cuyo color de marca es el negro.
pub(crate) const fn mono(d: &'static str) -> Layer {
    Layer { d, evenodd: false, paint: Paint::Ink, blur: 0.0 }
}

pub fn of(agent: Agent) -> &'static Logo {
    match agent {
        Agent::Claude => &CLAUDE_LOGO,
        Agent::Codex => &CODEX_LOGO,
        Agent::Antigravity => &ANTIGRAVITY_LOGO,
        Agent::Gemini => &GEMINI_LOGO,
        Agent::Copilot => &COPILOT_LOGO,
        Agent::Cursor => &CURSOR_LOGO,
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
    }
}

/// El destello de Claude.
static CLAUDE_LOGO: Logo = logo(&[colored(CLAUDE, Paint::Solid(0xD97757), 0.0)]);
static CODEX_LOGO: Logo = logo(&[ink(OPENAI)]);
static GEMINI_LOGO: Logo = logo(&[
    colored(GEMINI, Paint::Solid(0x3186FF), 0.0),
    colored(GEMINI, Paint::Fade { from: (7.0, 15.5), to: (11.0, 12.0), color: 0x08B962, fade: 1.0 }, 0.0),
    colored(GEMINI, Paint::Fade { from: (8.0, 5.5), to: (11.5, 11.0), color: 0xF94543, fade: 1.0 }, 0.0),
    colored(GEMINI, Paint::Fade { from: (3.5, 13.5), to: (17.5, 12.0), color: 0xFABC12, fade: 0.46 }, 0.0),
]);
/// El arco recorta unas manchas de color muy desenfocadas, como en el SVG original.
static ANTIGRAVITY_LOGO: Logo = Logo {
    clip: Some(ANTIGRAVITY),
    layers: &[
        colored(ANTIGRAVITY_BLOB_0, Paint::Solid(0xFFE432), 1.117),
        colored(ANTIGRAVITY_BLOB_1, Paint::Solid(0xFC413D), 5.4),
        colored(ANTIGRAVITY_BLOB_2, Paint::Solid(0x00B95C), 4.591),
        colored(ANTIGRAVITY_BLOB_3, Paint::Solid(0x00B95C), 4.591),
        colored(ANTIGRAVITY_BLOB_4, Paint::Solid(0x00B95C), 4.591),
        colored(ANTIGRAVITY_BLOB_5, Paint::Solid(0x3186FF), 4.363),
        colored(ANTIGRAVITY_BLOB_6, Paint::Solid(0xFBBC04), 3.954),
        colored(ANTIGRAVITY_BLOB_7, Paint::Solid(0x3186FF), 3.531),
        colored(ANTIGRAVITY_BLOB_8, Paint::Solid(0x749BFF), 3.159),
        colored(ANTIGRAVITY_BLOB_9, Paint::Solid(0xFC413D), 2.669),
        colored(ANTIGRAVITY_BLOB_10, Paint::Solid(0xFFEE48), 3.303),
    ],
};
static COPILOT_LOGO: Logo = logo(&[ink(COPILOT)]);
static CURSOR_LOGO: Logo = logo(&[ink(CURSOR)]);
static OPENCODE_LOGO: Logo = logo(&[ink(OPENCODE)]);
static AMP_LOGO: Logo = logo(&[solid(AMP_0, 0xF34E3F), solid(AMP_1, 0xF34E3F), solid(AMP_2, 0xF34E3F)]);
static GROK_LOGO: Logo = logo(&[ink(GROK)]);
static QWEN_LOGO: Logo = logo(&[ink(QWEN)]);
static KIRO_LOGO: Logo = logo(&[solid(KIRO, 0x9046FF)]);
/// Mistral Vibe: las franjas del logo de Mistral.
static MISTRAL_LOGO: Logo = logo(&[
    colored(MISTRAL_0, Paint::Solid(0xFFD700), 0.0),
    colored(MISTRAL_1, Paint::Solid(0xFFAF00), 0.0),
    colored(MISTRAL_2, Paint::Solid(0xFF8205), 0.0),
    colored(MISTRAL_3, Paint::Solid(0xFA500F), 0.0),
    colored(MISTRAL_4, Paint::Solid(0xE10500), 0.0),
]);
static GOOSE_LOGO: Logo = logo(&[ink(GOOSE)]);
static CLINE_LOGO: Logo = logo(&[ink(CLINE_0), ink(CLINE_1)]);
static KIMI_LOGO: Logo = logo(&[colored(KIMI_0, Paint::Solid(0x1783FF), 0.0), ink(KIMI_1)]);
static JUNIE_LOGO: Logo = logo(&[solid(JUNIE, 0x47E054)]);
static KILO_LOGO: Logo = logo(&[ink(KILO)]);
static DEEPSEEK_LOGO: Logo = logo(&[colored(DEEPSEEK, Paint::Solid(0x4D6BFE), 0.0)]);
static META_LOGO: Logo = logo(&[colored(META, Paint::Solid(0x0081FB), 0.0)]);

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
        Family::Other => return None,
    })
}

// Trazados (viewBox 0 0 24 24).
const CLAUDE: &str = "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z";
const OPENAI: &str = "M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z";
const GEMINI: &str = "M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z";
const COPILOT: &str = "M19.245 5.364c1.322 1.36 1.877 3.216 2.11 5.817.622 0 1.2.135 1.592.654l.73.964c.21.278.323.61.323.955v2.62c0 .339-.173.669-.453.868C20.239 19.602 16.157 21.5 12 21.5c-4.6 0-9.205-2.583-11.547-4.258-.28-.2-.452-.53-.453-.868v-2.62c0-.345.113-.679.321-.956l.73-.963c.392-.517.974-.654 1.593-.654l.029-.297c.25-2.446.81-4.213 2.082-5.52 2.461-2.54 5.71-2.851 7.146-2.864h.198c1.436.013 4.685.323 7.146 2.864zm-7.244 4.328c-.284 0-.613.016-.962.05-.123.447-.305.85-.57 1.108-1.05 1.023-2.316 1.18-2.994 1.18-.638 0-1.306-.13-1.851-.464-.516.165-1.012.403-1.044.996a65.882 65.882 0 00-.063 2.884l-.002.48c-.002.563-.005 1.126-.013 1.69.002.326.204.63.51.765 2.482 1.102 4.83 1.657 6.99 1.657 2.156 0 4.504-.555 6.985-1.657a.854.854 0 00.51-.766c.03-1.682.006-3.372-.076-5.053-.031-.596-.528-.83-1.046-.996-.546.333-1.212.464-1.85.464-.677 0-1.942-.157-2.993-1.18-.266-.258-.447-.661-.57-1.108-.32-.032-.64-.049-.96-.05zm-2.525 4.013c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zm5 0c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zM7.635 5.087c-1.05.102-1.935.438-2.385.906-.975 1.037-.765 3.668-.21 4.224.405.394 1.17.657 1.995.657h.09c.649-.013 1.785-.176 2.73-1.11.435-.41.705-1.433.675-2.47-.03-.834-.27-1.52-.63-1.813-.39-.336-1.275-.482-2.265-.394zm6.465.394c-.36.292-.6.98-.63 1.813-.03 1.037.24 2.06.675 2.47.968.957 2.136 1.104 2.776 1.11h.044c.825 0 1.59-.263 1.995-.657.555-.556.765-3.187-.21-4.224-.45-.468-1.335-.804-2.385-.906-.99-.088-1.875.058-2.265.394zM12 7.615c-.24 0-.525.015-.84.044.03.16.045.336.06.526l-.001.159a2.94 2.94 0 01-.014.25c.225-.022.425-.027.612-.028h.366c.187 0 .387.006.612.028-.015-.146-.015-.277-.015-.409.015-.19.03-.365.06-.526a9.29 9.29 0 00-.84-.044z";
const CURSOR: &str = "M22.106 5.68L12.5.135a.998.998 0 00-.998 0L1.893 5.68a.84.84 0 00-.419.726v11.186c0 .3.16.577.42.727l9.607 5.547a.999.999 0 00.998 0l9.608-5.547a.84.84 0 00.42-.727V6.407a.84.84 0 00-.42-.726zm-.603 1.176L12.228 22.92c-.063.108-.228.064-.228-.061V12.34a.59.59 0 00-.295-.51l-9.11-5.26c-.107-.062-.063-.228.062-.228h18.55c.264 0 .428.286.296.514z";
const OPENCODE: &str = "M16 6H8v12h8V6zm4 16H4V2h16v20z";
const AMP_0: &str = "M15.087 23.18L12.03 24l-2.097-7.823-5.738 5.738-2.251-2.251 5.718-5.719-7.769-2.082.82-3.057 11.294 3.08 3.08 11.295z";
const AMP_1: &str = "M19.505 18.762l-3.057.82-2.564-9.573-9.572-2.564.819-3.057 11.295 3.079 3.08 11.295z";
const AMP_2: &str = "M23.893 14.374l-3.057.82-2.565-9.572L8.7 3.057 9.52 0l11.295 3.08 3.079 11.294z";
const GROK: &str = "M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815";
const QWEN: &str = "M19.713 2.825h-5.907c0-.251-.066-.503-.196-.728L12.819.728A1.46 1.46 0 0 0 11.559 0h-1.58c-.52 0-1 .275-1.26.728l-2.42 4.19a1.45 1.45 0 0 0 0 1.453l.791 1.37c.26.448.74.727 1.26.727h11.36c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-.79-1.37a1.46 1.46 0 0 0-1.26-.728zM.195 9.905l2.951 5.115a1.46 1.46 0 0 0-.531.531l-.791 1.37a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h4.84c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451L5.086 7.083a1.46 1.46 0 0 0-1.26-.728h-1.58c-.52 0-1 .276-1.26.728l-.79 1.37a1.45 1.45 0 0 0 0 1.452m15.888 13.367 2.951-5.115c.217.125.469.196.728.196h1.582c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-2.42-4.191a1.46 1.46 0 0 0-1.259-.728h-1.582c-.52 0-1 .276-1.259.728l-5.678 9.838a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h1.582c.52 0 1-.275 1.26-.728z";
const KIRO: &str = "M4.594 6.677C6.67-2.226 18.746-2.211 21.16 6.632c.353 1.297 1.725 7.582-1.673 13.747-1.545 2.797-5.841 5.49-6.99 1.883C8.6 25.477 3.315 24.1 5.789 18.609l-.318.143c-3.57 1.305-3.863-1.208-3.173-2.513.45-.84.727-1.335.937-1.897.353-.975.458-1.568.593-2.498.27-1.837.277-3.607.765-5.167zm8.37.01a.92.92 0 00-.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.214-.705 1.214-1.89 0-.622-.127-1.125-.367-1.455a1.014 1.014 0 00-.855-.435zm4.08 0a.92.92 0 00-.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.215-.705 1.215-1.89 0-.622-.128-1.125-.368-1.455a1.014 1.014 0 00-.855-.435z";
const MISTRAL_0: &str = "M3.428 3.4h3.429v3.428H3.428V3.4zm13.714 0h3.43v3.428h-3.43V3.4z";
const MISTRAL_1: &str = "M3.428 6.828h6.857v3.429H3.429V6.828zm10.286 0h6.857v3.429h-6.857V6.828z";
const MISTRAL_2: &str = "M3.428 10.258h17.144v3.428H3.428v-3.428z";
const MISTRAL_3: &str =
    "M3.428 13.686h3.429v3.428H3.428v-3.428zm6.858 0h3.429v3.428h-3.429v-3.428zm6.856 0h3.43v3.428h-3.43v-3.428z";
const MISTRAL_4: &str = "M0 17.114h10.286v3.429H0v-3.429zm13.714 0H24v3.429H13.714v-3.429z";
const GOOSE: &str = "M21.595 23.61c1.167-.254 2.405-.944 2.405-.944l-2.167-1.784a12.124 12.124 0 01-2.695-3.131 12.127 12.127 0 00-3.97-4.049l-.794-.462a1.115 1.115 0 01-.488-.815.844.844 0 01.154-.575c.413-.582 2.548-3.115 2.94-3.44.503-.416 1.065-.762 1.586-1.159.074-.056.148-.112.221-.17.003-.002.007-.004.009-.007.167-.131.325-.272.45-.438.453-.524.563-.988.59-1.193-.061-.197-.244-.639-.753-1.148.319.02.705.272 1.056.569.235-.376.481-.773.727-1.171.165-.266-.08-.465-.086-.471h-.001V3.22c-.007-.007-.206-.25-.471-.086-.567.35-1.134.702-1.639 1.021 0 0-.597-.012-1.305.599a2.464 2.464 0 00-.438.45l-.007.009c-.058.072-.114.147-.17.221-.397.521-.743 1.083-1.16 1.587-.323.391-2.857 2.526-3.44 2.94a.842.842 0 01-.574.153 1.115 1.115 0 01-.815-.488l-.462-.794a12.123 12.123 0 00-4.049-3.97 12.133 12.133 0 01-3.13-2.695L1.332 0S.643 1.238.39 2.405c.352.428 1.27 1.49 2.34 2.302C1.58 4.167.73 3.75.06 3.4c-.103.765-.063 1.92.043 2.816.726.317 1.961.806 3.219 1.066-1.006.236-2.11.278-2.961.262.15.554.358 1.119.64 1.688.119.263.25.52.39.77.452.125 2.222.383 3.164.171l-2.51.897a27.776 27.776 0 002.544 2.726c2.031-1.092 2.494-1.241 4.018-2.238-2.467 2.008-3.108 2.828-3.8 3.67l-.483.678c-.25.351-.469.725-.65 1.117-.61 1.31-1.47 4.1-1.47 4.1-.154.486.202.842.674.674 0 0 2.79-.861 4.1-1.47.392-.182.766-.4 1.118-.65l.677-.483c.227-.187.453-.37.701-.586 0 0 1.705 2.02 3.458 3.349l.896-2.511c-.211.942.046 2.712.17 3.163.252.142.509.272.772.392.569.28 1.134.49 1.688.64-.016-.853.026-1.956.261-2.962.26 1.258.75 2.493 1.067 3.219.895.106 2.051.146 2.816.043a73.87 73.87 0 01-1.308-2.67c.811 1.07 1.874 1.988 2.302 2.34h-.001z";
const CLINE_0: &str = "M17.035 3.991c2.75 0 4.98 2.24 4.98 5.003v1.667l1.45 2.896a1.01 1.01 0 01-.002.909l-1.448 2.864v1.668c0 2.762-2.23 5.002-4.98 5.002H7.074c-2.751 0-4.98-2.24-4.98-5.002V17.33l-1.48-2.855a1.01 1.01 0 01-.003-.927l1.482-2.887V8.994c0-2.763 2.23-5.003 4.98-5.003h9.962zM8.265 9.6a2.274 2.274 0 00-2.274 2.274v4.042a2.274 2.274 0 004.547 0v-4.042A2.274 2.274 0 008.265 9.6zm7.326 0a2.274 2.274 0 00-2.274 2.274v4.042a2.274 2.274 0 104.548 0v-4.042A2.274 2.274 0 0015.59 9.6z";
const CLINE_1: &str = "M12.054 5.558a2.779 2.779 0 100-5.558 2.779 2.779 0 000 5.558z";
const KIMI_0: &str =
    "M21.846 0a1.923 1.923 0 110 3.846H20.15a.226.226 0 01-.227-.226V1.923C19.923.861 20.784 0 21.846 0z";
const KIMI_1: &str = "M11.065 11.199l7.257-7.2c.137-.136.06-.41-.116-.41H14.3a.164.164 0 00-.117.051l-7.82 7.756c-.122.12-.302.013-.302-.179V3.82c0-.127-.083-.23-.185-.23H3.186c-.103 0-.186.103-.186.23V19.77c0 .128.083.23.186.23h2.69c.103 0 .186-.102.186-.23v-3.25c0-.069.025-.135.069-.178l2.424-2.406a.158.158 0 01.205-.023l6.484 4.772a7.677 7.677 0 003.453 1.283c.108.012.2-.095.2-.23v-3.06c0-.117-.07-.212-.164-.227a5.028 5.028 0 01-2.027-.807l-5.613-4.064c-.117-.078-.132-.279-.028-.381z";
const JUNIE: &str =
    "M24 9.333C24 18.666 20 24 9.333 24H8v-8h1.333C14 16 16 14 16 9.333V8h8v1.333zM8 16H0V8h8v8zM16 8H8V0h8v8z";
const KILO: &str = "M0 0v24h24V0H0zm22.222 22.222H1.778V1.778h20.444v20.444zm-7.555-4.964h2.222v1.778h-2.794L12.89 17.83v-2.794h1.778v2.222zm4 0h-1.778v-2.222h-2.222v-1.778h2.793l1.207 1.207v2.793zm-7.556-2.591H9.333v-1.778h1.778v1.778zm-5.778-1.778h1.778v4h4v1.778H6.54L5.333 17.46V12.89zm13.334-3.556v1.778h-5.778V9.333h1.987V7.111h-1.987V5.333h2.558l1.206 1.207v2.793h2.014zm-11.556-2h2.222l1.778 1.778v2H9.333v-2H7.111v2H5.333V5.333h1.778v2zm4 0H9.333v-2h1.778v2z";
const DEEPSEEK: &str = "M23.516 5.647c-.276-.126-.49.076-.647.27a3.22 3.22 0 01-.19.222c-.772.815-1.86.996-2.99.515-1.682-.716-3.178-.795-4.742.203-.672.429-1.224.979-1.63 1.64-.134-.223-.26-.444-.401-.654-.568-.846-1.356-1.454-2.319-1.805-.423-.154-.862-.252-1.308-.31-.239-.031-.483-.035-.722-.004-.271.035-.503.168-.612.435-.108.266-.044.52.14.728.117.133.257.248.387.37.756.712 1.261 1.57 1.466 2.589.035.174.063.35.095.525-.285-.099-.56-.214-.846-.289-1.55-.406-3.046-.186-4.426.64-.958.573-1.766 1.32-2.444 2.212a10.42 10.42 0 00-1.56 3.015c-.128.436-.232.882-.31 1.33a.632.632 0 00.097.493c.13.18.327.252.548.215.225-.038.442-.106.66-.17.997-.29 2.008-.465 3.05-.364.614.06 1.21.186 1.787.405-.048.106-.092.21-.141.312-.568 1.178-.752 2.408-.424 3.686.085.332.226.652.368.966.098.216.298.316.535.291.19-.02.383-.068.56-.14.875-.356 1.65-.88 2.349-1.51.187-.169.373-.34.565-.515.134.047.253.092.374.132 1.648.545 3.314.642 5.016.256 2.667-.605 4.79-2.04 6.322-4.303 1.425-2.104 2.138-4.437 2.228-6.968.04-1.123-.073-2.23-.352-3.32-.073-.282-.175-.557-.277-.83-.075-.2-.197-.365-.397-.456zm-9.007 8.43c-.44.205-.903.225-1.366.103a2.248 2.248 0 01-1.398-1.084c-.26-.474-.346-.985-.245-1.517.09-.472.31-.88.655-1.216.283-.276.62-.45 1.012-.52.49-.088.958-.022 1.394.22.58.323.952.815 1.093 1.464.156.718-.01 1.37-.488 1.933a2.14 2.14 0 01-.657.617z";
const META: &str = "M6.915 4.03c-1.968 0-3.683 1.28-4.871 3.113C.704 9.208 0 11.883 0 14.449c0 .706.07 1.369.21 1.973a6.624 6.624 0 0 0 .265.86 5.297 5.297 0 0 0 .371.761c.696 1.159 1.818 1.927 3.593 1.927 1.497 0 2.633-.671 3.965-2.444.76-1.012 1.144-1.626 2.663-4.32l.756-1.339.186-.325c.061.1.121.196.183.3l2.152 3.595c.724 1.21 1.665 2.556 2.47 3.314 1.046.987 1.992 1.22 3.06 1.22 1.075 0 1.876-.355 2.455-.843a3.743 3.743 0 0 0 .81-.973c.542-.939.861-2.127.861-3.745 0-2.72-.681-5.357-2.084-7.45-1.282-1.912-2.957-2.93-4.716-2.93-1.047 0-2.088.467-3.053 1.308-.652.57-1.257 1.29-1.82 2.05-.69-.875-1.335-1.547-1.958-2.056-1.182-.966-2.315-1.303-3.454-1.303zm10.16 2.053c1.147 0 2.188.758 2.992 1.999 1.132 1.748 1.647 4.195 1.647 6.4 0 1.548-.368 2.9-1.839 2.9-.58 0-1.027-.23-1.664-1.004-.496-.601-1.343-1.878-2.832-4.358l-.617-1.028a44.908 44.908 0 0 0-1.255-1.98c.07-.109.141-.224.211-.327 1.12-1.667 2.118-2.602 3.358-2.602zm-10.201.553c1.265 0 2.058.791 2.675 1.446.307.327.737.871 1.234 1.579l-1.02 1.566c-.757 1.163-1.882 3.017-2.837 4.338-1.191 1.649-1.81 1.817-2.486 1.817-.524 0-1.038-.237-1.383-.794-.263-.426-.464-1.13-.464-2.046 0-2.221.63-4.535 1.66-6.088.454-.687.964-1.226 1.533-1.533a2.264 2.264 0 0 1 1.088-.285z";
const ANTIGRAVITY: &str = "M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z";
const ANTIGRAVITY_BLOB_0: &str = "M-1.018-3.992c-.408 3.591 2.686 6.89 6.91 7.37 4.225.48 7.98-2.043 8.387-5.633.408-3.59-2.686-6.89-6.91-7.37-4.225-.479-7.98 2.043-8.387 5.633z";
const ANTIGRAVITY_BLOB_1: &str = "M15.269 7.747c1.058 4.557 5.691 7.374 10.348 6.293 4.657-1.082 7.575-5.653 6.516-10.21-1.058-4.556-5.691-7.374-10.348-6.292-4.657 1.082-7.575 5.653-6.516 10.21z";
const ANTIGRAVITY_BLOB_2: &str = "M-12.443 10.804c1.338 4.703 7.36 7.11 13.453 5.378 6.092-1.733 9.947-6.95 8.61-11.652C8.282-.173 2.26-2.58-3.833-.848-9.925.884-13.78 6.1-12.443 10.804z";
const ANTIGRAVITY_BLOB_3: &str = "M-12.443 10.804c1.338 4.703 7.36 7.11 13.453 5.378 6.092-1.733 9.947-6.95 8.61-11.652C8.282-.173 2.26-2.58-3.833-.848-9.925.884-13.78 6.1-12.443 10.804z";
const ANTIGRAVITY_BLOB_4: &str = "M-7.608 14.703c3.352 3.424 9.126 3.208 12.896-.483 3.77-3.69 4.108-9.459.756-12.883C2.69-2.087-3.083-1.871-6.853 1.82c-3.77 3.69-4.108 9.458-.755 12.883z";
const ANTIGRAVITY_BLOB_5: &str = "M9.932 27.617c1.04 4.482 5.384 7.303 9.7 6.3 4.316-1.002 6.971-5.448 5.93-9.93-1.04-4.483-5.384-7.304-9.7-6.301-4.316 1.002-6.971 5.448-5.93 9.93z";
const ANTIGRAVITY_BLOB_6: &str = "M2.572-8.185C.392-3.329 2.778 2.472 7.9 4.771c5.122 2.3 11.042.227 13.222-4.63 2.18-4.855-.205-10.656-5.327-12.955-5.122-2.3-11.042-.227-13.222 4.63z";
const ANTIGRAVITY_BLOB_7: &str = "M-3.267 38.686c-5.277-2.072 3.742-19.117 5.984-24.83 2.243-5.712 8.34-8.664 13.616-6.592 5.278 2.071 11.533 13.482 9.29 19.195-2.242 5.713-23.613 14.298-28.89 12.227z";
const ANTIGRAVITY_BLOB_8: &str = "M28.71 17.471c-1.413 1.649-5.1.808-8.236-1.878-3.135-2.687-4.531-6.201-3.118-7.85 1.412-1.649 5.1-.808 8.235 1.878s4.532 6.2 3.119 7.85z";
const ANTIGRAVITY_BLOB_9: &str = "M18.163 9.077c5.81 3.93 12.502 4.19 14.946.577 2.443-3.612-.287-9.727-6.098-13.658-5.81-3.931-12.502-4.19-14.946-.577-2.443 3.612.287 9.727 6.098 13.658z";
const ANTIGRAVITY_BLOB_10: &str = "M-.915 2.684c-1.44 3.473-.97 6.967 1.05 7.804 2.02.837 4.824-1.3 6.264-4.772 1.44-3.473.97-6.967-1.05-7.804-2.02-.837-4.824 1.3-6.264 4.772z";

/// Mapas de un logo de `size`×`size`.
pub struct Art {
    /// Alfa por píxel de lo que se tiñe con el color del título.
    pub ink: Option<Vec<u8>>,
    /// RGBA premultiplicado, fila de arriba primero.
    pub color: Option<Vec<u8>>,
}

pub fn rasterize(logo: &Logo, size: u32) -> Art {
    let n = size as usize;
    let k = size as f32 / 24.0;
    let mut ink: Option<Vec<f32>> = None;
    let mut color: Option<Vec<[f32; 4]>> = None;
    // Varias capas seguidas comparten el mismo trazo y desenfoque (Gemini, Antigravity): se
    // reutiliza la cobertura sin volver a rellenar ni desenfocar.
    let mut prev: Option<(&str, bool, u32, Vec<f32>)> = None;
    for layer in logo.layers {
        let key = (layer.d, layer.evenodd, layer.blur.to_bits());
        let cov = match &prev {
            Some((d, eo, blur, buf)) if (*d, *eo, *blur) == key => buf.as_slice(),
            _ => {
                prev = Some((key.0, key.1, key.2, layer_coverage(layer, n, k)));
                prev.as_ref().unwrap().3.as_slice()
            },
        };
        if let Paint::Ink = layer.paint {
            let dst = ink.get_or_insert_with(|| vec![0.0; n * n]);
            for (d, &c) in dst.iter_mut().zip(cov) {
                *d = c + *d * (1.0 - c);
            }
            continue;
        }
        let dst = color.get_or_insert_with(|| vec![[0.0; 4]; n * n]);
        for (i, (d, &c)) in dst.iter_mut().zip(cov).enumerate() {
            if c <= 0.0 {
                continue;
            }
            let at = (((i % n) as f32 + 0.5) / k, ((i / n) as f32 + 0.5) / k);
            let (rgb, a) = paint_at(layer.paint, at);
            let a = a * c;
            for ch in 0..3 {
                d[ch] = rgb[ch] * a + d[ch] * (1.0 - a);
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    }
    if let Some(clip) = logo.clip {
        let mask = fill(&flatten(clip, k, 0.0), n, n, false);
        for (d, m) in ink.iter_mut().flatten().zip(&mask) {
            *d *= m;
        }
        for (d, m) in color.iter_mut().flatten().zip(&mask) {
            let a = if d[3] > 0.0 { m / d[3] } else { 0.0 };
            *d = [d[0] * a, d[1] * a, d[2] * a, if d[3] > 0.0 { *m } else { 0.0 }];
        }
    }
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Art {
        ink: ink.map(|v| v.into_iter().map(byte).collect()),
        color: color.map(|v| v.into_iter().flat_map(|px| px.map(byte)).collect()),
    }
}

/// Cobertura de una capa en el cuadro de `n`×`n` px. Si va desenfocada se rellena en un lienzo
/// más grande (lo que queda fuera también se difumina hacia dentro) y luego se recorta.
fn layer_coverage(layer: &Layer, n: usize, k: f32) -> Vec<f32> {
    if layer.blur <= 0.0 {
        return fill(&flatten(layer.d, k, 0.0), n, n, layer.evenodd);
    }
    let sigma = layer.blur * k;
    let m = (3.0 * sigma).ceil() as usize;
    let w = n + 2 * m;
    let mut cov = fill(&flatten(layer.d, k, m as f32), w, w, layer.evenodd);
    blur(&mut cov, w, sigma);
    (0..n).flat_map(|y| cov[(y + m) * w + m..][..n].iter().copied()).collect()
}

fn rgb(c: u32) -> [f32; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8].map(|v| v as f32 / 255.0)
}

/// Color (sin premultiplicar) y opacidad de la pintura en un punto de la caja de 24.
fn paint_at(paint: Paint, (x, y): (f32, f32)) -> ([f32; 3], f32) {
    match paint {
        Paint::Ink => ([1.0; 3], 1.0),
        Paint::Solid(c) => (rgb(c), 1.0),
        Paint::Fade { from, to, color, fade } => {
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let t = ((x - from.0) * dx + (y - from.1) * dy) / (dx * dx + dy * dy);
            (rgb(color), (1.0 - t.max(0.0) / fade).clamp(0.0, 1.0))
        },
    }
}

/// Lector de los números y órdenes de un `d`, que admite la forma compacta de los SVG
/// optimizados: `.5.5` son dos números, `-1-2` también, y los indicadores de los arcos van
/// pegados (`a1 1 0 00-.9 0`).
struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl Lexer<'_> {
    fn peek(&mut self) -> Option<u8> {
        while let Some(&c) = self.s.get(self.i) {
            if !(c.is_ascii_whitespace() || c == b',') {
                return Some(c);
            }
            self.i += 1;
        }
        None
    }

    fn command(&mut self) -> Option<u8> {
        let c = self.peek().filter(u8::is_ascii_alphabetic)?;
        self.i += 1;
        Some(c)
    }

    /// Viene otro número (repetición implícita de la última orden).
    fn more(&mut self) -> bool {
        self.peek().is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }

    fn digits(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
    }

    fn number(&mut self) -> f32 {
        self.peek();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        self.digits();
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            self.digits();
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let mark = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                self.i += 1;
            }
            if self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.digits();
            } else {
                self.i = mark;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0)
    }

    fn flag(&mut self) -> bool {
        let on = self.peek() == Some(b'1');
        self.i += 1;
        on
    }

    fn point(&mut self, base: (f32, f32)) -> (f32, f32) {
        let x = self.number();
        let y = self.number();
        (base.0 + x, base.1 + y)
    }
}

/// Convierte el trazado en bordes rectos, en píxeles (`k` px por unidad, desplazados `off`).
/// Los horizontales no hacen falta para rellenar.
struct Pen {
    edges: Vec<[f32; 4]>,
    k: f32,
    off: f32,
    start: (f32, f32),
    cur: (f32, f32),
}

/// Tramos rectos por curva: sobra para logos de unas decenas de píxeles.
const CURVE_STEPS: usize = 12;

impl Pen {
    fn line_to(&mut self, p: (f32, f32)) {
        let (k, o) = (self.k, self.off);
        let (x0, y0, x1, y1) = (self.cur.0 * k + o, self.cur.1 * k + o, p.0 * k + o, p.1 * k + o);
        if y0 != y1 {
            self.edges.push([x0, y0, x1, y1]);
        }
        self.cur = p;
    }

    /// Cierra el subtrazado (al rellenar, todos se cierran solos).
    fn close(&mut self) {
        self.line_to(self.start);
    }

    fn move_to(&mut self, p: (f32, f32)) {
        self.close();
        self.start = p;
        self.cur = p;
    }

    fn cubic(&mut self, c1: (f32, f32), c2: (f32, f32), p: (f32, f32)) {
        let p0 = self.cur;
        for i in 1..=CURVE_STEPS {
            let t = i as f32 / CURVE_STEPS as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to((a * p0.0 + b * c1.0 + c * c2.0 + d * p.0, a * p0.1 + b * c1.1 + c * c2.1 + d * p.1));
        }
    }

    fn quad(&mut self, c: (f32, f32), p: (f32, f32)) {
        let p0 = self.cur;
        for i in 1..=CURVE_STEPS {
            let t = i as f32 / CURVE_STEPS as f32;
            let u = 1.0 - t;
            let (a, b, d) = (u * u, 2.0 * u * t, t * t);
            self.line_to((a * p0.0 + b * c.0 + d * p.0, a * p0.1 + b * c.1 + d * p.1));
        }
    }

    /// Arco elíptico con la notación de SVG: se pasa a centro y ángulos (apéndice F.6.5).
    fn arc(&mut self, radii: (f32, f32), rot: f32, large: bool, sweep: bool, p: (f32, f32)) {
        let p0 = self.cur;
        let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
        if rx == 0.0 || ry == 0.0 || p0 == p {
            self.line_to(p);
            return;
        }
        let (sin, cos) = rot.to_radians().sin_cos();
        let (dx, dy) = ((p0.0 - p.0) / 2.0, (p0.1 - p.1) / 2.0);
        let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
        let grow = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
        if grow > 1.0 {
            rx *= grow.sqrt();
            ry *= grow.sqrt();
        }
        let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
        let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
        let sign = if large == sweep { -1.0 } else { 1.0 };
        let coef = sign * (num / den).max(0.0).sqrt();
        let (cx1, cy1) = (coef * rx * y1 / ry, -coef * ry * x1 / rx);
        let (cx, cy) = (cos * cx1 - sin * cy1 + (p0.0 + p.0) / 2.0, sin * cx1 + cos * cy1 + (p0.1 + p.1) / 2.0);
        let angle = |u: (f32, f32), v: (f32, f32)| (u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1);
        let u = ((x1 - cx1) / rx, (y1 - cy1) / ry);
        let v = ((-x1 - cx1) / rx, (-y1 - cy1) / ry);
        let start = angle((1.0, 0.0), u);
        let mut delta = angle(u, v);
        if !sweep && delta > 0.0 {
            delta -= std::f32::consts::TAU;
        } else if sweep && delta < 0.0 {
            delta += std::f32::consts::TAU;
        }
        let steps = (delta.abs() / (std::f32::consts::PI / 24.0)).ceil().max(2.0) as usize;
        for i in 1..steps {
            let (s, c) = (start + delta * i as f32 / steps as f32).sin_cos();
            self.line_to((cx + rx * c * cos - ry * s * sin, cy + rx * c * sin + ry * s * cos));
        }
        self.line_to(p);
    }
}

fn flatten(d: &str, k: f32, off: f32) -> Vec<[f32; 4]> {
    let mut lx = Lexer { s: d.as_bytes(), i: 0 };
    let mut pen = Pen { edges: Vec::new(), k, off, start: (0.0, 0.0), cur: (0.0, 0.0) };
    let mut cmd = 0u8;
    // Último punto de control y si era de una cúbica (para S y T).
    let mut last: Option<((f32, f32), bool)> = None;
    loop {
        match lx.command() {
            Some(c) => cmd = c,
            None if lx.more() => {},
            None => break,
        }
        let base = if cmd.is_ascii_lowercase() { pen.cur } else { (0.0, 0.0) };
        let cur = pen.cur;
        let reflect = |cubic: bool| match last {
            Some((c, was)) if was == cubic => (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1),
            _ => cur,
        };
        let mut ctrl = None;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let p = lx.point(base);
                pen.move_to(p);
                // Los pares que siguen a una M son líneas.
                cmd = if cmd == b'm' { b'l' } else { b'L' };
            },
            b'L' => {
                let p = lx.point(base);
                pen.line_to(p);
            },
            b'H' => {
                let x = lx.number() + base.0;
                pen.line_to((x, cur.1));
            },
            b'V' => {
                let y = lx.number() + base.1;
                pen.line_to((cur.0, y));
            },
            b'C' => {
                let (c1, c2, p) = (lx.point(base), lx.point(base), lx.point(base));
                pen.cubic(c1, c2, p);
                ctrl = Some((c2, true));
            },
            b'S' => {
                let c1 = reflect(true);
                let (c2, p) = (lx.point(base), lx.point(base));
                pen.cubic(c1, c2, p);
                ctrl = Some((c2, true));
            },
            b'Q' => {
                let (c, p) = (lx.point(base), lx.point(base));
                pen.quad(c, p);
                ctrl = Some((c, false));
            },
            b'T' => {
                let c = reflect(false);
                let p = lx.point(base);
                pen.quad(c, p);
                ctrl = Some((c, false));
            },
            b'A' => {
                let radii = (lx.number(), lx.number());
                let rot = lx.number();
                let (large, sweep) = (lx.flag(), lx.flag());
                let p = lx.point(base);
                pen.arc(radii, rot, large, sweep, p);
            },
            b'Z' => {
                pen.close();
                // Una Z no tiene argumentos: si siguen números, el trazado está mal.
                cmd = 0;
            },
            _ => break,
        }
        last = ctrl;
    }
    pen.close();
    pen.edges
}

/// Subfilas por fila de píxeles: el antialiasing vertical. El horizontal es exacto (cada tramo
/// suma la parte de cada píxel que cubre).
const SUBROWS: usize = 16;

/// Cobertura (0–1) de los bordes en un lienzo de `w`×`h`.
fn fill(edges: &[[f32; 4]], w: usize, h: usize, evenodd: bool) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h];
    let mut hits: Vec<(f32, i32)> = Vec::new();
    let weight = 1.0 / SUBROWS as f32;
    for (py, row) in out.chunks_exact_mut(w).enumerate() {
        for sub in 0..SUBROWS {
            let y = py as f32 + (sub as f32 + 0.5) * weight;
            hits.clear();
            for &[x0, y0, x1, y1] in edges {
                if (y0 <= y) != (y1 <= y) {
                    let t = (y - y0) / (y1 - y0);
                    hits.push((x0 + t * (x1 - x0), if y1 > y0 { 1 } else { -1 }));
                }
            }
            crate::sort::by(&mut hits, |a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for pair in hits.windows(2) {
                winding += pair[0].1;
                let inside = if evenodd { winding & 1 != 0 } else { winding != 0 };
                if inside {
                    span(row, pair[0].0, pair[1].0, weight);
                }
            }
        }
    }
    for v in &mut out {
        *v = v.min(1.0);
    }
    out
}

fn span(row: &mut [f32], a: f32, b: f32, weight: f32) {
    let w = row.len() as f32;
    let (a, b) = (a.clamp(0.0, w), b.clamp(0.0, w));
    if b <= a {
        return;
    }
    for (x, v) in row.iter_mut().enumerate().take(b.ceil() as usize).skip(a as usize) {
        let covered = (x as f32 + 1.0).min(b) - (x as f32).max(a);
        if covered > 0.0 {
            *v += covered * weight;
        }
    }
}

/// Desenfoque gaussiano separable de un lienzo cuadrado; fuera de él no hay nada.
fn blur(buf: &mut [f32], w: usize, sigma: f32) {
    let r = (3.0 * sigma).ceil() as usize;
    let mut kernel: Vec<f32> =
        (0..=2 * r).map(|i| (-((i as f32 - r as f32).powi(2)) / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|v| *v /= sum);
    let mut tmp = vec![0.0f32; w * w];
    blur_pass(buf, &mut tmp, w, &kernel, true);
    blur_pass(&tmp, buf, w, &kernel, false);
}

fn blur_pass(src: &[f32], dst: &mut [f32], w: usize, kernel: &[f32], horizontal: bool) {
    let r = kernel.len() / 2;
    let at = |line: usize, pos: usize| if horizontal { line * w + pos } else { pos * w + line };
    for line in 0..w {
        for pos in 0..w {
            let mut acc = 0.0;
            for (j, kv) in kernel.iter().enumerate() {
                if let Some(p) = (pos + j).checked_sub(r).filter(|&p| p < w) {
                    acc += src[at(line, p)] * kv;
                }
            }
            dst[at(line, pos)] = acc;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(d: &str, size: usize, evenodd: bool) -> Vec<f32> {
        fill(&flatten(d, size as f32 / 24.0, 0.0), size, size, evenodd)
    }

    #[test]
    fn fills_rects_holes_and_arcs() {
        // Cuadrado: dentro entero, fuera nada y el borde a medias.
        let sq = cover("M2 2h20v20H2z", 24, false);
        assert_eq!(sq[12 * 24 + 12], 1.0);
        assert_eq!(sq[0], 0.0);
        let half = cover("M2.5 2h20v20h-20z", 24, false);
        assert!((half[12 * 24 + 2] - 0.5).abs() < 0.01);
        // El hueco de opencode solo existe con evenodd.
        let opencode = cover(OPENCODE, 24, true);
        assert_eq!(opencode[12 * 24 + 12], 0.0);
        assert_eq!(opencode[12 * 24 + 6], 1.0);
        // Círculo con arcos compactos: área ≈ π·r².
        let circle = cover("M12 2a10 10 0 110 20 10 10 0 110-20z", 48, false);
        let area: f32 = circle.iter().sum::<f32>() / 4.0;
        assert!((area - std::f32::consts::PI * 100.0).abs() < 2.0, "{area}");
        // Números pegados (".5.5", "-1-2") y repetición implícita tras la M.
        let a = cover("M2 2 22 2 22 22 2 22z", 24, false);
        let b = cover("M2 2l20 0 0 20-20 0z", 24, false);
        assert_eq!(a, b);
        let mut lx = Lexer { s: b".5.5-1-2e1", i: 0 };
        assert_eq!([lx.number(), lx.number(), lx.number(), lx.number()], [0.5, 0.5, -1.0, -20.0]);
    }

    #[test]
    fn every_agent_has_a_logo() {
        for agent in Agent::ALL {
            let art = rasterize(of(agent), 24);
            let ink = art.ink.as_ref().map_or(0, |v| v.iter().filter(|&&a| a > 128).count());
            let color = art.color.as_ref().map_or(0, |v| v.as_chunks::<4>().0.iter().filter(|px| px[3] > 128).count());
            let total = ink + color;
            // Se ve, pero no es un cuadrado lleno (salvo los logos que lo son de por sí).
            assert!(total > 32 && total < 24 * 24 - 32, "{agent:?}: {total}");
            match agent {
                Agent::Codex => assert!(art.color.is_none()),
                Agent::Claude => assert!(art.ink.is_none()),
                Agent::Kimi => assert!(ink > 0 && color > 0),
                Agent::Antigravity => check_colored_arch(art.color.as_deref().unwrap()),
                _ => {},
            }
        }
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
        assert!(art.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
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
