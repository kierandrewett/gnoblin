//! The plugin's entry and exports: `gnoblin.main`, `gnoblin.export` and the root's own members.

use std::cell::RefCell;
use std::os::fd::AsRawFd;

use pyo3::prelude::*;
use pyo3::types::{PyCFunction, PyTuple};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::glue::{Callable, Glue, Target, Value, err};

thread_local! {
    /// The exports `@gnoblin.export` marked before the plugin started, which start registers.
    static PENDING: RefCell<Vec<(String, Py<PyAny>)>> = const { RefCell::new(Vec::new()) };
}

/// How long a wait for the session lasts before Python checks for a signal (Ctrl+C).
const WAIT: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 200_000_000,
};

/// Registers `f` as the export `name` of the generation `g`.
fn register(g: &'static gnoblin::Gnoblin, name: &str, f: Py<PyAny>) -> gnoblin::Res<()> {
    g.host()
        .export(name, move |args| {
            crate::glue::call(
                Target::Call(&f),
                |py| {
                    let mut items = vec![crate::model::Gnoblin(g.clone()).into_pyobject(py)?.into_any()];
                    for arg in args {
                        items.push(Value::from_rust(py, arg.clone())?.0.into_bound(py));
                    }
                    PyTuple::new(py, items).map(Bound::unbind)
                },
                |py, answer| Value(answer.unbind()).to_rust(py),
            )
        })
        .map(|_| ())
        .map_err(gnoblin::Fail::from)
}

/// Runs the plugin: connects to the session, calls `entry` with the root of the plugin's generation (`gnoblin.Gnoblin`) and runs
/// every callback the plugin gave from then on, until the session stops the plugin. Write it as the decorator of the entry function,
/// last in the file: it returns only when the plugin stops.
///
/// An entry written `async def` runs the plugin on an asyncio event loop (`asyncio.Runner`): the entry runs to its end on the loop
/// before the session takes the plugin as ready, then the loop waits on the session with `add_reader`, so the plugin's own tasks,
/// timers and streams run beside its callbacks. A listener written `async def` then runs as a task of the loop.
///
/// Outside a plugin (a script started by hand) it raises `gnoblin.Error` with the code `unavailable`.
#[pyfunction]
pub fn main(py: Python<'_>, entry: Callable) -> PyResult<Py<PyAny>> {
    let f = entry.0;
    let is_async = py
        .import("inspect")?
        .call_method1("iscoroutinefunction", (f.bind(py),))?
        .is_truthy()?;
    let runner = if is_async {
        Some(py.import("asyncio")?.getattr("Runner")?.call0()?.unbind())
    } else {
        None
    };
    let entry_fn = f.clone_ref(py);
    let entry_runner = runner.as_ref().map(|runner| runner.clone_ref(py));
    let started = gnoblin_lang::start(move |g| {
        for (name, export) in PENDING.with_borrow_mut(std::mem::take) {
            register(g, &name, export)?;
        }
        crate::glue::call(
            Target::Call(&entry_fn),
            |_| Ok((crate::model::Gnoblin(g.clone()),)),
            |py, answer| match &entry_runner {
                Some(runner) => runner.bind(py).call_method1("run", (answer,)).map(drop),
                None => Ok(()),
            },
        )
    });
    match runner {
        None => {
            started.map_err(err)?;
            while turn(py)? {}
        }
        Some(runner) => {
            let runner = runner.bind(py);
            let served = started.map_err(err).and_then(|()| serve_async(py, runner));
            runner.call_method0("close")?;
            served?;
        }
    }
    Ok(f)
}

/// Waits until the session has something for the plugin, without the GIL, and runs it. False once the session stopped the plugin.
fn turn(py: Python<'_>) -> PyResult<bool> {
    let ready = match gnoblin_lang::fd() {
        Some(fd) => py.detach(|| {
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            poll(&mut fds, Some(&WAIT)).is_ok_and(|ready| ready > 0)
        }),
        None => true,
    };
    py.check_signals()?;
    if ready {
        gnoblin_lang::turn().map_err(err)
    } else {
        Ok(true)
    }
}

/// Runs the loop of `runner` until the session stops the plugin: a reader on the bridge's descriptor runs a turn each time it is
/// readable, and the future the loop waits on settles when a turn says the session stopped the plugin (or the bridge broke).
fn serve_async(py: Python<'_>, runner: &Bound<'_, PyAny>) -> PyResult<()> {
    let fd = gnoblin_lang::fd()
        .ok_or_else(|| err(gnoblin_lang::not_running()))?
        .as_raw_fd();
    let event_loop = runner.call_method0("get_loop")?;
    let stopped = event_loop.call_method0("create_future")?;
    let (reader_loop, reader_stopped) = (event_loop.clone().unbind(), stopped.clone().unbind());
    let reader = PyCFunction::new_closure(py, None, None, move |args, _| -> PyResult<()> {
        let py = args.py();
        let outcome = match gnoblin_lang::turn() {
            Ok(true) => return Ok(()),
            Ok(false) => None,
            Err(fail) => Some(err(fail)),
        };
        reader_loop.bind(py).call_method1("remove_reader", (fd,))?;
        let stopped = reader_stopped.bind(py);
        if !stopped.call_method0("done")?.is_truthy()? {
            match outcome {
                None => stopped.call_method1("set_result", (py.None(),))?,
                Some(error) => stopped.call_method1("set_exception", (error.into_value(py),))?,
            };
        }
        Ok(())
    })?;
    event_loop.call_method1("add_reader", (fd, reader))?;
    // `Runner.run` takes a coroutine, not a future: `wait_for` with no timeout is the coroutine that awaits it.
    let wait = py
        .import("asyncio")?
        .call_method1("wait_for", (stopped, py.None()))?;
    runner.call_method1("run", (wait,)).map(drop)
}

/// Makes a function an export: `@gnoblin.export("osd::show")`. A `call` shortcut in `config.kdl` and `gnoblinctl plugin call
/// osd::show ARGS` run it with the root first, then the caller's arguments, and what it returns is the answer.
#[pyfunction]
pub fn export(name: String) -> Export {
    Export { name }
}

/// The decorator `gnoblin.export(name)` returns.
#[pyclass(unsendable, frozen, name = "Export", module = "gnoblin")]
pub struct Export {
    name: String,
}

#[pymethods]
impl Export {
    /// Registers `f` under the export's name, now when the plugin runs or when it starts, and returns `f`.
    fn __call__(&self, py: Python<'_>, f: Callable) -> PyResult<Py<PyAny>> {
        match gnoblin_lang::root() {
            Ok(g) => register(g, &self.name, f.0.clone_ref(py)).map_err(err)?,
            Err(_) => PENDING.with_borrow_mut(|pending| pending.push((self.name.clone(), f.0.clone_ref(py)))),
        }
        Ok(f.0)
    }
}

#[pymethods]
impl crate::model::Gnoblin {
    /// Writes an informational line to the session's log, tagged with the plugin.
    fn log(&self, message: &str) {
        self.0.log(message);
    }
}
