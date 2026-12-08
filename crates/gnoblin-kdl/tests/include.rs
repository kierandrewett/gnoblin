//! One test for each row of the design's Include table, and the shapes of an `include` line.

mod common;

use common::{Home, dump, errors, warnings};

#[test]
fn an_include_is_replaced_by_the_nodes_of_its_file_at_its_place() {
    let home = Home::new();
    home.write("config.kdl", "a 1\ninclude \"mid.kdl\"\nc 3\n");
    home.write("mid.kdl", "b 2\n");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\nb 2\nc 3\n");
}

#[test]
fn a_later_file_overrides_an_earlier_one_by_its_place() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "include \"defaults.kdl\"\nratio 0.6\ninclude \"overrides.kdl\"\n",
    );
    home.write("defaults.kdl", "ratio 0.5\ncount 1\n");
    home.write("overrides.kdl", "count 2\n");
    let loaded = home.load();
    assert_eq!(dump(&loaded.nodes), "ratio 0.6\ncount 2\n");
}

#[test]
fn include_is_refused_below_the_top_level() {
    let home = Home::new();
    home.write("config.kdl", "master {\n    include \"x.kdl\"\n}\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:2:5: `include` is only allowed at the top level of a file"]
    );
    assert!(loaded.nodes.is_empty(), "a document with an error has no tree");
}

#[test]
fn a_nested_include_in_an_included_file_is_refused_with_that_files_place() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/a.kdl\"\n");
    home.write("conf.d/a.kdl", "x {\n  y {\n    include \"z.kdl\"\n  }\n}\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["conf.d/a.kdl:3:5: `include` is only allowed at the top level of a file"]
    );
}

#[test]
fn a_relative_path_is_relative_to_the_including_files_directory() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/a.kdl\"\n");
    home.write("conf.d/a.kdl", "include \"b.kdl\"\n");
    home.write("conf.d/b.kdl", "from-b 1\n");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "from-b 1\n");
}

#[test]
fn a_tilde_expands_to_home_and_an_absolute_path_works() {
    let home = Home::new();
    home.write("home/extra.kdl", "from-home 1\n");
    let absolute = home.write("elsewhere/abs.kdl", "from-abs 2\n");
    home.write(
        "config.kdl",
        &format!("include \"~/extra.kdl\"\ninclude \"{}\"\n", absolute.display()),
    );
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "from-home 1\nfrom-abs 2\n");
}

#[test]
fn a_variable_is_not_expanded() {
    let home = Home::new();
    home.write("config.kdl", "include \"$HOME/x.kdl\"\n");
    let loaded = home.load();
    let found = errors(&loaded);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:1:1: cannot include `$HOME/x.kdl`: no such file"),
        "{found:?}"
    );
}

#[test]
fn a_tilde_with_no_home_is_an_error() {
    let home = Home::new();
    home.write("config.kdl", "include \"~/x.kdl\"\n");
    let loaded = gnoblin_kdl::load(
        &home.path("config.kdl"),
        &gnoblin_kdl::Options {
            home: None,
            ..gnoblin_kdl::Options::default()
        },
    );
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:1:1: cannot expand `~` in `~/x.kdl`: no home directory is set"]
    );
}

#[test]
fn a_glob_includes_in_byte_order_and_not_hidden_files_or_directories() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    home.write("conf.d/20-b.kdl", "b 2\n");
    home.write("conf.d/10-a.kdl", "a 1\n");
    home.write("conf.d/.hidden.kdl", "hidden 1\n");
    home.write("conf.d/Z.kdl", "z 1\n");
    home.write("conf.d/sub.kdl/inner.kdl", "inner 1\n");
    home.write("conf.d/note.txt", "not kdl");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    // Byte order: `Z` (0x5a) sorts before the digits' successors `a`..., and `1` before `2`.
    assert_eq!(dump(&loaded.nodes), "a 1\nb 2\nz 1\n");
}

#[test]
fn byte_order_puts_capitals_before_lower_case() {
    let home = Home::new();
    home.write("config.kdl", "include \"d/*.kdl\"\n");
    home.write("d/b.kdl", "second 1\n");
    home.write("d/B.kdl", "first 1\n");
    let loaded = home.load();
    assert_eq!(dump(&loaded.nodes), "first 1\nsecond 1\n");
}

#[test]
fn a_question_mark_and_a_class_match_one_character() {
    let home = Home::new();
    home.write("config.kdl", "include \"d/?[ab].kdl\"\n");
    home.write("d/xa.kdl", "xa 1\n");
    home.write("d/xb.kdl", "xb 1\n");
    home.write("d/xc.kdl", "xc 1\n");
    home.write("d/yyb.kdl", "yyb 1\n");
    let loaded = home.load();
    assert_eq!(dump(&loaded.nodes), "xa 1\nxb 1\n");
}

#[test]
fn a_double_star_matches_any_depth_but_not_hidden_directories() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/**/*.kdl\"\n");
    home.write("conf.d/a.kdl", "a 1\n");
    home.write("conf.d/x/b.kdl", "b 1\n");
    home.write("conf.d/x/y/c.kdl", "c 1\n");
    home.write("conf.d/.git/d.kdl", "d 1\n");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\nb 1\nc 1\n");
}

#[test]
fn an_empty_or_missing_glob_directory_is_not_an_error() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "include \"conf.d/*.kdl\"\ninclude \"none/*.kdl\"\nkept 1\n",
    );
    home.write("conf.d/.keep", "");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(warnings(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "kept 1\n");
}

#[test]
fn a_missing_file_is_an_error_naming_the_include_line() {
    let home = Home::new();
    home.write("config.kdl", "a 1\n\ninclude \"gone.kdl\"\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:3:1: cannot include `gone.kdl`: no such file; add `optional=true` if it may be missing"]
    );
}

#[test]
fn an_optional_missing_file_is_a_warning_and_the_rest_loads() {
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"local.kdl\"\nkept 1\n");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(
        warnings(&loaded),
        vec!["config.kdl:1:1: the optional file `local.kdl` does not exist, so nothing is included"]
    );
    assert_eq!(dump(&loaded.nodes), "kept 1\n");
}

#[test]
fn a_dangling_symlink_is_a_missing_file() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "include optional=true \"link.kdl\"\ninclude \"link2.kdl\"\n",
    );
    std::os::unix::fs::symlink(home.path("nowhere.kdl"), home.path("link.kdl")).expect("a symlink");
    std::os::unix::fs::symlink(home.path("nowhere.kdl"), home.path("link2.kdl")).expect("a symlink");
    let loaded = home.load();
    assert_eq!(warnings(&loaded).len(), 1);
    assert_eq!(errors(&loaded).len(), 1);
    assert!(errors(&loaded)[0].contains("no such file"));
}

#[test]
fn a_directory_is_unreadable_even_when_optional() {
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"a-directory\"\n");
    std::fs::create_dir(home.path("a-directory")).expect("a directory");
    let loaded = home.load();
    let found = errors(&loaded);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("config.kdl:1:1: cannot read `a-directory`: is a directory"),
        "{found:?}"
    );
}

#[test]
fn a_named_pipe_is_refused_without_waiting_for_a_writer_as_an_include_or_as_the_main_file() {
    use std::sync::mpsc;
    use std::time::Duration;
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"pipe.kdl\"\n");
    for pipe in ["pipe.kdl", "main.kdl"] {
        let made = std::process::Command::new("mkfifo")
            .arg(home.path(pipe))
            .status()
            .expect("mkfifo runs");
        assert!(made.success(), "mkfifo {pipe}");
    }
    let (including, main) = (home.path("config.kdl"), home.path("main.kdl"));
    let (sent, outcome) = mpsc::channel();
    std::thread::spawn(move || {
        let read = |path: &std::path::Path| errors(&gnoblin_kdl::load(path, &gnoblin_kdl::Options::default()));
        let _ = sent.send((read(&including), read(&main)));
    });
    // Nothing ever writes to the pipes: a loader that opens one to read it waits for ever, so the test fails at the timeout.
    let (included, root) = outcome
        .recv_timeout(Duration::from_secs(10))
        .expect("the loader does not wait for a writer");
    assert_eq!(
        included,
        vec!["config.kdl:1:1: cannot read `pipe.kdl`: is a named pipe, not a regular file"]
    );
    assert_eq!(root.len(), 1, "{root:?}");
    assert!(
        root[0].ends_with("cannot read it: is a named pipe, not a regular file"),
        "{root:?}"
    );
}

#[test]
fn a_drop_in_linked_to_dev_null_is_masked_and_reads_as_empty() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/*.kdl\"\nkept 1\n");
    home.write("conf.d/10-a.kdl", "a 1\n");
    // Two masked drop-ins are one file to the loader; masking either is no second include of the other.
    for masked in ["conf.d/20-b.kdl", "conf.d/30-c.kdl"] {
        std::os::unix::fs::symlink("/dev/null", home.path(masked)).expect("the mask");
    }
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(warnings(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\nkept 1\n");
    assert!(
        loaded.watch.files.contains(&home.path("conf.d/20-b.kdl")),
        "a masked drop-in is watched, so unmasking it is a change"
    );

    // The main file masked the same way is an empty document.
    std::os::unix::fs::symlink("/dev/null", home.path("main.kdl")).expect("the mask");
    let main = gnoblin_kdl::load(&home.path("main.kdl"), &gnoblin_kdl::Options::default());
    assert_eq!(errors(&main), Vec::<String>::new());
    assert_eq!(dump(&main.nodes), "");
}

/// A masked file is watched by its links, not by the null device they lead to: a watch on `/dev` wakes the session for
/// every program that writes to `/dev/null`.
#[test]
fn a_masked_file_is_watched_by_its_links_and_not_by_the_null_device() {
    use std::path::Path;
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    home.write("masks/.keep", "");
    home.write("conf.d/10-a.kdl", "a 1\n");
    std::os::unix::fs::symlink("/dev/null", home.path("conf.d/20-b.kdl")).expect("a mask");
    // A mask through a second link: retargeting `masks/c.kdl` unmasks the drop-in, so it is watched too.
    std::os::unix::fs::symlink("/dev/null", home.path("masks/c.kdl")).expect("a mask");
    std::os::unix::fs::symlink(home.path("masks/c.kdl"), home.path("conf.d/30-c.kdl")).expect("a link to the mask");
    std::os::unix::fs::symlink("/dev/null", home.path("main.kdl")).expect("the main file masked");
    let main = gnoblin_kdl::load(&home.path("main.kdl"), &gnoblin_kdl::Options::default());
    for loaded in [home.load(), main] {
        assert_eq!(errors(&loaded), Vec::<String>::new());
        assert!(
            !loaded
                .watch
                .directories
                .iter()
                .any(|directory| directory == Path::new("/dev")),
            "the null device's directory is watched: {:?}",
            loaded.watch.directories
        );
        assert!(
            !loaded.watch.files.iter().any(|file| file == Path::new("/dev/null")),
            "the null device is watched: {:?}",
            loaded.watch.files
        );
    }
    let loaded = home.load();
    for link in ["conf.d/20-b.kdl", "conf.d/30-c.kdl", "masks/c.kdl"] {
        assert!(
            loaded.watch.files.contains(&home.path(link)),
            "{link} is not watched: {:?}",
            loaded.watch.files
        );
    }
    assert!(loaded.watch.directories.contains(&home.path("masks")));
}

/// A file masked through a directory link (`off -> /dev`, `include "links/off/null"`) is watched by the name it was written
/// as and by the directory that holds the link, so pointing the link elsewhere is seen; the null device, `/dev` and the
/// link that leads there are not watched.
#[test]
fn a_file_masked_through_a_directory_link_is_watched_by_its_name_and_the_links_directory() {
    use std::path::Path;
    let home = Home::new();
    home.write("config.kdl", "include \"links/off/null\"\nkept 1\n");
    home.write("links/.keep", "");
    std::os::unix::fs::symlink("/dev", home.path("links/off")).expect("a link to /dev");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "kept 1\n");
    assert!(
        loaded.watch.files.contains(&home.path("links/off/null")),
        "the include is watched by its name: {:?}",
        loaded.watch.files
    );
    assert!(
        loaded.watch.directories.contains(&home.path("links")),
        "the directory that holds the link is watched: {:?}",
        loaded.watch.directories
    );
    assert!(
        loaded.watch.concerns(&home.path("links/off")),
        "pointing the link elsewhere concerns the document"
    );
    let link = home.path("links/off");
    for watched in [Path::new("/dev"), link.as_path()] {
        assert!(
            !loaded.watch.directories.iter().any(|directory| directory == watched),
            "{} is watched: {:?}",
            watched.display(),
            loaded.watch.directories
        );
    }
    assert!(
        !loaded.watch.files.iter().any(|file| file == Path::new("/dev/null")),
        "the null device is watched: {:?}",
        loaded.watch.files
    );
}

#[test]
fn a_drop_in_linked_to_any_other_device_is_refused_without_reading_it() {
    use std::sync::mpsc;
    use std::time::Duration;
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"zero.kdl\"\n");
    std::os::unix::fs::symlink("/dev/zero", home.path("zero.kdl")).expect("the link");
    let config = home.path("config.kdl");
    let (sent, outcome) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sent.send(errors(&gnoblin_kdl::load(&config, &gnoblin_kdl::Options::default())));
    });
    // `/dev/zero` never ends: a loader that reads it does not finish, so the test fails at the timeout.
    let refused = outcome
        .recv_timeout(Duration::from_secs(10))
        .expect("the loader does not read the device");
    assert_eq!(
        refused,
        vec!["config.kdl:1:1: cannot read `zero.kdl`: is a device, not a regular file"]
    );
}

#[test]
fn invalid_utf8_is_unreadable_even_when_optional() {
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"bad.kdl\"\n");
    std::fs::write(home.path("bad.kdl"), [0x61, 0x20, 0xff, 0xfe, 0x0a]).expect("bytes");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["config.kdl:1:1: cannot read `bad.kdl`: it is not valid UTF-8"]
    );
}

#[test]
fn a_file_that_cannot_be_read_is_an_error_even_when_optional() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"locked.kdl\"\n");
    let locked = home.write("locked.kdl", "a 1\n");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("permissions");
    if std::fs::read(&locked).is_ok() {
        // Running as root: permissions do not stop the read, so there is nothing to check.
        return;
    }
    let loaded = home.load();
    let found = errors(&loaded);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("cannot read `locked.kdl`: permission denied"),
        "{found:?}"
    );
}

#[test]
fn a_directory_under_a_glob_that_cannot_be_listed_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/**/*.kdl\"\n");
    home.write("conf.d/open/a.kdl", "a 1\n");
    home.write("conf.d/shut/b.kdl", "b 1\n");
    let shut = home.path("conf.d/shut");
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).expect("permissions");
    if std::fs::read_dir(&shut).is_ok() {
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).expect("permissions");
        return;
    }
    let loaded = home.load();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).expect("permissions");
    let found = errors(&loaded);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("cannot list") && found[0].contains("shut"),
        "{found:?}"
    );
}

#[test]
fn a_syntax_error_is_an_error_in_any_file_and_names_its_place() {
    let home = Home::new();
    home.write("config.kdl", "include optional=true \"bad.kdl\"\nok 1\n");
    home.write("bad.kdl", "fine 1\nbroken {\n");
    let loaded = home.load();
    let found = errors(&loaded);
    assert!(!found.is_empty());
    assert!(found[0].starts_with("bad.kdl:"), "{found:?}");
    assert!(loaded.nodes.is_empty());
}

#[test]
fn every_syntax_error_in_every_file_is_reported_not_only_the_first() {
    let home = Home::new();
    home.write("config.kdl", "include \"a.kdl\"\ninclude \"b.kdl\"\n");
    home.write("a.kdl", "broken {\n");
    home.write("b.kdl", "also broken }\n");
    let found = errors(&home.load());
    assert!(found.iter().any(|line| line.starts_with("a.kdl:")), "{found:?}");
    assert!(found.iter().any(|line| line.starts_with("b.kdl:")), "{found:?}");
}

#[test]
fn recursion_is_allowed_to_sixteen_levels_and_an_error_beyond() {
    let home = Home::new();
    // config.kdl is level 0; 16 includes below it is the deepest allowed.
    home.write("config.kdl", "include \"l1.kdl\"\n");
    for level in 1..=17 {
        let next = format!("l{}.kdl", level + 1);
        let text = if level < 17 {
            format!("include \"{next}\"\nat{level} 1\n")
        } else {
            "at17 1\n".to_owned()
        };
        home.write(&format!("l{level}.kdl"), &text);
    }
    let loaded = home.load();
    let found = errors(&loaded);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("l16.kdl:1:1: includes are nested more than 16 levels deep"),
        "{found:?}"
    );
}

#[test]
fn sixteen_levels_are_accepted() {
    let home = Home::new();
    home.write("config.kdl", "include \"l1.kdl\"\n");
    for level in 1..=16 {
        let text = if level < 16 {
            format!("include \"l{}.kdl\"\nat{level} 1\n", level + 1)
        } else {
            "at16 1\n".to_owned()
        };
        home.write(&format!("l{level}.kdl"), &text);
    }
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert!(dump(&loaded.nodes).contains("at16 1"));
}

#[test]
fn a_cycle_is_an_error_that_prints_the_chain() {
    let home = Home::new();
    home.write("config.kdl", "include \"a.kdl\"\n");
    home.write("a.kdl", "include \"b.kdl\"\n");
    home.write("b.kdl", "include \"a.kdl\"\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["b.kdl:1:1: includes form a cycle: config.kdl → a.kdl → b.kdl → a.kdl"]
    );
}

#[test]
fn a_file_that_includes_the_main_file_is_a_cycle_through_it() {
    let home = Home::new();
    home.write("config.kdl", "include \"a.kdl\"\n");
    home.write("a.kdl", "include \"config.kdl\"\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["a.kdl:1:1: includes form a cycle: config.kdl → a.kdl → config.kdl"]
    );
}

#[test]
fn a_file_that_includes_itself_is_a_cycle() {
    let home = Home::new();
    home.write("config.kdl", "include \"self.kdl\"\n");
    home.write("self.kdl", "include \"self.kdl\"\n");
    let loaded = home.load();
    assert_eq!(
        errors(&loaded),
        vec!["self.kdl:1:1: includes form a cycle: config.kdl → self.kdl → self.kdl"]
    );
}

#[test]
fn identity_is_the_canonical_path_so_a_symlink_is_the_same_file() {
    let home = Home::new();
    home.write("config.kdl", "include \"real.kdl\"\ninclude \"link.kdl\"\n");
    home.write("real.kdl", "x 1\n");
    std::os::unix::fs::symlink(home.path("real.kdl"), home.path("link.kdl")).expect("a symlink");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "x 1\n");
    assert_eq!(
        warnings(&loaded),
        vec!["config.kdl:2:1: `link.kdl` is already included at config.kdl:1:1; this include is skipped"]
    );
}

#[test]
fn a_symlink_back_to_an_including_file_is_a_cycle() {
    let home = Home::new();
    home.write("config.kdl", "include \"a.kdl\"\n");
    home.write("a.kdl", "include \"back.kdl\"\n");
    std::os::unix::fs::symlink(home.path("a.kdl"), home.path("back.kdl")).expect("a symlink");
    let found = errors(&home.load());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("includes form a cycle: config.kdl → a.kdl → back.kdl"),
        "{found:?}"
    );
}

#[test]
fn the_same_file_twice_is_skipped_with_a_warning_naming_both_lines() {
    let home = Home::new();
    home.write("config.kdl", "include \"a.kdl\"\nmid 1\ninclude \"a.kdl\"\n");
    home.write("a.kdl", "a 1\n");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\nmid 1\n");
    assert_eq!(
        warnings(&loaded),
        vec!["config.kdl:3:1: `a.kdl` is already included at config.kdl:1:1; this include is skipped"]
    );
}

#[test]
fn a_glob_that_matches_a_file_already_included_skips_it_with_a_warning() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/20-b.kdl\"\ninclude \"conf.d/*.kdl\"\n");
    home.write("conf.d/10-a.kdl", "a 1\n");
    home.write("conf.d/20-b.kdl", "b 1\n");
    let loaded = home.load();
    assert_eq!(dump(&loaded.nodes), "b 1\na 1\n");
    assert_eq!(warnings(&loaded).len(), 1);
}

#[test]
fn an_include_line_with_the_wrong_shape_is_an_error() {
    for (text, expect) in [
        ("include\n", "takes one path, and this one has 0"),
        ("include \"a.kdl\" \"b.kdl\"\n", "takes one path, and this one has 2"),
        ("include 3\n", "takes a path as a string, not an integer"),
        (
            "include \"a.kdl\" optional=\"yes\"\n",
            "`optional`: expected true or false, not \"yes\"",
        ),
        ("include \"a.kdl\" mode=1\n", "`include` has no property `mode`"),
        (
            "include \"a.kdl\" optional=on\n",
            "`optional`: expected true or false, not \"on\"",
        ),
        (
            "include \"a.kdl\" optional=1\n",
            "`optional`: expected true or false, not 1",
        ),
        (
            "include \"a.kdl\" {\n    x 1\n}\n",
            "`include` takes a path and no block",
        ),
    ] {
        let home = Home::new();
        home.write("config.kdl", text);
        home.write("a.kdl", "a 1\n");
        let found = errors(&home.load());
        assert!(
            found.iter().any(|line| line.contains(expect)),
            "{text:?} gave {found:?}"
        );
    }
}

#[test]
fn an_unclosed_class_in_a_glob_is_an_error_at_the_include() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/[ab.kdl\"\n");
    let found = errors(&home.load());
    assert_eq!(found, vec!["config.kdl:1:1: the `[` in `[ab.kdl` has no closing `]`"]);
}

#[test]
fn a_missing_main_file_is_an_error_with_no_place() {
    let home = Home::new();
    let loaded = home.load();
    assert_eq!(errors(&loaded), vec!["config.kdl: no such file"]);
}

#[test]
fn the_watch_set_names_files_directories_and_the_nearest_directory_of_a_missing_glob() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "include \"conf.d/*.kdl\"\ninclude \"sub/x.kdl\"\ninclude optional=true \"later.kdl\"\n",
    );
    home.write("sub/x.kdl", "x 1\n");
    let loaded = home.load();
    let watch = &loaded.watch;
    let root = home.dir.path();
    assert!(watch.files.contains(&root.join("config.kdl")));
    assert!(watch.files.contains(&root.join("sub/x.kdl")));
    assert!(
        watch.files.contains(&root.join("later.kdl")),
        "a missing file is watched for its creation"
    );
    assert!(watch.directories.iter().any(|dir| *dir == root.join("sub")));
    // `conf.d` does not exist, so the nearest parent that does is watched.
    assert!(watch.directories.iter().any(|dir| dir == root));
    assert!(
        watch.concerns(&root.join("conf.d/new.kdl")),
        "a file created in a glob directory counts"
    );
    assert!(!watch.concerns(&root.join("conf.d/new.txt")));
    assert!(!watch.concerns(&root.join("unrelated.kdl")));
}

/// A deep glob over a few thousand directories: every directory it went into is watched once, and finding that out costs
/// about as much as listing them, not a scan of every directory found so far for each one.
#[test]
fn a_deep_glob_over_thousands_of_directories_watches_each_once_and_reads_promptly() {
    const OUTER: usize = 40;
    const INNER: usize = 100;
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/**/*.kdl\"\nkept 1\n");
    for outer in 0..OUTER {
        for inner in 0..INNER {
            std::fs::create_dir_all(home.path(&format!("conf.d/d{outer:02}/e{inner:03}"))).expect("a directory");
        }
    }
    let started = std::time::Instant::now();
    let loaded = home.load();
    let took = started.elapsed();
    eprintln!("read {} directories in {took:?}", OUTER * INNER + OUTER);
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let directories = &loaded.watch.directories;
    let unique: std::collections::HashSet<_> = directories.iter().collect();
    assert_eq!(unique.len(), directories.len(), "a directory is watched twice");
    let leaf = home.path("conf.d/d39/e099");
    assert!(
        directories.contains(&leaf),
        "every directory the glob went into is watched"
    );
    assert!(
        took < std::time::Duration::from_secs(2),
        "reading {} directories took {took:?}",
        OUTER * INNER + OUTER
    );
}

#[test]
fn optional_is_true_or_false_written_bare_or_with_a_hash() {
    for (flag, warns) in [("true", true), ("#true", true), ("false", false), ("#false", false)] {
        let home = Home::new();
        home.write(
            "config.kdl",
            &format!("include \"local.kdl\" optional={flag}\nkept 1\n"),
        );
        let loaded = home.load();
        assert_eq!(
            (errors(&loaded).is_empty(), warnings(&loaded).len() == 1),
            (warns, warns),
            "optional={flag}: {:?} {:?}",
            errors(&loaded),
            warnings(&loaded)
        );
    }
}

#[test]
fn a_property_on_an_include_that_has_a_block_is_refused_twice_over() {
    let home = Home::new();
    home.write("config.kdl", "include \"a.kdl\" optional=true {\n}\n");
    home.write("a.kdl", "a 1\n");
    let found = errors(&home.load());
    assert!(
        found.contains(&"config.kdl:1:17: properties are not allowed on a block; write them as children".to_owned()),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|line| line.contains("`include` takes a path and no block")),
        "{found:?}"
    );
}

#[test]
fn a_property_on_a_block_in_an_included_file_names_that_file() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/10-bad.kdl\"\n");
    home.write(
        "conf.d/10-bad.kdl",
        "ok 1\nm {\n    n size=3 {\n        x 1\n    }\n}\n",
    );
    assert_eq!(
        errors(&home.load()),
        vec!["conf.d/10-bad.kdl:3:7: properties are not allowed on a block; write them as children"]
    );
}

#[test]
fn a_property_on_a_leaf_is_still_fine() {
    let home = Home::new();
    home.write(
        "config.kdl",
        "position x=0 y=0\noutput \"DP-2\" {\n    position x=1 y=2\n}\n",
    );
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(
        dump(&loaded.nodes),
        "position x=0 y=0\noutput \"DP-2\" {\n  position x=1 y=2\n}\n"
    );
}

#[test]
fn an_empty_path_is_said_to_be_empty_and_not_a_string_that_is_not_a_string() {
    let home = Home::new();
    home.write("config.kdl", "include \"\"\n");
    assert_eq!(
        errors(&home.load()),
        vec!["config.kdl:1:9: `include` takes a path, and this one is empty"]
    );
}

/// A read of `main` (a path under `home`) with `home` as the home directory.
fn load_at(home: &Home, main: &str) -> gnoblin_kdl::Loaded {
    gnoblin_kdl::load(
        &home.path(main),
        &gnoblin_kdl::Options {
            home: Some(home.dir.path().join("home")),
            ..gnoblin_kdl::Options::default()
        },
    )
}

#[test]
fn a_glob_in_a_directory_whose_name_has_glob_characters_reads_that_directory() {
    let home = Home::new();
    home.write("my[dir]*/config.kdl", "include \"conf.d/*.kdl\"\ninclude \"*.extra\"\n");
    home.write("my[dir]*/conf.d/10-a.kdl", "a 1\n");
    home.write("my[dir]*/conf.d/20-b.kdl", "b 1\n");
    home.write("my[dir]*/x.extra", "c 1\n");
    let loaded = load_at(&home, "my[dir]*/config.kdl");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\nb 1\nc 1\n");
    let root = home.dir.path();
    assert!(loaded.watch.concerns(&root.join("my[dir]*/conf.d/30-c.kdl")));
}

#[test]
fn a_glob_with_a_parent_directory_is_concerned_with_the_path_a_watcher_reports() {
    let home = Home::new();
    home.write(
        "sub/config.kdl",
        "include \"../shared/*.kdl\"\ninclude optional=true \"../gone.kdl\"\n",
    );
    home.write("shared/10-a.kdl", "a 1\n");
    let loaded = load_at(&home, "sub/config.kdl");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\n");
    let root = home.dir.path();
    assert!(
        loaded.watch.concerns(&root.join("shared/20-new.kdl")),
        "the watcher writes the path with the `..` taken out"
    );
    assert!(!loaded.watch.concerns(&root.join("shared/20-new.txt")));
    assert!(
        loaded.watch.concerns(&root.join("gone.kdl")),
        "so is a file that is not there yet"
    );
}

#[test]
fn a_glob_through_a_symlinked_directory_is_concerned_with_its_target_too() {
    let home = Home::new();
    home.write("config.kdl", "include \"link/*.kdl\"\n");
    home.write("real/10-a.kdl", "a 1\n");
    std::os::unix::fs::symlink(home.path("real"), home.path("link")).expect("a symlink");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    assert_eq!(dump(&loaded.nodes), "a 1\n");
    let root = home.dir.path();
    assert!(loaded.watch.concerns(&root.join("link/20-new.kdl")));
    assert!(loaded.watch.concerns(&root.join("real/20-new.kdl")));
    assert!(!loaded.watch.concerns(&root.join("real/20-new.txt")));
}

#[test]
fn a_dangling_symlink_a_glob_matches_is_a_missing_file_naming_it() {
    let home = Home::new();
    home.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    home.write("conf.d/10-a.kdl", "a 1\n");
    std::os::unix::fs::symlink(home.path("nowhere.kdl"), home.path("conf.d/20-b.kdl")).expect("a symlink");
    let found = errors(&home.load());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("20-b.kdl") && found[0].contains("no such file"),
        "{found:?}"
    );
}

#[test]
fn a_file_behind_a_directory_that_cannot_be_searched_is_still_watched() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    home.write("config.kdl", "include \"shut/x.kdl\"\n");
    home.write("shut/x.kdl", "x 1\n");
    let shut = home.path("shut");
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).expect("permissions");
    if std::fs::metadata(shut.join("x.kdl")).is_ok() {
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).expect("permissions");
        return;
    }
    let loaded = home.load();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o755)).expect("permissions");
    assert_eq!(errors(&loaded).len(), 1, "{:?}", errors(&loaded));
    assert!(
        loaded.watch.files.contains(&shut.join("x.kdl")),
        "its repair has to be noticed: {:?}",
        loaded.watch.files
    );
}

#[test]
fn the_watch_set_follows_symlinks_to_their_targets_and_watches_the_directory_that_holds_each_link() {
    let home = Home::new();
    let root = home.dir.path();
    home.write(
        "dotfiles/config.kdl",
        "include \"extra.kdl\" optional=true\ninclude \"links/conf.d/*.kdl\"\n",
    );
    home.write("profiles/work/10-a.kdl", "a 1\n");
    std::fs::create_dir_all(root.join("cfg/links")).expect("the directories");
    std::os::unix::fs::symlink(root.join("dotfiles/config.kdl"), root.join("cfg/config.kdl")).expect("a symlink");
    // An include that is a symlink to a file that does not exist yet, in a directory that does not exist yet.
    std::os::unix::fs::symlink(root.join("later/target.kdl"), root.join("cfg/extra.kdl")).expect("a symlink");
    // A drop-in directory that is a symlink, in a directory nothing else is read from.
    std::os::unix::fs::symlink(root.join("profiles/work"), root.join("cfg/links/conf.d")).expect("a symlink");
    let loaded = load_at(&home, "cfg/config.kdl");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let watch = &loaded.watch;
    let watches = |directory: &str| watch.directories.iter().any(|known| *known == root.join(directory));
    assert!(
        watch.files.contains(&root.join("dotfiles/config.kdl")),
        "{:?}",
        watch.files
    );
    assert!(watches("dotfiles"), "the directory of what config.kdl points to");
    assert!(
        watch.files.contains(&root.join("later/target.kdl")),
        "the file a dangling include points to: {:?}",
        watch.files
    );
    assert!(
        watches(""),
        "the nearest directory of that file, where `later/` will appear"
    );
    assert!(
        watches("cfg/links"),
        "the directory that holds the drop-in link, so pointing it elsewhere is seen: {:?}",
        watch.directories
    );
}

#[test]
fn a_chain_of_directory_symlinks_on_the_way_to_a_file_is_followed_link_by_link() {
    let home = Home::new();
    let root = home.dir.path();
    home.write("real/config.kdl", "a 1\n");
    std::fs::create_dir_all(root.join("links")).expect("the directory");
    // `cfg -> links/b`, and `links/b -> ../real`: two links on the way, neither the file itself.
    std::os::unix::fs::symlink("../real", root.join("links/b")).expect("a symlink");
    std::os::unix::fs::symlink("links/b", root.join("cfg")).expect("a symlink");
    let loaded = load_at(&home, "cfg/config.kdl");
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let watch = &loaded.watch;
    let watches = |directory: &str| watch.directories.iter().any(|known| *known == root.join(directory));
    assert!(watches(""), "the directory that holds `cfg`");
    assert!(
        watches("links"),
        "the directory that holds `links/b`, so pointing it elsewhere is seen: {:?}",
        watch.directories
    );
    assert!(watch.concerns(&root.join("real/config.kdl")));
}

#[test]
fn a_dangling_directory_symlink_on_the_way_to_a_file_watches_where_its_target_will_appear() {
    let home = Home::new();
    let root = home.dir.path();
    home.write("config.kdl", "include \"gnoblin/extra.kdl\" optional=true\n");
    std::fs::create_dir_all(root.join("dotfiles")).expect("the directory");
    // `gnoblin -> dotfiles/missing`, which does not exist yet.
    std::os::unix::fs::symlink(root.join("dotfiles/missing"), root.join("gnoblin")).expect("a symlink");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let watch = &loaded.watch;
    assert!(
        watch.files.contains(&root.join("dotfiles/missing/extra.kdl")),
        "the file the link leads to: {:?}",
        watch.files
    );
    assert!(
        watch.directories.iter().any(|known| *known == root.join("dotfiles")),
        "the nearest directory of the target, where `missing/` will appear: {:?}",
        watch.directories
    );
}

#[test]
fn a_glob_whose_directory_is_a_symlink_watches_that_directory_and_not_as_a_file() {
    let home = Home::new();
    let root = home.dir.path();
    home.write("config.kdl", "include \"conf.d/*.kdl\"\n");
    home.write("profiles/work/10-a.kdl", "a 1\n");
    std::os::unix::fs::symlink(root.join("profiles/work"), root.join("conf.d")).expect("a symlink");
    let loaded = home.load();
    assert_eq!(errors(&loaded), Vec::<String>::new());
    let watch = &loaded.watch;
    assert!(
        !watch.files.contains(&root.join("profiles/work")),
        "a directory is no file to read: {:?}",
        watch.files
    );
    assert!(
        watch.directories.iter().any(|known| *known == root.join("profiles")),
        "the directory above the target is watched, so replacing it is seen: {:?}",
        watch.directories
    );
    assert!(
        watch
            .directories
            .iter()
            .any(|known| *known == root.join("profiles/work")),
        "{:?}",
        watch.directories
    );
    assert!(watch.concerns(&root.join("profiles/work/20-new.kdl")));

    // A link to a directory that does not exist yet watches where it will appear, and the glob as the link leads to it.
    std::fs::remove_file(root.join("conf.d")).expect("the link goes");
    std::os::unix::fs::symlink(root.join("profiles/home"), root.join("conf.d")).expect("a dangling symlink");
    let loaded = home.load();
    let watch = &loaded.watch;
    assert!(
        watch.directories.iter().any(|known| *known == root.join("profiles")),
        "{:?}",
        watch.directories
    );
    assert!(!watch.files.contains(&root.join("profiles/home")), "{:?}", watch.files);
    assert!(watch.concerns(&root.join("profiles/home/10-a.kdl")));
}

/// A directory on the way only (the home directory above `.config`, the runtime directory above a session's directory) is in the set
/// so that its own removal or move is seen; what is made or written in it is no business of the document. The directory of a file,
/// where a missing file or directory will appear, a symlink's holder and a glob's directories hold what is read.
#[test]
fn only_the_directories_that_hold_what_is_read_need_their_entries_watched() {
    let home = Home::new();
    home.write(
        "cfg/config.kdl",
        "include \"conf.d/*.kdl\"\ninclude \"profiles/home/extra.kdl\"\ninclude \"later/dir/x.kdl\" optional=#true\n",
    );
    home.write("cfg/conf.d/10-a.kdl", "a 1\n");
    home.write("cfg/profiles/home/extra.kdl", "b 1\n");
    let loaded = gnoblin_kdl::load(&home.path("cfg/config.kdl"), &gnoblin_kdl::Options::default());
    let watch = &loaded.watch;
    let root = home.path("cfg");
    let above = home.path("");
    for holds in [&root, &root.join("conf.d"), &root.join("profiles/home")] {
        assert!(
            watch.directories.contains(holds),
            "{holds:?} is watched: {:?}",
            watch.directories
        );
        assert!(watch.needs_entries(holds), "{holds:?} holds what is read");
    }
    for way in [root.join("profiles"), above] {
        assert!(
            watch.directories.contains(&way),
            "{way:?} is watched: {:?}",
            watch.directories
        );
        let listed: Vec<_> = watch
            .directories
            .iter()
            .map(|directory| (directory, watch.needs_entries(directory)))
            .collect();
        assert!(!watch.needs_entries(&way), "{way:?} is only on the way: {listed:?}");
    }
    assert!(
        !watch.directories.contains(&root.join("later")),
        "a directory that does not exist is not watched: the nearest one that does is"
    );
}
