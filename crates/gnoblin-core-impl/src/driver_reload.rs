//! The reload scenarios of the test driver: a native plugin run by `NativePlugin` over the fake compositor, driven by a script of steps
//! on the command line (examples 10 and 18).
//!
//! `gnoblin-fixture-launcher reload MODULE STEP...` starts the plugin at `MODULE`, then performs each step in order and prints what
//! it saw as `key=value` lines the integration tests (`tests/reload.rs`) assert on. A step is a word, with an argument after a
//! colon when it takes one:
//!
//! | step            | what it does                                                                                       |
//! | --------------- | -------------------------------------------------------------------------------------------------- |
//! | `pump`          | runs the plugin's turns until the tree settles                                                      |
//! | `open:ID`       | a client opens window `ID` in the compositor                                                        |
//! | `chord:TEXT`    | the user presses a chord the plugin claimed                                                          |
//! | `advance:MS`    | the manual clock moves `MS` milliseconds and the plugin's timers that fell due run                    |
//! | `lock`          | publishes `lock.requested`, which the reload fixture plugin answers                                  |
//! | `mark:NAME`     | prints `mark NAME`, so a test can cut the output into the part before and the part after            |
//! | `copy:SRC`      | replaces the module file with `SRC`, atomically, as a finished build does                           |
//! | `truncate:N`    | cuts the module file to `N` bytes, as a build still writing it would leave it                       |
//! | `garbage`       | overwrites the module file with text that is not a library (longer than an ELF header)             |
//! | `remove`        | deletes the module file, as a failed or running build leaves it                                     |
//! | `reload`        | `NativePlugin::reload` for a user's request, and what came of it                                     |
//! | `request`       | asks the controller for a reload; `serve` then takes it as the plugin thread's loop does             |
//! | `build:COMMAND` | runs a build command (`sh -c COMMAND`), reporting it to the controller                              |
//! | `status`        | the controller's status                                                                             |
//! | `dump`          | the tree as the compositor holds it: windows, the plugin's nodes, claims, how many nodes were made   |
//! | `limit:N`       | the retire list refuses a load once `N` libraries are kept                                           |
//! | `stats`         | the running generation's and every retired generation's counters, and the core's                    |
//! | `put:DEST=SRC`  | replaces the file `DEST` with `SRC`, atomically: an edit of a file a script imports, not the module  |
//! | `sleep:MS`      | waits `MS` real milliseconds, for a file watcher that runs on the clock and not on the manual one    |
//! | `wait_programs` | waits until every program the plugin started has ended, so what it wrote is on disk before `stop`    |
//! | `programs`      | prints `programs running=N pids=A,B` for the programs the plugin has running now                      |
//! | `writes:ID:KEY` | prints how many times a transaction set property `KEY` of node `ID` since the scene started          |
//! | `stop`          | ends the plugin                                                                                       |
#![allow(unsafe_code)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gnoblin_plugin_host::supervisor::ManualClock;
use gnoblin_testkit::compositor::FakeCompositor;
use gnoblin_tree_client::tree_mirror::{MirrorValue, TxOp};

use crate::driver_examples::{FIRST, world};
use crate::host::{self, BuildStep, NativePlugin, ReloadTrigger, RetirePolicy};

macro_rules! out {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stdout().lock(), $($arg)*);
    }};
}

/// How long `wait_programs` waits for the programs a plugin started: they are short, so this only bounds a step list whose plugin
/// started one that never ends.
const PROGRAMS_WAIT: Duration = Duration::from_secs(10);

struct ReloadScene {
    comp: FakeCompositor,
    clock: ManualClock,
    plugin: NativePlugin,
    module: PathBuf,
    /// The windows that were open at some point, to say which are gone.
    windows: Vec<u64>,
}

/// Runs the scenario: `args` are the module path and the steps. Returns the process exit code.
pub(crate) fn run(args: &[String]) -> i32 {
    let Some(module) = args.first().map(PathBuf::from) else {
        out!("usage: gnoblin-fixture-launcher reload MODULE STEP...");
        return 2;
    };
    let comp = world();
    let clock = ManualClock::default();
    host::set_clock(Arc::new(clock.clone()));
    let mut scene = ReloadScene {
        comp,
        clock,
        plugin: host::native_plugin(host::PluginRef::new(0, "reload"), &module),
        module,
        windows: vec![FIRST],
    };
    match scene.plugin.start() {
        Ok(generation) => out!("started generation={generation}"),
        Err(error) => {
            out!("start_failed {error}");
            return 1;
        }
    }
    scene.pump();
    for step in &args[1..] {
        if let Err(code) = scene.step(step) {
            return code;
        }
    }
    0
}

impl ReloadScene {
    fn pump(&self) {
        for _ in 0..4 {
            self.plugin.dispatch(0);
        }
    }

    fn step(&mut self, step: &str) -> Result<(), i32> {
        let (name, argument) = step.split_once(':').map_or((step, ""), |(name, rest)| (name, rest));
        match name {
            "pump" => self.pump(),
            "open" => {
                let id = number(argument)?;
                self.comp.create_window(id, &format!("Window {id}"), "app");
                self.windows.push(id);
                self.pump();
            }
            "chord" => {
                let claim = self.comp.claim_id(argument);
                self.comp.chord(claim, argument, "press");
                self.pump();
            }
            "advance" => {
                self.clock.advance(Duration::from_millis(number(argument)?));
                self.pump();
            }
            "lock" => {
                if let Err(message) = host::publish_named("lock", "requested", 0, Vec::new()) {
                    out!("publish_failed {message}");
                }
                self.pump();
            }
            "copy" => self.replace_module(Path::new(argument))?,
            "put" => {
                let (dest, source) = argument.split_once('=').ok_or_else(|| fail("put takes DEST=SRC"))?;
                replace_file(Path::new(dest), Path::new(source))?;
            }
            "truncate" => {
                let len = number(argument)?;
                let file = fs::OpenOptions::new()
                    .write(true)
                    .open(&self.module)
                    .map_err(|error| fail(&format!("truncate: {error}")))?;
                file.set_len(len).map_err(|error| fail(&format!("truncate: {error}")))?;
            }
            "garbage" => fs::write(&self.module, "this is not a shared library, it is text\n".repeat(3))
                .map_err(|error| fail(&format!("garbage: {error}")))?,
            "remove" => fs::remove_file(&self.module).map_err(|error| fail(&format!("remove: {error}")))?,
            "mark" => out!("mark {argument}"),
            "reload" => self.reload(ReloadTrigger::Config),
            "request" => {
                let already = host::reload_controller().request(ReloadTrigger::Config);
                out!("request already_waiting={already}");
            }
            "serve" => match self.plugin.serve_requests() {
                Some(outcome) => {
                    self.print_reload(&outcome);
                    // The new generation's claims go out with its first transaction, as after `reload`.
                    self.pump();
                }
                None => out!("serve nothing_waiting=true"),
            },
            "build" => self.build(argument),
            "status" => {
                for line in host::reload_controller().status().to_string().lines() {
                    out!("status {line}");
                }
            }
            "dump" => self.dump(),
            "limit" => {
                host::set_retire_policy(RetirePolicy {
                    max_retained: usize::try_from(number(argument)?).unwrap_or(usize::MAX),
                });
                out!("limit {}", host::retired_libraries());
            }
            "stats" => self.stats(),
            "sleep" => std::thread::sleep(Duration::from_millis(number(argument)?)),
            "wait_programs" => self.wait_programs()?,
            "programs" => {
                self.pump();
                let pids = live_children().map_err(|error| fail(&format!("programs: {error}")))?;
                let pids: Vec<String> = pids.iter().map(ToString::to_string).collect();
                out!("programs running={} pids={}", pids.len(), pids.join(","));
            }
            "writes" => {
                let (id, key) = argument.split_once(':').ok_or_else(|| fail("writes takes ID:KEY"))?;
                let id = number(id)?;
                let count = self
                    .comp
                    .ops()
                    .iter()
                    .filter(|op| matches!(op, TxOp::Set { node, key: set, .. } if *node == id && set == key))
                    .count();
                out!("writes id={id} key={key} count={count}");
            }
            "stop" => {
                let removed = self.plugin.stop();
                out!("stopped removed={removed}");
            }
            other => {
                out!("unknown_step {other}");
                return Err(2);
            }
        }
        Ok(())
    }

    /// Runs the plugin's turns until every program it started has ended, or [`PROGRAMS_WAIT`] is up, and prints `programs running=N`
    /// with how many still ran. `stop` takes the programs the plugin has running down with it (SIGTERM to each group), so a program
    /// that has not written yet when it comes writes nothing: a step list that reads what a program wrote waits here first.
    ///
    /// The programs are counted as the children of this process that have not ended, from `/proc`: the plugin's runtime keeps its
    /// programs in a table of its own, which the core cannot count.
    fn wait_programs(&self) -> Result<(), i32> {
        let deadline = Instant::now() + PROGRAMS_WAIT;
        loop {
            self.plugin.dispatch(0);
            let running = live_children()
                .map_err(|error| fail(&format!("wait_programs: {error}")))?
                .len();
            if running == 0 || Instant::now() >= deadline {
                out!("programs running={running}");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// What a finished build does to the library: a new file is written beside it and renamed over it.
    fn replace_module(&self, source: &Path) -> Result<(), i32> {
        replace_file(&self.module, source)
    }

    fn reload(&mut self, trigger: ReloadTrigger) {
        let outcome = self.plugin.reload(trigger);
        self.print_reload(&outcome);
        self.pump();
    }

    fn print_reload(&self, outcome: &Result<host::Reloaded, host::ReloadFailure>) {
        match outcome {
            Ok(done) => out!(
                "reload ok generation={} previous={} removed={} retired_generations={} stale_calls={} retained={}",
                done.generation,
                done.previous.map_or_else(|| "none".to_owned(), |id| id.to_string()),
                done.removed,
                done.retired_generations,
                done.stale_calls,
                done.retained.count
            ),
            Err(failure) => out!("reload failed {failure}"),
        }
    }

    fn build(&self, command: &str) {
        let controller = host::reload_controller();
        let step = BuildStep::command(std::env::temp_dir(), "sh", ["-c", command]).with_artifact(&self.module);
        match step.run_reporting(&controller) {
            Ok(built) => out!("build ok artifact={}", built.artifact.display()),
            Err(failure) => out!("build failed {}", failure.summary()),
        }
    }

    fn dump(&self) {
        for id in &self.windows {
            if self.comp.exists(*id) {
                out!(
                    "window id={id} x={} y={} w={} h={}",
                    self.comp.number(*id, "x"),
                    self.comp.number(*id, "y"),
                    self.comp.number(*id, "width"),
                    self.comp.number(*id, "height")
                );
            } else {
                out!("window id={id} gone");
            }
        }
        for id in self.comp.ids_of_class("buffer") {
            let name = match self.comp.value(id, "name") {
                Some(MirrorValue::Text(name)) => name,
                _ => String::new(),
            };
            out!(
                "buffer id={id} name={name} x={} y={} z={}",
                self.comp.number(id, "x"),
                self.comp.number(id, "y"),
                self.comp.number(id, "z")
            );
        }
        let ops = self.comp.ops();
        let made = |class: &str| {
            ops.iter()
                .filter(|op| matches!(op, TxOp::New { class: made, .. } if made.eq_ignore_ascii_case(class)))
                .count()
        };
        let destroyed = ops.iter().filter(|op| matches!(op, TxOp::Destroy { .. })).count();
        out!(
            "tree made_buffers={} made_windows={} destroys={destroyed} claims={:?}",
            made("buffer"),
            made("window"),
            self.comp.claimed()
        );
        out!("first_window_destroys={}", self.comp.destroys_of(FIRST));
    }

    fn stats(&self) {
        if let Some(module) = self.plugin.current() {
            crate::driver::plugin_stats_line("current", module);
            crate::driver::core_stats_line("core", module.ctx());
        }
        // A retired generation's library goes once the threads it started have ended: the example's own thread ends within
        // 50 ms of the retirement, and the loader looks at the library again on its timer.
        let deadline = Instant::now() + Duration::from_secs(5);
        while host::next_library_sweep().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            host::sweep_libraries_due();
        }
        out!("retained={}", host::retired_libraries());
        let stats = host::retained_stats();
        out!("unloaded={} pinned={}", stats.unloaded, stats.pinned);
        crate::driver::maps_line();
    }
}

/// Replaces `dest` with a copy of `source` the way an editor or a build does: the new file is written beside it and renamed over it.
fn replace_file(dest: &Path, source: &Path) -> Result<(), i32> {
    let staging = dest.with_extension("new");
    fs::copy(source, &staging).map_err(|error| fail(&format!("copy {}: {error}", source.display())))?;
    fs::rename(&staging, dest).map_err(|error| fail(&format!("rename: {error}")))
}

fn number(text: &str) -> Result<u64, i32> {
    text.parse().map_err(|_| fail(&format!("`{text}` is not a number")))
}

fn fail(message: &str) -> i32 {
    out!("step_failed {message}");
    2
}

/// The child processes of this process that have not ended, by process id. A child that ended and is not reaped yet is a zombie and
/// has done its work, so it is not counted.
fn live_children() -> Result<Vec<u32>, String> {
    let me = std::process::id();
    let mut live = Vec::new();
    for entry in fs::read_dir("/proc").map_err(|error| format!("cannot read /proc: {error}"))? {
        let entry = entry.map_err(|error| format!("cannot read /proc: {error}"))?;
        if !entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        // A process that ended between the listing and the read has no file any more.
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // `pid (name) state parent ...`: the name may hold spaces and parentheses, so the fields are those after the last `)`.
        let Some((_, fields)) = stat.rsplit_once(')') else {
            continue;
        };
        let mut fields = fields.split_whitespace();
        let state = fields.next();
        let parent = fields.next().and_then(|parent| parent.parse::<u32>().ok());
        if parent == Some(me) && !matches!(state, Some("Z" | "X")) {
            live.extend(entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()));
        }
    }
    live.sort_unstable();
    Ok(live)
}
