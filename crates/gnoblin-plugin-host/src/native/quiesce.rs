//! Which threads of the process may still be inside a library: the proof a retired plugin's library needs before it is unmapped.
//!
//! The registrations of a retired generation are gone when its library is looked at (the host counts them), so no callback of
//! the host reaches the library any more. What can still run its code is a thread that is inside it: one the plugin started
//! (`std::thread::spawn` in a plugin runs the plugin's own copy of the standard library's start routine), or a thread that
//! was handed work by the plugin and has not finished it. Such a thread cannot be asked, so this module reads it:
//!
//! - `/proc/self/task/TID/syscall` gives the stack pointer and the program counter of a thread that is not running. A program
//!   counter inside the library, or a word of the thread's stack inside it, means the thread may be inside. The stack words
//!   are the return addresses of the thread's frames, the start routine that `pthread_create` keeps at the top of the stack
//!   (glibc's thread descriptor lives there), and any pointer into the library's data. The scan is conservative: a stale word
//!   makes a thread look inside for a while longer, never the other way round.
//! - A thread that is running has no stack pointer to read. It is taken to be inside until a short look again shows it
//!   parked, so a library is never unmapped under a thread that cannot be shown to be outside it.
//! - The calling thread is not read: the sweep runs on the plugin host thread between callbacks, which is outside every
//!   retired library by construction (a generation retired from inside its own callback still holds that callback's
//!   registration, which keeps its library).
//!
//! When something cannot be read (the kernel does not offer `syscall`, a thread's stack is in no mapping) the answer is an
//! error, and the caller keeps every library.
//!
//! Only x86-64 and AArch64 give the stack pointer in `syscall`; both have the same text. On AArch64 a thread parked in a leaf
//! function that a plugin function called has the return address into the plugin in a register only, and is found by its
//! start routine or by an outer frame of the plugin, which a thread the plugin started always has.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt as _;
use std::thread;
use std::time::Duration;

/// How a thread was found to be inside a library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    /// It is running, so its stack cannot be read.
    Running,
    /// Its program counter is in the library.
    Counter,
    /// A word of its stack is in the library.
    Stack,
}

/// A thread that may be inside a library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Inside {
    pub tid: u32,
    pub how: How,
}

/// What `/proc/self/task/TID/syscall` says.
#[derive(Debug, PartialEq, Eq)]
enum Sleeper {
    Running,
    Parked { sp: usize, pc: usize },
}

/// The most a thread's stack is read to: a bigger one is not scanned and the answer is an error.
const MAX_STACK: usize = 256 * 1024 * 1024;

/// How much of a stack one read takes.
const CHUNK: usize = 64 * 1024;

/// How often a running thread is looked at again, and how long between two looks, before it counts as inside.
const LOOKS: u32 = 40;
const LOOK_EVERY: Duration = Duration::from_micros(150);

/// Parses the text of `/proc/PID/task/TID/syscall`: `running`, `-1 SP PC` (parked outside a system call) or
/// `NR A1 A2 A3 A4 A5 A6 SP PC`.
fn parse_syscall(text: &str) -> Option<Sleeper> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let hex = |field: &str| usize::from_str_radix(field.strip_prefix("0x")?, 16).ok();
    match fields.as_slice() {
        ["running"] => Some(Sleeper::Running),
        ["-1", sp, pc] => Some(Sleeper::Parked {
            sp: hex(sp)?,
            pc: hex(pc)?,
        }),
        [_nr, _a1, _a2, _a3, _a4, _a5, _a6, sp, pc] => Some(Sleeper::Parked {
            sp: hex(sp)?,
            pc: hex(pc)?,
        }),
        _ => None,
    }
}

/// The address ranges of `/proc/self/maps`, as `(start, end)`.
fn parse_maps(text: &str) -> Vec<(usize, usize)> {
    text.lines()
        .filter_map(|line| {
            let range = line.split_whitespace().next()?;
            let (start, end) = range.split_once('-')?;
            Some((
                usize::from_str_radix(start, 16).ok()?,
                usize::from_str_radix(end, 16).ok()?,
            ))
        })
        .collect()
}

/// Whether `value` is inside any of `spans`, and which.
fn in_spans(value: usize, spans: &[(usize, usize)], found: &mut [bool]) {
    for (at, (start, end)) in spans.iter().enumerate() {
        if (*start..*end).contains(&value) {
            found[at] = true;
        }
    }
}

/// Marks each span that a whole word of `bytes` points into.
fn scan_words(bytes: &[u8], spans: &[(usize, usize)], found: &mut [bool]) {
    for raw in bytes.as_chunks::<{ size_of::<usize>() }>().0 {
        in_spans(usize::from_ne_bytes(*raw), spans, found);
    }
}

/// The id of the calling thread.
fn current_tid() -> Result<u32, String> {
    let link = fs::read_link("/proc/thread-self").map_err(|error| format!("cannot read /proc/thread-self: {error}"))?;
    link.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.parse().ok())
        .ok_or_else(|| format!("/proc/thread-self points at {}", link.display()))
}

/// Linux's `ESRCH`: what a `/proc/PID/task/TID` file answers for a thread that went away after the file was opened.
const ESRCH: i32 = 3;

/// Whether the text of `/proc/self/task/TID/stat` says the thread runs no more code of the process: it has exited and waits to
/// be reaped (state `Z` or `X`), or it is on its way out and has let go of the address space (`vsize` 0).
fn stat_says_ended(stat: &str) -> bool {
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    // The fields after the command name start with the state (field 3); field 23 is `vsize`.
    let fields: Vec<&str> = rest.split_whitespace().collect();
    matches!(fields.first(), Some(&("Z" | "X"))) || fields.get(20) == Some(&"0")
}

/// Whether the thread `tid` is gone: its entry in `/proc` is, or it has exited or let go of its address space on the way out,
/// when its memory and its `syscall` file can no longer be read (the `syscall` file of such a thread answers `EACCES`: its
/// owner is root once it has no address space).
fn ended(tid: u32) -> bool {
    match fs::read_to_string(format!("/proc/self/task/{tid}/stat")) {
        Ok(stat) => stat_says_ended(&stat),
        Err(error) => {
            error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(ESRCH)
                || !std::path::Path::new(&format!("/proc/self/task/{tid}")).exists()
        }
    }
}

/// What thread `tid` is doing, `None` when it ended meanwhile.
fn sleeper(tid: u32) -> Result<Option<Sleeper>, String> {
    match fs::read_to_string(format!("/proc/self/task/{tid}/syscall")) {
        Ok(text) => parse_syscall(&text).map(Some).ok_or_else(|| {
            format!(
                "thread {tid}: cannot read `{}` in /proc/self/task/{tid}/syscall",
                text.trim()
            )
        }),
        Err(error) if ended(tid) || error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "cannot read what thread {tid} is doing (/proc/self/task/{tid}/syscall): {error}"
        )),
    }
}

/// Reads the stack of the parked thread `tid` from its stack pointer up to where the stack ends, and marks the spans that a word
/// of it points into. `Ok(false)` when the thread ended meanwhile.
///
/// The stack ends where the mapping of the stack pointer ends, or earlier, at the first page that cannot be read. A live
/// thread can read every page from its stack pointer to the top of its stack, so a page that fails lies past the top: a hole
/// where the stack of a neighbour went away, or the guard region of the stack next to it. Since glibc 2.42 (on a kernel from
/// 6.13) a guard is `madvise(MADV_GUARD_INSTALL)` on the low pages of the stack's own mapping, not a `PROT_NONE` mapping of its
/// own. The kernel then merges the stacks of threads started one after another into one line of `/proc/self/maps`, and a read
/// to the end of that line runs into the guard of the next stack (`EIO`).
fn scan_stack(
    mem: &File,
    maps: &[(usize, usize)],
    tid: u32,
    sp: usize,
    spans: &[(usize, usize)],
    found: &mut [bool],
) -> Result<bool, String> {
    let Some(&(_, top)) = maps.iter().find(|(start, end)| (*start..*end).contains(&sp)) else {
        return Err(format!("the stack pointer {sp:#x} of thread {tid} is in no mapping"));
    };
    let from = sp & !(size_of::<usize>() - 1);
    let mut at = from;
    let mut buffer = vec![0u8; CHUNK];
    while at < top {
        // The mapping may hold the stacks of many threads, so its size says nothing about this one: what has been read does.
        if at - from > MAX_STACK {
            return Err(format!(
                "the stack of thread {tid} is more than {MAX_STACK} bytes: too big to read"
            ));
        }
        let len = (top - at).min(CHUNK);
        let window = &mut buffer[..len];
        let mut filled = 0;
        while filled < len {
            match mem.read_at(&mut window[filled..], (at + filled) as u64) {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    // The thread may have ended and its stack been unmapped under the read.
                    if ended(tid) {
                        return Ok(false);
                    }
                    // The page of the stack pointer is the thread's own: a page after it that fails ends the stack.
                    if at + filled > from {
                        break;
                    }
                    return Err(format!(
                        "cannot read the stack of thread {tid} at {:#x}: {error}",
                        at + filled
                    ));
                }
            }
        }
        scan_words(&window[..filled - filled % size_of::<usize>()], spans, found);
        if filled < len {
            break;
        }
        at += len;
    }
    Ok(true)
}

/// For each of `spans` (`[start, end)` address ranges of libraries), the threads other than the caller that may be inside it.
///
/// # Errors
///
/// A text that says what could not be read: no library can then be shown to be unreachable.
pub(super) fn who_is_inside(spans: &[(usize, usize)]) -> Result<Vec<Vec<Inside>>, String> {
    let mut inside: Vec<Vec<Inside>> = vec![Vec::new(); spans.len()];
    if spans.is_empty() {
        return Ok(inside);
    }
    let me = current_tid()?;
    let mem = File::open("/proc/self/mem").map_err(|error| format!("cannot open /proc/self/mem: {error}"))?;
    let mut tids: Vec<u32> = fs::read_dir("/proc/self/task")
        .map_err(|error| format!("cannot list /proc/self/task: {error}"))?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|tid| *tid != me)
        .collect();
    tids.sort_unstable();
    // The mappings are read after the threads are listed: a thread of the list has its stack by then, and a thread that starts
    // after the listing is not looked at, so every stack pointer read below falls in a mapping of this list.
    let maps = parse_maps(
        &fs::read_to_string("/proc/self/maps").map_err(|error| format!("cannot read /proc/self/maps: {error}"))?,
    );

    let mut running = Vec::new();
    let look = |tid: u32, inside: &mut Vec<Vec<Inside>>| -> Result<bool, String> {
        let Some(state) = sleeper(tid)? else { return Ok(true) };
        let Sleeper::Parked { sp, pc } = state else {
            return Ok(false);
        };
        let mut found = vec![false; spans.len()];
        in_spans(pc, spans, &mut found);
        let by_counter = found.clone();
        if !scan_stack(&mem, &maps, tid, sp, spans, &mut found)? {
            return Ok(true);
        }
        for (at, hit) in found.iter().enumerate() {
            if *hit {
                let how = if by_counter[at] { How::Counter } else { How::Stack };
                inside[at].push(Inside { tid, how });
            }
        }
        Ok(true)
    };
    for tid in tids {
        if !look(tid, &mut inside)? {
            running.push(tid);
        }
    }
    // A thread that was on a processor at the instant it was read is looked at again: it is parked a moment later unless it
    // computes without a pause, and a thread that does is taken to be inside every library.
    for _ in 0..LOOKS {
        if running.is_empty() {
            break;
        }
        thread::sleep(LOOK_EVERY);
        let mut still = Vec::new();
        for tid in running {
            if !look(tid, &mut inside)? {
                still.push(tid);
            }
        }
        running = still;
    }
    for tid in running {
        for hits in &mut inside {
            hits.push(Inside { tid, how: How::Running });
        }
    }
    Ok(inside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ffi::{c_int, c_void};
    use std::sync::mpsc;

    #[test]
    fn the_text_of_a_parked_thread_gives_its_stack_pointer_and_program_counter() {
        assert_eq!(
            parse_syscall("202 0x7f1c0 0x80 0x0 0x0 0x0 0x0 0x7ffe3c8a1b10 0x7f1c9d0e4a2d\n"),
            Some(Sleeper::Parked {
                sp: 0x7ffe_3c8a_1b10,
                pc: 0x7f1c_9d0e_4a2d
            })
        );
        assert_eq!(
            parse_syscall("-1 0x7ffe3c8a1b10 0x55d0c0a0b1c2\n"),
            Some(Sleeper::Parked {
                sp: 0x7ffe_3c8a_1b10,
                pc: 0x55d0_c0a0_b1c2
            })
        );
    }

    #[test]
    fn a_running_thread_and_text_that_is_not_the_syscall_file_are_told_apart() {
        assert_eq!(parse_syscall("running\n"), Some(Sleeper::Running));
        assert_eq!(parse_syscall(""), None);
        assert_eq!(parse_syscall("0x1 0x2\n"), None);
        assert_eq!(
            parse_syscall("-1 7ffe 55d0\n"),
            None,
            "an address has no 0x: not this file"
        );
    }

    #[test]
    fn the_maps_give_each_range_whatever_the_rest_of_the_line_says() {
        let maps = parse_maps(
            "55d0c0a00000-55d0c0a30000 r--p 00000000 fd:01 1234  /usr/bin/gnoblin\n\
             7ffe3c88b000-7ffe3c8ac000 rw-p 00000000 00:00 0  [stack]\n\
             nonsense\n",
        );
        assert_eq!(
            maps,
            [
                (0x55d0_c0a0_0000, 0x55d0_c0a3_0000),
                (0x7ffe_3c88_b000, 0x7ffe_3c8a_c000)
            ]
        );
    }

    #[test]
    fn a_word_that_points_into_a_span_marks_that_span_and_no_other() {
        let spans = [(0x1000, 0x2000), (0x8000, 0x9000), (0x5000, 0x5001)];
        let mut bytes = Vec::new();
        for word in [3usize, 0x1fff, 0xffff_ffff, 0x9000] {
            bytes.extend_from_slice(&word.to_ne_bytes());
        }
        // A tail that is not a whole word is not read.
        bytes.extend_from_slice(&[0x00, 0x50]);
        let mut found = [false; 3];
        scan_words(&bytes, &spans, &mut found);
        assert_eq!(
            found,
            [true, false, false],
            "0x9000 is the end of the second span, which is not in it"
        );
    }

    #[test]
    fn this_thread_is_never_read_and_its_own_id_is_the_one_proc_names() {
        let me = current_tid().expect("the thread's own id");
        let listed: Vec<u32> = fs::read_dir("/proc/self/task")
            .expect("tasks")
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .collect();
        assert!(listed.contains(&me), "{me} is one of {listed:?}");
    }

    /// The span of the test program itself: every thread of a test run has a frame in it.
    fn this_program() -> (usize, usize) {
        super::super::span_of_program().expect("the loader knows where the test program is mapped")
    }

    #[test]
    fn a_thread_that_has_exited_or_let_go_of_its_address_space_has_ended_and_a_running_one_has_not() {
        let line = |state: &str, vsize: &str| {
            format!(
                "4242 (a name) with ) in it) {state} 1 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 3 0 99 {vsize} 0 18446744073709551615 0 0 0 0"
            )
        };
        assert!(!stat_says_ended(&line("S", "123456")), "a sleeping thread");
        assert!(!stat_says_ended(&line("R", "123456")), "a running thread");
        assert!(stat_says_ended(&line("Z", "123456")), "a thread waiting to be reaped");
        assert!(stat_says_ended(&line("X", "0")), "a dead thread");
        assert!(
            stat_says_ended(&line("R", "0")),
            "a thread on its way out has let go of its address space, and its `syscall` file answers `EACCES`"
        );
        assert!(
            !stat_says_ended("4242 (short)"),
            "text with no fields is not a thread that ended"
        );
        assert!(
            !stat_says_ended("no command name"),
            "text that is not a stat line is not one either"
        );
    }

    #[test]
    fn threads_that_exit_while_they_are_read_are_not_an_error() {
        // A thread of the process that exits has no address space for a moment before it is reaped: its `syscall` file is
        // `EACCES` then (not `ENOENT`), and nothing of it can be read.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let churners: Vec<_> = (0..3)
            .map(|_| {
                let stop = std::sync::Arc::clone(&stop);
                thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        thread::spawn(|| {}).join().expect("a short thread ends");
                    }
                })
            })
            .collect();
        let program = this_program();
        let until = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < until {
            who_is_inside(&[program]).expect("a thread that exits meanwhile is not a reason to stop reading");
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for churner in churners {
            churner.join().expect("a churning thread ends");
        }
    }

    #[test]
    fn a_thread_parked_in_the_library_is_found_inside_it_and_not_inside_another_range_and_not_after_it_ends() {
        let (park, parked) = mpsc::channel::<()>();
        let (told, tid) = mpsc::channel::<u32>();
        let worker = thread::spawn(move || {
            told.send(current_tid().expect("own id")).expect("the test listens");
            // Parked inside this program's code: a frame of the closure is on its stack.
            let _ = parked.recv();
        });
        let worker_tid = tid.recv().expect("the worker's id");
        let program = this_program();
        // A span no stack word or register can hold: not canonical on x86-64, so never an address and never a small count.
        let elsewhere = (0xdead_beef_0000_0000usize, 0xdead_beef_0000_1000usize);

        // The worker may not have reached `recv` yet: it is looked at until it is parked.
        let mut how = None;
        for _ in 0..200 {
            let found = who_is_inside(&[program, elsewhere]).expect("the threads can be read");
            how = found[0].iter().find(|hit| hit.tid == worker_tid).map(|hit| hit.how);
            assert!(
                found[1].iter().all(|hit| hit.tid != worker_tid),
                "a thread with no word near address 1 is not inside it: {found:?}"
            );
            if how.is_some_and(|how| how != How::Running) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            matches!(how, Some(How::Stack | How::Counter)),
            "the parked worker was found inside its program by what it holds: {how:?}"
        );

        park.send(()).expect("the worker is parked");
        worker.join().expect("the worker ends");
        let mut still = true;
        for _ in 0..400 {
            let found = who_is_inside(&[program]).expect("the threads can be read");
            still = found[0].iter().any(|hit| hit.tid == worker_tid);
            if !still {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!still, "a thread that ended is not inside anything");
    }

    #[test]
    fn threads_whose_stacks_lie_side_by_side_are_all_read() {
        // The stacks of threads started one after another are one mapping after the other. With the guard of each stack
        // inside its own mapping (glibc 2.42 on a kernel from 6.13) the kernel merges them, and a read from the stack
        // pointer to the end of the merged mapping runs into the guard of the next stack.
        const THREADS: usize = 8;
        let (told, tids) = mpsc::channel::<u32>();
        let mut parks = Vec::new();
        let mut workers = Vec::new();
        for _ in 0..THREADS {
            let (park, parked) = mpsc::channel::<()>();
            let told = told.clone();
            parks.push(park);
            workers.push(thread::spawn(move || {
                told.send(current_tid().expect("own id")).expect("the test listens");
                let _ = parked.recv();
            }));
        }
        let worker_tids: Vec<u32> = (0..THREADS).map(|_| tids.recv().expect("a worker's id")).collect();
        let program = this_program();

        let mut parked_inside = 0;
        for _ in 0..200 {
            let found = who_is_inside(&[program]).expect("every thread can be read, whatever lies next to its stack");
            parked_inside = worker_tids
                .iter()
                .filter(|tid| {
                    found[0]
                        .iter()
                        .any(|hit| hit.tid == **tid && matches!(hit.how, How::Stack | How::Counter))
                })
                .count();
            if parked_inside == THREADS {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            parked_inside, THREADS,
            "each parked worker was found inside its program"
        );

        drop(parks);
        for worker in workers {
            worker.join().expect("a worker ends");
        }
    }

    unsafe extern "C" {
        fn mmap(addr: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> c_int;
        fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
        fn sysconf(name: c_int) -> isize;
    }

    /// Four pages of one mapping, the third made unreadable by `cut`, with a word that points into the first span in the second
    /// page and a word that points into the second span in the fourth. Returns what a scan from the first page marks, and
    /// whether a scan from the unreadable page failed. `None` when `cut` cannot make the page unreadable here.
    fn scan_four_pages(cut: impl FnOnce(*mut c_void, usize) -> bool) -> Option<([bool; 2], bool)> {
        const PROT_READ_WRITE: c_int = 0x3;
        const MAP_PRIVATE_ANONYMOUS: c_int = 0x22;
        const _SC_PAGESIZE: c_int = 30;
        // SAFETY: `sysconf` reads a constant.
        let page = usize::try_from(unsafe { sysconf(_SC_PAGESIZE) }).expect("a page size");
        // SAFETY: an anonymous private mapping at an address the kernel picks; the test owns all of it.
        let base = unsafe {
            mmap(
                core::ptr::null_mut(),
                4 * page,
                PROT_READ_WRITE,
                MAP_PRIVATE_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(base as usize, usize::MAX, "the test maps four pages");
        let base = base as usize;
        for (at, word) in [(base + page + 64, 0x1800usize), (base + 3 * page + 64, 0x8800)] {
            // SAFETY: inside the mapping above, which is readable and writable, at an aligned address.
            unsafe { (at as *mut usize).write(word) };
        }
        let outcome = cut((base + 2 * page) as *mut c_void, page).then(|| {
            let spans = [(0x1000, 0x2000), (0x8000, 0x9000)];
            let mem = File::open("/proc/self/mem").expect("own memory");
            let me = current_tid().expect("own id");
            let maps = [(base, base + 4 * page)];
            let mut found = [false; 2];
            assert_eq!(scan_stack(&mem, &maps, me, base + 16, &spans, &mut found), Ok(true));
            let from_the_cut = scan_stack(&mem, &maps, me, base + 2 * page + 16, &spans, &mut [false; 2]);
            (found, from_the_cut.is_err())
        });
        // SAFETY: the mapping above; the page that `cut` removed gives an error, which is ignored.
        unsafe { munmap(base as *mut c_void, 4 * page) };
        outcome
    }

    #[test]
    fn a_stack_is_read_up_to_the_first_page_that_is_gone_and_not_beyond_it() {
        // A neighbour's stack that was unmapped leaves a hole in the mapping that `/proc/self/maps` still shows whole.
        let (found, failed) = scan_four_pages(|at, len| {
            // SAFETY: a page of the test's own mapping that nothing reads afterwards but the scan under test.
            unsafe { munmap(at, len) == 0 }
        })
        .expect("a page can be unmapped");
        assert_eq!(found, [true, false], "the word above the hole is not read");
        assert!(
            failed,
            "a stack pointer in an unreadable page is an error: nothing is known of the thread"
        );
    }

    #[test]
    fn a_stack_is_read_up_to_a_guard_region_and_not_beyond_it() {
        const MADV_GUARD_INSTALL: c_int = 102;
        // The guard of glibc 2.42: a marker in the page tables inside one mapping. A kernel before 6.13 refuses it.
        let Some((found, failed)) = scan_four_pages(|at, len| {
            // SAFETY: a page of the test's own mapping that nothing reads afterwards but the scan under test.
            unsafe { madvise(at, len, MADV_GUARD_INSTALL) == 0 }
        }) else {
            return;
        };
        assert_eq!(found, [true, false], "the word above the guard is not read");
        assert!(
            failed,
            "a stack pointer in a guard region is an error: nothing is known of the thread"
        );
    }

    #[test]
    fn no_span_asks_for_no_reading() {
        assert_eq!(who_is_inside(&[]), Ok(Vec::new()));
    }
}
