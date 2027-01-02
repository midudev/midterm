//! Local syntax parsing with tree-sitter for detecting syntax errors in the editor.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: usize,
    pub col: usize,
    pub end: usize,
    /// When a grammar token is missing, its node kind (`node.kind()`); otherwise a generic error.
    pub missing: Option<String>,
}

pub struct Parser(tree_sitter::Parser);

impl Parser {
    pub fn new(ext: &str) -> Option<Self> {
        let language = match ext {
            "ts" | "cts" | "mts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            "tsx" => tree_sitter_typescript::LANGUAGE_TSX,
            "js" | "mjs" | "cjs" | "jsx" => tree_sitter_javascript::LANGUAGE,
            "rs" => tree_sitter_rust::LANGUAGE,
            "py" | "pyi" => tree_sitter_python::LANGUAGE,
            "go" => tree_sitter_go::LANGUAGE,
            "html" | "htm" => tree_sitter_html::LANGUAGE,
            "css" => tree_sitter_css::LANGUAGE,
            _ => return None,
        };
        let mut p = tree_sitter::Parser::new();
        p.set_language(&language.into()).ok()?;
        Some(Self(p))
    }

    pub fn errors(&mut self, text: &str, ext: &str) -> Vec<SyntaxError> {
        let Some(tree) = self.0.parse(text, None) else { return Vec::new() };
        let mut cursor = tree.walk();
        let mut errors = Vec::new();
        // Only descend into branches containing errors. Iterative so deeply nested inputs cannot stack-overflow.
        loop {
            let node = cursor.node();
            if node.is_error() || node.is_missing() || node.kind() == "erroneous_end_tag" {
                let p = node.start_position();
                let q = node.end_position();
                errors.push(SyntaxError {
                    line: p.row,
                    col: p.column,
                    end: if q.row == p.row { q.column } else { p.column + 1 },
                    missing: node.is_missing().then(|| node.kind().to_owned()),
                });
                if errors.len() >= 64 {
                    break;
                }
            } else if (node.has_error() || matches!(ext, "htm" | "html")) && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return errors;
                }
            }
        }
        errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_sitter_grammars() {
        for (ext, good, bad) in [
            ("js", "const x = 1", "const x = ;"),
            ("ts", "let x: number = 1", "let x: = 1"),
            ("tsx", "const x = <div />", "const x = <div>"),
            ("py", "print(42)", "print("),
            ("rs", "fn main() {}", "fn main( {"),
            ("go", "package main\nfunc main() {}\n", "func main( {"),
            ("css", "p { color: red }", "p { color: red"),
            ("html", "<div></div>", "<div></p>"),
        ] {
            let mut p = Parser::new(ext).unwrap_or_else(|| panic!("sin parser para {ext}"));
            assert!(p.errors(good, ext).is_empty(), "{ext}");
            assert!(!p.errors(bad, ext).is_empty(), "{ext}");
        }
        assert!(Parser::new("txt").is_none());
    }
}
