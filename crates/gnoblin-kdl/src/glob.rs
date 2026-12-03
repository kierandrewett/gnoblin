//! Globs for `include`: `*`, `?` and `[abc]` within one path segment, and `**` for any depth.
//!
//! The rules are the design's: `*`, `?` and a class never match a leading `.`, so hidden files are not included;
//! directories are never included; matches are sorted by the byte order of their path, so `10-a.kdl` comes before
//! `20-b.kdl`; a directory that is missing gives no match, and a directory that cannot be read is an error.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// The deepest `**` descends. A symlink loop cannot go past it.
const MAX_DEPTH: usize = 64;

/// Whether `text` has a character a glob reads.
#[must_use]
pub fn has_meta(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Literal(char),
    Any,
    One,
    Class { negated: bool, items: Vec<(char, char)> },
}

#[derive(Clone, Debug, PartialEq)]
enum Segment {
    /// A name with no glob character.
    Plain(String),
    /// A name with glob characters.
    Pattern(Vec<Token>),
    /// `**`.
    Deep,
}

/// A path pattern, split into its segments.
#[derive(Clone, Debug, PartialEq)]
pub struct Glob {
    root: PathBuf,
    segments: Vec<Segment>,
}

/// A directory could not be listed.
#[derive(Debug)]
pub struct GlobError {
    /// The directory.
    pub directory: PathBuf,
    /// Why not.
    pub error: io::Error,
}

/// What [`Glob::expand`] found.
#[derive(Debug, Default)]
pub struct Expanded {
    /// The files the pattern names, sorted by the byte order of their path.
    pub files: Vec<PathBuf>,
    /// Every directory the expansion went into, the base first: where a file the pattern names can appear next.
    pub directories: Vec<PathBuf>,
}

impl Glob {
    /// Reads a pattern. `Err` is a message for a class that never closes.
    pub fn parse(pattern: &Path) -> Result<Glob, String> {
        Glob::parse_under(Path::new(""), pattern)
    }

    /// Reads `pattern` as written under `literal`: every name of `literal` is a plain name, whatever characters it holds, so a
    /// directory called `my[dir]` is that directory and not a class. `pattern` is read as a pattern.
    pub fn parse_under(literal: &Path, pattern: &Path) -> Result<Glob, String> {
        let mut root = PathBuf::new();
        let mut segments = Vec::new();
        for component in literal.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => segments.push(Segment::Plain("..".to_owned())),
                Component::Normal(name) => segments.push(Segment::Plain(name.to_string_lossy().into_owned())),
            }
        }
        for component in pattern.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => segments.push(Segment::Plain("..".to_owned())),
                Component::Normal(name) => {
                    let name = name.to_string_lossy().into_owned();
                    segments.push(if name == "**" {
                        Segment::Deep
                    } else if has_meta(&name) {
                        Segment::Pattern(tokens(&name)?)
                    } else {
                        Segment::Plain(name)
                    });
                }
            }
        }
        // A pattern that ends in `**` means every file below it.
        if segments.last() == Some(&Segment::Deep) {
            segments.push(Segment::Pattern(vec![Token::Any]));
        }
        Ok(Glob { root, segments })
    }

    /// The same pattern with its [`Glob::base`] replaced by `base`, which names the same directory by another path (its
    /// canonical one, when the written one goes through a symlink): a watcher reports the path it was given, and that is either.
    #[must_use]
    pub fn rebased(&self, base: &Path) -> Glob {
        let plain = self
            .segments
            .iter()
            .take_while(|segment| matches!(segment, Segment::Plain(_)))
            .count();
        let mut root = PathBuf::new();
        let mut segments = Vec::new();
        for component in base.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
                Component::CurDir => {}
                Component::ParentDir => segments.push(Segment::Plain("..".to_owned())),
                Component::Normal(name) => segments.push(Segment::Plain(name.to_string_lossy().into_owned())),
            }
        }
        segments.extend(self.segments[plain..].iter().cloned());
        Glob { root, segments }
    }

    /// The directory a watcher needs: the part of the pattern before its first glob segment.
    #[must_use]
    pub fn base(&self) -> PathBuf {
        let mut base = self.root.clone();
        for segment in &self.segments {
            match segment {
                Segment::Plain(name) => base.push(name),
                _ => break,
            }
        }
        base
    }

    /// Whether a file this pattern names can be below the directory `path`: the names from the root to `path` match the start
    /// of the pattern, and at least the file's own segment is left. A directory that arrives with files already in it (moved
    /// in whole) is the only sign of those files.
    #[must_use]
    pub fn may_hold(&self, path: &Path) -> bool {
        let Some(names) = self.names_under_root(path) else {
            return false;
        };
        holds_segments(&self.segments, &names) || holds_segments(&lexical(&self.segments), &names)
    }

    /// The names of `path` after the pattern's root, or `None` when it has another root.
    fn names_under_root(&self, path: &Path) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let mut root = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
                Component::Normal(name) => names.push(name.to_string_lossy().into_owned()),
                Component::CurDir => {}
                Component::ParentDir => names.push("..".to_owned()),
            }
        }
        (root == self.root).then_some(names)
    }

    /// Whether `path` is one of the files this pattern names.
    #[must_use]
    pub fn matches(&self, path: &Path) -> bool {
        let Some(names) = self.names_under_root(path) else {
            return false;
        };
        // A watcher reports a path with its `..` already resolved, and the pattern may have been written with one.
        matches_segments(&self.segments, &names) || matches_segments(&lexical(&self.segments), &names)
    }

    /// The files the pattern names now, and the directories it went into to find them.
    ///
    /// # Errors
    ///
    /// [`GlobError`] for a directory that exists and cannot be listed.
    pub fn expand(&self) -> Result<Expanded, GlobError> {
        let mut found = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut directories = Directories::default();
        walk(&self.root, &self.segments, 0, &mut found, &mut seen, &mut directories)?;
        let mut files: Vec<PathBuf> = found.into_iter().collect();
        files.sort_by(|left, right| left.as_os_str().as_bytes().cmp(right.as_os_str().as_bytes()));
        Ok(Expanded {
            files,
            directories: directories.order,
        })
    }
}

/// The directories an expansion went into, each once, in the order it first went into them.
#[derive(Default)]
struct Directories {
    order: Vec<PathBuf>,
    known: HashSet<PathBuf>,
}

impl Directories {
    fn add(&mut self, directory: &Path) {
        if self.known.insert(directory.to_path_buf()) {
            self.order.push(directory.to_path_buf());
        }
    }
}

/// `segments` with each `..` that follows a plain name taken together with it: the path as a watcher writes it.
fn lexical(segments: &[Segment]) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    for segment in segments {
        match segment {
            Segment::Plain(name) if name == ".." => match out.last() {
                Some(Segment::Plain(last)) if last != ".." => {
                    out.pop();
                }
                _ => out.push(segment.clone()),
            },
            other => out.push(other.clone()),
        }
    }
    out
}

fn tokens(name: &str) -> Result<Vec<Token>, String> {
    let mut found = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '*' => {
                if found.last() != Some(&Token::Any) {
                    found.push(Token::Any);
                }
            }
            '?' => found.push(Token::One),
            '[' => {
                let negated = matches!(chars.peek(), Some('!' | '^'));
                if negated {
                    chars.next();
                }
                let mut items: Vec<(char, char)> = Vec::new();
                let mut closed = false;
                while let Some(next) = chars.next() {
                    if next == ']' && !items.is_empty() {
                        closed = true;
                        break;
                    }
                    if chars.peek() == Some(&'-') {
                        let mut ahead = chars.clone();
                        ahead.next();
                        if let Some(end) = ahead.next()
                            && end != ']'
                        {
                            chars = ahead;
                            items.push((next.min(end), next.max(end)));
                            continue;
                        }
                    }
                    items.push((next, next));
                }
                if !closed {
                    return Err(format!("the `[` in `{name}` has no closing `]`"));
                }
                found.push(Token::Class { negated, items });
            }
            other => found.push(Token::Literal(other)),
        }
    }
    Ok(found)
}

fn matches_name(pattern: &[Token], name: &str) -> bool {
    // A wildcard, a `?` and a class never take a leading dot; a literal dot in the pattern does.
    if name.starts_with('.') && !matches!(pattern.first(), Some(Token::Literal('.'))) {
        return false;
    }
    let characters: Vec<char> = name.chars().collect();
    fits(pattern, &characters)
}

fn fits(pattern: &[Token], name: &[char]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return name.is_empty();
    };
    match first {
        Token::Any => (0..=name.len()).any(|taken| fits(rest, &name[taken..])),
        Token::One => name.split_first().is_some_and(|(_, tail)| fits(rest, tail)),
        Token::Literal(wanted) => name
            .split_first()
            .is_some_and(|(character, tail)| character == wanted && fits(rest, tail)),
        Token::Class { negated, items } => name.split_first().is_some_and(|(character, tail)| {
            let inside = items.iter().any(|(low, high)| (*low..=*high).contains(character));
            inside != *negated && fits(rest, tail)
        }),
    }
}

fn matches_segments(segments: &[Segment], names: &[String]) -> bool {
    let Some((segment, rest)) = segments.split_first() else {
        return names.is_empty();
    };
    match segment {
        Segment::Deep => {
            (0..names.len()).any(|taken| {
                names[..taken].iter().all(|name| !name.starts_with('.')) && matches_segments(rest, &names[taken..])
            }) || (rest.is_empty() && names.iter().all(|name| !name.starts_with('.')))
        }
        Segment::Plain(wanted) => names
            .split_first()
            .is_some_and(|(name, tail)| name == wanted && matches_segments(rest, tail)),
        Segment::Pattern(pattern) => names
            .split_first()
            .is_some_and(|(name, tail)| matches_name(pattern, name) && matches_segments(rest, tail)),
    }
}

/// Whether a path below the directory `names` can match `segments`: the names match the start of the pattern and at least one
/// segment is left for what is below. `**` takes no hidden name, as when it matches a file.
fn holds_segments(segments: &[Segment], names: &[String]) -> bool {
    let Some((segment, rest)) = segments.split_first() else {
        return false;
    };
    let Some((name, tail)) = names.split_first() else {
        return true;
    };
    match segment {
        Segment::Deep => (!name.starts_with('.') && holds_segments(segments, tail)) || holds_segments(rest, names),
        Segment::Plain(wanted) => name == wanted && holds_segments(rest, tail),
        Segment::Pattern(pattern) => matches_name(pattern, name) && holds_segments(rest, tail),
    }
}

fn list(directory: &Path) -> Result<Vec<(String, PathBuf)>, GlobError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(error) => {
            return Err(GlobError {
                directory: directory.to_path_buf(),
                error,
            });
        }
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| GlobError {
            directory: directory.to_path_buf(),
            error,
        })?;
        names.push((entry.file_name().to_string_lossy().into_owned(), entry.path()));
    }
    names.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    Ok(names)
}

fn is_directory(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn walk(
    directory: &Path,
    segments: &[Segment],
    depth: usize,
    found: &mut BTreeSet<PathBuf>,
    seen: &mut BTreeSet<(PathBuf, usize)>,
    directories: &mut Directories,
) -> Result<(), GlobError> {
    let Some((segment, rest)) = segments.split_first() else {
        found.insert(directory.to_path_buf());
        return Ok(());
    };
    if depth > MAX_DEPTH {
        return Ok(());
    }
    directories.add(directory);
    match segment {
        Segment::Plain(name) => {
            let next = directory.join(name);
            if rest.is_empty() {
                if fs::symlink_metadata(&next).is_ok() && !is_directory(&next) {
                    found.insert(next);
                }
            } else if is_directory(&next) {
                walk(&next, rest, depth + 1, found, seen, directories)?;
            }
        }
        Segment::Pattern(pattern) => {
            for (name, path) in list(directory)? {
                if !matches_name(pattern, &name) {
                    continue;
                }
                if rest.is_empty() {
                    if !is_directory(&path) {
                        found.insert(path);
                    }
                } else if is_directory(&path) {
                    walk(&path, rest, depth + 1, found, seen, directories)?;
                }
            }
        }
        Segment::Deep => {
            // A loop of symlinks must not be walked twice at the same place in the pattern.
            let identity = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
            if !seen.insert((identity, segments.len())) {
                return Ok(());
            }
            walk(directory, rest, depth + 1, found, seen, directories)?;
            for (name, path) in list(directory)? {
                if !name.starts_with('.') && is_directory(&path) {
                    walk(&path, segments, depth + 1, found, seen, directories)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, name: &str) -> bool {
        matches_name(&tokens(pattern).expect("a pattern"), name)
    }

    #[test]
    fn a_star_never_takes_a_leading_dot_and_a_literal_dot_does() {
        assert!(matches("*.kdl", "10-a.kdl"));
        assert!(!matches("*.kdl", ".hidden.kdl"));
        assert!(matches(".*.kdl", ".hidden.kdl"));
        assert!(!matches("?x", ".x"));
    }

    #[test]
    fn a_class_has_ranges_and_negation() {
        assert!(matches("[abc].kdl", "b.kdl"));
        assert!(!matches("[abc].kdl", "d.kdl"));
        assert!(matches("[a-c]1", "b1"));
        assert!(matches("[!a-c]1", "d1"));
        assert!(!matches("[!a-c]1", "b1"));
        assert!(matches("[]]x", "]x"));
    }

    #[test]
    fn an_unclosed_class_is_refused() {
        assert!(tokens("[abc").is_err());
    }

    #[test]
    fn deep_matching_skips_hidden_directories() {
        let glob = Glob::parse(Path::new("/c/**/*.kdl")).expect("a pattern");
        assert!(glob.matches(Path::new("/c/a.kdl")));
        assert!(glob.matches(Path::new("/c/x/y/a.kdl")));
        assert!(!glob.matches(Path::new("/c/.git/a.kdl")));
        assert!(!glob.matches(Path::new("/d/a.kdl")));
        assert_eq!(glob.base(), PathBuf::from("/c"));
    }

    #[test]
    fn a_directory_may_hold_a_match_when_it_matches_the_start_of_the_pattern() {
        let deep = Glob::parse(Path::new("/c/**/*.kdl")).expect("a pattern");
        assert!(deep.may_hold(Path::new("/c")));
        assert!(deep.may_hold(Path::new("/c/x/y")));
        assert!(!deep.may_hold(Path::new("/c/.git")), "`**` takes no hidden name");
        assert!(!deep.may_hold(Path::new("/d/x")));
        let one = Glob::parse(Path::new("/c/*/x.kdl")).expect("a pattern");
        assert!(one.may_hold(Path::new("/c/a")));
        assert!(!one.may_hold(Path::new("/c/a/b")), "nothing below `a/` but `x.kdl`");
        let flat = Glob::parse(Path::new("/c/*.kdl")).expect("a pattern");
        assert!(!flat.may_hold(Path::new("/c/sub")));
        assert!(!flat.may_hold(Path::new("/c/a.kdl")), "the last segment names files");
    }
}
