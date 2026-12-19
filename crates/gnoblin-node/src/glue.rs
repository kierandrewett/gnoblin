//! What the generated classes are written over: the conversion between a JavaScript value and the Rust SDK's ([`Glue`]), the types of
//! values the catalog has no class for (an unsigned number, a value of any kind, a listener, a timing), the errors, and the calls of a
//! JavaScript function from a closure the library runs.
//!
//! A closure the library runs is called inside a turn, which JavaScript started, so the environment of that call is at hand: [`enter`]
//! keeps it for the turn, and [`call`] borrows the function back into it.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::rc::Rc;

use gnoblin::{Fail, Result as Res, Val};
use napi::bindgen_prelude::{
    Buffer, ClassInstance, FromNapiValue, Function, FunctionRef, JsValuesTupleIntoVec, Null, Object, ObjectRef,
    ToNapiValue, TypeName, Unknown, ValidateNapiValue,
};
use napi::{Env, JsValue, Status, ValueType, sys};
use napi_derive::napi;

/// The result of a member.
pub type JsResult<T> = napi::Result<T>;

/// A JavaScript value that stands for a value of the Rust SDK: `to_rust` makes the Rust value, `from_rust` the JavaScript one. Every
/// type a generated member takes or returns has one.
pub trait Glue: Sized {
    /// The Rust SDK's type.
    type Rust;

    /// The Rust value.
    ///
    /// # Errors
    ///
    /// The value cannot be one of the Rust type.
    fn to_rust(&self) -> JsResult<Self::Rust>;

    /// The JavaScript value of `value`.
    ///
    /// # Errors
    ///
    /// The value has no JavaScript form.
    fn from_rust(value: Self::Rust) -> JsResult<Self>;
}

macro_rules! same {
    ($($ty:ty),*) => {$(
        impl Glue for $ty {
            type Rust = $ty;

            fn to_rust(&self) -> JsResult<$ty> {
                Ok(self.clone())
            }

            fn from_rust(value: $ty) -> JsResult<$ty> {
                Ok(value)
            }
        }
    )*};
}

same!(bool, i64, f64, String, ());

impl<T: Glue> Glue for Vec<T> {
    type Rust = Vec<T::Rust>;

    fn to_rust(&self) -> JsResult<Vec<T::Rust>> {
        self.iter().map(Glue::to_rust).collect()
    }

    fn from_rust(value: Vec<T::Rust>) -> JsResult<Vec<T>> {
        value.into_iter().map(T::from_rust).collect()
    }
}

impl<T: Glue> Glue for Option<T> {
    type Rust = Option<T::Rust>;

    fn to_rust(&self) -> JsResult<Option<T::Rust>> {
        self.as_ref().map(Glue::to_rust).transpose()
    }

    fn from_rust(value: Option<T::Rust>) -> JsResult<Option<T>> {
        value.map(T::from_rust).transpose()
    }
}

impl Glue for Buffer {
    type Rust = gnoblin::Octets;

    fn to_rust(&self) -> JsResult<gnoblin::Octets> {
        Ok(gnoblin::Octets(self.to_vec()))
    }

    fn from_rust(value: gnoblin::Octets) -> JsResult<Buffer> {
        Ok(Buffer::from(value.0))
    }
}

/// An unsigned integer: a `number` in JavaScript, refused when it is negative.
#[derive(Clone, Copy)]
pub struct Uint(pub u64);

impl TypeName for Uint {
    fn type_name() -> &'static str {
        "number"
    }

    fn value_type() -> ValueType {
        ValueType::Number
    }
}

impl ValidateNapiValue for Uint {}

impl FromNapiValue for Uint {
    unsafe fn from_napi_value(env: sys::napi_env, value: sys::napi_value) -> napi::Result<Uint> {
        // SAFETY: napi-rs hands this conversion the live environment and value of the call.
        let number = unsafe { f64::from_napi_value(env, value) }?;
        if number.fract() != 0.0 || !(0.0..=u64::MAX as f64).contains(&number) {
            return Err(napi::Error::new(
                Status::InvalidArg,
                format!("{number} is not a whole number of 0 or more"),
            ));
        }
        Ok(Uint(number as u64))
    }
}

impl ToNapiValue for Uint {
    unsafe fn to_napi_value(env: sys::napi_env, value: Uint) -> napi::Result<sys::napi_value> {
        // SAFETY: napi-rs hands this conversion the live environment of the call.
        unsafe { f64::to_napi_value(env, value.0 as f64) }
    }
}

impl Glue for Uint {
    type Rust = u64;

    fn to_rust(&self) -> JsResult<u64> {
        Ok(self.0)
    }

    fn from_rust(value: u64) -> JsResult<Uint> {
        Ok(Uint(value))
    }
}

/// A value of a kind JavaScript has no type for (an object of the library, a record, a closure), handed back as it came. The Rust
/// name is the JavaScript name: napi-rs declares a class whose `js_name` differs as an alias that `index.js` exports as nothing.
#[napi]
#[derive(Clone)]
pub struct Value {
    pub(crate) val: Val,
}

#[napi]
impl Value {
    /// The kind of the value, in words.
    #[napi]
    pub fn kind(&self) -> String {
        self.val.kind_name().to_owned()
    }
}

/// A value of any kind: `null`, a boolean, a number, a string, a `Buffer`, an array of them, or a `Value` the library gave.
#[derive(Clone)]
pub struct Any(pub Val);

impl TypeName for Any {
    fn type_name() -> &'static str {
        "unknown"
    }

    fn value_type() -> ValueType {
        ValueType::Unknown
    }
}

impl ValidateNapiValue for Any {}

/// The type of a JavaScript value.
///
/// # Safety
///
/// `env` and `value` are a live environment and a value of it.
unsafe fn type_of(env: sys::napi_env, value: sys::napi_value) -> napi::Result<sys::napi_valuetype> {
    let mut kind = 0;
    // SAFETY: the caller's environment and value; `kind` is a live local.
    napi::check_status!(unsafe { sys::napi_typeof(env, value, &mut kind) })?;
    Ok(kind)
}

/// Whether `value` is of `check` (`napi_is_array`, `napi_is_buffer`).
///
/// # Safety
///
/// `env` and `value` are a live environment and a value of it.
unsafe fn is(
    env: sys::napi_env,
    value: sys::napi_value,
    check: unsafe extern "C" fn(sys::napi_env, sys::napi_value, *mut bool) -> sys::napi_status,
) -> bool {
    let mut answer = false;
    // SAFETY: the caller's environment and value; `answer` is a live local.
    unsafe { check(env, value, &mut answer) == sys::Status::napi_ok && answer }
}

impl FromNapiValue for Any {
    unsafe fn from_napi_value(env: sys::napi_env, value: sys::napi_value) -> napi::Result<Any> {
        // SAFETY (every call below): napi-rs hands this conversion the live environment and value of the call.
        let kind = unsafe { type_of(env, value) }?;
        let val = match kind {
            sys::ValueType::napi_undefined | sys::ValueType::napi_null => Val::None,
            sys::ValueType::napi_boolean => Val::Bool(unsafe { bool::from_napi_value(env, value) }?),
            sys::ValueType::napi_number => {
                let number = unsafe { f64::from_napi_value(env, value) }?;
                if number.fract() == 0.0 && (i64::MIN as f64..=i64::MAX as f64).contains(&number) {
                    Val::Int(number as i64)
                } else {
                    Val::Double(number)
                }
            }
            sys::ValueType::napi_string => Val::Text(unsafe { String::from_napi_value(env, value) }?),
            sys::ValueType::napi_object if unsafe { is(env, value, sys::napi_is_buffer) } => {
                Val::Bytes(unsafe { Buffer::from_napi_value(env, value) }?.to_vec())
            }
            sys::ValueType::napi_object if unsafe { is(env, value, sys::napi_is_array) } => Val::List(
                unsafe { Vec::<Any>::from_napi_value(env, value) }?
                    .into_iter()
                    .map(|item| item.0)
                    .collect(),
            ),
            sys::ValueType::napi_object if let Some(held) = instance::<Value>(env, value) => held.val,
            _ => {
                return Err(napi::Error::new(
                    Status::InvalidArg,
                    "the value cannot be sent to the session: it is none of null, a boolean, a number, a string, a Buffer, an array or a Value",
                ));
            }
        };
        Ok(Any(val))
    }
}

impl ToNapiValue for Any {
    unsafe fn to_napi_value(env: sys::napi_env, value: Any) -> napi::Result<sys::napi_value> {
        // SAFETY (every call below): napi-rs hands this conversion the live environment of the call.
        unsafe {
            match value.0 {
                Val::None => Null::to_napi_value(env, Null),
                Val::Bool(flag) => bool::to_napi_value(env, flag),
                Val::Int(number) => f64::to_napi_value(env, number as f64),
                Val::Uint(number) | Val::Node(number) => f64::to_napi_value(env, number as f64),
                Val::Double(number) => f64::to_napi_value(env, number),
                Val::Text(text) | Val::Secret(text) => String::to_napi_value(env, text),
                Val::Bytes(bytes) => Buffer::to_napi_value(env, Buffer::from(bytes)),
                Val::List(items) | Val::Record { fields: items, .. } => {
                    Vec::<Any>::to_napi_value(env, items.into_iter().map(Any).collect())
                }
                other => Value::to_napi_value(env, Value { val: other }),
            }
        }
    }
}

impl Glue for Any {
    type Rust = Val;

    fn to_rust(&self) -> JsResult<Val> {
        Ok(self.0.clone())
    }

    fn from_rust(value: Val) -> JsResult<Any> {
        Ok(Any(value))
    }
}

/// A listener the library calls until it is stopped or the plugin's generation ends. Unlike the Rust SDK's, letting it go does not
/// stop it: the garbage collector drops an unused value at a time no plugin can predict.
#[napi]
pub struct Listener {
    inner: Option<gnoblin::Listener>,
}

impl Listener {
    pub fn new(listener: gnoblin::Listener) -> Listener {
        Listener { inner: Some(listener) }
    }
}

#[napi]
impl Listener {
    /// Stops listening. Stopping it again does nothing.
    #[napi]
    pub fn stop(&mut self) {
        self.inner = None;
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(listener) = self.inner.take() {
            listener.keep();
        }
    }
}

/// How a property changes over time: `seconds`, after `delay`, along `samples` (progress values from 0 to 1 spread over the time).
#[napi(object)]
pub struct Timing {
    /// The duration in seconds.
    pub seconds: f64,
    /// Seconds the start value is held before the change begins. Default: 0.
    pub delay: Option<f64>,
    /// The `tween` node whose progress drives the change, or 0 for none.
    #[napi(ts_type = "number")]
    pub tween: Option<Uint>,
    /// The curve: progress values from 0 to 1, spread evenly over the duration. Empty is linear.
    pub samples: Option<Vec<f64>>,
}

impl Timing {
    pub fn to_sdk(&self) -> gnoblin::Timing {
        gnoblin::Timing {
            seconds: self.seconds,
            delay: self.delay.unwrap_or(0.0),
            tween: self.tween.map_or(0, |tween| tween.0),
            samples: self.samples.clone().unwrap_or_default(),
        }
    }
}

/// The JavaScript error of a failure of the Rust SDK. Its message starts with the failure's code and names the call
/// (`not_found: Workspace#3.name: ...`, `invalid_argument` for a bad argument): napi-rs gives an error's `code` its own status.
pub fn err(fail: Fail) -> napi::Error {
    let status = if fail.kind() == gnoblin_lang::FailKind::State {
        Status::GenericFailure
    } else {
        Status::InvalidArg
    };
    napi::Error::new(status, format!("{}: {}", fail.code().as_str(), fail.full_text()))
}

/// A bad argument.
pub fn type_error(message: &str) -> napi::Error {
    napi::Error::new(Status::InvalidArg, format!("invalid_argument: {message}"))
}

thread_local! {
    /// The environment of the turn that is running.
    static ENV: Cell<Option<sys::napi_env>> = const { Cell::new(None) };
}

/// Keeps the environment of a call from JavaScript for the closures the library runs inside it, until dropped.
pub struct Scope(Option<sys::napi_env>);

/// Keeps `env` while the returned scope lives.
pub fn enter(env: &Env) -> Scope {
    Scope(ENV.replace(Some(env.raw())))
}

impl Drop for Scope {
    fn drop(&mut self) {
        ENV.set(self.0);
    }
}

fn env() -> Res<Env> {
    ENV.get()
        .map(Env::from_raw)
        .ok_or_else(|| Fail::err("the library ran a callback outside a turn of the JavaScript thread"))
}

/// The failure of a JavaScript callback, which is also written to the program's standard error.
fn failed(error: napi::Error) -> Fail {
    eprintln!("gnoblin: a callback failed: {}", error.reason);
    Fail::err(error.reason.clone())
}

/// Calls the function `f` with `args` and reads its answer with `answer`, for a closure the library runs.
pub fn call<Args: JsValuesTupleIntoVec, R: FromNapiValue, Out>(
    f: &FunctionRef<Args, R>,
    args: impl FnOnce() -> JsResult<Args>,
    answer: impl FnOnce(R) -> JsResult<Out>,
) -> Res<Out> {
    let env = env()?;
    let result = (|| {
        let function = f.borrow_back(&env)?;
        answer(function.call(args()?)?)
    })();
    result.map_err(failed)
}

/// Calls the method `name` of the object `held` with `args`, for an interface the plugin implements.
pub fn call_method<Args: JsValuesTupleIntoVec, R: FromNapiValue, Out>(
    held: &Held,
    name: &str,
    args: impl FnOnce() -> JsResult<Args>,
    answer: impl FnOnce(R) -> JsResult<Out>,
) -> Res<Out> {
    let env = env()?;
    let result = (|| {
        let this = held.object(&env)?;
        let method: Function<'_, Args, R> = this
            .get(name)?
            .ok_or_else(|| type_error(&format!("the object has no method `{name}`")))?;
        answer(method.apply(this, args()?)?)
    })();
    result.map_err(failed)
}

/// A listener's call: [`call`] has written a failure to standard error, and the listener keeps listening.
pub fn report(result: Res<()>) {
    let _ = result;
}

/// An object of the plugin that implements an interface, kept alive while the library holds the object made from it.
#[derive(Clone)]
pub struct Held(Rc<HeldRef>);

pub struct HeldRef(Option<ObjectRef>);

impl Drop for HeldRef {
    fn drop(&mut self) {
        if let Some(reference) = self.0.take() {
            match env() {
                Ok(env) => {
                    let _ = reference.unref(&env);
                }
                // The environment is gone with the turn: the reference ends with the process.
                Err(_) => std::mem::forget(reference),
            }
        }
    }
}

impl Held {
    /// Keeps `obj`.
    ///
    /// # Errors
    ///
    /// napi-rs cannot make the reference.
    pub fn new(obj: &Object<'_>) -> JsResult<Held> {
        Ok(Held(Rc::new(HeldRef(Some(obj.create_ref()?)))))
    }

    fn object<'env>(&self, env: &'env Env) -> JsResult<Object<'env>> {
        self.0
            .0
            .as_ref()
            .ok_or_else(|| type_error("the object is gone"))?
            .get_value(env)
    }

    /// Whether the object has a method `name`.
    ///
    /// # Errors
    ///
    /// There is no JavaScript environment at hand.
    pub fn has(&self, name: &str) -> JsResult<bool> {
        let env = env().map_err(err)?;
        let value: Option<Unknown<'_>> = self.object(&env)?.get(name)?;
        Ok(value.is_some_and(|value| value.get_type().is_ok_and(|kind| kind == ValueType::Function)))
    }
}

/// The class instance `value` holds, when it is a `T`.
pub fn instance<T: 'static + Clone + napi::bindgen_prelude::MaybeTypeTag>(
    env: sys::napi_env,
    value: sys::napi_value,
) -> Option<T> {
    // SAFETY: `env` and `value` are the live environment and value napi-rs handed the caller.
    unsafe { ClassInstance::<T>::from_napi_value(env, value) }
        .ok()
        .map(|held| (*held).clone())
}

/// The environment and the raw value of `value`.
pub fn parts(value: &Unknown<'_>) -> (sys::napi_env, sys::napi_value) {
    let raw = value.value();
    (raw.env, raw.value)
}

/// The core's classes for the running generation.
pub fn objects_model() -> JsResult<gnoblin::objects::Objects> {
    gnoblin_lang::root()
        .map_err(err)?
        .objects()
        .map_err(|error| err(error.into()))
}

/// The std library's classes for the running generation.
pub fn objects_std() -> JsResult<gnoblin::stdlib::objects::Objects> {
    use gnoblin::stdlib::objects::ObjectsStdExt as _;
    objects_model()?.std().map_err(err)
}

/// The services library's classes for the running generation.
pub fn objects_services() -> JsResult<gnoblin::services::objects::Objects> {
    use gnoblin::services::ObjectsServicesExt as _;
    objects_model()?.services().map_err(err)
}
