//! The level each line Xwayland prints is logged at.
//!
//! Xwayland writes its log to its standard error, each line marked with the X server's message type: `(II)`
//! information, `(WW)` a warning, `(EE)` an error, and a few more informational marks. The `xkbcomp` it runs to compile
//! the keymap writes to the same stream: a header line, its notes as `> Warning:` or `> Error:` lines with indented
//! `>` continuations, and a footer line. The compositor reads that stream and logs each line at the level
//! [`OutputLevels::level`] gives it.
//!
//! # Failure modes
//!
//! 1. **Information logged as a warning.** When the compositor's standard error was Xwayland's, every line reached the
//!    log through the guardian's raw capture at `warn`, about forty per start. `(II)` and the other informational marks
//!    are `info`: `information_lines_are_info`.
//! 2. **A real error lost among them.** `(EE)` and `Fatal server error` lines are `error`, `(WW)` lines `warn`, and a
//!    line with no mark this module knows stays `warn`, as every line was before:
//!    `errors_stay_errors_and_unknown_lines_stay_warnings`.
//! 3. **The keymap compiler's notes taken for problems.** xkbcomp warns about every keysym and keycode X11 cannot
//!    express, and the X server goes on without them. Its `> Warning:` notes and the header and footer around them are
//!    `debug`; its `> Error:` notes are `warn`, because the X server does not fail on them either. A continuation line
//!    keeps the level of the note it continues: `the_keymap_compilers_notes_are_debug_and_its_errors_warnings`.

/// The level a line of Xwayland's output is logged at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputLevel {
    /// The keymap compiler's notes about what X11 cannot express, and blank lines.
    Debug,
    /// The X server's information.
    Info,
    /// The X server's warnings, the keymap compiler's errors, and any line this module does not know.
    Warn,
    /// The X server's errors.
    Error,
}

/// The levels of one stream's lines, in the order they are read. A continuation line takes the level of the line it
/// continues, so one value reads one stream.
#[derive(Debug, Default)]
pub struct OutputLevels {
    /// The level of the last keymap compiler note.
    note: Option<OutputLevel>,
}

/// The X server's informational message marks (`os/log.c`): probed, from the configuration, a default, from the
/// command line, a notice, and information.
const INFORMATION: [&str; 6] = ["(--)", "(**)", "(==)", "(++)", "(!!)", "(II)"];

/// The first line xkbcomp's report starts with, and the line the X server ends it with.
const KEYMAP_REPORT: [&str; 2] = [
    "The XKEYBOARD keymap compiler (xkbcomp) reports:",
    "Errors from xkbcomp are not fatal to the X server",
];

impl OutputLevels {
    /// The level `line` is logged at. `line` has no line ending.
    pub fn level(&mut self, line: &str) -> OutputLevel {
        if let Some(note) = line.strip_prefix('>') {
            let note = note.trim_start();
            let level = if note.starts_with("Error:") {
                OutputLevel::Warn
            } else if note.starts_with("Warning:") {
                OutputLevel::Debug
            } else {
                // An indented continuation of the note above it.
                return self.note.unwrap_or(OutputLevel::Debug);
            };
            self.note = Some(level);
            return level;
        }
        self.note = None;
        if line.trim().is_empty() || KEYMAP_REPORT.iter().any(|report| line.starts_with(report)) {
            OutputLevel::Debug
        } else if line.starts_with("(EE)") || line.starts_with("Fatal server error") {
            OutputLevel::Error
        } else if INFORMATION.iter().any(|mark| line.starts_with(mark)) {
            OutputLevel::Info
        } else {
            OutputLevel::Warn
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{OutputLevel, OutputLevels};

    fn levels(lines: &[&str]) -> Vec<OutputLevel> {
        let mut levels = OutputLevels::default();
        lines.iter().map(|line| levels.level(line)).collect()
    }

    #[test]
    fn information_lines_are_info() {
        assert_eq!(
            levels(&[
                "(II) SELinux: Disabled by boolean",
                "(II) GLX: Initialized glamor GL provider for screen 0",
                "(==) Using system config directory \"/usr/share/X11/xorg.conf.d\"",
                "(++) from command line",
            ]),
            [OutputLevel::Info; 4]
        );
    }

    #[test]
    fn errors_stay_errors_and_unknown_lines_stay_warnings() {
        assert_eq!(
            levels(&[
                "(EE) failed to bind to wl_drm",
                "Fatal server error:",
                "(WW) glamor: no usable modifiers",
                "_XSERVTransSocketUNIXCreateListener: ...SocketCreateListener() failed",
                "Xwayland: unknown option -frobnicate",
            ]),
            [
                OutputLevel::Error,
                OutputLevel::Error,
                OutputLevel::Warn,
                OutputLevel::Warn,
                OutputLevel::Warn
            ]
        );
    }

    /// The report a session's log carried at every Xwayland start (RenderProd, Mesa 25.3, a keymap with XF86 keysyms
    /// newer than the X server's).
    #[test]
    fn the_keymap_compilers_notes_are_debug_and_its_errors_warnings() {
        assert_eq!(
            levels(&[
                "The XKEYBOARD keymap compiler (xkbcomp) reports:",
                "> Warning:          Could not resolve keysym XF86OK",
                "> Warning:          Unsupported maximum keycode 708, clipping.",
                ">                   X11 cannot support keycodes above 255.",
                "> Warning:          Virtual modifier Hyper multiply defined",
                ">                   Using 0, ignoring 0",
                "> Error:            Key <FK13> added to map for multiple modifiers",
                ">                   Using Mod4, ignoring Mod3.",
                "Errors from xkbcomp are not fatal to the X server",
                "(II) after the report",
            ]),
            [
                OutputLevel::Debug,
                OutputLevel::Debug,
                OutputLevel::Debug,
                OutputLevel::Debug,
                OutputLevel::Debug,
                OutputLevel::Debug,
                OutputLevel::Warn,
                OutputLevel::Warn,
                OutputLevel::Debug,
                OutputLevel::Info,
            ]
        );
    }
}
