//! Saved workspace layouts (`~/.config/midterm/layouts.toml`): lets users save a multi-pane
//! space (the directory of each terminal and how the space is split) and reopen it from the
//! command palette (`⌘P`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::layout::Node;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub name: String,
    pub panes: Vec<SavedPane>,
    /// The split tree in pre-order (see `shape`). Without it, or if it does not match, the panes
    /// are arranged automatically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shape: Vec<String>,
}

/// Pre-order description of `tree`: `"pane"`, or `"h 0.5"` / `"v 0.5"` (side by side or stacked,
/// with the share of the first) followed by its two parts.
pub fn shape(tree: &Node) -> Vec<String> {
    fn walk(node: &Node, out: &mut Vec<String>) {
        match node {
            Node::Leaf { .. } => out.push("pane".into()),
            Node::Split { horizontal, ratio, a, b } => {
                out.push(format!("{} {ratio:.3}", if *horizontal { 'h' } else { 'v' }));
                walk(a, out);
                walk(b, out);
            },
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
}

/// The tree described by `shape`, with the first of `ids` as its panes.
pub fn tree(shape: &[String], ids: &[usize]) -> Option<Node> {
    fn walk<'a>(shape: &mut impl Iterator<Item = &'a String>, ids: &mut impl Iterator<Item = usize>) -> Option<Node> {
        let part = shape.next()?;
        if part == "pane" {
            return ids.next().map(Node::leaf);
        }
        let (dir, ratio) = part.split_once(' ')?;
        let horizontal = matches!(dir, "h" | "v").then_some(dir == "h")?;
        let ratio = ratio.parse::<f32>().ok().filter(|r| (0.05..=0.95).contains(r))?;
        let (a, b) = (walk(shape, ids)?, walk(shape, ids)?);
        Some(Node::Split { horizontal, ratio, a: Box::new(a), b: Box::new(b) })
    }
    // Each level of the tree needs a pane: more parts than that is not a tree (nor a safe depth).
    if shape.len() > 2 * ids.len() {
        return None;
    }
    let mut parts = shape.iter();
    walk(&mut parts, &mut ids.iter().copied()).filter(|_| parts.next().is_none())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPane {
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct LayoutFile {
    #[serde(default)]
    layouts: Vec<SavedLayout>,
}

pub fn layouts_path() -> PathBuf {
    config::config_dir().join("layouts.toml")
}

pub fn load_all() -> Vec<SavedLayout> {
    load_from(&layouts_path())
}

fn load_from(path: &Path) -> Vec<SavedLayout> {
    let Ok(text) = config::read_text(path) else { return Vec::new() };
    toml::from_str::<LayoutFile>(&text).map(|f| f.layouts).unwrap_or_default()
}

pub fn save(layout: SavedLayout) -> Result<(), String> {
    save_to(&layouts_path(), layout)
}

fn save_to(path: &Path, layout: SavedLayout) -> Result<(), String> {
    let previous = config::read_text(path).ok();
    // A mistake made editing it by hand must not cost the saved ones.
    let mut existing = match &previous {
        Some(text) => toml::from_str::<LayoutFile>(text).map_err(|e| format!("layouts.toml: {}", e.message()))?.layouts,
        None => Vec::new(),
    };
    if let Some(slot) = existing.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&layout.name)) {
        *slot = layout;
    } else {
        existing.push(layout);
    }
    let file = LayoutFile { layouts: existing };
    let serialized = toml::to_string_pretty(&file).map_err(|e| e.to_string())?;
    config::replace_text(path, previous.as_deref(), &serialized).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_workspace_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layouts.toml");
        let a = SavedLayout {
            name: "Fullstack".into(),
            panes: vec![
                SavedPane { cwd: "/tmp/api".into(), command: Some("cargo watch".into()) },
                SavedPane { cwd: "/tmp/web".into(), command: None },
            ],
            shape: vec!["h 0.300".into(), "pane".into(), "pane".into()],
        };
        save_to(&path, a.clone()).unwrap();
        assert_eq!(load_from(&path), vec![a.clone()]);
        // The same name replaces it.
        save_to(&path, SavedLayout { name: "fullstack".into(), ..a.clone() }).unwrap();
        assert_eq!(load_from(&path).len(), 1);
        std::fs::write(&path, "[[layouts]\nname = ").unwrap();
        assert!(save_to(&path, a).is_err());
        assert!(std::fs::read_to_string(&path).unwrap().contains("name = "));
    }

    #[test]
    fn keeps_how_the_space_is_split() {
        let split = |horizontal, ratio, a, b| Node::Split { horizontal, ratio, a: Box::new(a), b: Box::new(b) };
        let saved = split(true, 0.25, Node::leaf(7), split(false, 0.5, Node::leaf(8), Node::leaf(9)));
        let parts = shape(&saved);
        assert_eq!(parts, ["h 0.250", "pane", "v 0.500", "pane", "pane"]);
        let back = tree(&parts, &[1, 2, 3, 4]).unwrap();
        assert_eq!(shape(&back), parts);
        let mut ids = Vec::new();
        back.panes(&mut ids);
        assert_eq!(ids, [1, 2, 3]);
        for bad in
            [&["h 0.5", "pane"][..], &["pane", "pane"], &["x 0.5", "pane", "pane"], &["h 9", "pane", "pane"], &[]]
        {
            let bad: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
            assert!(tree(&bad, &[1, 2]).is_none(), "{bad:?}");
        }
    }
}
