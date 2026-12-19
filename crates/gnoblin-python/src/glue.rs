//! What the generated classes are written over: the conversion between a Python value and the Rust SDK's ([`Glue`]), the types of
//! values the catalog has no class for (bytes, a value of any kind, a callable, a listener, a timing), the errors, and the calls of a
//! Python callable from a closure the library runs.

use std::convert::Infallible;

use gnoblin::{Fail, Result as Res, Val};
use gnoblin_lang::FailKind;
use pyo3::exceptions::{PyException, PyTypeError, PyValueError};
use pyo3::inspect::PyStaticExpr;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyFloat, PyInt, PyList, PyString, PyTuple};
use pyo3::{Borrowed, BoundObject, PyTypeInfo, type_hint_identifier};

/// A Python value that stands for a value of the Rust SDK: `to_rust` makes the Rust value, `from_rust` the Python one. Every type a
/// generated member takes or returns has one.
pub trait Glue: Sized {
    /// The Rust SDK's type.
    type Rust;

    /// The Rust value.
    ///
    /// # Errors
    ///
    /// The value cannot be one of the Rust type (an `int` out of range, a variant that is none of the family's).
    fn to_rust(&self, py: Python<'_>) -> PyResult<Self::Rust>;

    /// The Python value of `value`.
    ///
    /// # Errors
    ///
    /// Python cannot make the object.
    fn from_rust(py: Python<'_>, value: Self::Rust) -> PyResult<Self>;
}

macro_rules! same {
    ($($ty:ty),*) => {$(
        impl Glue for $ty {
            type Rust = $ty;

            fn to_rust(&self, _: Python<'_>) -> PyResult<$ty> {
                Ok(self.clone())
            }

            fn from_rust(_: Python<'_>, value: $ty) -> PyResult<$ty> {
                Ok(value)
            }
        }
    )*};
}

same!(bool, i64, u64, f64, String, ());

impl<T: Glue> Glue for Vec<T> {
    type Rust = Vec<T::Rust>;

    fn to_rust(&self, py: Python<'_>) -> PyResult<Vec<T::Rust>> {
        self.iter().map(|item| item.to_rust(py)).collect()
    }

    fn from_rust(py: Python<'_>, value: Vec<T::Rust>) -> PyResult<Vec<T>> {
        value.into_iter().map(|item| T::from_rust(py, item)).collect()
    }
}

impl<T: Glue> Glue for Option<T> {
    type Rust = Option<T::Rust>;

    fn to_rust(&self, py: Python<'_>) -> PyResult<Option<T::Rust>> {
        self.as_ref().map(|item| item.to_rust(py)).transpose()
    }

    fn from_rust(py: Python<'_>, value: Option<T::Rust>) -> PyResult<Option<T>> {
        value.map(|item| T::from_rust(py, item)).transpose()
    }
}

/// Bytes: `bytes` in Python, `Octets` in Rust.
pub struct Bytes(pub Py<PyBytes>);

impl<'a, 'py> FromPyObject<'a, 'py> for Bytes {
    type Error = PyErr;
    const INPUT_TYPE: PyStaticExpr = <PyBytes as PyTypeInfo>::TYPE_HINT;

    fn extract(obj: Borrowed<'a, 'py, PyAny>) -> PyResult<Bytes> {
        Ok(Bytes(obj.cast::<PyBytes>()?.to_owned().unbind()))
    }
}

impl<'py> IntoPyObject<'py> for &Bytes {
    type Target = PyBytes;
    type Output = Bound<'py, PyBytes>;
    type Error = Infallible;
    const OUTPUT_TYPE: PyStaticExpr = <PyBytes as PyTypeInfo>::TYPE_HINT;

    fn into_pyobject(self, py: Python<'py>) -> Result<Bound<'py, PyBytes>, Infallible> {
        Ok(self.0.bind(py).clone())
    }
}

impl<'py> IntoPyObject<'py> for Bytes {
    type Target = PyBytes;
    type Output = Bound<'py, PyBytes>;
    type Error = Infallible;
    const OUTPUT_TYPE: PyStaticExpr = <PyBytes as PyTypeInfo>::TYPE_HINT;

    fn into_pyobject(self, py: Python<'py>) -> Result<Bound<'py, PyBytes>, Infallible> {
        Ok(self.0.into_bound(py))
    }
}

impl Glue for Bytes {
    type Rust = gnoblin::Octets;

    fn to_rust(&self, py: Python<'_>) -> PyResult<gnoblin::Octets> {
        Ok(gnoblin::Octets(self.0.bind(py).as_bytes().to_vec()))
    }

    fn from_rust(py: Python<'_>, value: gnoblin::Octets) -> PyResult<Bytes> {
        Ok(Bytes(PyBytes::new(py, &value.0).unbind()))
    }
}

/// A value of a kind Python has no type for (an object of the library, a record, a closure), handed back as it came.
#[pyclass(unsendable, frozen, name = "Value", module = "gnoblin")]
pub struct Opaque(pub Val);

#[pymethods]
impl Opaque {
    fn __repr__(&self) -> String {
        format!("<gnoblin.Value {}>", self.0.kind_name())
    }
}

/// A value of any kind: `None`, `bool`, `int`, `float`, `str`, `bytes`, a `list` of them, or a [`Opaque`] the library gave.
pub struct Value(pub Py<PyAny>);

const ANY: PyStaticExpr = type_hint_identifier!("typing", "Any");

impl<'a, 'py> FromPyObject<'a, 'py> for Value {
    type Error = Infallible;
    const INPUT_TYPE: PyStaticExpr = ANY;

    fn extract(obj: Borrowed<'a, 'py, PyAny>) -> Result<Value, Infallible> {
        Ok(Value(obj.to_owned().unbind()))
    }
}

impl<'py> IntoPyObject<'py> for &Value {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = Infallible;
    const OUTPUT_TYPE: PyStaticExpr = ANY;

    fn into_pyobject(self, py: Python<'py>) -> Result<Bound<'py, PyAny>, Infallible> {
        Ok(self.0.bind(py).clone())
    }
}

impl<'py> IntoPyObject<'py> for Value {
    type Target = PyAny;
    type Output = Bound<'py, PyAny>;
    type Error = Infallible;
    const OUTPUT_TYPE: PyStaticExpr = ANY;

    fn into_pyobject(self, py: Python<'py>) -> Result<Bound<'py, PyAny>, Infallible> {
        Ok(self.0.into_bound(py))
    }
}

fn val_of(obj: &Bound<'_, PyAny>) -> PyResult<Val> {
    if obj.is_none() {
        return Ok(Val::None);
    }
    if let Ok(flag) = obj.cast::<PyBool>() {
        return Ok(Val::Bool(flag.is_true()));
    }
    if obj.is_instance_of::<PyInt>() {
        return Ok(match obj.extract::<i64>() {
            Ok(value) => Val::Int(value),
            Err(_) => Val::Uint(obj.extract::<u64>()?),
        });
    }
    if let Ok(number) = obj.cast::<PyFloat>() {
        return Ok(Val::Double(number.value()));
    }
    if obj.is_instance_of::<PyString>() {
        return Ok(Val::Text(obj.extract::<String>()?));
    }
    if let Ok(bytes) = obj.cast::<PyBytes>() {
        return Ok(Val::Bytes(bytes.as_bytes().to_vec()));
    }
    if let Ok(opaque) = obj.cast::<Opaque>() {
        return Ok(opaque.borrow().0.clone());
    }
    if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        return Ok(Val::List(
            obj.try_iter()?.map(|item| val_of(&item?)).collect::<PyResult<_>>()?,
        ));
    }
    Err(PyTypeError::new_err(format!(
        "a value of type {} cannot be sent to the session",
        type_name(obj)
    )))
}

fn py_of(py: Python<'_>, value: Val) -> PyResult<Py<PyAny>> {
    Ok(match value {
        Val::None => py.None(),
        Val::Bool(flag) => flag.into_pyobject(py)?.to_owned().into_any().unbind(),
        Val::Int(number) => number.into_pyobject(py)?.into_any().unbind(),
        Val::Uint(number) | Val::Node(number) => number.into_pyobject(py)?.into_any().unbind(),
        Val::Double(number) => number.into_pyobject(py)?.into_any().unbind(),
        Val::Text(text) | Val::Secret(text) => text.into_pyobject(py)?.into_any().unbind(),
        Val::Bytes(bytes) => PyBytes::new(py, &bytes).into_any().unbind(),
        Val::List(items) | Val::Record { fields: items, .. } => {
            let items = items
                .into_iter()
                .map(|item| py_of(py, item))
                .collect::<PyResult<Vec<_>>>()?;
            PyList::new(py, items)?.into_any().unbind()
        }
        other => Py::new(py, Opaque(other))?.into_any(),
    })
}

impl Glue for Value {
    type Rust = Val;

    fn to_rust(&self, py: Python<'_>) -> PyResult<Val> {
        val_of(self.0.bind(py))
    }

    fn from_rust(py: Python<'_>, value: Val) -> PyResult<Value> {
        Ok(Value(py_of(py, value)?))
    }
}

/// A Python callable the library calls back.
pub struct Callable(pub Py<PyAny>);

const CALLABLE: PyStaticExpr = type_hint_identifier!("collections.abc", "Callable");

impl<'a, 'py> FromPyObject<'a, 'py> for Callable {
    type Error = PyErr;
    const INPUT_TYPE: PyStaticExpr = CALLABLE;

    fn extract(obj: Borrowed<'a, 'py, PyAny>) -> PyResult<Callable> {
        if obj.is_callable() {
            Ok(Callable(obj.to_owned().unbind()))
        } else {
            Err(PyTypeError::new_err(format!(
                "expected a callable, got {}",
                type_name(&obj)
            )))
        }
    }
}

/// A listener the library calls until it is stopped or the plugin's generation ends. Unlike the Rust SDK's, dropping it does not
/// stop it: Python drops an unused value at a time no plugin can predict.
#[pyclass(unsendable, name = "Listener", module = "gnoblin")]
pub struct Listener(Option<gnoblin::Listener>);

impl Listener {
    pub fn new(listener: gnoblin::Listener) -> Listener {
        Listener(Some(listener))
    }
}

#[pymethods]
impl Listener {
    /// Stops listening. Stopping it again does nothing.
    fn stop(&mut self) {
        self.0 = None;
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(listener) = self.0.take() {
            listener.keep();
        }
    }
}

/// How a property changes over time: `seconds`, after `delay`, along `samples` (progress values from 0 to 1 spread over the time).
#[pyclass(name = "Timing", module = "gnoblin", get_all, set_all)]
pub struct Timing {
    /// The duration in seconds.
    pub seconds: f64,
    /// Seconds the start value is held before the change begins.
    pub delay: f64,
    /// The `tween` node whose progress drives the change, or 0 for none.
    pub tween: u64,
    /// The curve: progress values from 0 to 1, spread evenly over the duration. Empty is linear.
    pub samples: Vec<f64>,
}

#[pymethods]
impl Timing {
    #[new]
    #[pyo3(signature = (seconds, *, delay = 0.0, tween = 0, samples = Vec::new()))]
    fn new(seconds: f64, delay: f64, tween: u64, samples: Vec<f64>) -> Timing {
        Timing {
            seconds,
            delay,
            tween,
            samples,
        }
    }
}

impl Timing {
    pub fn to_sdk(&self) -> gnoblin::Timing {
        gnoblin::Timing {
            seconds: self.seconds,
            delay: self.delay,
            tween: self.tween,
            samples: self.samples.clone(),
        }
    }
}

pyo3::create_exception!(
    gnoblin,
    Error,
    PyException,
    "A call the session refused. `code` says why (`not_found`) and `target` names the call (`Workspace#3.name`)."
);

/// The Python exception of a failure of the Rust SDK: a `TypeError` for a bad argument, a `ValueError` for a number out of range,
/// and a [`Error`] with `code` and `target` for the rest.
pub fn err(fail: Fail) -> PyErr {
    let text = fail.full_text();
    match fail.kind() {
        FailKind::Type => PyTypeError::new_err(text),
        FailKind::Range => PyValueError::new_err(text),
        _ => {
            let error = Error::new_err(text);
            Python::attach(|py| {
                let value = error.value(py);
                let _ = value.setattr("code", fail.code().as_str());
                let _ = value.setattr("target", fail.target());
            });
            error
        }
    }
}

/// The name of the type of `obj`, for an error.
pub fn type_name(obj: &Bound<'_, PyAny>) -> String {
    obj.get_type()
        .name()
        .map_or_else(|_| "an object".to_owned(), |name| name.to_string())
}

/// What a closure of the library calls: a callable, or the method `name` of an object.
pub enum Target<'a> {
    Call(&'a Py<PyAny>),
    Method(&'a Py<PyAny>, &'static str),
}

/// The failure of a Python callback, after its traceback is printed to the program's standard error.
fn failed(py: Python<'_>, error: PyErr) -> Fail {
    let text = error.to_string();
    error.display(py);
    Fail::err(text)
}

fn callee<'py>(py: Python<'py>, target: &Target<'_>) -> PyResult<Bound<'py, PyAny>> {
    match target {
        Target::Call(f) => Ok(f.bind(py).clone()),
        Target::Method(obj, name) => obj.bind(py).getattr(*name),
    }
}

/// Calls `target` with `args` and reads its answer with `answer`, for a closure of the library that answers.
pub fn call<A, R>(
    target: Target<'_>,
    args: impl FnOnce(Python<'_>) -> PyResult<A>,
    answer: impl for<'py> FnOnce(Python<'py>, Bound<'py, PyAny>) -> PyResult<R>,
) -> Res<R>
where
    A: for<'py> IntoPyObject<'py, Target = PyTuple>,
{
    Python::attach(|py| {
        let result = callee(py, &target).and_then(|f| {
            let out = f.call1(args(py)?.into_pyobject(py).map_err(Into::into)?.into_bound())?;
            answer(py, out)
        });
        result.map_err(|error| failed(py, error))
    })
}

/// Calls `target` with `args`, for a listener: a failure is printed with its traceback, and the listener keeps listening. A listener
/// written `async def` runs as a task of the running asyncio loop (an `async def` entry runs one).
pub fn notify<A>(target: Target<'_>, args: impl FnOnce(Python<'_>) -> PyResult<A>)
where
    A: for<'py> IntoPyObject<'py, Target = PyTuple>,
{
    Python::attach(|py| {
        let result = callee(py, &target)
            .and_then(|f| f.call1(args(py)?.into_pyobject(py).map_err(Into::into)?.into_bound()))
            .and_then(|out| schedule(py, out));
        if let Err(error) = result {
            error.display(py);
        }
    });
}

thread_local! {
    /// The tasks [`schedule`] started, until they end: the loop holds a task only weakly.
    static TASKS: std::cell::RefCell<Option<Py<pyo3::types::PySet>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `out`, what a listener returned, as a task of the running asyncio loop when it is a coroutine.
fn schedule(py: Python<'_>, out: Bound<'_, PyAny>) -> PyResult<()> {
    if out.is_none()
        || !py
            .import("inspect")?
            .call_method1("iscoroutine", (&out,))?
            .is_truthy()?
    {
        return Ok(());
    }
    let event_loop = match py.import("asyncio")?.call_method0("get_running_loop") {
        Ok(event_loop) => event_loop,
        Err(_) => {
            out.call_method0("close")?;
            return Err(PyTypeError::new_err(
                "a listener written `async def` needs an asyncio loop: write the entry function `async def` too",
            ));
        }
    };
    let task = event_loop.call_method1("create_task", (out,))?;
    let tasks = match TASKS.with_borrow(|tasks| tasks.as_ref().map(|tasks| tasks.clone_ref(py))) {
        Some(tasks) => tasks,
        None => {
            let tasks = pyo3::types::PySet::empty(py)?.unbind();
            TASKS.set(Some(tasks.clone_ref(py)));
            tasks
        }
    };
    let tasks = tasks.bind(py);
    tasks.add(&task)?;
    task.call_method1("add_done_callback", (tasks.getattr("discard")?,))?;
    Ok(())
}

/// The core's classes for the running generation.
pub fn objects_model() -> PyResult<gnoblin::objects::Objects> {
    gnoblin_lang::root()
        .map_err(err)?
        .objects()
        .map_err(|error| err(error.into()))
}

/// The std library's classes for the running generation.
pub fn objects_std() -> PyResult<gnoblin::stdlib::objects::Objects> {
    use gnoblin::stdlib::objects::ObjectsStdExt as _;
    objects_model()?.std().map_err(err)
}

/// The services library's classes for the running generation.
pub fn objects_services() -> PyResult<gnoblin::services::objects::Objects> {
    use gnoblin::services::ObjectsServicesExt as _;
    objects_model()?.services().map_err(err)
}
