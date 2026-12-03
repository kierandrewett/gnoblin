//! A directory of files, a read of it, and the text of what the read said.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use gnoblin_kdl::{Loaded, Node, Options, Scalar, Severity, load};
use tempfile::TempDir;

pub struct Home {
    pub dir: TempDir,
}

impl Home {
    pub fn new() -> Home {
        Home {
            dir: tempfile::tempdir().expect("a temporary directory"),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
        fs::write(&path, text).expect("the file");
        path
    }

    pub fn load(&self) -> Loaded {
        load(
            &self.path("config.kdl"),
            &Options {
                home: Some(self.dir.path().join("home")),
                ..Options::default()
            },
        )
    }
}

/// Every message, in order, as `severity: place: text`.
pub fn messages(loaded: &Loaded) -> Vec<String> {
    loaded
        .diagnostics
        .iter()
        .map(|found| found.render_with_severity(&loaded.sources))
        .collect()
}

pub fn errors(loaded: &Loaded) -> Vec<String> {
    loaded
        .diagnostics
        .iter()
        .filter(|found| found.severity == Severity::Error)
        .map(|found| found.render(&loaded.sources))
        .collect()
}

pub fn warnings(loaded: &Loaded) -> Vec<String> {
    loaded
        .diagnostics
        .iter()
        .filter(|found| found.severity == Severity::Warning)
        .map(|found| found.render(&loaded.sources))
        .collect()
}

/// The merged tree as compact text, one node per line, children indented: `name arg arg prop=value`.
pub fn dump(nodes: &[Node]) -> String {
    fn scalar(value: &Scalar) -> String {
        match value {
            Scalar::Null => "#null".to_owned(),
            Scalar::Bool(flag) => format!("#{flag}"),
            Scalar::Bare(flag) => format!("\"{flag}\""),
            Scalar::Int(number) => number.to_string(),
            Scalar::Float(number) => number.to_string(),
            Scalar::Str(text) => format!("{text:?}"),
        }
    }
    fn walk(nodes: &[Node], depth: usize, out: &mut String) {
        for node in nodes {
            out.push_str(&"  ".repeat(depth));
            out.push_str(&node.name);
            for arg in &node.args {
                out.push(' ');
                out.push_str(&scalar(&arg.value));
            }
            for prop in &node.props {
                out.push_str(&format!(" {}={}", prop.name, scalar(&prop.value)));
            }
            if let Some(children) = &node.children {
                out.push_str(" {");
                out.push('\n');
                walk(children, depth + 1, out);
                out.push_str(&"  ".repeat(depth));
                out.push('}');
            }
            out.push('\n');
        }
    }
    let mut out = String::new();
    walk(nodes, 0, &mut out);
    out
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}
