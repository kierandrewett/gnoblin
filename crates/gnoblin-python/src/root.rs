//! The plugin's entry and exports: `gnoblin.main`, `gnoblin.export` and the root's own members.

use std::cell::RefCell;

use pyo3::prelude::*;
use pyo3::types::PyTuple;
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
/// Outside a plugin (a script started by hand) it raises `gnoblin.Error` with the code `unavailable`.
#[pyfunction]
pub fn main(py: Python<'_>, entry: Callable) -> PyResult<Py<PyAny>> {
    let f = entry.0;
    gnoblin_lang::start(&mut |g| {
        for (name, export) in PENDING.with_borrow_mut(std::mem::take) {
            register(g, &name, export)?;
        }
        crate::glue::call(
            Target::Call(&f),
            |_| Ok((crate::model::Gnoblin(g.clone()),)),
            |_, _| Ok(()),
        )
    })
    .map_err(err)?;
    while turn(py)? {}
    Ok(f)
}

/// Waits until the session has something for the plugin, without the GIL, and runs it. False once the session stopped the plugin.
fn turn(py: Python<'_>) -> PyResult<bool> {
    let ready = match gnoblin_lang::fd() {
        Some(fd) => py.detach(|| {
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            poll(&mut fds, Some(&WAIT)).map_or(false, |ready| ready > 0)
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
