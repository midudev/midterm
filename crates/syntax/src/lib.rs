//! Resaltado de sintaxis mínimo para el visor de cambios.
//!
//! Un único lexer por líneas, configurable por lenguaje: palabras clave, constantes, tipos,
//! comentarios, cadenas, números, llamadas, etiquetas y claves. No es un parser, pero acierta
//! en lo que se ve en un diff sin cargar gramáticas (syntect o tree-sitter pesarían más que
//! toda la app). Lo que una línea arrastra a la siguiente (comentario de bloque, cadena
//! multilínea…) cabe en un byte: el visor guarda solo ese byte por línea y colorea al vuelo
//! lo que hay en pantalla.

#![forbid(unsafe_code)]

mod markdown;
pub mod parser;

pub const REGULAR: u8 = 0;
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tok {
    Plain,
    Keyword,
    Str,
    Comment,
    Number,
    Func,
    Type,
    Const,
    Tag,
    Attr,
    Punct,
    Heading(u8),
    Marker,
    Strong,
    Emphasis,
    Link,
    CodeKey,
}

/// Estado al empezar una línea.
pub const NORMAL: u8 = 0;
const S_BLOCK: u8 = 1;
const S_TEMPLATE: u8 = 2;
const S_TRIPLE_D: u8 = 3;
const S_TRIPLE_S: u8 = 4;
const S_STRING: u8 = 5;
const S_MARKUP_COMMENT: u8 = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    Code,
    Markdown,
    Plain,
}

pub struct Lang {
    pub name: &'static str,
    family: Family,
    keywords: &'static [&'static str],
    consts: &'static [&'static str],
    types: &'static [&'static str],
    line_comments: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    /// Comillas simples como cadenas (en Rust son vidas o caracteres).
    single_quote: bool,
    /// `plantillas` (JS) o sustitución de comandos (shell), pueden ocupar varias líneas.
    backtick: bool,
    /// `"""` y `'''` (Python).
    triple: bool,
    /// Una cadena "…" puede seguir en la línea siguiente.
    multiline_strings: bool,
    /// Etiquetas `<Tag attr="…">` (HTML, JSX, Vue, Astro…).
    tags: bool,
    /// `$` forma parte de los identificadores (JS) o marca variables (shell, PHP).
    dollar: bool,
    /// La primera palabra seguida de `:` o `=` es una clave (YAML, TOML, CSS, .env).
    keys: bool,
    /// `-` dentro de identificadores (CSS, YAML).
    dash_ident: bool,
    /// Palabras clave sin distinguir mayúsculas (SQL, Dockerfile).
    ci_keywords: bool,
    /// La primera palabra de la línea es un comando (shell).
    commands: bool,
    /// Identificadores en Mayúscula son tipos (y EN_MAYÚSCULAS, constantes).
    caps_types: bool,
}

impl Lang {
    pub fn code(&self) -> bool {
        self.family == Family::Code
    }

    pub fn words(&self) -> impl Iterator<Item = &'static str> {
        self.keywords.iter().chain(self.consts).chain(self.types).copied()
    }

    pub fn ident(&self, c: char) -> bool {
        c.is_alphanumeric() || c == '_' || (self.dollar && c == '$') || (self.dash_ident && c == '-')
    }

    pub fn comment(&self) -> Option<&'static str> {
        if self.name == "css" {
            return None;
        }
        self.line_comments.first().copied()
    }
}

const fn lang(name: &'static str) -> Lang {
    Lang {
        name,
        family: Family::Code,
        keywords: &[],
        consts: &[],
        types: &[],
        line_comments: &[],
        block: None,
        single_quote: true,
        backtick: false,
        triple: false,
        multiline_strings: false,
        tags: false,
        dollar: false,
        keys: false,
        dash_ident: false,
        ci_keywords: false,
        commands: false,
        caps_types: false,
    }
}

pub static PLAIN: Lang = Lang { family: Family::Plain, ..lang("text") };

static MARKDOWN: Lang = Lang { family: Family::Markdown, ..lang("markdown") };

static JS: Lang = Lang {
    keywords: &[
        "abstract",
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "declare",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "finally",
        "for",
        "from",
        "function",
        "get",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "keyof",
        "let",
        "namespace",
        "new",
        "of",
        "private",
        "protected",
        "public",
        "readonly",
        "return",
        "satisfies",
        "set",
        "static",
        "super",
        "switch",
        "throw",
        "try",
        "type",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ],
    consts: &["true", "false", "null", "undefined", "NaN", "Infinity", "this"],
    types: &["string", "number", "boolean", "any", "unknown", "never", "object", "bigint", "symbol"],
    line_comments: &["//"],
    block: Some(("/*", "*/")),
    backtick: true,
    tags: true,
    dollar: true,
    caps_types: true,
    ..lang("javascript")
};

static RUST: Lang = Lang {
    keywords: &[
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "dyn",
        "else",
        "enum",
        "extern",
        "fn",
        "for",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "self",
        "Self",
        "static",
        "struct",
        "super",
        "trait",
        "type",
        "unsafe",
        "use",
        "where",
        "while",
        "yield",
        "macro_rules",
    ],
    consts: &["true", "false", "None"],
    types: &[
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "bool",
        "char", "str",
    ],
    line_comments: &["//"],
    block: Some(("/*", "*/")),
    single_quote: false,
    multiline_strings: true,
    caps_types: true,
    ..lang("rust")
};

static PYTHON: Lang = Lang {
    keywords: &[
        "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def", "del", "elif", "else",
        "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "match", "nonlocal", "not",
        "or", "pass", "raise", "return", "try", "while", "with", "yield",
    ],
    consts: &["True", "False", "None", "self", "cls"],
    types: &["int", "str", "float", "bool", "list", "dict", "set", "tuple", "bytes", "object"],
    line_comments: &["#"],
    triple: true,
    caps_types: true,
    ..lang("python")
};

static GO: Lang = Lang {
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
    ],
    consts: &["true", "false", "nil", "iota"],
    types: &[
        "bool",
        "byte",
        "complex64",
        "complex128",
        "error",
        "float32",
        "float64",
        "int",
        "int8",
        "int16",
        "int32",
        "int64",
        "rune",
        "string",
        "uint",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uintptr",
        "any",
    ],
    line_comments: &["//"],
    block: Some(("/*", "*/")),
    backtick: true,
    single_quote: false,
    caps_types: true,
    ..lang("go")
};

/// C, C++, Java, C#, Kotlin, Swift, Dart, Scala, Zig…: una lista común basta para un diff.
static CLIKE: Lang = Lang {
    keywords: &[
        "abstract",
        "as",
        "auto",
        "break",
        "case",
        "catch",
        "class",
        "companion",
        "const",
        "constexpr",
        "continue",
        "data",
        "default",
        "defer",
        "deinit",
        "delete",
        "do",
        "else",
        "enum",
        "extends",
        "extension",
        "extern",
        "final",
        "finally",
        "fn",
        "for",
        "friend",
        "fun",
        "func",
        "goto",
        "guard",
        "if",
        "implements",
        "import",
        "in",
        "init",
        "inline",
        "interface",
        "internal",
        "is",
        "let",
        "namespace",
        "new",
        "object",
        "open",
        "operator",
        "override",
        "package",
        "private",
        "protected",
        "protocol",
        "pub",
        "public",
        "return",
        "sealed",
        "sizeof",
        "static",
        "struct",
        "super",
        "suspend",
        "switch",
        "template",
        "throw",
        "throws",
        "try",
        "typedef",
        "typename",
        "union",
        "using",
        "val",
        "var",
        "virtual",
        "volatile",
        "when",
        "where",
        "while",
        "#include",
        "#define",
        "#if",
        "#ifdef",
        "#ifndef",
        "#endif",
        "#else",
        "#pragma",
    ],
    consts: &["true", "false", "null", "nullptr", "NULL", "nil", "this", "self", "Self"],
    types: &[
        "void", "int", "char", "short", "long", "float", "double", "bool", "boolean", "byte", "signed", "unsigned",
        "size_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "int8_t", "int16_t", "int32_t", "int64_t", "string",
        "String",
    ],
    line_comments: &["//"],
    block: Some(("/*", "*/")),
    caps_types: true,
    ..lang("c")
};

static SHELL: Lang = Lang {
    keywords: &[
        "if", "then", "else", "elif", "fi", "case", "esac", "for", "while", "until", "do", "done", "in", "function",
        "select", "time", "return", "local", "export", "readonly", "declare", "typeset", "unset", "source", "alias",
        "exit", "break", "continue", "shift", "trap", "eval", "exec", "set", "emulate", "builtin", "command",
    ],
    consts: &["true", "false"],
    line_comments: &["#"],
    backtick: true,
    multiline_strings: true,
    dollar: true,
    commands: true,
    ..lang("shell")
};

static RUBY: Lang = Lang {
    keywords: &[
        "alias",
        "and",
        "begin",
        "break",
        "case",
        "class",
        "def",
        "defined?",
        "do",
        "else",
        "elsif",
        "end",
        "ensure",
        "for",
        "if",
        "in",
        "module",
        "next",
        "not",
        "or",
        "redo",
        "rescue",
        "retry",
        "return",
        "super",
        "then",
        "undef",
        "unless",
        "until",
        "when",
        "while",
        "yield",
        "require",
        "require_relative",
        "attr_accessor",
        "attr_reader",
        "attr_writer",
        "private",
        "protected",
        "public",
    ],
    consts: &["true", "false", "nil", "self"],
    line_comments: &["#"],
    caps_types: true,
    ..lang("ruby")
};

static PHP: Lang = Lang {
    keywords: &[
        "abstract",
        "as",
        "break",
        "case",
        "catch",
        "class",
        "clone",
        "const",
        "continue",
        "declare",
        "default",
        "do",
        "echo",
        "else",
        "elseif",
        "enum",
        "extends",
        "final",
        "finally",
        "fn",
        "for",
        "foreach",
        "function",
        "global",
        "if",
        "implements",
        "include",
        "instanceof",
        "interface",
        "match",
        "namespace",
        "new",
        "private",
        "protected",
        "public",
        "readonly",
        "require",
        "require_once",
        "return",
        "static",
        "switch",
        "throw",
        "trait",
        "try",
        "use",
        "var",
        "while",
        "yield",
    ],
    consts: &["true", "false", "null", "TRUE", "FALSE", "NULL"],
    line_comments: &["//", "#"],
    block: Some(("/*", "*/")),
    dollar: true,
    caps_types: true,
    ..lang("php")
};

static LUA: Lang = Lang {
    keywords: &[
        "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local", "not", "or",
        "repeat", "return", "then", "until", "while",
    ],
    consts: &["true", "false", "nil", "self"],
    line_comments: &["--"],
    ..lang("lua")
};

static SQL: Lang = Lang {
    keywords: &[
        "select",
        "from",
        "where",
        "insert",
        "into",
        "values",
        "update",
        "set",
        "delete",
        "create",
        "table",
        "alter",
        "drop",
        "index",
        "view",
        "join",
        "left",
        "right",
        "inner",
        "outer",
        "full",
        "cross",
        "on",
        "group",
        "by",
        "order",
        "having",
        "limit",
        "offset",
        "as",
        "and",
        "or",
        "not",
        "is",
        "in",
        "exists",
        "distinct",
        "union",
        "all",
        "primary",
        "key",
        "foreign",
        "references",
        "default",
        "unique",
        "check",
        "constraint",
        "case",
        "when",
        "then",
        "else",
        "end",
        "begin",
        "commit",
        "rollback",
        "transaction",
        "with",
        "returning",
        "if",
        "replace",
        "function",
        "trigger",
        "returns",
        "language",
        "grant",
        "revoke",
        "policy",
        "enable",
        "using",
        "cascade",
        "asc",
        "desc",
        "like",
        "ilike",
        "between",
    ],
    consts: &["null", "true", "false"],
    types: &[
        "int",
        "integer",
        "bigint",
        "smallint",
        "text",
        "varchar",
        "char",
        "boolean",
        "bool",
        "date",
        "timestamp",
        "timestamptz",
        "uuid",
        "json",
        "jsonb",
        "serial",
        "bigserial",
        "numeric",
        "decimal",
        "real",
        "float",
    ],
    line_comments: &["--"],
    block: Some(("/*", "*/")),
    ci_keywords: true,
    ..lang("sql")
};

static MARKUP: Lang = Lang { tags: true, consts: &[], ..lang("html") };

static CSS: Lang = Lang {
    keywords: &["!important", "@media", "@import", "@keyframes", "@font-face", "@supports", "@layer", "@apply"],
    line_comments: &["//"],
    block: Some(("/*", "*/")),
    keys: true,
    dash_ident: true,
    ..lang("css")
};

static JSON: Lang = Lang {
    consts: &["true", "false", "null"],
    line_comments: &["//"],
    block: Some(("/*", "*/")),
    keys: true,
    ..lang("json")
};

static YAML: Lang = Lang {
    consts: &["true", "false", "null", "yes", "no", "~"],
    line_comments: &["#"],
    keys: true,
    dash_ident: true,
    ..lang("yaml")
};

static TOML: Lang =
    Lang { consts: &["true", "false"], line_comments: &["#"], keys: true, dash_ident: true, ..lang("toml") };

/// Ficheros de configuración sencillos: `.env`, `.gitignore`, `.zshrc`…
static CONF: Lang = Lang { line_comments: &["#"], keys: true, ..lang("conf") };

static DOCKER: Lang = Lang {
    keywords: &[
        "from",
        "run",
        "cmd",
        "copy",
        "add",
        "env",
        "arg",
        "workdir",
        "expose",
        "entrypoint",
        "label",
        "user",
        "volume",
        "onbuild",
        "healthcheck",
        "shell",
        "stopsignal",
        "as",
    ],
    line_comments: &["#"],
    dollar: true,
    ci_keywords: true,
    ..lang("dockerfile")
};

static MAKE: Lang = Lang {
    keywords: &["ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include", "define", "endef", "export"],
    line_comments: &["#"],
    dollar: true,
    keys: true,
    ..lang("make")
};

/// Lenguaje según el nombre del fichero.
pub fn detect(path: &str) -> &'static Lang {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "dockerfile" | "containerfile" => return &DOCKER,
        "makefile" | "gnumakefile" | "justfile" => return &MAKE,
        "cargo.lock" | "poetry.lock" | "uv.lock" => return &TOML,
        ".zshrc" | ".zshenv" | ".zprofile" | ".bashrc" | ".bash_profile" | ".profile" | "pkgbuild" => return &SHELL,
        ".gitignore" | ".gitattributes" | ".dockerignore" | ".npmrc" | ".editorconfig" | ".gitmodules" => return &CONF,
        _ => {},
    }
    if lower.starts_with(".env") || lower.starts_with("dockerfile.") {
        return if lower.starts_with(".env") { &CONF } else { &DOCKER };
    }
    let ext = match lower.rsplit_once('.') {
        Some((_, e)) => e,
        None => return &PLAIN,
    };
    by_extension(ext)
}

fn by_extension(ext: &str) -> &'static Lang {
    match ext {
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "astro" | "vue" | "svelte" => &JS,
        "rs" => &RUST,
        "py" | "pyi" => &PYTHON,
        "go" => &GO,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" | "java" | "kt" | "kts" | "swift" | "cs"
        | "dart" | "scala" | "zig" | "groovy" | "gradle" | "glsl" | "wgsl" | "metal" | "proto" => &CLIKE,
        "sh" | "bash" | "zsh" | "fish" | "ksh" => &SHELL,
        "rb" | "rake" | "gemspec" | "ex" | "exs" => &RUBY,
        "php" => &PHP,
        "lua" => &LUA,
        "sql" => &SQL,
        "html" | "htm" | "xml" | "svg" | "plist" | "xhtml" | "vtt" => &MARKUP,
        "css" | "scss" | "sass" | "less" => &CSS,
        "json" | "jsonc" | "json5" | "webmanifest" | "lock" => &JSON,
        "yml" | "yaml" => &YAML,
        "toml" => &TOML,
        "ini" | "cfg" | "conf" | "properties" | "env" => &CONF,
        "md" | "mdx" | "markdown" => &MARKDOWN,
        "mk" => &MAKE,
        _ => &PLAIN,
    }
}

/// Segmentos `(fin, tipo)` contiguos desde el byte 0.
fn push(out: &mut Vec<(u32, Tok)>, end: usize, tok: Tok) {
    if let Some(last) = out.last_mut() {
        if last.1 == tok {
            last.0 = end as u32;
            return;
        }
        if last.0 as usize >= end {
            return;
        }
    }
    out.push((end as u32, tok));
}

fn find(b: &[u8], from: usize, pat: &str) -> Option<usize> {
    let p = pat.as_bytes();
    if from > b.len() || p.is_empty() {
        return None;
    }
    b[from..].windows(p.len()).position(|w| w == p).map(|i| i + from)
}

/// Fin (exclusivo) de una cadena que empieza justo después de la comilla `q`.
fn scan_string(b: &[u8], mut i: usize, q: u8) -> Option<usize> {
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            c if c == q => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn next_non_space(b: &[u8], mut i: usize) -> Option<u8> {
    while i < b.len() {
        if b[i] != b' ' && b[i] != b'\t' {
            return Some(b[i]);
        }
        i += 1;
    }
    None
}

fn prev_non_space(b: &[u8], i: usize) -> Option<u8> {
    b[..i].iter().rev().copied().find(|&c| c != b' ' && c != b'\t')
}

/// Palabra que acaba justo antes de `i` (saltando espacios): `return <div>`.
fn prev_word(line: &str, i: usize) -> &str {
    let b = line.as_bytes();
    let mut e = i;
    while e > 0 && (b[e - 1] == b' ' || b[e - 1] == b'\t') {
        e -= 1;
    }
    let mut s = e;
    while s > 0 && is_ident(b[s - 1]) {
        s -= 1;
    }
    &line[s..e]
}

/// Lo que se busca el final de unos genéricos. Se mira desde cada nombre: sin tope, una línea de
/// `a<a<a<…` costaría su largo al cuadrado.
const MAX_GENERICS: usize = 256;

/// `foo<T>(` o `foo::<T>(`: una llamada con genéricos.
fn generic_call(b: &[u8], mut i: usize) -> bool {
    if b[i..].starts_with(b"::<") {
        i += 2;
    }
    if b.get(i) != Some(&b'<') {
        return false;
    }
    let mut depth = 0;
    let end = b.len().min(i + MAX_GENERICS);
    while i < end {
        match b[i] {
            b'<' => depth += 1,
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return b.get(i + 1) == Some(&b'(');
                }
            },
            b'(' | b')' | b';' | b'{' | b'}' | b'=' => return false,
            _ => {},
        }
        i += 1;
    }
    false
}

/// Longitud en bytes del carácter UTF-8 que empieza con `c`.
fn utf8_len(c: u8) -> usize {
    match c {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

/// Colorea una línea que empieza en el estado `state`. Deja en `out` los segmentos y
/// devuelve el estado con el que empieza la siguiente.
pub fn highlight(lang: &Lang, line: &str, state: u8, out: &mut Vec<(u32, Tok)>) -> u8 {
    out.clear();
    match lang.family {
        Family::Plain => {
            push(out, line.len(), Tok::Plain);
            NORMAL
        },
        Family::Markdown => markdown::line(line, state, Some(out)),
        Family::Code => code(lang, line, state, out),
    }
}

/// Solo el estado al final de la línea, para recorrer ficheros enteros: sigue únicamente lo que
/// cruza líneas (comentarios y cadenas) sin clasificar palabras, varias veces más rápido que
/// `highlight` y con el mismo resultado.
pub fn advance(lang: &Lang, line: &str, state: u8) -> u8 {
    match lang.family {
        Family::Plain => NORMAL,
        Family::Markdown => markdown::line(line, state, None),
        Family::Code => code_state(lang, line, state),
    }
}

fn code_state(lang: &Lang, line: &str, state: u8) -> u8 {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    let close = match state {
        S_BLOCK => lang.block.map(|(_, c)| c),
        S_MARKUP_COMMENT => Some("-->"),
        S_TRIPLE_D => Some("\"\"\""),
        S_TRIPLE_S => Some("'''"),
        _ => None,
    };
    if let Some(c) = close {
        match find(b, 0, c) {
            Some(p) => i = p + c.len(),
            None => return state,
        }
    } else if state == S_TEMPLATE || state == S_STRING {
        let q = if state == S_TEMPLATE { b'`' } else { b'"' };
        match scan_string(b, 0, q) {
            Some(end) => i = end,
            None => return state,
        }
    }
    if lang.name == "toml" && i == 0 && line.trim_start().starts_with('[') {
        return NORMAL;
    }
    while i < n {
        let c = b[i];
        if !matches!(c, b'/' | b'#' | b'-' | b'<' | b'"' | b'\'' | b'`' | b'$') {
            i += 1;
            continue;
        }
        if let Some(lc) = lang.line_comments.iter().find(|p| b[i..].starts_with(p.as_bytes())) {
            let word_start = i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'(' | b';');
            if *lc != "#" || word_start {
                return NORMAL;
            }
        }
        if let Some((open, close)) = lang.block {
            if b[i..].starts_with(open.as_bytes()) {
                match find(b, i + open.len(), close) {
                    Some(p) => {
                        i = p + close.len();
                        continue;
                    },
                    None => return S_BLOCK,
                }
            }
        }
        if lang.tags && b[i..].starts_with(b"<!--") {
            match find(b, i + 4, "-->") {
                Some(p) => {
                    i = p + 3;
                    continue;
                },
                None => return S_MARKUP_COMMENT,
            }
        }
        if lang.triple && (b[i..].starts_with(b"\"\"\"") || b[i..].starts_with(b"'''")) {
            let delim = if c == b'"' { "\"\"\"" } else { "'''" };
            match find(b, i + 3, delim) {
                Some(p) => {
                    i = p + 3;
                    continue;
                },
                None => return if c == b'"' { S_TRIPLE_D } else { S_TRIPLE_S },
            }
        }
        if c == b'"' || (c == b'\'' && lang.single_quote) || (c == b'`' && lang.backtick) {
            match scan_string(b, i + 1, c) {
                Some(end) => {
                    i = end;
                    continue;
                },
                None => {
                    return if c == b'`' {
                        S_TEMPLATE
                    } else if lang.multiline_strings && c == b'"' {
                        S_STRING
                    } else {
                        NORMAL
                    }
                },
            }
        }
        if c == b'\'' {
            let close = if b.get(i + 1) == Some(&b'\\') { scan_string(b, i + 1, b'\'') } else { None };
            let simple = (i + 1 < n).then(|| i + 1 + utf8_len(b[i + 1])).filter(|&e| b.get(e) == Some(&b'\''));
            i = close.or(simple.map(|e| e + 1)).unwrap_or(i + 1);
            continue;
        }
        // `${#arr}`, `$(…)`: en `highlight` la variable entera es un token, así que lo de dentro
        // (un `#`, comillas) no abre nada.
        if c == b'$' && lang.dollar && lang.name != "javascript" {
            i += 1;
            if b.get(i) == Some(&b'{') || b.get(i) == Some(&b'(') {
                let close = if b[i] == b'{' { b'}' } else { b')' };
                while i < n && b[i] != close {
                    i += 1;
                }
                i = (i + 1).min(n);
            } else {
                let s = i;
                while i < n && (is_ident(b[i]) || (i == s && matches!(b[i], b'#' | b'?' | b'@' | b'*'))) {
                    i += 1;
                }
            }
            continue;
        }
        if c == b'#' && lang.name == "rust" && matches!(b.get(i + 1), Some(b'[') | Some(b'!')) {
            return NORMAL;
        }
        i += 1;
    }
    NORMAL
}

fn code(lang: &Lang, line: &str, state: u8, out: &mut Vec<(u32, Tok)>) -> u8 {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;

    // Lo que viene de la línea anterior.
    let close = match state {
        S_BLOCK => lang.block.map(|(_, c)| c),
        S_MARKUP_COMMENT => Some("-->"),
        S_TRIPLE_D => Some("\"\"\""),
        S_TRIPLE_S => Some("'''"),
        _ => None,
    };
    if let Some(c) = close {
        let tok = if state == S_BLOCK || state == S_MARKUP_COMMENT { Tok::Comment } else { Tok::Str };
        match find(b, 0, c) {
            Some(p) => {
                i = p + c.len();
                push(out, i, tok);
            },
            None => {
                push(out, n, tok);
                return state;
            },
        }
    } else if state == S_TEMPLATE || state == S_STRING {
        let q = if state == S_TEMPLATE { b'`' } else { b'"' };
        match scan_string(b, 0, q) {
            Some(end) => {
                i = end;
                push(out, i, Tok::Str);
            },
            None => {
                push(out, n, Tok::Str);
                return state;
            },
        }
    }

    // TOML: [sección]
    if lang.name == "toml" && i == 0 {
        let t = line.trim_start();
        if t.starts_with('[') {
            push(out, n, Tok::Type);
            return NORMAL;
        }
    }

    let mut first_word = true;
    let mut def_next = false;
    let mut tag_next = false;
    let mut in_tag = false;
    while i < n {
        let c = b[i];
        if c == b' ' || c == b'\t' {
            while i < n && (b[i] == b' ' || b[i] == b'\t') {
                i += 1;
            }
            push(out, i, Tok::Plain);
            continue;
        }
        // Comentarios de línea ('#' solo a comienzo de palabra: `${#arr}`, `a#b`…).
        if let Some(lc) = lang.line_comments.iter().find(|p| b[i..].starts_with(p.as_bytes())) {
            let word_start = i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'(' | b';');
            if *lc != "#" || word_start {
                push(out, n, Tok::Comment);
                return NORMAL;
            }
        }
        if let Some((open, close)) = lang.block {
            if b[i..].starts_with(open.as_bytes()) {
                match find(b, i + open.len(), close) {
                    Some(p) => {
                        i = p + close.len();
                        push(out, i, Tok::Comment);
                        continue;
                    },
                    None => {
                        push(out, n, Tok::Comment);
                        return S_BLOCK;
                    },
                }
            }
        }
        if lang.tags && b[i..].starts_with(b"<!--") {
            match find(b, i + 4, "-->") {
                Some(p) => {
                    i = p + 3;
                    push(out, i, Tok::Comment);
                    continue;
                },
                None => {
                    push(out, n, Tok::Comment);
                    return S_MARKUP_COMMENT;
                },
            }
        }
        // Cadenas.
        if lang.triple && (b[i..].starts_with(b"\"\"\"") || b[i..].starts_with(b"'''")) {
            let delim = if c == b'"' { "\"\"\"" } else { "'''" };
            match find(b, i + 3, delim) {
                Some(p) => {
                    i = p + 3;
                    push(out, i, Tok::Str);
                    continue;
                },
                None => {
                    push(out, n, Tok::Str);
                    return if c == b'"' { S_TRIPLE_D } else { S_TRIPLE_S };
                },
            }
        }
        if c == b'"' || (c == b'\'' && lang.single_quote) || (c == b'`' && lang.backtick) {
            match scan_string(b, i + 1, c) {
                Some(end) => {
                    let key = lang.keys && c != b'`' && next_non_space(b, end) == Some(b':');
                    i = end;
                    push(out, i, if key { Tok::Attr } else { Tok::Str });
                    first_word = false;
                    continue;
                },
                None => {
                    push(out, n, Tok::Str);
                    return if c == b'`' {
                        S_TEMPLATE
                    } else if lang.multiline_strings && c == b'"' {
                        S_STRING
                    } else {
                        NORMAL
                    };
                },
            }
        }
        // Rust (y Go): 'c' es un carácter; 'a sin cierre, una vida.
        if c == b'\'' {
            let close = if b.get(i + 1) == Some(&b'\\') { scan_string(b, i + 1, b'\'') } else { None };
            let simple = (i + 1 < n).then(|| i + 1 + utf8_len(b[i + 1])).filter(|&e| b.get(e) == Some(&b'\''));
            if let Some(end) = close.or(simple.map(|e| e + 1)) {
                i = end;
                push(out, i, Tok::Str);
            } else {
                i += 1;
                while i < n && is_ident(b[i]) {
                    i += 1;
                }
                push(out, i, Tok::Type);
            }
            continue;
        }
        // Números (también 0x1F, 1_000, 1.5e3, 12px).
        let starts_number = c.is_ascii_digit()
            || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit()) && (i == 0 || !is_ident(b[i - 1])));
        if starts_number && (i == 0 || !is_ident(b[i - 1])) {
            i += 1;
            while i < n && (is_ident(b[i]) || (b[i] == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit()))) {
                i += 1;
            }
            push(out, i, Tok::Number);
            first_word = false;
            continue;
        }
        // CSS: #rrggbb
        if lang.name == "css" && c == b'#' && b.get(i + 1).is_some_and(|d| d.is_ascii_hexdigit()) {
            i += 1;
            while i < n && b[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i < n && is_ident(b[i]) {
                // No era un color sino un #id.
                while i < n && (is_ident(b[i]) || b[i] == b'-') {
                    i += 1;
                }
                push(out, i, Tok::Type);
            } else {
                push(out, i, Tok::Number);
            }
            continue;
        }
        // Etiquetas: `<div`, `</Foo`, pero no `a<b` ni genéricos `Array<string>`.
        if lang.tags
            && c == b'<'
            && (b.get(i + 1).is_some_and(|d| d.is_ascii_alphabetic())
                || (b.get(i + 1) == Some(&b'/') && b.get(i + 2).is_some_and(|d| d.is_ascii_alphabetic())))
            && (!matches!(prev_non_space(b, i), Some(p) if is_ident(p) || p == b')' || p == b']')
                || lang.keywords.contains(&prev_word(line, i)))
        {
            i += if b[i + 1] == b'/' { 2 } else { 1 };
            push(out, i, Tok::Punct);
            tag_next = true;
            in_tag = true;
            continue;
        }
        if in_tag && (c == b'>' || (c == b'/' && b.get(i + 1) == Some(&b'>'))) {
            i += if c == b'/' { 2 } else { 1 };
            push(out, i, Tok::Punct);
            in_tag = false;
            continue;
        }
        // Variables: $foo, ${foo}, $1 (shell, PHP, Make, Dockerfile).
        if c == b'$' && lang.dollar && lang.name != "javascript" {
            let s = i;
            i += 1;
            if b.get(i) == Some(&b'{') || b.get(i) == Some(&b'(') {
                let close = if b[i] == b'{' { b'}' } else { b')' };
                while i < n && b[i] != close {
                    i += 1;
                }
                i = (i + 1).min(n);
            } else {
                while i < n && (is_ident(b[i]) || (i == s + 1 && matches!(b[i], b'#' | b'?' | b'@' | b'*'))) {
                    i += 1;
                }
            }
            push(out, i, Tok::Const);
            first_word = false;
            continue;
        }
        // Decoradores (@foo) y reglas de CSS (@media).
        if c == b'@' && b.get(i + 1).is_some_and(|d| d.is_ascii_alphabetic()) {
            i += 1;
            while i < n && (is_ident(b[i]) || b[i] == b'-' || b[i] == b'.') {
                i += 1;
            }
            let tok = if lang.name == "css" { Tok::Keyword } else { Tok::Attr };
            push(out, i, tok);
            continue;
        }
        // Atributos de Rust: #[derive(...)], #![...]
        if c == b'#' && lang.name == "rust" && matches!(b.get(i + 1), Some(b'[') | Some(b'!')) {
            push(out, n, Tok::Attr);
            return NORMAL;
        }
        // Preprocesador de C: #include, #define…
        if c == b'#' && lang.name == "c" && b.get(i + 1).is_some_and(|d| d.is_ascii_alphabetic()) {
            i += 1;
            while i < n && is_ident(b[i]) {
                i += 1;
            }
            push(out, i, Tok::Keyword);
            continue;
        }
        // `!important`
        if c == b'!' && lang.name == "css" && b[i..].starts_with(b"!important") {
            i += 10;
            push(out, i, Tok::Keyword);
            continue;
        }
        // Identificadores.
        let ident_start = c.is_ascii_alphabetic()
            || c == b'_'
            || c >= 0x80
            || (c == b'$' && lang.dollar && lang.name == "javascript");
        if ident_start {
            let s = i;
            i += utf8_len(c).max(1);
            while i < n
                && (is_ident(b[i])
                    || (lang.dollar && lang.name == "javascript" && b[i] == b'$')
                    || ((lang.dash_ident || in_tag) && b[i] == b'-' && b.get(i + 1).is_some_and(|&d| is_ident(d))))
            {
                i += 1;
            }
            // `defined?` en Ruby, `.class` de CSS…
            let word = &line[s..i];
            let next = b.get(i).copied();
            let after = next_non_space(b, i);
            let is_kw = if lang.ci_keywords {
                lang.keywords.iter().any(|k| k.eq_ignore_ascii_case(word))
            } else {
                lang.keywords.contains(&word)
            };
            let tok = if tag_next {
                tag_next = false;
                Tok::Tag
            } else if in_tag {
                if after == Some(b'=') {
                    Tok::Attr
                } else {
                    Tok::Plain
                }
            } else if def_next {
                Tok::Func
            } else if lang.keys && first_word && matches!(after, Some(b':') | Some(b'=')) && !is_kw {
                Tok::Attr
            } else if is_kw {
                Tok::Keyword
            } else if lang.consts.contains(&word) {
                Tok::Const
            } else if lang.types.contains(&word) {
                Tok::Type
            } else if next == Some(b'(')
                || (lang.name == "rust" && next == Some(b'!'))
                || generic_call(b, i)
                || (lang.commands && first_word)
                || (lang.name == "css" && s > 0 && b[s - 1] == b'.')
            {
                Tok::Func
            } else if lang.caps_types && word.as_bytes()[0].is_ascii_uppercase() {
                let all_caps = word.len() > 1 && word.bytes().all(|d| !d.is_ascii_lowercase());
                if all_caps {
                    Tok::Const
                } else {
                    Tok::Type
                }
            } else {
                Tok::Plain
            };
            def_next = tok == Tok::Keyword
                && matches!(word, "fn" | "def" | "function" | "func" | "fun" | "class" | "struct" | "enum" | "trait");
            first_word = false;
            push(out, i, tok);
            continue;
        }
        // Puntuación (un carácter completo, aunque sea multibyte).
        i = (i + utf8_len(c)).min(n);
        if c != b'-' || !lang.keys {
            // Una lista de YAML (`- clave: valor`) no cuenta como primera palabra.
            if !matches!(c, b'-' | b'{' | b'[' | b'(' | b'.') {
                first_word = false;
            }
        }
        push(out, i, Tok::Punct);
    }
    NORMAL
}

// ───────────────────────── Colores ─────────────────────────

/// Los colores del tema Geist de Vercel: las variables `--shiki-token-*` de vercel.com/geist
/// (`gray-1000`, `gray-900`, `pink-900`, `green-900`, `blue-900`, `purple-900` y `amber-900`), claras u
/// oscuras según el tema, repartidas como en el tema `css-variables` de Shiki. El estilo
/// (cursiva, negrita) no es del tema: es el de siempre.
pub fn paint_rgb(lang: &Lang, tok: Tok, dark: bool) -> (u32, u8) {
    let geist = |light: u32, night: u32| if dark { night } else { light };
    let text = geist(0x171717, 0xededed);
    let keyword = geist(0xc41562, 0xff518d);
    let string = geist(0x107d32, 0x00ca52);
    let constant = geist(0x0064e2, 0x50a8ff);
    let function = geist(0x7c00c9, 0xc472fb);
    let color = match tok {
        Tok::Plain | Tok::Punct | Tok::Strong | Tok::Emphasis => text,
        Tok::Heading(1) => constant,
        Tok::Heading(2) | Tok::Link => function,
        Tok::Heading(_) => geist(0x925000, 0xffb224),
        Tok::Comment | Tok::Marker => geist(0x4d4d4d, 0xa1a1a1),
        Tok::Keyword | Tok::CodeKey => keyword,
        // Las claves de JSON y YAML van como palabras clave; los atributos de HTML, como funciones.
        Tok::Attr if lang.keys && !lang.tags => keyword,
        Tok::Func | Tok::Type | Tok::Attr => function,
        Tok::Str | Tok::Tag => string,
        Tok::Number | Tok::Const => constant,
    };
    let style = match tok {
        Tok::Comment | Tok::Emphasis => ITALIC,
        Tok::Heading(_) | Tok::Strong => BOLD,
        _ => REGULAR,
    };
    (color, style)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geist_colors() {
        let (kw, _) = paint_rgb(detect("a.ts"), Tok::Keyword, true);
        assert_eq!(kw, 0xff518d);
        let (s, _) = paint_rgb(detect("a.ts"), Tok::Str, false);
        assert_eq!(s, 0x107d32);
        // Claves de JSON en rosa; atributos de JSX en morado.
        assert_eq!(paint_rgb(detect("a.json"), Tok::Attr, true).0, kw);
        assert_ne!(paint_rgb(detect("a.tsx"), Tok::Attr, true).0, kw);
    }

    fn toks(lang: &Lang, line: &str, state: u8) -> (Vec<(String, Tok)>, u8) {
        let mut out = Vec::new();
        let st = highlight(lang, line, state, &mut out);
        let mut start = 0;
        let mut v = Vec::new();
        for (end, t) in out {
            let s = &line[start..end as usize];
            if !s.trim().is_empty() {
                v.push((s.trim().to_string(), t));
            }
            start = end as usize;
        }
        assert_eq!(start, line.len(), "los segmentos cubren la línea");
        (v, st)
    }

    /// Una línea enorme (un fichero minificado, o hecho a propósito) tarda según su largo.
    #[test]
    fn unfinished_generics_stay_linear() {
        let (ts, mut out) = (detect("a.ts"), Vec::new());
        let start = std::time::Instant::now();
        highlight(ts, &"a<".repeat(40_000), NORMAL, &mut out);
        assert!(start.elapsed().as_secs_f32() < 2.0, "{:?}", start.elapsed());
        let start = std::time::Instant::now();
        for s in ["a<", "[a](", "*b*a<", "_a ", "**a *"] {
            highlight(detect("a.md"), &s.repeat(20_000), NORMAL, &mut out);
        }
        assert!(start.elapsed().as_secs_f32() < 3.0, "{:?}", start.elapsed());
        let (v, _) = toks(detect("a.md"), "a <b>x</b> 1 < 2 *<i>* <kbd>", NORMAL);
        assert_eq!(v.iter().filter(|(_, t)| *t == Tok::Tag).count(), 4, "{v:?}");
        let (v, _) = toks(detect("a.md"), "_a *f* **d** y __e__ con *c", NORMAL);
        let styled: Vec<&str> =
            v.iter().filter(|(_, t)| matches!(t, Tok::Strong | Tok::Emphasis)).map(|(s, _)| s.as_str()).collect();
        assert_eq!(styled, ["f", "d", "e"]);
        let (v, _) = toks(ts, "const m = crear<Map<string, Array<number>>>(x)", NORMAL);
        assert_eq!(tok_of(&v, "crear"), Some(Tok::Func));
    }

    fn tok_of(v: &[(String, Tok)], s: &str) -> Option<Tok> {
        v.iter().find(|(w, _)| w == s).map(|(_, t)| *t)
    }

    #[test]
    fn javascript() {
        let (v, st) = toks(detect("a.ts"), "import { z } from 'astro:schema' // hola", NORMAL);
        assert_eq!(tok_of(&v, "import"), Some(Tok::Keyword));
        assert_eq!(tok_of(&v, "'astro:schema'"), Some(Tok::Str));
        assert_eq!(tok_of(&v, "// hola"), Some(Tok::Comment));
        assert_eq!(st, NORMAL);
        let (v, _) = toks(detect("a.tsx"), "const x = useState<string>(0); return <Foo bar=\"1\" />", NORMAL);
        assert_eq!(tok_of(&v, "useState"), Some(Tok::Func));
        assert_eq!(tok_of(&v, "string"), Some(Tok::Type));
        assert_eq!(tok_of(&v, "Foo"), Some(Tok::Tag));
        assert_eq!(tok_of(&v, "bar"), Some(Tok::Attr));
        assert_eq!(tok_of(&v, "0"), Some(Tok::Number));
        // Comentario de bloque y plantilla que siguen en la línea siguiente.
        let (_, st) = toks(detect("a.js"), "let a = 1 /* empieza", NORMAL);
        assert_eq!(st, S_BLOCK);
        let (v, st) = toks(detect("a.js"), "sigue */ let b", st);
        assert_eq!(tok_of(&v, "sigue */"), Some(Tok::Comment));
        assert_eq!(tok_of(&v, "let"), Some(Tok::Keyword));
        assert_eq!(st, NORMAL);
        let (_, st) = toks(detect("a.js"), "const s = `hola", NORMAL);
        assert_eq!(st, S_TEMPLATE);
    }

    #[test]
    fn rust() {
        let (v, _) =
            toks(detect("main.rs"), "pub fn draw<'a>(c: &'a str) -> Option<u8> { println!(\"{c}\"); 'x' }", NORMAL);
        assert_eq!(tok_of(&v, "pub"), Some(Tok::Keyword));
        assert_eq!(tok_of(&v, "draw"), Some(Tok::Func));
        assert_eq!(tok_of(&v, "Option"), Some(Tok::Type));
        assert_eq!(tok_of(&v, "u8"), Some(Tok::Type));
        assert_eq!(tok_of(&v, "println"), Some(Tok::Func));
        assert_eq!(tok_of(&v, "'x'"), Some(Tok::Str));
        assert_eq!(tok_of(&v, "'a"), Some(Tok::Type));
        let (v, _) = toks(detect("main.rs"), "#[derive(Debug)]", NORMAL);
        assert_eq!(v[0].1, Tok::Attr);
    }

    #[test]
    fn advance_matches_highlight() {
        let lines = [
            "let a = `hola",
            "sigue ${x} y`; /* abre",
            "cierra */ const s = \"a\\\"b\" // c",
            "echo ${#arr} 'x' # c",
            "def f(): \"\"\"doc",
            "fin\"\"\" + '#'",
            "let c = '\"'; let l: &'a str = \"x",
            "y\"; #[derive(Debug)]",
            "<!-- comentario",
            "--> <div a=\"1\">",
            "SELECT 'a' -- c",
            "x = 1 # c",
            "[section]",
            "a: 'b' # c",
        ];
        for name in ["a.js", "a.rs", "a.sh", "a.py", "a.html", "a.sql", "a.toml", "a.yml", "a.c", "a.css", "a.go"] {
            let lang = detect(name);
            let (mut s1, mut s2) = (NORMAL, NORMAL);
            let mut scratch = Vec::new();
            for l in lines {
                s1 = highlight(lang, l, s1, &mut scratch);
                s2 = advance(lang, l, s2);
                assert_eq!(s1, s2, "{name}: {l}");
            }
        }
    }

    #[test]
    fn markdown_frontmatter_and_rules() {
        let md = detect("SKILL.md");
        let mut state = NORMAL;
        for (line, word, expected) in [
            ("---", "---", Tok::Marker),
            ("name: astro", "name", Tok::CodeKey),
            ("metadata:", "metadata", Tok::CodeKey),
            ("  authors: \"Astro Team\"", "\"Astro Team\"", Tok::Str),
            ("  enabled: true", "true", Tok::Const),
            ("---", "---", Tok::Marker),
            ("# Astro Usage Guide", "Astro Usage Guide", Tok::Heading(1)),
            ("---", "---", Tok::Marker),
            ("name: astro", "name: astro", Tok::Plain),
            ("## Quick Reference", "Quick Reference", Tok::Heading(2)),
            ("### Example `astro.config.ts`", "astro.config.ts", Tok::Str),
        ] {
            let (v, next) = toks(md, line, state);
            assert_eq!(next, advance(md, line, state));
            assert_eq!(tok_of(&v, word), Some(expected), "{line}");
            state = next;
        }
        let after_rule = advance(md, "---", NORMAL);
        let body = advance(md, "Comienzo del documento.", after_rule);
        assert_eq!(tok_of(&toks(md, "# Título", body).0, "Título"), Some(Tok::Heading(1)));
        for dark in [false, true] {
            let color = |tok| paint_rgb(md, tok, dark).0;
            assert_ne!(color(Tok::Heading(1)), color(Tok::Heading(2)));
            assert_ne!(color(Tok::Heading(2)), color(Tok::Heading(3)));
            assert_ne!(color(Tok::Marker), color(Tok::Plain));
            assert_eq!(color(Tok::CodeKey), paint_rgb(&YAML, Tok::Attr, dark).0);
        }
    }

    #[test]
    fn markdown_inline() {
        let md = detect("readme.mdx");
        let (v, _) = toks(md, "- **Consulta [la guía](a(b)c) y `npm` ahora** o *mañana*.", NORMAL);
        for (word, tok) in [
            ("-", Tok::Keyword),
            ("Consulta", Tok::Strong),
            ("la guía", Tok::Link),
            ("a(b)c", Tok::Comment),
            ("npm", Tok::Str),
            ("ahora", Tok::Strong),
            ("mañana", Tok::Emphasis),
        ] {
            assert_eq!(tok_of(&v, word), Some(tok), "{word}");
        }
        let (v, _) = toks(md, "1. [x] Listo", NORMAL);
        assert_eq!(tok_of(&v, "[x]"), Some(Tok::Str));
        let (v, _) = toks(md, "> ``a ` b``", NORMAL);
        assert_eq!(tok_of(&v, "a ` b"), Some(Tok::Str));
        for line in ["#etiqueta", r"\*hola\*", "sin_cambio_aquí", "3.14", "`sin cerrar", "ñ **😅"] {
            assert_eq!(toks(md, line, NORMAL).0, [(line.to_owned(), Tok::Plain)]);
        }
    }

    #[test]
    fn markdown_fenced_code() {
        let md = detect("a.md");
        let mut state = NORMAL;
        for (line, word, expected) in [
            ("```rust", "rust", Tok::Type),
            ("fn demo() {}", "fn", Tok::Keyword),
            ("```", "```", Tok::Marker),
            ("~~~ts title=test", "ts title=test", Tok::Type),
            ("const x = /* abre", "const", Tok::Keyword),
            ("```", "```", Tok::Comment),
            ("sigue */ 1", "sigue */", Tok::Comment),
            ("~~~", "~~~", Tok::Marker),
            ("````md", "md", Tok::Type),
            ("```", "```", Tok::Str),
            ("````", "````", Tok::Marker),
            ("# Fin", "Fin", Tok::Heading(1)),
        ] {
            let (v, next) = toks(md, line, state);
            assert_eq!(next, advance(md, line, state));
            assert_eq!(tok_of(&v, word), Some(expected), "{line}");
            state = next;
        }
    }

    #[test]
    fn others() {
        let (v, st) = toks(detect("x.py"), "def foo(self): \"\"\"doc", NORMAL);
        assert_eq!(tok_of(&v, "foo"), Some(Tok::Func));
        assert_eq!(st, S_TRIPLE_D);
        let (v, _) = toks(detect("ci.yml"), "  runs-on: ubuntu-latest # so", NORMAL);
        assert_eq!(tok_of(&v, "runs-on"), Some(Tok::Attr));
        assert_eq!(tok_of(&v, "# so"), Some(Tok::Comment));
        let (v, _) = toks(detect("package.json"), "  \"name\": \"midterm\",", NORMAL);
        assert_eq!(tok_of(&v, "\"name\""), Some(Tok::Attr));
        assert_eq!(tok_of(&v, "\"midterm\""), Some(Tok::Str));
        let (v, _) = toks(detect("run.sh"), "echo \"$HOME\" ${#arr} # fin", NORMAL);
        assert_eq!(tok_of(&v, "echo"), Some(Tok::Func));
        assert_eq!(tok_of(&v, "${#arr}"), Some(Tok::Const));
        assert_eq!(tok_of(&v, "# fin"), Some(Tok::Comment));
        let (v, _) = toks(detect("Cargo.toml"), "[dependencies]", NORMAL);
        assert_eq!(v[0].1, Tok::Type);
        let (v, _) = toks(detect("a.css"), ".btn { color: #fff !important; }", NORMAL);
        assert_eq!(tok_of(&v, "btn"), Some(Tok::Func));
        assert_eq!(tok_of(&v, "#fff"), Some(Tok::Number));
        assert_eq!(tok_of(&v, "!important"), Some(Tok::Keyword));
        // UTF-8: los cortes caen siempre en límites de carácter.
        let (_, _) = toks(detect("a.ts"), "const ñandú = 'café' // ¿qué?", NORMAL);
        let (_, _) = toks(detect("a.md"), "## Título con `código` y **negrita** ñ", NORMAL);
    }
}
