//! A plugin's name to the file or directory it is loaded from, what kind of plugin that is, and for a program the command that
//! runs it.

use std::ffi::OsString;
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::environment::Environment;

/// Where a plugin's file was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The `path` of the plugin's block in `config.kdl`, or a file named on the command line.
    Path,
    /// `$XDG_CONFIG_HOME/gnoblin/plugins`: the user's own.
    User,
    /// `$XDG_DATA_HOME/gnoblin/plugins` or an `$XDG_DATA_DIRS` entry's `gnoblin/plugins`: installed.
    Installed,
    /// `<core libdir>/gnoblin/plugins`: shipped with Gnoblin.
    Bundled,
}

impl Source {
    /// The word `gnoblinctl plugin list` and the log show.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Path => "path",
            Source::User => "user",
            Source::Installed => "installed",
            Source::Bundled => "bundled",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a plugin's artifact is. A native plugin is a library the host loads; the others are programs, each a process of its own that
/// talks to the host over the plugin bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    /// A shared library: `lib<name>.so` or `<name>.so`.
    Native,
    /// A Python program: `<name>.py`, or a directory with `__main__.py` or `pyproject.toml`.
    Python,
    /// A JavaScript or TypeScript program: `<name>.js`, `.mjs`, `.ts` or `.mts`, or a directory with `package.json`.
    Node,
    /// Any other file whose first line is a `#!` line, which runs as that line says, or a file with no extension that may be run (a
    /// compiled program, such as a Rust plugin built with the SDK's `program` feature).
    Executable,
}

impl PluginKind {
    /// The word `gnoblinctl plugin list` and the log show.
    pub fn as_str(self) -> &'static str {
        match self {
            PluginKind::Native => "native",
            PluginKind::Python => "python",
            PluginKind::Node => "node",
            PluginKind::Executable => "executable",
        }
    }

    /// Whether the plugin runs as a program of its own rather than in the host.
    pub fn is_program(self) -> bool {
        self != PluginKind::Native
    }
}

impl fmt::Display for PluginKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The file a plugin is loaded from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundPlugin {
    /// The file, or the directory of a program plugin that is one.
    pub path: PathBuf,
    /// Where it was found.
    pub source: Source,
    /// What it is.
    pub kind: PluginKind,
    /// Files of the same name later in the search that it replaces (a user's plugin over a bundled one), for the log.
    pub replaces: Vec<PathBuf>,
}

/// Why a plugin's file could not be named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupError {
    /// The block's `path` names nothing that is there.
    PathMissing {
        /// The plugin.
        name: String,
        /// The path as written.
        written: String,
        /// The file it resolved to, when it resolved.
        resolved: Option<PathBuf>,
    },
    /// No directory has the plugin.
    NotFound {
        /// The plugin.
        name: String,
        /// The directories searched, in order.
        searched: Vec<PathBuf>,
    },
    /// One directory has the plugin twice, under two of the names a plugin may have.
    Ambiguous {
        /// The plugin.
        name: String,
        /// The files.
        files: Vec<PathBuf>,
    },
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LookupError::PathMissing {
                name,
                written,
                resolved: Some(resolved),
            } => write!(
                f,
                "the plugin {name}: its `path \"{written}\"` is {}, which is not a plugin's file or directory",
                resolved.display()
            ),
            LookupError::PathMissing {
                name,
                written,
                resolved: None,
            } => write!(
                f,
                "the plugin {name}: its `path \"{written}\"` starts with `~` and there is no home directory"
            ),
            LookupError::NotFound { name, searched } => {
                let places: Vec<String> = searched.iter().map(|dir| dir.display().to_string()).collect();
                write!(
                    f,
                    "the plugin {name} is not installed: no {} in {}; give its block a `path`, or turn it off with `{name} false`",
                    file_names(name).join(" or "),
                    if places.is_empty() {
                        "any plugin directory (none is known)".to_owned()
                    } else {
                        places.join(", ")
                    }
                )
            }
            LookupError::Ambiguous { name, files } => {
                let files: Vec<String> = files.iter().map(|file| file.display().to_string()).collect();
                write!(
                    f,
                    "the plugin {name} is installed twice in one directory: {}; remove one",
                    files.join(" and ")
                )
            }
        }
    }
}

impl std::error::Error for LookupError {}

/// The extensions of a JavaScript or TypeScript program.
const NODE_EXTENSIONS: [&str; 4] = ["js", "mjs", "ts", "mts"];

/// The stems a plugin called `name` may have: `name`, and `name` with `-` written `_`.
fn stems(name: &str) -> Vec<String> {
    let underscored = name.replace('-', "_");
    if underscored == name {
        vec![name.to_owned()]
    } else {
        vec![name.to_owned(), underscored]
    }
}

/// The names a plugin called `name` may have in a plugin directory: Cargo's `lib<name>.so` (with `-` written `_`) and
/// `<name>.so` for a native plugin; `<name>.py`, `.js`, `.mjs`, `.ts`, `.mts`, and `<name>` (a directory, or a file with a `#!`
/// line or an execute bit) for a program. `-` and `_` are one: `window-menu` is `libwindow_menu.so` as Cargo builds it, and
/// `window_menu.py`.
pub fn file_names(name: &str) -> Vec<String> {
    let underscored = name.replace('-', "_");
    let mut names = vec![
        format!("lib{underscored}.so"),
        format!("{name}.so"),
        format!("{underscored}.so"),
        format!("lib{name}.so"),
    ];
    for stem in stems(name) {
        names.push(format!("{stem}.py"));
        names.extend(NODE_EXTENSIONS.iter().map(|extension| format!("{stem}.{extension}")));
        names.push(stem);
    }
    let mut seen = Vec::new();
    names.retain(|candidate| {
        let fresh = !seen.contains(candidate);
        seen.push(candidate.clone());
        fresh
    });
    names
}

/// Whether the file at `path` starts with `#!`.
fn has_shebang(path: &Path) -> bool {
    let mut start = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok_and(|()| &start == b"#!")
}

/// Whether the file at `path` may be run: an execute bit is set.
fn is_runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

/// What the file or directory at `path` is as a plugin, `None` when it is not one: a directory with none of `__main__.py`,
/// `pyproject.toml` and `package.json`, a file with no extension, no `#!` line and no execute bit, or nothing at all.
pub fn kind_of(path: &Path) -> Option<PluginKind> {
    if path.is_dir() {
        if path.join("__main__.py").is_file() || path.join("pyproject.toml").is_file() {
            return Some(PluginKind::Python);
        }
        if path.join("package.json").is_file() {
            return Some(PluginKind::Node);
        }
        return None;
    }
    if !path.is_file() {
        return None;
    }
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("py") => Some(PluginKind::Python),
        Some(extension) if NODE_EXTENSIONS.contains(&extension) => Some(PluginKind::Node),
        Some("so") => Some(PluginKind::Native),
        _ if has_shebang(path) => Some(PluginKind::Executable),
        None if is_runnable(path) => Some(PluginKind::Executable),
        // A library named some other way (`libplugin.so.1`) is still the loader's to judge.
        _ => Some(PluginKind::Native),
    }
}

/// The plugin called `name` in `dir`: none, one file, or the error that names two.
///
/// # Errors
///
/// [`LookupError::Ambiguous`] when two of its [`file_names`] are plugins there.
pub fn find_in(dir: &Path, name: &str) -> Result<Option<(PathBuf, PluginKind)>, LookupError> {
    let found: Vec<(PathBuf, PluginKind)> = file_names(name)
        .into_iter()
        .filter_map(|file| {
            let path = dir.join(&file);
            // A bare name is a program only as a directory with a project in it, or a file with a `#!` line or an execute bit.
            let kind = if Path::new(&file).extension().is_none() {
                kind_of(&path).filter(|kind| *kind != PluginKind::Native)
            } else if path.is_file() {
                kind_of(&path)
            } else {
                None
            };
            kind.map(|kind| (path, kind))
        })
        .collect();
    match found.len() {
        0 => Ok(None),
        1 => Ok(found.into_iter().next()),
        _ => Err(LookupError::Ambiguous {
            name: name.to_owned(),
            files: found.into_iter().map(|(path, _)| path).collect(),
        }),
    }
}

/// The directories a plugin with no `path` is searched for in, first match first, each with its source.
pub fn search_dirs(environment: &Environment) -> Vec<(Source, PathBuf)> {
    let mut dirs: Vec<(Source, PathBuf)> = Vec::new();
    if let Some(user) = environment.user_dir() {
        dirs.push((Source::User, user));
    }
    dirs.extend(
        environment
            .installed_dirs()
            .into_iter()
            .map(|dir| (Source::Installed, dir)),
    );
    if let Some(bundled) = environment.bundled_dir() {
        dirs.push((Source::Bundled, bundled));
    }
    dirs
}

/// The file the plugin `name` is loaded from: its `path` when it has one (`~/` expanded, a relative path against the
/// environment's working directory; a program's directory too), else the first of [`search_dirs`] that has it. The first match
/// wins; the matches after it are in [`FoundPlugin::replaces`].
///
/// # Errors
///
/// [`LookupError`]: the `path` names no plugin, no directory has the plugin, or one directory has it twice.
pub fn find(environment: &Environment, name: &str, path: Option<&str>) -> Result<FoundPlugin, LookupError> {
    if let Some(written) = path {
        let resolved = environment.expand_home(written).map(|path| environment.absolute(&path));
        return match resolved.as_deref().map(|file| (file, kind_of(file))) {
            Some((file, Some(kind))) => Ok(FoundPlugin {
                path: file.to_owned(),
                source: Source::Path,
                kind,
                replaces: Vec::new(),
            }),
            _ => Err(LookupError::PathMissing {
                name: name.to_owned(),
                written: written.to_owned(),
                resolved,
            }),
        };
    }
    let dirs = search_dirs(environment);
    let mut found: Option<FoundPlugin> = None;
    for (source, dir) in &dirs {
        let Some((file, kind)) = find_in(dir, name)? else {
            continue;
        };
        match &mut found {
            Some(first) => first.replaces.push(file),
            None => {
                found = Some(FoundPlugin {
                    path: file,
                    source: *source,
                    kind,
                    replaces: Vec::new(),
                });
            }
        }
    }
    found.ok_or_else(|| LookupError::NotFound {
        name: name.to_owned(),
        searched: dirs.into_iter().map(|(_, dir)| dir).collect(),
    })
}

/// How a program plugin is started: the program, its arguments and the directory it starts in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramCommand {
    /// The program and its arguments; the first is the program.
    pub argv: Vec<OsString>,
    /// The plugin's directory: the directory a program plugin that is one, else the directory of its file.
    pub cwd: PathBuf,
}

/// The interpreter and its one argument from the `#!` line of `path`, `None` when the file has none. As the kernel reads it, what
/// follows the interpreter is one argument, whatever spaces it holds.
fn shebang(path: &Path) -> Option<Vec<OsString>> {
    let mut first = Vec::new();
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let read = file.read(&mut buf).ok()?;
    first.extend_from_slice(&buf[..read]);
    let line = first.strip_prefix(b"#!")?;
    let line = line.split(|byte| *byte == b'\n').next()?;
    let line = String::from_utf8_lossy(line);
    let line = line.trim();
    let (interpreter, argument) = match line.split_once([' ', '\t']) {
        Some((interpreter, argument)) => (interpreter, Some(argument.trim())),
        None => (line, None),
    };
    if interpreter.is_empty() {
        return None;
    }
    let mut argv = vec![OsString::from(interpreter)];
    argv.extend(argument.filter(|argument| !argument.is_empty()).map(OsString::from));
    Some(argv)
}

/// The Python a program in `dir` runs with: its `.venv/bin/python` when there is one, else `python3` from the session's `PATH`.
fn python_in(dir: &Path) -> OsString {
    let venv = dir.join(".venv/bin/python");
    if venv.is_file() {
        venv.into_os_string()
    } else {
        OsString::from("python3")
    }
}

/// How the program plugin `found` is started: its `#!` line when its file has one; else `python3` for Python (a `.venv/bin/python`
/// beside the plugin wins), `node` for JavaScript and TypeScript, and the file itself for an executable.
///
/// # Errors
///
/// `found` is a native plugin, or a Python directory with no `__main__.py` to run: the text says which.
pub fn program_command(found: &FoundPlugin) -> Result<ProgramCommand, String> {
    let path = &found.path;
    let is_dir = path.is_dir();
    let cwd = if is_dir {
        path.clone()
    } else {
        path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    };
    let target = path.clone().into_os_string();
    let mut argv = match (found.kind, is_dir) {
        (PluginKind::Native, _) => return Err(format!("{} is a native plugin, not a program", path.display())),
        (_, false) if shebang(path).is_some() => shebang(path).unwrap_or_default(),
        (PluginKind::Python, true) => {
            if !path.join("__main__.py").is_file() {
                return Err(format!(
                    "{} is a Python plugin with no __main__.py: Python runs a directory through its __main__.py",
                    path.display()
                ));
            }
            vec![python_in(path)]
        }
        (PluginKind::Python, false) => vec![python_in(&cwd)],
        (PluginKind::Node, _) => vec![OsString::from("node")],
        (PluginKind::Executable, _) => Vec::new(),
    };
    argv.push(target);
    Ok(ProgramCommand { argv, cwd })
}

/// The variables every program plugin starts with, so that `import gnoblin` finds the language SDKs Gnoblin installs, with no pip
/// or npm step and nothing in the plugin's own directory. `inherited` reads the session's own value of a variable, which the
/// plugin's value extends: a user's own entries stay, after the SDK's.
///
/// - `PYTHONPATH` starts with the Python SDK's home ([`Environment::sdk_home`]`("python")`), which holds the module `gnoblin`.
/// - `NODE_OPTIONS` starts with `--import=<register.mjs of the Node SDK's package>`. Node reads `NODE_PATH` for `require` only,
///   and an ES module (`.mjs`, `.mts`, a `.ts` or `.js` file with `import`) resolves a bare `gnoblin` from a `node_modules`
///   directory alone. The file Node imports before the plugin registers a resolve hook (`module.registerHooks`) that answers
///   `gnoblin` with the package's entry for `import` and `require` alike. The variable reaches Node however the plugin's
///   program starts it (`node`, or a `#!/usr/bin/env node` line), where a command-line flag would reach only the first.
///
/// Both are set for every kind of program, so a script with a `#!` line and no extension finds its SDK too. An SDK that is not
/// installed adds nothing: the plugin's import fails and says what is missing.
pub fn program_environment(
    environment: &Environment,
    inherited: impl Fn(&str) -> Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    let extend = |name: &'static str, first: OsString, separator: &str| {
        let mut value = first;
        if let Some(theirs) = inherited(name).filter(|theirs| !theirs.is_empty()) {
            value.push(separator);
            value.push(theirs);
        }
        (name, value)
    };
    let mut variables = Vec::new();
    if let Some(home) = environment.sdk_home("python") {
        variables.push(extend("PYTHONPATH", home.into_os_string(), ":"));
    }
    if let Some(hook) = environment
        .sdk_home("node")
        .map(|home| home.join(NODE_REGISTER))
        .filter(|hook| hook.is_file())
    {
        let mut import = OsString::from("--import=");
        import.push(file_url(&hook));
        variables.push(extend("NODE_OPTIONS", import, " "));
    }
    variables
}

/// The file of the Node SDK's home that Node imports before a plugin: it makes a bare `gnoblin` resolve to the package.
const NODE_REGISTER: &str = "gnoblin/register.mjs";

/// `path` as a `file://` URL: every byte other than an unreserved one or `/` is percent-encoded, so the URL holds no space (which
/// would split `NODE_OPTIONS`) and names a file whatever its bytes are.
fn file_url(path: &Path) -> String {
    use std::fmt::Write as _;
    use std::os::unix::ffi::OsStrExt as _;
    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}
