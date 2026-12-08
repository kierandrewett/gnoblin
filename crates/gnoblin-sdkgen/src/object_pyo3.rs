//! Target `object-pyo3`: the Python classes of each namespace (pyo3), over the typed Rust API that `object-api` writes.
//!
//! It writes `rust-pyo3/{model,std,services}.rs`, which `crates/gnoblin-python` includes as the modules `model`, `std_lib` and
//! `services`, and `rust-pyo3/module.rs`, the macro `gnoblin_module!` that declares the Python module `gnoblin` with its submodules
//! `std` and `services` and the items the crate adds by hand. What each kind of class becomes is in `DESIGN.md` ("The Python and Node
//! classes"); the conversions a member uses are the crate's `glue::Glue` trait, implemented here for every generated type.
//!
//! Every value has a Python type that pyo3 can describe, so the stubs `maturin generate-stubs` writes name a type for every parameter
//! and result: a parameter that takes a class or any class that extends it is a type of its own (`LayoutArg`) whose `INPUT_TYPE` is the
//! union, and a family is one whose types are its variants.

use std::fmt::Write as _;

use super::glue::{
    Augment, Class, ClassKind, Enum, Family, FieldAbsent, Handler, Item, Named, Ns, Record, Shape, Slot, Space, Ty, doc_lines,
    lower, pass, public_name,
};
use super::text::rust_ident;
use super::{Comment, File, SdkSpec, Target};

/// Writes the Python classes.
pub struct ObjectPyo3Target;

impl Target for ObjectPyo3Target {
    fn name(&self) -> &'static str {
        "object-pyo3"
    }

    fn generate(&self, spec: &SdkSpec) -> Result<Vec<File>, String> {
        let spaces = lower(spec)?;
        let mut files = Vec::new();
        for space in &spaces {
            files.push(File {
                path: format!("rust-pyo3/{}.rs", space.ns.stem()),
                comment: Some(Comment::Slashes),
                text: render_space(space)?,
            });
        }
        files.push(File {
            path: "rust-pyo3/module.rs".to_owned(),
            comment: Some(Comment::Slashes),
            text: render_module(&spaces),
        });
        Ok(files)
    }
}

const PY_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or",
    "pass", "raise", "return", "try", "while", "with", "yield",
];

/// The name a member has in Python: its binding name, with a trailing underscore for a Python keyword.
fn py_name(name: &str) -> String {
    if PY_KEYWORDS.contains(&name) {
        format!("{name}_")
    } else {
        name.to_owned()
    }
}

/// A Rust identifier for a parameter of a generated function, kept off the names the function uses itself. pyo3 names the Python
/// parameter after it, so a Python keyword gets a trailing underscore as a member does (`raise_`): `raise` would be a keyword
/// argument no call could write, and a stub no parser reads.
fn param_ident(name: &str) -> String {
    if PY_KEYWORDS.contains(&name) {
        return format!("{name}_");
    }
    let ident = rust_ident(name);
    match ident.as_str() {
        "py" | "glue_objects" | "glue_out" | "value" | "run" | "timing" => format!("{ident}_"),
        _ => ident,
    }
}

/// The Python name of a module of the package, for `module = "..."`.
fn py_module(ns: Ns) -> &'static str {
    match ns {
        Ns::Model => "gnoblin",
        Ns::Std => "gnoblin.std",
        Ns::Services => "gnoblin.services",
    }
}

fn binding(named: &Named) -> String {
    format!("{}::{}", named.ns.module(), named.name)
}

/// The Python type of a value the library hands out: a result, a callback's argument, a watched value.
fn py_out(ty: &Ty) -> String {
    match ty {
        Ty::Bool => "bool".to_owned(),
        Ty::Int => "i64".to_owned(),
        Ty::Uint => "u64".to_owned(),
        Ty::Double => "f64".to_owned(),
        Ty::Text => "String".to_owned(),
        Ty::Bytes => "crate::glue::Bytes".to_owned(),
        Ty::Any => "crate::glue::Value".to_owned(),
        Ty::Enum(named) | Ty::Family(named) | Ty::Handle(named) => binding(named),
        Ty::Record(named) => format!("::pyo3::Py<{}>", binding(named)),
        Ty::List(inner) => format!("Vec<{}>", py_out(inner)),
        Ty::Callback(_) => "crate::glue::Callable".to_owned(),
    }
}

/// The Python type of a value given to the library: a parameter, a record's field, a callback's answer. A class that others extend
/// takes any of them.
fn py_in(ty: &Ty) -> String {
    match ty {
        Ty::Handle(named) if !named.derived.is_empty() => format!("{}Arg", binding(named)),
        Ty::List(inner) => format!("Vec<{}>", py_in(inner)),
        other => py_out(other),
    }
}

fn slot_in(slot: &Slot) -> String {
    if slot.optional {
        format!("Option<{}>", py_in(&slot.ty))
    } else {
        py_in(&slot.ty)
    }
}

fn slot_out(slot: &Slot) -> String {
    if slot.optional {
        format!("Option<{}>", py_out(&slot.ty))
    } else {
        py_out(&slot.ty)
    }
}

/// The closure the Rust API takes for `shape`, which calls the Python callable `f` (or its method `method`) with the root first.
fn closure(shape: &Shape, method: Option<&str>) -> String {
    let mut params = vec!["glue_root: &::gnoblin::objects::Gnoblin".to_owned()];
    let mut args = vec!["crate::model::Gnoblin(glue_root.clone())".to_owned()];
    for (index, slot) in shape.params.iter().enumerate() {
        params.push(format!("a{index}: {}", slot.rust()));
        args.push(format!(
            "<{} as crate::glue::Glue>::from_rust(py, a{index})?",
            slot_out(slot)
        ));
    }
    let args = if args.len() == 1 {
        format!("({},)", args[0])
    } else {
        format!("({})", args.join(", "))
    };
    let target = match method {
        Some(name) => format!("crate::glue::Target::Method(&f, {name:?})"),
        None => "crate::glue::Target::Call(&f)".to_owned(),
    };
    if !shape.answers {
        return format!(
            "move |{}| {{ crate::glue::notify({target}, |py| Ok({args})) }}",
            params.join(", ")
        );
    }
    let (returns, answer) = match &shape.returns {
        Some(ty) => (
            ty.rust(),
            format!(
                "|py, answer| {{ let answer: {} = answer.extract()?; crate::glue::Glue::to_rust(&answer, py) }}",
                py_in(ty)
            ),
        ),
        None => ("()".to_owned(), "|_, _| Ok(())".to_owned()),
    };
    format!(
        "move |{}| -> ::gnoblin::Res<{returns}> {{ crate::glue::call({target}, |py| Ok({args}), {answer}) }}",
        params.join(", ")
    )
}

/// The statement that converts the parameter `slot` (named `ident`) to the value the Rust member takes.
fn convert(slot: &Slot, ident: &str) -> String {
    match &slot.ty {
        Ty::Callback(shape) if slot.optional => format!(
            "        let {ident} = match {ident} {{ Some(run) => {{ let f = run.0; Some({}) }} None => None }};\n",
            closure(shape, None)
        ),
        Ty::Callback(shape) => format!(
            "        let {ident} = {{ let f = {ident}.0; {} }};\n",
            closure(shape, None)
        ),
        _ => format!("        let {ident} = crate::glue::Glue::to_rust(&{ident}, py)?;\n"),
    }
}

/// How a member reaches the Rust value: through the class's own member, or the extension trait of an augment.
enum Call<'a> {
    Own,
    Trait { class: &'a str, trait_path: &'a str },
}

impl Call<'_> {
    fn expr(&self, ident: &str, args: &str) -> String {
        match self {
            Call::Own => format!("self.0.{ident}({args})"),
            Call::Trait { class, trait_path } => {
                let args = if args.is_empty() {
                    "&self.0".to_owned()
                } else {
                    format!("&self.0, {args}")
                };
                format!("<::gnoblin::objects::{class} as {trait_path}>::{ident}({args})")
            }
        }
    }
}

/// The attribute that names a member and its parameters in Python.
fn names(name: &str, signature: &[String]) -> String {
    format!(
        "    #[pyo3(name = {:?}, signature = ({}))]\n",
        py_name(name),
        signature.join(", ")
    )
}

fn item_source(out: &mut String, class: &Class, item: &Item, call: &Call<'_>) {
    match item {
        Item::Get { ident, ty, absent, doc } => {
            let returns = if *absent {
                format!("Option<{}>", py_out(ty))
            } else {
                py_out(ty)
            };
            let _ = write!(
                out,
                "{}{}    fn {}(&self, py: Python<'_>) -> PyResult<{returns}> {{\n        let glue_out = {}.map_err(crate::glue::err)?;\n        crate::glue::Glue::from_rust(py, glue_out)\n    }}\n\n",
                doc_lines("    ", doc),
                names(&item.name(), &[]),
                rust_ident(&public_name(ident)),
                call.expr(ident, ""),
            );
        }
        Item::Set { ident, ty, doc } => {
            let slot = Slot {
                name: "value".to_owned(),
                ty: ty.clone(),
                optional: false,
            };
            let _ = write!(
                out,
                "{}{}    fn {ident}(&self, py: Python<'_>, value: {}) -> PyResult<()> {{\n{}        {}.map_err(crate::glue::err)\n    }}\n\n",
                doc_lines("    ", doc),
                names(&item.name(), &["value".to_owned()]),
                py_in(ty),
                convert(&slot, "value"),
                call.expr(ident, &pass(&slot, "value", true)),
            );
        }
        Item::SetTimed { ident, ty, doc } => {
            let slot = Slot {
                name: "value".to_owned(),
                ty: ty.clone(),
                optional: false,
            };
            let args = format!("{}, &timing.to_sdk()", pass(&slot, "value", true));
            let _ = write!(
                out,
                "{}{}    fn {ident}(&self, py: Python<'_>, value: {}, timing: PyRef<'_, crate::glue::Timing>) -> PyResult<()> {{\n{}        {}.map_err(crate::glue::err)\n    }}\n\n",
                doc_lines("    ", doc),
                names(&item.name(), &["value".to_owned(), "timing".to_owned()]),
                py_in(ty),
                convert(&slot, "value"),
                call.expr(ident, &args),
            );
        }
        Item::SetCallback { ident, shape, doc } => {
            let _ = write!(
                out,
                "{}{}    fn {ident}(&self, run: crate::glue::Callable) -> PyResult<()> {{\n        let f = run.0;\n        {}.map_err(crate::glue::err)\n    }}\n\n",
                doc_lines("    ", doc),
                names(&item.name(), &["run".to_owned()]),
                call.expr(ident, &closure(shape, None)),
            );
        }
        Item::Watch { ident, ty, absent, doc } => {
            let shape = Shape {
                params: vec![Slot {
                    name: "value".to_owned(),
                    ty: ty.clone(),
                    optional: *absent,
                }],
                returns: None,
                answers: false,
            };
            listener_source(out, item, ident, &shape, doc, call);
        }
        Item::Signal { ident, fields, doc } => {
            let shape = Shape {
                params: fields.clone(),
                returns: None,
                answers: false,
            };
            listener_source(out, item, ident, &shape, doc, call);
        }
        Item::Method {
            ident,
            name,
            params,
            returns,
            optional_return,
            function,
            doc,
        } => {
            let mut signature = Vec::new();
            let mut declared = Vec::new();
            let mut converts = String::new();
            let mut args = Vec::new();
            for slot in params {
                let id = param_ident(&slot.name);
                signature.push(if slot.optional { format!("{id} = None") } else { id.clone() });
                declared.push(format!("{id}: {}", slot_in(slot)));
                converts.push_str(&convert(slot, &id));
                args.push(pass(slot, &id, false));
            }
            let returns = match returns {
                Some(ty) if *optional_return => format!("Option<{}>", py_out(ty)),
                Some(ty) => py_out(ty),
                None => "()".to_owned(),
            };
            let declared = declared.iter().map(|param| format!(", {param}")).collect::<String>();
            let fn_ident = rust_ident(name);
            if *function {
                let _ = write!(
                    out,
                    "{}    #[staticmethod]\n{}    fn {fn_ident}(py: Python<'_>{declared}) -> PyResult<{returns}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n{converts}        let glue_out = {sdk}::{class}::{ident}(&glue_objects{args}).map_err(crate::glue::err)?;\n        crate::glue::Glue::from_rust(py, glue_out)\n    }}\n\n",
                    doc_lines("    ", doc),
                    names(name, &signature),
                    stem = class.ns.stem(),
                    sdk = class.ns.sdk(),
                    class = class.name,
                    args = args.iter().map(|arg| format!(", {arg}")).collect::<String>(),
                );
            } else {
                let _ = write!(
                    out,
                    "{}{}    fn {fn_ident}(&self, py: Python<'_>{declared}) -> PyResult<{returns}> {{\n{converts}        let glue_out = {}.map_err(crate::glue::err)?;\n        crate::glue::Glue::from_rust(py, glue_out)\n    }}\n\n",
                    doc_lines("    ", doc),
                    names(name, &signature),
                    call.expr(ident, &args.join(", ")),
                );
            }
        }
    }
}

fn listener_source(out: &mut String, item: &Item, ident: &str, shape: &Shape, doc: &str, call: &Call<'_>) {
    let _ = write!(
        out,
        "{}{}    fn {ident}(&self, run: crate::glue::Callable) -> PyResult<crate::glue::Listener> {{\n        let f = run.0;\n        let glue_out = {}.map_err(crate::glue::err)?;\n        Ok(crate::glue::Listener::new(glue_out))\n    }}\n\n",
        doc_lines("    ", doc),
        names(&item.name(), &["run".to_owned()]),
        call.expr(ident, &closure(shape, None)),
    );
}

fn enum_source(out: &mut String, declared: &Enum) {
    let sdk = format!("{}::{}", declared.ns.sdk(), declared.name);
    let _ = write!(
        out,
        "{}#[pyclass(name = {:?}, module = {:?}, eq, eq_int, hash, frozen, from_py_object)]\n#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\npub enum {} {{\n",
        doc_lines("", &declared.doc),
        declared.name,
        py_module(declared.ns),
        declared.name,
    );
    for (index, (variant, value, doc)) in declared.values.iter().enumerate() {
        let _ = write!(
            out,
            "{}    #[pyo3(name = {:?})]\n    {variant} = {},\n",
            doc_lines("    ", doc),
            value.replace('-', "_").to_uppercase(),
            index + 1
        );
    }
    out.push_str("}\n\n");
    let to: Vec<String> = declared
        .values
        .iter()
        .map(|(variant, _, _)| format!("            {}::{variant} => {sdk}::{variant},", declared.name))
        .collect();
    let from: Vec<String> = declared
        .values
        .iter()
        .map(|(variant, _, _)| format!("            {sdk}::{variant} => {}::{variant},", declared.name))
        .collect();
    let _ = write!(
        out,
        "impl crate::glue::Glue for {name} {{\n    type Rust = {sdk};\n\n    fn to_rust(&self, _: Python<'_>) -> PyResult<{sdk}> {{\n        Ok(match self {{\n{}\n        }})\n    }}\n\n    fn from_rust(_: Python<'_>, value: {sdk}) -> PyResult<{name}> {{\n        Ok(match value {{\n{}\n        }})\n    }}\n}}\n\n",
        to.join("\n"),
        from.join("\n"),
        name = declared.name,
    );
}

/// The type a field of a record keeps its value as.
fn field_store(ty: &Ty, absent: FieldAbsent) -> String {
    if absent == FieldAbsent::None {
        format!("Option<{}>", py_in(ty))
    } else {
        py_in(ty)
    }
}

fn record_source(out: &mut String, record: &Record) {
    let sdk = format!("{}::{}", record.ns.sdk(), record.name);
    let name = &record.name;
    let _ = write!(
        out,
        "{}#[pyclass(unsendable, name = {name:?}, module = {:?}, get_all, set_all)]\npub struct {name} {{\n",
        doc_lines("", &record.doc),
        py_module(record.ns),
    );
    for field in &record.fields {
        let rename = if py_name(&field.name) == field.ident {
            String::new()
        } else {
            format!("    #[pyo3(name = {:?})]\n", py_name(&field.name))
        };
        let _ = writeln!(
            out,
            "{}{rename}    pub {}: {},",
            doc_lines("    ", &field.doc),
            field.ident,
            field_store(&field.ty, field.absent)
        );
    }
    out.push_str("}\n\n");
    let required: Vec<_> = record
        .fields
        .iter()
        .filter(|field| field.absent == FieldAbsent::Required)
        .collect();
    let mut signature = Vec::new();
    let mut declared = Vec::new();
    for field in &required {
        let id = param_ident(&field.name);
        signature.push(id.clone());
        declared.push(format!(", {id}: {}", py_in(&field.ty)));
    }
    let optional: Vec<_> = record
        .fields
        .iter()
        .filter(|field| field.absent != FieldAbsent::Required)
        .collect();
    if !optional.is_empty() {
        signature.push("*".to_owned());
    }
    let mut sets = String::new();
    for field in &optional {
        let id = param_ident(&field.name);
        signature.push(format!("{id} = None"));
        declared.push(format!(", {id}: Option<{}>", py_in(&field.ty)));
        let value = if field.absent == FieldAbsent::None {
            "Some(value)"
        } else {
            "value"
        };
        let _ = writeln!(
            sets,
            "        if let Some(value) = {id} {{\n            this.{} = {value};\n        }}",
            field.ident
        );
    }
    let start = if required.is_empty() {
        format!("<{sdk} as ::std::default::Default>::default()")
    } else {
        let args: Vec<String> = required
            .iter()
            .map(|field| {
                format!(
                    "crate::glue::Glue::to_rust(&{}, py)?",
                    param_ident(&field.name)
                )
            })
            .collect();
        format!("{sdk}::new({})", args.join(", "))
    };
    let reads: Vec<String> = record
        .fields
        .iter()
        .map(|field| {
            format!(
                "            {}: <{} as crate::glue::Glue>::from_rust(py, value.{})?,",
                field.ident,
                field_store(&field.ty, field.absent),
                field.ident
            )
        })
        .collect();
    let writes: Vec<String> = record
        .fields
        .iter()
        .map(|field| {
            format!(
                "            {}: crate::glue::Glue::to_rust(&self.{}, py)?,",
                field.ident, field.ident
            )
        })
        .collect();
    let _ = write!(
        out,
        "#[pymethods]\nimpl {name} {{\n    #[new]\n    #[pyo3(signature = ({}))]\n    fn new(py: Python<'_>{}) -> PyResult<{name}> {{\n        let mut this = {name}::of(py, {start})?;\n{sets}        Ok(this)\n    }}\n}}\n\nimpl {name} {{\n    /// The value `value` holds, as Python objects.\n    pub(crate) fn of(py: Python<'_>, value: {sdk}) -> PyResult<{name}> {{\n        Ok({name} {{\n{}\n        }})\n    }}\n\n    /// The Rust value this holds.\n    pub(crate) fn to_sdk(&self, py: Python<'_>) -> PyResult<{sdk}> {{\n        Ok({sdk} {{\n{}\n        }})\n    }}\n}}\n\nimpl crate::glue::Glue for ::pyo3::Py<{name}> {{\n    type Rust = {sdk};\n\n    fn to_rust(&self, py: Python<'_>) -> PyResult<{sdk}> {{\n        self.borrow(py).to_sdk(py)\n    }}\n\n    fn from_rust(py: Python<'_>, value: {sdk}) -> PyResult<::pyo3::Py<{name}>> {{\n        ::pyo3::Py::new(py, {name}::of(py, value)?)\n    }}\n}}\n\n",
        signature.join(", "),
        declared.concat(),
        reads.join("\n"),
        writes.join("\n"),
    );
}

/// The `INPUT_TYPE` or `OUTPUT_TYPE` of a union of classes.
fn union_hint(classes: &[String]) -> String {
    let hints: Vec<String> = classes
        .iter()
        .map(|class| format!("<{class} as ::pyo3::PyTypeInfo>::TYPE_HINT"))
        .collect();
    format!("::pyo3::type_hint_union!({})", hints.join(", "))
}

fn family_source(out: &mut String, family: &Family) {
    let sdk = format!("{}::{}", family.ns.sdk(), family.name);
    let name = &family.name;
    let classes: Vec<String> = family.variants.iter().map(|(_, class, _)| class.clone()).collect();
    let hint = union_hint(&classes);
    let checks: Vec<String> = classes
        .iter()
        .map(|class| format!("obj.is_instance_of::<{class}>()"))
        .collect();
    let to: Vec<String> = family
        .variants
        .iter()
        .map(|(member, class, _)| {
            format!(
                "        if let Ok(value) = held.cast::<{class}>() {{\n            return Ok({sdk}::{member}(value.borrow().to_sdk(py)?));\n        }}"
            )
        })
        .collect();
    let from: Vec<String> = family
        .variants
        .iter()
        .map(|(member, class, _)| {
            format!(
                "            {sdk}::{member}(value) => ::pyo3::Py::new(py, {class}::of(py, value)?)?.into_any(),"
            )
        })
        .collect();
    let _ = write!(
        out,
        r#"{doc}/// Any variant: {variants}.
pub struct {name}(pub ::pyo3::Py<::pyo3::PyAny>);

impl<'a, 'py> ::pyo3::FromPyObject<'a, 'py> for {name} {{
    type Error = ::pyo3::PyErr;
    const INPUT_TYPE: ::pyo3::inspect::PyStaticExpr = {hint};

    fn extract(obj: ::pyo3::Borrowed<'a, 'py, ::pyo3::PyAny>) -> PyResult<{name}> {{
        if {checks} {{
            Ok({name}(obj.to_owned().unbind()))
        }} else {{
            Err(::pyo3::exceptions::PyTypeError::new_err(format!("expected one of {variants}, got {{}}", crate::glue::type_name(&obj))))
        }}
    }}
}}

impl<'py> ::pyo3::IntoPyObject<'py> for &{name} {{
    type Target = ::pyo3::PyAny;
    type Output = ::pyo3::Bound<'py, ::pyo3::PyAny>;
    type Error = ::std::convert::Infallible;
    const OUTPUT_TYPE: ::pyo3::inspect::PyStaticExpr = {hint};

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {{
        Ok(self.0.bind(py).clone())
    }}
}}

impl<'py> ::pyo3::IntoPyObject<'py> for {name} {{
    type Target = ::pyo3::PyAny;
    type Output = ::pyo3::Bound<'py, ::pyo3::PyAny>;
    type Error = ::std::convert::Infallible;
    const OUTPUT_TYPE: ::pyo3::inspect::PyStaticExpr = {hint};

    fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {{
        Ok(self.0.into_bound(py))
    }}
}}

impl crate::glue::Glue for {name} {{
    type Rust = {sdk};

    fn to_rust(&self, py: Python<'_>) -> PyResult<{sdk}> {{
        let held = self.0.bind(py);
{to}
        Err(::pyo3::exceptions::PyTypeError::new_err("not a variant of `{name}`"))
    }}

    fn from_rust(py: Python<'_>, value: {sdk}) -> PyResult<{name}> {{
        Ok({name}(match value {{
{from}
        }}))
    }}
}}

"#,
        doc = doc_lines("", &family.doc),
        variants = classes.join(", "),
        checks = checks.join(" || "),
        to = to.join("\n"),
        from = from.join("\n"),
    );
}

/// The parameter type of a class that others extend: it takes the class or any class that extends it.
fn arg_source(out: &mut String, class: &Class, derived: &[super::glue::Derived]) {
    let name = &class.name;
    let sdk = format!("{}::{}", class.ns.sdk(), name);
    let mut classes = vec![name.clone()];
    classes.extend(derived.iter().map(|other| other.name.clone()));
    let hint = union_hint(&classes);
    let tries: Vec<String> = derived
        .iter()
        .map(|other| {
            format!(
                "        if let Ok(value) = obj.cast::<{}>() {{\n            return Ok({name}Arg(value.borrow().0.{}().map_err(crate::glue::err)?));\n        }}",
                other.name, other.as_base
            )
        })
        .collect();
    let _ = write!(
        out,
        r#"/// A `{name}`, or an object of a class that extends it, held as a `{name}`.
pub struct {name}Arg(pub {sdk});

impl<'a, 'py> ::pyo3::FromPyObject<'a, 'py> for {name}Arg {{
    type Error = ::pyo3::PyErr;
    const INPUT_TYPE: ::pyo3::inspect::PyStaticExpr = {hint};

    fn extract(obj: ::pyo3::Borrowed<'a, 'py, ::pyo3::PyAny>) -> PyResult<{name}Arg> {{
        if let Ok(value) = obj.cast::<{name}>() {{
            return Ok({name}Arg(value.borrow().0.clone()));
        }}
{tries}
        Err(::pyo3::exceptions::PyTypeError::new_err(format!("expected a `{name}` or a class that extends it, got {{}}", crate::glue::type_name(&obj))))
    }}
}}

impl<'py> ::pyo3::IntoPyObject<'py> for &{name}Arg {{
    type Target = {name};
    type Output = ::pyo3::Bound<'py, {name}>;
    type Error = ::pyo3::PyErr;
    const OUTPUT_TYPE: ::pyo3::inspect::PyStaticExpr = <{name} as ::pyo3::PyTypeInfo>::TYPE_HINT;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Self::Output> {{
        ::pyo3::Bound::new(py, {name}(self.0.clone()))
    }}
}}

impl crate::glue::Glue for {name}Arg {{
    type Rust = {sdk};

    fn to_rust(&self, _: Python<'_>) -> PyResult<{sdk}> {{
        Ok(self.0.clone())
    }}

    fn from_rust(_: Python<'_>, value: {sdk}) -> PyResult<{name}Arg> {{
        Ok({name}Arg(value))
    }}
}}

"#,
        tries = tries.join("\n"),
    );
}

fn ctor_source(out: &mut String, class: &Class) {
    let Some(ctor) = &class.ctor else {
        return;
    };
    let sdk = format!("{}::{}", class.ns.sdk(), class.name);
    let stem = class.ns.stem();
    if ctor.ident == "get" {
        let _ = write!(
            out,
            "    /// The service, for the running generation.\n    #[staticmethod]\n    fn get() -> PyResult<{name}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n        Ok({name}({sdk}::get(&glue_objects).map_err(crate::glue::err)?))\n    }}\n\n",
            name = class.name
        );
        return;
    }
    let mut signature = Vec::new();
    let mut declared = String::new();
    let mut converts = String::new();
    let mut args = Vec::new();
    for slot in &ctor.positional {
        let id = param_ident(&slot.name);
        signature.push(id.clone());
        let _ = write!(declared, ", {id}: {}", slot_in(slot));
        converts.push_str(&convert(slot, &id));
        args.push(pass(slot, &id, true));
    }
    let call = match &ctor.options {
        Some((options, fields)) => {
            signature.push("*".to_owned());
            let mut inits = Vec::new();
            for field in fields {
                let id = param_ident(&public_name(&field.name));
                signature.push(format!("{id} = None"));
                let _ = write!(declared, ", {id}: Option<{}>", py_in(&field.ty));
                match &field.ty {
                    Ty::Callback(shape) => inits.push(format!(
                        "{}: match {id} {{ Some(run) => {{ let f = run.0; Some(Box::new({})) }} None => None }}",
                        field.name,
                        closure(shape, None)
                    )),
                    _ => inits.push(format!(
                        "{}: crate::glue::Glue::to_rust(&{id}, py)?",
                        field.name
                    )),
                }
            }
            args.push(format!("{}::{options} {{ {} }}", class.ns.sdk(), inits.join(", ")));
            format!("{sdk}::new_with(&glue_objects, {})", args.join(", "))
        }
        None => {
            let args = args.iter().map(|arg| format!(", {arg}")).collect::<String>();
            format!("{sdk}::new(&glue_objects{args})")
        }
    };
    let _ = write!(
        out,
        "    /// Makes the object.\n    #[new]\n    #[pyo3(signature = ({}))]\n    fn new(py: Python<'_>{declared}) -> PyResult<{name}> {{\n        let _ = py;\n        let glue_objects = crate::glue::objects_{stem}()?;\n{converts}        Ok({name}({call}.map_err(crate::glue::err)?))\n    }}\n\n",
        signature.join(", "),
        name = class.name,
    );
}

fn handler_source(handler: &Handler) -> String {
    let method = py_name(&public_name(&handler.field));
    let closure = closure(&handler.shape, Some(&method));
    if handler.required {
        format!(
            "            {}: {{ let f = obj.clone_ref(py); Box::new({closure}) }},\n",
            handler.field
        )
    } else {
        format!(
            "            {}: if obj.bind(py).hasattr({method:?})? {{ let f = obj.clone_ref(py); Some(Box::new({closure})) }} else {{ None }},\n",
            handler.field
        )
    }
}

fn class_source(out: &mut String, class: &Class, derived: &[super::glue::Derived]) {
    let name = &class.name;
    let sdk = format!("{}::{}", class.ns.sdk(), name);
    out.push_str(&doc_lines("", &class.doc));
    match class.kind {
        ClassKind::Static => {
            let _ = write!(
                out,
                "#[pyclass(unsendable, frozen, name = {name:?}, module = {:?})]\npub struct {name};\n\n",
                py_module(class.ns)
            );
        }
        _ => {
            let _ = write!(
                out,
                "#[pyclass(unsendable, frozen, eq, hash, from_py_object, name = {name:?}, module = {:?})]\n#[derive(Clone, PartialEq, Eq, Hash)]\npub struct {name}(pub {sdk});\n\n",
                py_module(class.ns)
            );
            let _ = write!(
                out,
                "impl crate::glue::Glue for {name} {{\n    type Rust = {sdk};\n\n    fn to_rust(&self, _: Python<'_>) -> PyResult<{sdk}> {{\n        Ok(self.0.clone())\n    }}\n\n    fn from_rust(_: Python<'_>, value: {sdk}) -> PyResult<{name}> {{\n        Ok({name}(value))\n    }}\n}}\n\n"
            );
        }
    }
    if !derived.is_empty() {
        arg_source(out, class, derived);
    }
    let _ = write!(out, "#[pymethods]\nimpl {name} {{\n");
    ctor_source(out, class);
    if let ClassKind::Interface(handlers) = &class.kind {
        let mut checks = String::new();
        for handler in handlers.iter().filter(|handler| handler.required) {
            let method = py_name(&public_name(&handler.field));
            let _ = write!(
                checks,
                "        if !obj.bind(py).hasattr({method:?})? {{\n            return Err(::pyo3::exceptions::PyTypeError::new_err(\"a `{name}` needs the method `{method}`\"));\n        }}\n"
            );
        }
        let fields: String = handlers
            .iter()
            .map(handler_source)
            .collect();
        let _ = write!(
            out,
            "    /// Makes the object the library calls the methods of `obj` through: each method of the interface that `obj` has, with the\n    /// root first. A method `obj` lacks is left to the library's own default, and one every `{name}` needs is refused here.\n    #[staticmethod]\n    fn implement(py: Python<'_>, obj: ::pyo3::Py<::pyo3::PyAny>) -> PyResult<{name}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n{checks}        let handlers = {sdk}Handlers {{\n{fields}        }};\n        Ok({name}(handlers.implement(&glue_objects).map_err(crate::glue::err)?))\n    }}\n\n",
            stem = class.ns.stem(),
        );
    }
    for item in &class.items {
        item_source(out, class, item, &Call::Own);
    }
    for base in &class.bases {
        let _ = write!(
            out,
            "    /// This object as a `{base_name}`, to pass where a `{base_name}` is taken.\n    fn {as_base}(&self) -> PyResult<{base_name}> {{\n        Ok({base_name}(self.0.{as_base}().map_err(crate::glue::err)?))\n    }}\n\n",
            base_name = base.name,
            as_base = base.as_base,
        );
    }
    if class.downcast {
        let mut held = vec![name.clone()];
        held.extend(class.bases.iter().map(|base| base.name.clone()));
        let tries: String = class
            .bases
            .iter()
            .map(|base| {
                format!(
                    "        if let Ok(held) = value.cast::<{}>() {{\n            return Ok({sdk}::downcast(&glue_objects, &held.borrow().0).map_err(crate::glue::err)?.map({name}));\n        }}\n",
                    base.name
                )
            })
            .collect();
        let _ = write!(
            out,
            "    /// `value` as a `{name}`, when the object it holds is of that class or of one that extends it, and `None` when it is of another.\n    #[staticmethod]\n    #[pyo3(signature = (value: {:?}))]\n    fn downcast(value: &::pyo3::Bound<'_, ::pyo3::PyAny>) -> PyResult<Option<{name}>> {{\n        if let Ok(held) = value.cast::<{name}>() {{\n            return Ok(Some(held.borrow().clone()));\n        }}\n        let glue_objects = crate::glue::objects_{stem}()?;\n{tries}        let _ = &glue_objects;\n        Err(::pyo3::exceptions::PyTypeError::new_err(format!(\"`{name}.downcast` takes a `{}`, got {{}}\", crate::glue::type_name(value))))\n    }}\n\n",
            held.join(" | "),
            held.join("`, `"),
            stem = class.ns.stem(),
        );
    }
    out.push_str("}\n\n");
}

fn augment_source(out: &mut String, augment: &Augment, model: &Class) {
    let _ = write!(out, "#[pymethods]\nimpl crate::model::{} {{\n", augment.target);
    let call = Call::Trait {
        class: &augment.target,
        trait_path: &augment.trait_path,
    };
    for item in &augment.items {
        item_source(out, model, item, &call);
    }
    out.push_str("}\n\n");
}

fn render_space(space: &Space) -> Result<String, String> {
    let mut out = String::from(
        "// The Python classes of one namespace over the typed Rust API. See `gnoblin-sdkgen`'s `object_pyo3` for what each kind of class becomes.\n\nuse ::pyo3::prelude::*;\nuse ::pyo3::type_hint_union;\n\n",
    );
    for declared in &space.enums {
        enum_source(&mut out, declared);
    }
    for record in &space.records {
        record_source(&mut out, record);
    }
    for family in &space.families {
        family_source(&mut out, family);
    }
    for class in &space.classes {
        let derived = derived_of(space, class);
        class_source(&mut out, class, &derived);
    }
    for augment in &space.augments {
        // An augment's members are written as members of the core class; the class it stands in for only names where a member is.
        let model = Class {
            ns: Ns::Model,
            name: augment.target.clone(),
            doc: String::new(),
            kind: ClassKind::Handle,
            ctor: None,
            items: Vec::new(),
            bases: Vec::new(),
            downcast: false,
        };
        augment_source(&mut out, augment, &model);
    }
    Ok(out)
}

/// The classes of the namespace that extend `class`, as the types that name it know them.
fn derived_of(space: &Space, class: &Class) -> Vec<super::glue::Derived> {
    space
        .classes
        .iter()
        .filter(|other| other.bases.iter().any(|base| base.name == class.name))
        .map(|other| super::glue::Derived {
            name: other.name.clone(),
            as_base: other
                .bases
                .iter()
                .find(|base| base.name == class.name)
                .map(|base| base.as_base.clone())
                .unwrap_or_default(),
        })
        .collect()
}

/// The names a namespace's module exports: its enums, records and classes.
fn exports(space: &Space) -> Vec<String> {
    let mut names: Vec<String> = space
        .enums
        .iter()
        .map(|declared| declared.name.clone())
        .chain(space.records.iter().map(|record| record.name.clone()))
        .chain(space.classes.iter().map(|class| class.name.clone()))
        .collect();
    names.sort();
    names
}

fn render_module(spaces: &[Space]) -> String {
    let mut out = String::from(
        "// The Python module `gnoblin` and its submodules. `gnoblin_module! { items }` declares it with the items the crate adds by hand.\n\n#[allow(unused_macros)]\nmacro_rules! gnoblin_module {\n    ($($extra:item)*) => {\n        /// Gnoblin plugins in Python: the core classes at the root, the desktop library in `std` and the desktop services in\n        /// `services`.\n        #[::pyo3::pymodule]\n        pub mod gnoblin {\n",
    );
    for space in spaces {
        let names = exports(space);
        match space.ns {
            Ns::Model => {
                let _ = writeln!(
                    out,
                    "            #[pymodule_export]\n            use crate::model::{{{}}};",
                    names.join(", ")
                );
            }
            Ns::Std | Ns::Services => {
                let (module, python, doc) = match space.ns {
                    Ns::Std => (
                        "std_lib",
                        "std",
                        "The desktop library: workspaces, layouts, styles, the scene and the policies.",
                    ),
                    _ => (
                        "services",
                        "services",
                        "The desktop services: the battery, audio, media players, notifications and the rest.",
                    ),
                };
                let _ = writeln!(
                    out,
                    "\n            /// {doc}\n            #[::pyo3::pymodule(name = {python:?})]\n            pub mod {module} {{\n                #[pymodule_export]\n                use crate::{module}::{{{}}};\n            }}",
                    names.join(", ")
                );
            }
        }
    }
    out.push_str("\n            $($extra)*\n        }\n    };\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_python_keyword_gets_an_underscore() {
        assert_eq!(py_name("from"), "from_");
        assert_eq!(py_name("name"), "name");
        assert_eq!(param_ident("raise"), "raise_");
        assert_eq!(param_ident("in"), "in_");
        assert_eq!(param_ident("value"), "value_");
    }

    #[test]
    fn every_namespace_renders_and_the_module_lists_its_classes() {
        let spec = SdkSpec::load(&crate::workspace_root()).expect("the spec loads");
        let files = ObjectPyo3Target.generate(&spec).expect("the target renders");
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "rust-pyo3/model.rs",
                "rust-pyo3/std.rs",
                "rust-pyo3/services.rs",
                "rust-pyo3/module.rs"
            ]
        );
        let std = &files[1].text;
        assert!(std.contains("pub struct Workspace(pub ::gnoblin::std::objects::Workspace);"), "{std}");
        assert!(std.contains("impl crate::model::Client {"), "an augment is a member of the core class");
        let module = &files[3].text;
        assert!(module.contains("#[::pyo3::pymodule(name = \"std\")]"), "{module}");
        assert!(module.contains("Workspace"), "{module}");
    }
}
