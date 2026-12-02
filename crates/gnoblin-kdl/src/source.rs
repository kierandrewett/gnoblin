//! Files, spans and the `file:line:column` text every problem message starts with.

use std::fmt;
use std::path::{Path, PathBuf};

/// One file read for the document. Ids are handed out in the order the files are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(usize);

/// A byte range in one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    /// The file the range is in.
    pub file: FileId,
    /// The offset of its first byte.
    pub start: usize,
    /// How many bytes it covers.
    pub len: usize,
}

/// A line and a column, both counted from 1. The column counts characters, not bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// The line.
    pub line: usize,
    /// The column.
    pub column: usize,
}

struct SourceFile {
    path: PathBuf,
    text: String,
    line_starts: Vec<usize>,
}

/// Every file the document was built from, so a [`Span`] can be turned back into a place.
#[derive(Default)]
pub struct Sources {
    files: Vec<SourceFile>,
    base: Option<PathBuf>,
}

impl Sources {
    /// A table whose display paths are relative to `base` where they lie under it: the directory of the main file.
    #[must_use]
    pub fn with_base(base: PathBuf) -> Self {
        Self {
            files: Vec::new(),
            base: Some(base),
        }
    }

    /// Records a file and its text.
    pub fn add(&mut self, path: PathBuf, text: String) -> FileId {
        let mut line_starts = vec![0];
        line_starts.extend(
            text.bytes()
                .enumerate()
                .filter(|(_, byte)| *byte == b'\n')
                .map(|(index, _)| index + 1),
        );
        self.files.push(SourceFile {
            path,
            text,
            line_starts,
        });
        FileId(self.files.len() - 1)
    }

    /// The path the file was read from.
    #[must_use]
    pub fn path(&self, file: FileId) -> &Path {
        &self.files[file.0].path
    }

    /// The text of the file.
    #[must_use]
    pub fn text(&self, file: FileId) -> &str {
        &self.files[file.0].text
    }

    /// Every file read, in reading order.
    pub fn files(&self) -> impl Iterator<Item = (FileId, &Path)> {
        self.files
            .iter()
            .enumerate()
            .map(|(index, file)| (FileId(index), file.path.as_path()))
    }

    /// The path as a message shows it: relative to the main file's directory where it lies under it.
    #[must_use]
    pub fn display_path(&self, path: &Path) -> String {
        match &self.base {
            Some(base) => path.strip_prefix(base).unwrap_or(path).display().to_string(),
            None => path.display().to_string(),
        }
    }

    /// The line and column of the first byte of a span.
    #[must_use]
    pub fn position(&self, span: Span) -> Position {
        let file = &self.files[span.file.0];
        let start = span.start.min(file.text.len());
        let line = match file.line_starts.binary_search(&start) {
            Ok(index) => index,
            Err(index) => index - 1,
        };
        let line_start = file.line_starts[line];
        let column = file
            .text
            .get(line_start..start)
            .map_or(start - line_start, |head| head.chars().count())
            + 1;
        Position { line: line + 1, column }
    }

    /// `path:line:column` for a span.
    #[must_use]
    pub fn locate(&self, span: Span) -> String {
        let position = self.position(span);
        format!(
            "{}:{}:{}",
            self.display_path(self.path(span.file)),
            position.line,
            position.column
        )
    }
}

impl fmt::Debug for Sources {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(self.files.iter().map(|file| &file.path))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_counts_characters_and_a_line_starts_after_a_newline() {
        let mut sources = Sources::with_base(PathBuf::from("/home/u"));
        let file = sources.add(PathBuf::from("/home/u/conf.d/a.kdl"), "x 1\nnaïve  y 2\n".to_owned());
        let at = |start| Span { file, start, len: 1 };
        assert_eq!(sources.locate(at(0)), "conf.d/a.kdl:1:1");
        assert_eq!(sources.locate(at(4)), "conf.d/a.kdl:2:1");
        // `ï` is two bytes, so `y` is the ninth byte of its line but the eighth character.
        let offset = sources.text(file).find('y').expect("the letter y");
        assert_eq!(sources.locate(at(offset)), "conf.d/a.kdl:2:8");
    }

    #[test]
    fn a_path_outside_the_base_is_shown_whole() {
        let sources = Sources::with_base(PathBuf::from("/home/u"));
        assert_eq!(
            sources.display_path(Path::new("/etc/gnoblin/x.kdl")),
            "/etc/gnoblin/x.kdl"
        );
    }
}
