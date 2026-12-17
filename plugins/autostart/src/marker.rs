//! The session's record of the entries that ran: one file per entry in `$XDG_RUNTIME_DIR/gnoblin/autostart/<session>/`, where
//! `<session>` is the guardian's `GNOBLIN_SESSION_ID`.
//!
//! The file is written before the program starts, so a plugin that stops between the two leaves the entry marked: the entry
//! runs at most once in the session, never twice. Once the program runs, the file is written again with its process group (the
//! program's pid and the time it started, which tells a later reader the pid was not reused). A later generation of the plugin
//! in the session (a reload, the plugin turned off and on) finds the files; a new session has another id and starts clean.
//!
//! A file is never flushed to the disk. It only has to outlive a generation of the plugin, never the machine: a compositor that
//! crashes ends the session. A flush would wait for the disk on the thread that runs every plugin's callbacks, and on a busy disk
//! that wait takes seconds, long enough for the compositor to detach every plugin as hung.
//!
//! A file holds `PID START\n` (or `-\n` before the program started), then each word of the command followed by a NUL byte.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::process::{Pid, Signal};

/// The variable the guardian names the session with (`gnoblin_proto::guardian::SESSION_ID_VARIABLE`).
const SESSION_ID_VARIABLE: &str = "GNOBLIN_SESSION_ID";

/// A program's process group: its pid, which is the group's id, and when the kernel started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub pid: u32,
    pub start: u64,
}

impl Group {
    /// The group of the running process `pid`, or `None` when it has ended already.
    pub fn of(pid: u32) -> Option<Group> {
        start_time(pid).map(|start| Group { pid, start })
    }

    /// Whether a process of the group still runs. The group is gone when its leader's pid now names a process that started at
    /// another time: the kernel does not give a pid out again while a group of that id has a member.
    pub fn alive(self) -> bool {
        if start_time(self.pid).is_some_and(|start| start != self.start) {
            return false;
        }
        Self::id(self.pid).is_some_and(|group| rustix::process::test_kill_process_group(group).is_ok())
    }

    /// Sends `signal` to every process of the group. A group that is gone is not an error.
    pub fn signal(self, signal: Signal) {
        if self.alive()
            && let Some(group) = Self::id(self.pid)
        {
            let _ = rustix::process::kill_process_group(group, signal);
        }
    }

    fn id(pid: u32) -> Option<Pid> {
        i32::try_from(pid).ok().and_then(Pid::from_raw)
    }
}

/// When the kernel started process `pid`, in clock ticks since boot (field 22 of `/proc/PID/stat`), or `None` when there is no
/// such process.
fn start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name (field 2) is in parentheses and may hold spaces; the fields after the last `)` start at field 3.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// What the session's record says of one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The command the entry ran.
    pub argv: Vec<String>,
    /// The program's process group, or `None` when the record was written and no program is known to have started.
    pub group: Option<Group>,
}

impl Record {
    /// Whether a program of the entry still runs.
    pub fn alive(&self) -> bool {
        self.group.is_some_and(Group::alive)
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = match self.group {
            Some(Group { pid, start }) => format!("{pid} {start}\n").into_bytes(),
            None => b"-\n".to_vec(),
        };
        for word in &self.argv {
            bytes.extend_from_slice(word.as_bytes());
            bytes.push(0);
        }
        bytes
    }

    fn decode(bytes: &[u8]) -> Option<Record> {
        let newline = bytes.iter().position(|byte| *byte == b'\n')?;
        let head = std::str::from_utf8(&bytes[..newline]).ok()?;
        let group = match head {
            "-" => None,
            _ => {
                let (pid, start) = head.split_once(' ')?;
                Some(Group {
                    pid: pid.parse().ok()?,
                    start: start.parse().ok()?,
                })
            }
        };
        let words = &bytes[newline + 1..];
        let argv = words
            .strip_suffix(&[0])?
            .split(|byte| *byte == 0)
            .map(|word| String::from_utf8(word.to_vec()).ok())
            .collect::<Option<Vec<String>>>()?;
        Some(Record { argv, group })
    }
}

/// The directory of one session's records.
#[derive(Debug)]
pub struct Dir(PathBuf);

impl Dir {
    /// The directory of this session's records, from `XDG_RUNTIME_DIR` and the session id, or `None` when either is missing (a
    /// compositor run without a guardian).
    pub fn of_session() -> Option<Dir> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty())?;
        let session = std::env::var(SESSION_ID_VARIABLE).ok()?;
        Self::in_runtime(Path::new(&runtime), &session)
    }

    /// The directory of the records of session `session` under the runtime directory `runtime`; `None` for an id that is not
    /// one path component.
    pub fn in_runtime(runtime: &Path, session: &str) -> Option<Dir> {
        let plain = !session.is_empty() && session != "." && session != ".." && !session.contains('/');
        plain.then(|| Dir(runtime.join("gnoblin").join("autostart").join(session)))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Every record of the session, by entry name. A file that cannot be read is left out.
    pub fn read(&self) -> BTreeMap<String, Record> {
        let Ok(entries) = std::fs::read_dir(&self.0) else {
            return BTreeMap::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                if name.starts_with('.') {
                    return None;
                }
                let record = Record::decode(&std::fs::read(entry.path()).ok()?)?;
                Some((name, record))
            })
            .collect()
    }

    /// Writes the record of entry `name`, whole or not at all: a reader never sees half of it.
    ///
    /// # Errors
    ///
    /// The directory cannot be made, or the file cannot be written.
    pub fn write(&self, name: &str, record: &Record) -> std::io::Result<()> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.0)?;
        let part = self.0.join(format!(".{name}.part"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&part)?;
        file.write_all(&record.encode())?;
        std::fs::rename(&part, self.0.join(name))
    }

    /// Removes the record of entry `name`, so a configuration that lists it again starts it again.
    pub fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.0.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::{Dir, Group, Record};

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn a_record_reads_back_as_written() {
        let root = std::env::temp_dir().join(format!("autostart-marker-{}", std::process::id()));
        let dir = Dir::in_runtime(&root, "1-2").expect("a session id");
        let marked = Record {
            argv: argv(&["foot", "-T", "a title", ""]),
            group: None,
        };
        dir.write("welcome", &marked).expect("written");
        let ran = Record {
            argv: argv(&["waybar"]),
            group: Some(Group { pid: 42, start: 7 }),
        };
        dir.write("bar", &ran).expect("written");
        let read = dir.read();
        assert_eq!(read.get("welcome"), Some(&marked));
        assert_eq!(read.get("bar"), Some(&ran));
        assert_eq!(read.len(), 2, "the partial files are not records: {read:?}");
        dir.remove("bar");
        assert!(!dir.read().contains_key("bar"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_session_id_must_be_one_path_component() {
        let root = std::path::Path::new("/run/user/1000");
        assert_eq!(
            Dir::in_runtime(root, "123-456").map(|dir| dir.path().to_path_buf()),
            Some(root.join("gnoblin/autostart/123-456"))
        );
        for bad in ["", ".", "..", "a/b"] {
            assert!(Dir::in_runtime(root, bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn this_process_is_alive_and_a_reused_pid_is_not_its_group() {
        let me = Group::of(std::process::id()).expect("this process");
        // This test's process is not a group leader, so only the start time is checked here.
        assert_eq!(Group::of(me.pid), Some(me));
        let reused = Group {
            pid: me.pid,
            start: me.start + 1,
        };
        assert!(!reused.alive(), "another process now has the pid");
        let gone = Record {
            argv: argv(&["x"]),
            group: None,
        };
        assert!(!gone.alive(), "a record with no program has none running");
    }
}
