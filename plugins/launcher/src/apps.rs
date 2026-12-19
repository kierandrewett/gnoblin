//! The installed applications: the desktop entries of the XDG data directories, found by name, and the argument list each one starts.
//!
//! The reading follows the Desktop Entry Specification: a `.desktop` file under an `applications` folder of `XDG_DATA_HOME` or
//! `XDG_DATA_DIRS`, the first folder naming an entry's desktop file ID winning. An entry shows only when it is an `Application`
//! that is neither `NoDisplay` nor `Hidden`, has an `Exec` line, and does not ask for a terminal (the launcher starts no terminal).

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// The data directories to read, in the order of their precedence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DataDirs(Vec<PathBuf>);

impl DataDirs {
    /// The directories the session's `XDG_DATA_HOME` and `XDG_DATA_DIRS` name, with the specification's defaults for a variable that is
    /// unset or empty. A relative path is no data directory and is left out.
    pub(crate) fn from_env() -> DataDirs {
        let var = |name| std::env::var_os(name);
        DataDirs::from_vars(var("XDG_DATA_HOME"), var("XDG_DATA_DIRS"), var("HOME"))
    }

    fn from_vars(data_home: Option<OsString>, data_dirs: Option<OsString>, home: Option<OsString>) -> DataDirs {
        let non_empty = |value: Option<OsString>| value.filter(|value| !value.is_empty());
        let user = non_empty(data_home)
            .map(PathBuf::from)
            .or_else(|| non_empty(home).map(|home| PathBuf::from(home).join(".local/share")));
        let system = non_empty(data_dirs).unwrap_or_else(|| OsString::from("/usr/local/share/:/usr/share/"));
        let dirs = user
            .into_iter()
            .chain(std::env::split_paths(&system))
            .filter(|dir| dir.is_absolute())
            .collect();
        DataDirs(dirs)
    }

    #[cfg(test)]
    pub(crate) fn of(dirs: impl IntoIterator<Item = PathBuf>) -> DataDirs {
        DataDirs(dirs.into_iter().collect())
    }
}

/// One installed application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct App {
    /// The desktop file ID: the path under `applications`, with `/` written `-`.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) generic_name: Option<String>,
    keywords: Vec<String>,
    /// The `Exec` line's words, field codes still in them.
    exec: Vec<String>,
    icon: Option<String>,
    /// The working directory the entry asks for.
    path: Option<String>,
    file: PathBuf,
}

impl App {
    /// The program and arguments to start: the `Exec` line with its field codes taken out. No file or URL is passed, so `%f`, `%F`,
    /// `%u` and `%U` (and the deprecated codes) leave nothing; `%i` becomes `--icon NAME` where the entry has an icon, `%c` is the
    /// entry's name, `%k` the path of its file, and `%%` is a `%`.
    pub(crate) fn argv(&self) -> Vec<String> {
        let mut argv = Vec::with_capacity(self.exec.len());
        for word in &self.exec {
            if word == "%i" {
                if let Some(icon) = &self.icon {
                    argv.extend(["--icon".to_owned(), icon.clone()]);
                }
                continue;
            }
            let expanded = self.expand(word);
            // A word that was only field codes leaves no empty argument behind; a written `""` stays.
            if !expanded.is_empty() || word.is_empty() {
                argv.push(expanded);
            }
        }
        argv
    }

    /// The working directory the entry asks for with `Path`, where that is a folder.
    pub(crate) fn working_dir(&self) -> Option<&str> {
        self.path.as_deref().filter(|dir| Path::new(dir).is_dir())
    }

    fn expand(&self, word: &str) -> String {
        let mut out = String::with_capacity(word.len());
        let mut chars = word.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => out.push('%'),
                Some('c') => out.push_str(&self.name),
                Some('k') => out.push_str(&self.file.to_string_lossy()),
                // `%f %F %u %U %d %D %n %N %v %m`, and a code the specification does not define, expand to nothing.
                Some(_) | None => {}
            }
        }
        out
    }
}

/// The installed applications that show in a menu, by desktop file ID order of precedence.
pub(crate) fn installed(dirs: &DataDirs) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in &dirs.0 {
        let root = dir.join("applications");
        let mut files = Vec::new();
        collect(&root, "", &mut files);
        files.sort();
        for (id, file) in files {
            // The first file of an ID decides, even when it hides the entry: a user's `Hidden=true` removes a system entry.
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(app) = fs::read_to_string(&file).ok().and_then(|text| parse(&id, &file, &text)) {
                apps.push(app);
            }
        }
    }
    apps
}

/// Every `.desktop` file under `dir`, as its desktop file ID and path. `prefix` is the ID so far of the folders above.
fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if path.is_dir() {
            collect(&path, &format!("{prefix}{name}-"), files);
        } else if name.ends_with(".desktop") {
            files.push((format!("{prefix}{name}"), path));
        }
    }
}

/// The application a desktop entry describes, or none where it is not one that shows.
fn parse(id: &str, file: &Path, text: &str) -> Option<App> {
    let mut in_entry = false;
    let mut entry = Fields::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(group) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            in_entry = group == "Desktop Entry";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        entry.set(key.trim_end(), value.trim_start());
    }
    if entry.kind.as_deref() != Some("Application") || entry.no_display || entry.hidden || entry.terminal {
        return None;
    }
    let name = entry.name.filter(|name| !name.is_empty())?;
    let exec = shlex::split(&entry.exec?).filter(|words| !words.is_empty())?;
    Some(App {
        id: id.to_owned(),
        name,
        generic_name: entry.generic_name.filter(|name| !name.is_empty()),
        keywords: entry.keywords,
        exec,
        icon: entry.icon.filter(|icon| !icon.is_empty()),
        path: entry.path.filter(|path| !path.is_empty()),
        file: file.to_path_buf(),
    })
}

/// The keys of a `[Desktop Entry]` group the launcher reads. A key with a locale (`Name[de]`) is not one of them.
#[derive(Default)]
struct Fields {
    kind: Option<String>,
    name: Option<String>,
    generic_name: Option<String>,
    keywords: Vec<String>,
    exec: Option<String>,
    icon: Option<String>,
    path: Option<String>,
    no_display: bool,
    hidden: bool,
    terminal: bool,
}

impl Fields {
    fn set(&mut self, key: &str, value: &str) {
        match key {
            "Type" => self.kind = Some(unescape(value)),
            "Name" => self.name = Some(unescape(value)),
            "GenericName" => self.generic_name = Some(unescape(value)),
            "Keywords" => self.keywords = list(value),
            "Exec" => self.exec = Some(unescape(value)),
            "Icon" => self.icon = Some(unescape(value)),
            "Path" => self.path = Some(unescape(value)),
            "NoDisplay" => self.no_display = value == "true",
            "Hidden" => self.hidden = value == "true",
            "Terminal" => self.terminal = value == "true",
            _ => {}
        }
    }
}

/// A string value with its escapes (`\s`, `\n`, `\t`, `\r`, `\\`) resolved.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// A list value: its items, split at the `;` that no backslash escapes, each with its own escapes resolved.
fn list(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => items.push(std::mem::take(&mut item)),
            '\\' => {
                item.push('\\');
                item.extend(chars.next());
            }
            _ => item.push(c),
        }
    }
    items.push(item);
    items
        .into_iter()
        .map(|item| unescape(&item))
        .filter(|item| !item.is_empty())
        .collect()
}

/// The applications that match `typed`, best first: the name starts with it, the name has it, the generic name has it, a keyword has
/// it. Case is ignored. A blank text matches nothing.
pub(crate) fn search<'a>(apps: &'a [App], typed: &str) -> Vec<&'a App> {
    let needle = typed.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let has = |text: &str| text.to_lowercase().contains(&needle);
    let mut found: Vec<(u8, String, &App)> = apps
        .iter()
        .filter_map(|app| {
            let name = app.name.to_lowercase();
            let rank = if name.starts_with(&needle) {
                0
            } else if name.contains(&needle) {
                1
            } else if app.generic_name.as_deref().is_some_and(has) {
                2
            } else if app.keywords.iter().any(|keyword| has(keyword)) {
                3
            } else {
                return None;
            };
            Some((rank, name, app))
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1, &a.2.id).cmp(&(b.0, &b.1, &b.2.id)));
    found.into_iter().map(|(_, _, app)| app).collect()
}

/// An application that has only a name, for the tests of the list.
#[cfg(test)]
pub(crate) fn test_app(name: &str) -> App {
    App {
        id: format!("{name}.desktop"),
        name: name.to_owned(),
        generic_name: None,
        keywords: Vec::new(),
        exec: vec![name.to_lowercase()],
        icon: None,
        path: None,
        file: PathBuf::from(format!("{name}.desktop")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary data directory; it goes with the value.
    struct Share(PathBuf);

    impl Share {
        fn new(label: &str) -> Share {
            let dir = std::env::temp_dir().join(format!("launcher-apps-{}-{label}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("applications")).expect("the applications folder");
            Share(dir)
        }

        fn entry(&self, file: &str, text: &str) {
            let path = self.0.join("applications").join(file);
            fs::create_dir_all(path.parent().expect("a folder")).expect("the entry's folder");
            fs::write(path, text).expect("the entry");
        }

        fn dirs(&self) -> DataDirs {
            DataDirs::of([self.0.clone()])
        }
    }

    impl Drop for Share {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn application(name: &str, extra: &str) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec={}\n{extra}",
            name.to_lowercase()
        )
    }

    fn names<'a>(found: impl IntoIterator<Item = &'a App>) -> Vec<&'a str> {
        found.into_iter().map(|app| app.name.as_str()).collect()
    }

    #[test]
    fn the_data_directories_are_the_users_then_the_systems_with_the_specifications_defaults() {
        let os = |text: &str| Some(OsString::from(text));
        assert_eq!(
            DataDirs::from_vars(os("/h/data"), os("/a:/b"), os("/home/me")),
            DataDirs::of(["/h/data", "/a", "/b"].map(PathBuf::from)),
        );
        // Unset or empty variables take the defaults; a relative path is no data directory.
        assert_eq!(
            DataDirs::from_vars(os(""), None, os("/home/me")),
            DataDirs::of(["/home/me/.local/share", "/usr/local/share/", "/usr/share/"].map(PathBuf::from)),
        );
        assert_eq!(
            DataDirs::from_vars(os("data"), os("/a:rel:/b"), None),
            DataDirs::of(["/a", "/b"].map(PathBuf::from)),
        );
    }

    #[test]
    fn an_entry_shows_unless_it_is_hidden_no_display_not_an_application_or_asks_for_a_terminal() {
        let share = Share::new("shows");
        share.entry("shown.desktop", &application("Shown", ""));
        share.entry("nodisplay.desktop", &application("Nodisplay", "NoDisplay=true\n"));
        share.entry("hidden.desktop", &application("Hiddenapp", "Hidden=true\n"));
        share.entry("terminal.desktop", &application("Terminalapp", "Terminal=true\n"));
        share.entry(
            "link.desktop",
            "[Desktop Entry]\nType=Link\nName=Link\nURL=https://example.org\n",
        );
        share.entry("noexec.desktop", "[Desktop Entry]\nType=Application\nName=Noexec\n");
        share.entry("noname.desktop", "[Desktop Entry]\nType=Application\nExec=x\n");
        share.entry("notes.txt", &application("Text", ""));
        let apps = installed(&share.dirs());
        assert_eq!(names(&apps), ["Shown"]);
    }

    #[test]
    fn only_the_desktop_entry_group_counts_and_a_localised_key_is_not_the_name() {
        let share = Share::new("group");
        share.entry(
            "a.desktop",
            "[Desktop Action New]\nName=Wrong\nExec=wrong\n\n[Desktop Entry]\n# a comment\nType=Application\nName[de]=Falsch\nName = Right\nExec=right\n",
        );
        let apps = installed(&share.dirs());
        assert_eq!(apps.len(), 1);
        assert_eq!(
            (apps[0].name.as_str(), apps[0].argv()),
            ("Right", vec!["right".to_owned()])
        );
    }

    #[test]
    fn the_first_directory_with_a_desktop_file_id_decides_even_when_it_hides_the_entry() {
        let user = Share::new("user");
        let system = Share::new("system");
        user.entry("both.desktop", &application("User both", ""));
        user.entry("gone.desktop", &application("User gone", "Hidden=true\n"));
        system.entry("both.desktop", &application("System both", ""));
        system.entry("gone.desktop", &application("System gone", ""));
        system.entry("only.desktop", &application("System only", ""));
        let apps = installed(&DataDirs::of([user.0.clone(), system.0.clone()]));
        assert_eq!(names(&apps), ["User both", "System only"]);
    }

    #[test]
    fn a_folder_under_applications_is_part_of_the_desktop_file_id() {
        let share = Share::new("folders");
        share.entry("vendor/tool.desktop", &application("Tool", ""));
        let apps = installed(&share.dirs());
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "vendor-tool.desktop");
    }

    #[test]
    fn field_codes_leave_no_file_and_no_empty_argument_and_percent_percent_is_a_percent() {
        let share = Share::new("codes");
        share.entry(
            "a.desktop",
            "[Desktop Entry]\nType=Application\nName=Code app\nIcon=code-icon\n\
             Exec=code-app --new-window %U --file=%f %F %u %i --title \"%c is 100%%\" \"\" %k %d %D %n %N %v %m %z\n",
        );
        let app = &installed(&share.dirs())[0];
        let file = share.0.join("applications/a.desktop");
        assert_eq!(
            app.argv(),
            [
                "code-app",
                "--new-window",
                "--file=",
                "--icon",
                "code-icon",
                "--title",
                "Code app is 100%",
                "",
                file.to_str().expect("a UTF-8 path"),
            ]
        );
    }

    #[test]
    fn an_icon_code_leaves_nothing_where_the_entry_has_no_icon() {
        let share = Share::new("noicon");
        share.entry(
            "a.desktop",
            &application("Plain", "").replace("Exec=plain", "Exec=plain %i x"),
        );
        assert_eq!(installed(&share.dirs())[0].argv(), ["plain", "x"]);
    }

    #[test]
    fn exec_is_split_with_shell_quoting_and_its_string_escapes_are_resolved_first() {
        let share = Share::new("quoting");
        share.entry(
            "a.desktop",
            "[Desktop Entry]\nType=Application\nName=Quoted\nPath=/nonexistent/work\nExec=\"/opt/my app/run\" --name \"two words\" 'single quoted' back\\\\\\\\slash\n",
        );
        let app = &installed(&share.dirs())[0];
        assert_eq!(
            app.working_dir(),
            None,
            "a folder that does not exist is no working directory"
        );
        // The quotes group words. Four backslashes of the file are two of the string value, which the quoting rules read as one.
        assert_eq!(
            app.argv(),
            ["/opt/my app/run", "--name", "two words", "single quoted", "back\\slash"]
        );
    }

    #[test]
    fn an_exec_line_with_an_unclosed_quote_is_no_application() {
        let share = Share::new("unclosed");
        share.entry(
            "a.desktop",
            "[Desktop Entry]\nType=Application\nName=Broken\nExec=run \"open\n",
        );
        assert!(installed(&share.dirs()).is_empty());
    }

    #[test]
    fn a_search_ignores_case_and_ranks_a_name_that_starts_with_the_text_first() {
        let share = Share::new("search");
        share.entry("a.desktop", &application("Web Browser Firefox", ""));
        share.entry("b.desktop", &application("Firefox", ""));
        share.entry("c.desktop", &application("Editor", "GenericName=Fire starter\n"));
        share.entry("d.desktop", &application("Zed", "Keywords=text;FIREwall;\n"));
        share.entry(
            "e.desktop",
            &application("Unrelated", "GenericName=Tool\nKeywords=other;\n"),
        );
        let apps = installed(&share.dirs());
        assert_eq!(
            names(search(&apps, "fIrE")),
            ["Firefox", "Web Browser Firefox", "Editor", "Zed"]
        );
        assert_eq!(names(search(&apps, "  firefox ")), ["Firefox", "Web Browser Firefox"]);
        assert!(search(&apps, "firefox --new-window").is_empty());
        assert!(search(&apps, "   ").is_empty());
    }

    #[test]
    fn keywords_split_at_an_unescaped_semicolon() {
        assert_eq!(list("a;b\\;c;;d\\\\;"), ["a", "b;c", "d\\"]);
    }

    #[test]
    fn path_is_the_working_directory_where_it_is_a_folder() {
        let share = Share::new("path");
        let work = share.0.join("work");
        fs::create_dir_all(&work).expect("the working folder");
        share.entry(
            "a.desktop",
            &format!(
                "[Desktop Entry]\nType=Application\nName=Worker\nExec=worker\nPath={}\n",
                work.display()
            ),
        );
        assert_eq!(installed(&share.dirs())[0].working_dir(), work.to_str());
    }
}
