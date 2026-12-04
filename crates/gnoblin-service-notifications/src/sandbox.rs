//! Who may call the private interface: a program of the user's session, not an application in a sandbox.
//!
//! The private `org.gnoblin.Notifications1` reads and answers every notification of every application, and takes the name from the user's
//! chosen daemon: it is the plugin's, so a sandboxed caller is refused. The bus names a caller's process; the process says whether it is
//! in a sandbox. A Flatpak application has `/proc/<pid>/root/.flatpak-info` (the file xdg-desktop-portal reads), and a snap's AppArmor
//! label starts with `snap.`. A caller whose process the bus cannot name is refused too: no process has the pid 0, so it cannot be told
//! from one in a sandbox.

use std::path::Path;

/// Why the process `pid` may not call the private interface, or none when it may. `proc` is the directory `/proc`.
pub fn refusal(proc: &Path, pid: Option<u32>) -> Option<String> {
    let Some(pid) = pid.filter(|pid| *pid != 0) else {
        return Some(
            "the bus does not name the caller's process, so it cannot be told from one in a sandbox".to_owned(),
        );
    };
    let process = proc.join(pid.to_string());
    if process.join("root/.flatpak-info").exists() {
        return Some(format!("process {pid} runs in a Flatpak sandbox"));
    }
    let label = std::fs::read_to_string(process.join("attr/current")).unwrap_or_default();
    if label.starts_with("snap.") {
        return Some(format!("process {pid} runs in a snap sandbox ({})", label.trim_end()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(proc: &Path, pid: u32) -> std::path::PathBuf {
        let directory = proc.join(pid.to_string());
        std::fs::create_dir_all(directory.join("root")).expect("a process directory");
        std::fs::create_dir_all(directory.join("attr")).expect("an attr directory");
        directory
    }

    #[test]
    fn an_ordinary_process_may_call() {
        let proc = tempfile::tempdir().expect("a directory");
        process(proc.path(), 10);
        assert_eq!(refusal(proc.path(), Some(10)), None);
    }

    #[test]
    fn a_flatpak_process_is_refused_and_named() {
        let proc = tempfile::tempdir().expect("a directory");
        let directory = process(proc.path(), 11);
        std::fs::write(directory.join("root/.flatpak-info"), "[Application]\n").expect("written");
        let words = refusal(proc.path(), Some(11)).expect("refused");
        assert!(words.contains("11") && words.contains("Flatpak"), "{words}");
    }

    #[test]
    fn a_snap_process_is_refused_by_its_apparmor_label() {
        let proc = tempfile::tempdir().expect("a directory");
        let directory = process(proc.path(), 12);
        std::fs::write(directory.join("attr/current"), "snap.firefox.firefox (enforce)\n").expect("written");
        let words = refusal(proc.path(), Some(12)).expect("refused");
        assert!(
            words.contains("snap") && words.contains("snap.firefox.firefox"),
            "{words}"
        );
        std::fs::write(directory.join("attr/current"), "unconfined\n").expect("written");
        assert_eq!(refusal(proc.path(), Some(12)), None);
    }

    #[test]
    fn a_caller_the_bus_cannot_name_is_refused() {
        let proc = tempfile::tempdir().expect("a directory");
        assert!(refusal(proc.path(), None).is_some());
        assert!(refusal(proc.path(), Some(0)).is_some());
    }
}
