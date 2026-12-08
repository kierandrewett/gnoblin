//! Reading `config.kdl` and everything it includes.
//!
//! | Rule            | Behaviour                                                                                     |
//! | --------------- | --------------------------------------------------------------------------------------------- |
//! | Where           | Top level only. Elsewhere it is an error.                                                     |
//! | Shape           | One path, and the property `optional` (`true` or `false`); no other argument, property or block. |
//! | Paths           | Relative to the including file's directory. `~/` expands. Absolute paths work. No `$VARS`.    |
//! | Globs           | `*`, `?` and `[abc]` within one path segment. `**` matches any depth.                         |
//! | Glob order      | Matches sorted by byte order of the path: `10-a.kdl` before `20-b.kdl`.                       |
//! | Hidden files    | No wildcard (`*`, `?`, `[...]`, `**`) matches a leading `.`; write it out. Directories are never included. |
//! | Empty glob      | Not an error. A drop-in directory may be empty or missing. A directory that exists and cannot be listed is an error. |
//! | Missing file    | An error naming the include line. With `optional=true`, a missing file is a warning. A dangling symlink is a missing file. |
//! | Unreadable file | Always an error, even with `optional=true`: permission denied, a directory, a named pipe, a device other than the null device or a socket, invalid UTF-8. A named pipe or a device is refused without waiting for it. |
//! | Masked file     | A file linked to `/dev/null` reads as empty and includes nothing; masking two files is no second include. |
//! | Syntax error    | Always an error, in any file, optional or not.                                                |
//! | Position        | The included nodes take the place of the `include` line.                                      |
//! | Recursion       | Allowed. More than 16 levels deep is an error.                                                |
//! | Identity        | Files are compared by canonical path, after symlinks are resolved.                            |
//! | Cycles          | An error that prints the chain: `config.kdl → a.kdl → b.kdl → a.kdl`.                         |
//! | Same file twice | The second include is skipped with a warning naming both lines.                               |
//! | Blocks          | A node with a block takes no property and one argument at most, its key (`file:line:column: properties are not allowed on a block`); a leaf may have both (`position x=0 y=0`). |

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use crate::ast::{self, Node, Scalar};
use crate::chord;
use crate::diagnostic::{Diagnostic, Severity};
use crate::glob::{self, Glob};
use crate::merge::{self, Collections};
use crate::source::{Sources, Span};

/// How deep includes may nest: the main file is level 0, so level 17 is an error.
pub const MAX_INCLUDE_DEPTH: usize = 16;

/// What a read needs from its surroundings.
#[derive(Clone, Debug)]
pub struct Options {
    /// The home directory, which `~/` in an include path expands to.
    pub home: Option<PathBuf>,
    /// How deep includes may nest. [`MAX_INCLUDE_DEPTH`] unless a test says otherwise.
    pub max_depth: usize,
    /// The schema's collections, whose entries the merge takes as one whichever form wrote them: `gnoblin-config` fills them in
    /// when it reads a document. None by default ([`crate::no_collections`]), which merges by syntax alone.
    pub collections: Collections,
    /// The names of the caller's core sections. Every other top-level node is a plugin section, and only a plugin section has
    /// the shorthand `name true` for `name { enabled true }` ([`crate::plugins`]); in a core section `name true` is a leaf like
    /// any other. None by default, which makes every top-level node a plugin section's.
    pub core: &'static [&'static str],
}

impl Default for Options {
    fn default() -> Self {
        Self {
            home: std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from),
            max_depth: MAX_INCLUDE_DEPTH,
            collections: merge::no_collections,
            core: &[],
        }
    }
}

/// What a live reload watches: every file read, the place of every file that was asked for and is not there, and every
/// directory on the way to them.
///
/// One rule makes the set: every directory a read went through is watched by itself, without recursion. That is each
/// directory on the path of every file (as written, through each symlink, and canonical) and of every glob's base, from the
/// root down to the nearest one that exists, and every directory a glob listed or went into. Nothing relies on one watch
/// covering the directories below it, so a directory that cannot be listed, a hidden one a `**` skips, and the directories
/// above a symlink's target are all watched by their own names. A change the set does not cover yet (a directory made where
/// a glob reads) is a change that [`WatchSet::concerns`] the document; the read that follows makes the set again.
#[derive(Clone, Debug, Default)]
pub struct WatchSet {
    /// Every file named by an include, read or not, its canonical path when that differs, and what each symlink on the way to
    /// it points to.
    pub files: Vec<PathBuf>,
    /// The glob of every include that has one.
    pub globs: Vec<Glob>,
    /// The directories to watch, each without recursion. Two of them may be one directory by different names; a watcher
    /// watches it once.
    pub directories: Vec<PathBuf>,
    /// The paths [`WatchSet::add_file`] put in `files`, so that a path is added once without a scan of every path before it.
    known_files: HashSet<PathBuf>,
    /// The paths put in `directories` the same way: a deep glob can go into thousands of directories.
    known_directories: HashSet<PathBuf>,
    /// The directories in `directories` that [`WatchSet::add_directory`] added only because they lie on the way to one it was asked
    /// for: [`WatchSet::needs_entries`].
    on_the_way: HashSet<PathBuf>,
}

/// How many symlinks a chain is followed through, as the kernel's own limit on a path.
const MAX_LINKS: usize = 40;

impl WatchSet {
    /// Whether a change at `path` can change the document: a file the document reads or asked for, a file a glob names, a
    /// directory on the way to any of them (renamed, replaced or made), or a directory below which a glob can find files (one
    /// moved in whole brings its files with no event for each).
    #[must_use]
    pub fn concerns(&self, path: &Path) -> bool {
        self.files.iter().any(|file| file.starts_with(path))
            || self.globs.iter().any(|glob| {
                let base = glob.base();
                glob.matches(path)
                    || base.starts_with(path)
                    || lexically(&base).starts_with(path)
                    || (glob.may_hold(path) && path.is_dir())
            })
    }

    /// Whether what happens to the entries of `directory` can change the document: it is where a file is read or will appear,
    /// where a symlink on the way to one lives, or one a glob reads. The directories above those are in
    /// [`directories`](Self::directories) too, but a change of what is in them reaches the document only through the directory
    /// below (its own removal or move), so a watcher can follow them for that alone. `directory` is a path of
    /// [`directories`](Self::directories) as written there; any other path needs its entries.
    #[must_use]
    pub fn needs_entries(&self, directory: &Path) -> bool {
        !self.on_the_way.contains(directory)
    }

    /// Watches `path` and every directory above it. `path` is where something is read or will appear; the ones above it are only on
    /// the way, unless another call asked for them.
    fn add_directory(&mut self, path: &Path) {
        self.on_the_way.remove(path);
        for (above, directory) in path.ancestors().enumerate() {
            if directory.as_os_str().is_empty() {
                break;
            }
            // A directory is only ever added with the directories above it, so the rest of the way up is known already.
            if !self.known_directories.insert(directory.to_path_buf()) {
                break;
            }
            if above > 0 {
                self.on_the_way.insert(directory.to_path_buf());
            }
            self.directories.push(directory.to_path_buf());
        }
    }

    /// Watches the file at `path`, whether it exists or not: the path as written and as a watcher reports it, its canonical
    /// path, the directory each is in, and the path as each symlink on the way to it leads to it
    /// ([`WatchSet::through_first_link`]). A link to the null device masks the file (`ln -s /dev/null conf.d/20-x.kdl`, or
    /// `include "off/null"` through `off -> /dev`): the file is watched by its name and its links, and the device node and
    /// the directory it is in are not, so the session does not watch `/dev`.
    pub fn add_file(&mut self, path: &Path) {
        self.add_file_through(path, 0);
        if let Ok(canonical) = fs::canonicalize(path)
            && canonical != path
        {
            self.add_file_through(&canonical, MAX_LINKS);
        }
    }

    fn add_file_through(&mut self, path: &Path, links: usize) {
        let masked = is_null_node(path);
        // The file again as the first symlink on the way leads to it, until no link is left. It is found first, with the
        // directory that holds the link, so a file masked through a directory link keeps both.
        let next = if links < MAX_LINKS {
            self.through_first_link(path)
        } else {
            None
        };
        // The null device's own node: no link is left on the way to it.
        if masked && next.is_none() {
            return;
        }
        // The path as written, and as a watcher reports it: with each `a/..` taken out.
        for known in [path.to_path_buf(), lexically(path)] {
            if self.known_files.insert(known.clone()) {
                self.files.push(known);
            }
        }
        // A masked file's directory is the null device's by another name (`off` in `off/null`, a link to `/dev`).
        if !masked && let Some(parent) = path.parent() {
            self.add_directory(&nearest_existing(parent));
        }
        if let Some(next) = next {
            self.add_file_through(&next, links + 1);
        }
    }

    /// `path` as the first symlink on the way leads to it: the link's target with the rest of the path after it. The
    /// directory that holds the link is watched by its own name, so a link pointed elsewhere (`ln -sfn profiles/home
    /// conf.d`) is seen. A link anywhere on the way counts, a directory or the file itself, and so does one whose target
    /// does not exist, so that the caller watches where the target will appear. `None` when no part of `path` is a link.
    fn through_first_link(&mut self, path: &Path) -> Option<PathBuf> {
        let mut walked = PathBuf::new();
        for component in path.components() {
            walked.push(component);
            let is_link = fs::symlink_metadata(&walked).is_ok_and(|metadata| metadata.file_type().is_symlink());
            if !is_link {
                continue;
            }
            let holder = walked.parent().map(Path::to_path_buf).unwrap_or_default();
            self.add_directory(&nearest_existing(&holder));
            let target = holder.join(fs::read_link(&walked).ok()?);
            let rest = path.strip_prefix(&walked).ok()?;
            return Some(if rest.as_os_str().is_empty() {
                target
            } else {
                target.join(rest)
            });
        }
        None
    }
}

/// The path as `resolve` leaves it: the directory it is relative to, which is taken literally, and the rest.
struct Resolved {
    base: PathBuf,
    rest: PathBuf,
}

impl Resolved {
    fn path(&self) -> PathBuf {
        self.base.join(&self.rest).components().collect()
    }
}

/// `path` with each `name/..` taken out, as a file watcher writes a path. A `..` after a symlink would lead elsewhere, which the
/// canonical path of a file that exists covers.
pub fn lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_))) => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The directory itself, or the nearest parent that exists.
fn nearest_existing(path: &Path) -> PathBuf {
    let mut current = path;
    loop {
        if current.is_dir() {
            return current.to_path_buf();
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => return current.to_path_buf(),
        }
    }
}

/// The result of reading `config.kdl` and what it includes.
#[derive(Debug)]
pub struct Loaded {
    /// Every file read, for turning spans into places.
    pub sources: Sources,
    /// The merged top-level nodes, in the order each first appeared. Empty when [`Loaded::has_errors`].
    pub nodes: Vec<Node>,
    /// What was found: errors and warnings, in the order they were found.
    pub diagnostics: Vec<Diagnostic>,
    /// What a live reload watches.
    pub watch: WatchSet,
    /// The files read in order, main file first, as the paths they were opened by.
    pub files: Vec<PathBuf>,
}

impl Loaded {
    /// Whether anything stops the document being used.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|found| found.severity == Severity::Error)
    }

    /// The warnings.
    pub fn warnings(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|found| found.severity == Severity::Warning)
    }

    /// The errors.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|found| found.severity == Severity::Error)
    }
}

/// Reads the file at `root`, its includes and their includes, and merges them into one tree: the includes are expanded in place
/// and the nodes applied in the order they are written.
///
/// A problem is in [`Loaded::diagnostics`]; the tree is left empty when there is an error, because a document with an error
/// in any file is not used.
#[must_use]
pub fn load(root: &Path, options: &Options) -> Loaded {
    load_opened(root, open(root).as_ref(), options)
}

/// [`load`], with `root` already opened by [`open`]: the main file is read through that descriptor, so the caller knows which
/// file was read whatever happens to the name meanwhile. Includes are opened by their names.
#[must_use]
pub fn load_opened(root: &Path, opened: Result<&fs::File, &io::Error>, options: &Options) -> Loaded {
    let base = root.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut loader = Loader {
        options,
        sources: Sources::with_base(base),
        diagnostics: Vec::new(),
        seen: HashMap::new(),
        chain: Vec::new(),
        watch: WatchSet::default(),
        files: Vec::new(),
        includes: Vec::new(),
    };
    let expanded = loader.read_root(root, opened);
    let mut nodes = Vec::new();
    let mut found = Vec::new();
    if !loader.diagnostics.iter().any(|d| d.severity == Severity::Error) {
        let mut canonical = expanded;
        canonicalise_chords(&mut canonical, &mut found);
        nodes = merge::merge_all(canonical, options, &loader.includes, &mut found);
    }
    loader.diagnostics.extend(found);
    if loader.diagnostics.iter().any(|d| d.severity == Severity::Error) {
        nodes.clear();
    }
    Loaded {
        sources: loader.sources,
        nodes,
        diagnostics: loader.diagnostics,
        watch: loader.watch,
        files: loader.files,
    }
}

/// Opens the file at `path` to read it, without waiting: a named pipe with no writer, or a device, would hold the reader (and
/// a session's IPC behind it) until something wrote to it. Only a regular file opens, and the null device, which reads as an
/// empty file (a file linked to `/dev/null` is masked); anything else is refused by what it is.
///
/// # Errors
///
/// The error of the open, or one that says what the path is when it is not a regular file (`is a named pipe, not a regular
/// file`).
pub fn open(path: &Path) -> io::Result<fs::File> {
    use rustix::fs::{Mode, OFlags};
    let file = match rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty()) {
        Ok(descriptor) => fs::File::from(descriptor),
        Err(errno) => {
            // A socket cannot be opened at all: say what it is rather than the kernel's "no such device or address".
            return Err(fs::metadata(path)
                .ok()
                .and_then(|metadata| not_a_file(&metadata))
                .map_or_else(|| io::Error::from(errno), io::Error::other));
        }
    };
    match not_a_file(&file.metadata()?) {
        Some(kind) => Err(io::Error::other(kind)),
        None => Ok(file),
    }
}

/// What a path that is not a regular file is, as the reason it cannot be read; `None` for a regular file or the null device.
fn not_a_file(metadata: &fs::Metadata) -> Option<&'static str> {
    use std::os::unix::fs::FileTypeExt as _;
    let kind = metadata.file_type();
    if kind.is_file() || is_null_device(metadata) {
        None
    } else if kind.is_dir() {
        Some("is a directory")
    } else if kind.is_fifo() {
        Some("is a named pipe, not a regular file")
    } else if kind.is_socket() {
        Some("is a socket, not a regular file")
    } else if kind.is_char_device() || kind.is_block_device() {
        Some("is a device, not a regular file")
    } else {
        Some("is not a regular file")
    }
}

/// Whether `metadata` is the null device's: the device `/dev/null` is, wherever its node is.
fn is_null_device(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
    metadata.file_type().is_char_device()
        && fs::metadata("/dev/null")
            .is_ok_and(|null| null.file_type().is_char_device() && null.rdev() == metadata.rdev())
}

/// Whether `path` is the null device's node itself, not a link to it: what a masked file's links lead to, and nothing an
/// edit of the configuration changes.
fn is_null_node(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| is_null_device(&metadata))
}

struct Loader<'a> {
    options: &'a Options,
    sources: Sources,
    diagnostics: Vec<Diagnostic>,
    /// Canonical path of every file read, and the include that read it first (`None` for the main file).
    seen: HashMap<PathBuf, Option<Span>>,
    /// The files being read right now, outermost first: canonical path and the path it was opened by.
    chain: Vec<(PathBuf, PathBuf)>,
    watch: WatchSet,
    files: Vec<PathBuf>,
    /// Every `include` line expanded, so the merge can tell the stretches of a file between them apart.
    includes: Vec<Span>,
}

/// Why a file could not be read.
enum Unreadable {
    Missing,
    Other(String),
}

fn describe(error: &io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error") {
        Some(end) => text[..end].to_lowercase(),
        None => text,
    }
}

fn read_text(opened: Result<&fs::File, &io::Error>) -> Result<String, Unreadable> {
    let unreadable = |error: &io::Error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Unreadable::Missing,
        _ => Unreadable::Other(describe(error)),
    };
    let mut file = opened.map_err(unreadable)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| unreadable(&error))?;
    String::from_utf8(bytes).map_err(|_| Unreadable::Other("it is not valid UTF-8".to_owned()))
}

impl Loader<'_> {
    fn read_root(&mut self, root: &Path, opened: Result<&fs::File, &io::Error>) -> Vec<Node> {
        let text = match read_text(opened) {
            Ok(text) => text,
            Err(Unreadable::Missing) => {
                self.diagnostics
                    .push(Diagnostic::file_error(root.to_path_buf(), "no such file".to_owned()));
                return Vec::new();
            }
            Err(Unreadable::Other(reason)) => {
                self.diagnostics.push(Diagnostic::file_error(
                    root.to_path_buf(),
                    format!("cannot read it: {reason}"),
                ));
                return Vec::new();
            }
        };
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        self.seen.insert(canonical.clone(), None);
        self.chain.push((canonical, root.to_path_buf()));
        self.watch.add_file(root);
        let nodes = self.parse_and_expand(root, text, 0);
        self.chain.pop();
        nodes
    }

    /// Parses one file and replaces its `include` nodes by what they include.
    fn parse_and_expand(&mut self, path: &Path, text: String, depth: usize) -> Vec<Node> {
        self.files.push(path.to_path_buf());
        let file = self.sources.add(path.to_path_buf(), text);
        let nodes = match ast::parse(self.sources.text(file), file) {
            Ok(nodes) => nodes,
            Err(found) => {
                self.diagnostics.extend(found);
                return Vec::new();
            }
        };
        let directory = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut out = Vec::with_capacity(nodes.len());
        reject_block_shapes(&nodes, self.options.core, &mut self.diagnostics);
        for node in nodes {
            if node.name == "include" && node.ty.is_none() {
                self.includes.push(node.span);
                self.include(&node, &directory, depth, &mut out);
            } else {
                self.reject_nested_includes(&node);
                out.push(node);
            }
        }
        out
    }

    fn reject_nested_includes(&mut self, node: &Node) {
        for child in node.kids() {
            if child.name == "include" {
                self.diagnostics.push(Diagnostic::error(
                    Some(child.span),
                    "`include` is only allowed at the top level of a file".to_owned(),
                ));
            }
            self.reject_nested_includes(child);
        }
    }

    fn include(&mut self, node: &Node, directory: &Path, depth: usize, out: &mut Vec<Node>) {
        let mut optional = false;
        let mut shape_ok = true;
        for prop in &node.props {
            match (prop.name.as_str(), &prop.value) {
                ("optional", value) => match value.flag() {
                    Ok(flag) => optional = flag,
                    Err(message) => {
                        shape_ok = false;
                        self.diagnostics
                            .push(Diagnostic::error(Some(prop.span), format!("`optional`: {message}")));
                    }
                },
                (name, _) => {
                    shape_ok = false;
                    self.diagnostics.push(Diagnostic::error(
                        Some(prop.span),
                        format!("`include` has no property `{name}`; the only one is `optional`"),
                    ));
                }
            }
        }
        if node.children.is_some() {
            shape_ok = false;
            self.diagnostics.push(Diagnostic::error(
                Some(node.span),
                "`include` takes a path and no block".to_owned(),
            ));
        }
        let pattern = match node.args.as_slice() {
            [arg] => match &arg.value {
                Scalar::Str(text) if !text.is_empty() => text.clone(),
                Scalar::Str(_) => {
                    self.diagnostics.push(Diagnostic::error(
                        Some(arg.span),
                        "`include` takes a path, and this one is empty".to_owned(),
                    ));
                    return;
                }
                other => {
                    self.diagnostics.push(Diagnostic::error(
                        Some(arg.span),
                        format!("`include` takes a path as a string, not {}", other.kind()),
                    ));
                    return;
                }
            },
            args => {
                self.diagnostics.push(Diagnostic::error(
                    Some(node.span),
                    format!(
                        "`include` takes one path, and this one has {}; write one `include` for each file or use a glob",
                        args.len()
                    ),
                ));
                return;
            }
        };
        if !shape_ok {
            return;
        }
        let Some(resolved) = self.resolve(&pattern, directory, node.span) else {
            return;
        };
        if glob::has_meta(&pattern) {
            self.include_glob(&resolved, node.span, depth, out);
        } else {
            self.include_file(&resolved.path(), node.span, optional, depth, out);
        }
    }

    /// `~/` expanded, and a relative path joined to the including file's directory.
    fn resolve(&mut self, pattern: &str, directory: &Path, span: Span) -> Option<Resolved> {
        if pattern == "~" || pattern.starts_with("~/") {
            let Some(home) = &self.options.home else {
                self.diagnostics.push(Diagnostic::error(
                    Some(span),
                    format!("cannot expand `~` in `{pattern}`: no home directory is set"),
                ));
                return None;
            };
            return Some(Resolved {
                base: home.clone(),
                rest: PathBuf::from(pattern.trim_start_matches('~').trim_start_matches('/')),
            });
        }
        let written = PathBuf::from(pattern);
        Some(if written.is_absolute() {
            Resolved {
                base: PathBuf::new(),
                rest: written,
            }
        } else {
            Resolved {
                base: directory.to_path_buf(),
                rest: written,
            }
        })
    }

    fn include_glob(&mut self, resolved: &Resolved, span: Span, depth: usize, out: &mut Vec<Node>) {
        // The directory the pattern is relative to is taken literally: a `[` or `*` in its name is part of the name.
        let parsed = match Glob::parse_under(&resolved.base, &resolved.rest) {
            Ok(parsed) => parsed,
            Err(message) => {
                self.diagnostics.push(Diagnostic::error(Some(span), message));
                return;
            }
        };
        let base = parsed.base();
        self.watch.add_directory(&nearest_existing(&base));
        // The directory as each symlink on the way to it leads to it, until no link is left: watched with the directories above
        // it (or the nearest one that exists, where it will appear), and the glob read under it too. It is a directory, so it is
        // no file of the set.
        let mut followed = base.clone();
        let mut through_links = Vec::new();
        for _ in 0..MAX_LINKS {
            let Some(next) = self.watch.through_first_link(&followed) else {
                break;
            };
            self.watch.add_directory(&nearest_existing(&next));
            through_links.push(parsed.rebased(&next));
            followed = next;
        }
        // A directory that is a symlink is reported under the path it was watched by or under its target; the document
        // concerns both.
        let canonical = fs::canonicalize(&base).ok().filter(|canonical| *canonical != base);
        if let Some(canonical) = &canonical {
            self.watch.add_directory(canonical);
        }
        let alias = canonical.map(|canonical| parsed.rebased(&canonical));
        let expanded = parsed.expand();
        self.watch.globs.push(parsed);
        self.watch.globs.extend(through_links);
        self.watch.globs.extend(alias);
        let expanded = match expanded {
            Ok(expanded) => expanded,
            Err(error) => {
                self.diagnostics.push(Diagnostic::error(
                    Some(span),
                    format!(
                        "cannot list `{}`: {}",
                        error.directory.display(),
                        describe(&error.error)
                    ),
                ));
                return;
            }
        };
        // Every directory the glob went into below its base is where a file it names can appear next. The directories above the
        // base are the literal start of the pattern, on the way to it, and were added with it.
        for directory in &expanded.directories {
            if directory.starts_with(&base) {
                self.watch.add_directory(directory);
            }
        }
        for path in expanded.files {
            self.include_file(&path, span, false, depth, out);
        }
    }

    fn include_file(&mut self, path: &Path, span: Span, optional: bool, depth: usize, out: &mut Vec<Node>) {
        let shown = self.sources.display_path(path);
        if depth + 1 > self.options.max_depth {
            self.diagnostics.push(Diagnostic::error(
                Some(span),
                format!(
                    "includes are nested more than {} levels deep; `{shown}` is one level too many",
                    self.options.max_depth
                ),
            ));
            return;
        }
        let canonical = match fs::canonicalize(path) {
            Ok(canonical) => canonical,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                self.missing(path, &shown, span, optional);
                return;
            }
            Err(error) => {
                self.diagnostics.push(Diagnostic::error(
                    Some(span),
                    format!("cannot read `{shown}`: {}", describe(&error)),
                ));
                self.watch.add_file(path);
                return;
            }
        };
        // A file linked to `/dev/null` is masked, the usual way to switch a drop-in off (`ln -s /dev/null conf.d/20-x.kdl`):
        // it includes nothing, and two masked files are not one file included twice.
        if fs::metadata(&canonical).is_ok_and(|metadata| is_null_device(&metadata)) {
            self.watch.add_file(path);
            return;
        }
        if self.chain.iter().any(|(known, _)| *known == canonical) {
            let mut names: Vec<String> = self
                .chain
                .iter()
                .map(|(_, opened)| self.sources.display_path(opened))
                .collect();
            names.push(shown);
            self.diagnostics.push(Diagnostic::error(
                Some(span),
                format!("includes form a cycle: {}", names.join(" → ")),
            ));
            return;
        }
        if let Some(first) = self.seen.get(&canonical).copied() {
            let first_at = match first {
                Some(first) => self.sources.locate(first),
                None => "the start of the document".to_owned(),
            };
            self.diagnostics.push(Diagnostic::warning(
                Some(span),
                format!("`{shown}` is already included at {first_at}; this include is skipped"),
            ));
            return;
        }
        let text = match read_text(open(path).as_ref()) {
            Ok(text) => text,
            Err(Unreadable::Missing) => {
                self.missing(path, &shown, span, optional);
                return;
            }
            Err(Unreadable::Other(reason)) => {
                self.diagnostics.push(Diagnostic::error(
                    Some(span),
                    format!("cannot read `{shown}`: {reason}"),
                ));
                self.watch.add_file(path);
                return;
            }
        };
        self.seen.insert(canonical.clone(), Some(span));
        self.watch.add_file(path);
        self.chain.push((canonical, path.to_path_buf()));
        let nodes = self.parse_and_expand(path, text, depth + 1);
        self.chain.pop();
        out.extend(nodes);
    }

    fn missing(&mut self, path: &Path, shown: &str, span: Span, optional: bool) {
        self.watch.add_file(path);
        if optional {
            self.diagnostics.push(Diagnostic::warning(
                Some(span),
                format!("the optional file `{shown}` does not exist, so nothing is included"),
            ));
        } else {
            self.diagnostics.push(Diagnostic::error(
                Some(span),
                format!("cannot include `{shown}`: no such file; add `optional=true` if it may be missing"),
            ));
        }
    }
}

/// Puts every key chord in node names and key arguments into its canonical form.
fn canonicalise_chords(nodes: &mut [Node], diagnostics: &mut Vec<Diagnostic>) {
    for node in nodes {
        canonicalise_node(node, diagnostics);
    }
}

fn canonicalise_node(node: &mut Node, diagnostics: &mut Vec<Diagnostic>) {
    let annotated = node.ty.as_deref() == Some("chord");
    if annotated || chord::looks_like_chord(&node.name) {
        match chord::canonical(&node.name) {
            Ok(text) => {
                node.name = text;
                if annotated {
                    node.ty = None;
                }
            }
            Err(message) => diagnostics.push(Diagnostic::error(Some(node.span), message)),
        }
    }
    let keyed = node.children.is_some();
    for (index, arg) in node.args.iter_mut().enumerate() {
        let annotated = arg.ty.as_deref() == Some("chord");
        let candidate = match &arg.value {
            Scalar::Str(text) => annotated || (keyed && index == 0 && chord::looks_like_chord(text)),
            _ => false,
        };
        if annotated && !matches!(arg.value, Scalar::Str(_)) {
            diagnostics.push(Diagnostic::error(
                Some(arg.span),
                format!("a `(chord)` is written as a string, not {}", arg.value.kind()),
            ));
            continue;
        }
        if let (true, Scalar::Str(text)) = (candidate, &arg.value) {
            match chord::canonical(text) {
                Ok(canonical) => {
                    arg.value = Scalar::Str(canonical);
                    if annotated {
                        arg.ty = None;
                    }
                }
                Err(message) => diagnostics.push(Diagnostic::error(Some(arg.span), message)),
            }
        }
    }
    if let Some(children) = &mut node.children {
        canonicalise_chords(children, diagnostics);
    }
}

/// Refuses what a node with a block cannot have, at any depth: a property (a block's settings are its children, so there is
/// one way to write each thing) and an argument after its key. Each error points at the first thing refused.
///
/// Inside a plugin's section (a top-level node not in `core`, when the caller names the core sections), an entry may take its
/// keys as properties as well as children (`terminal binding="Super+Return" { trigger "release" }`): the plugin reads either
/// form (Kieran, 2026-12-06). The section's own node is still checked here, and by `plugins::read_sections`.
fn reject_block_shapes(nodes: &[Node], core: &[&str], diagnostics: &mut Vec<Diagnostic>) {
    for node in nodes {
        if node.children.is_some() {
            if let Some(prop) = node.props.first() {
                diagnostics.push(Diagnostic::error(
                    Some(prop.span),
                    "properties are not allowed on a block; write them as children".to_owned(),
                ));
            }
            if let Some(extra) = node.args.get(1) {
                diagnostics.push(Diagnostic::error(
                    Some(extra.span),
                    "a block takes one argument at most, its key; write the rest as children".to_owned(),
                ));
            }
        }
        let plugin_section = !core.is_empty() && !core.contains(&node.name.as_str()) && node.name != "include";
        if !plugin_section {
            reject_block_shapes(node.kids(), &[], diagnostics);
        }
    }
}
