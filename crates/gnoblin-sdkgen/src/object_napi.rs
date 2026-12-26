//! Target `object-napi`: the Node classes of each namespace (napi-rs), over the typed Rust API that `object-api` writes.
//!
//! It writes `rust-napi/{model,std,services}.rs`, which `crates/gnoblin-node` includes as the modules `model`, `std_lib` and
//! `services`. napi-rs registers every class, object and enum itself, under the namespace `std` or `services` for those of the two
//! libraries, and `napi build` writes `index.d.ts` from the same declarations. What each kind of class becomes is in `DESIGN.md` ("The
//! Python and Node classes"); the conversions a member uses are the crate's `glue::Glue` trait, implemented here for every generated
//! type.
//!
//! napi-rs types a declaration from its Rust type, so a parameter whose Rust type it cannot read (a closure, a value of any kind, a class
//! or any class that extends it) carries its TypeScript type as an attribute.

use std::fmt::Write as _;

use super::glue::{
    Augment, Class, ClassKind, Ctor, Enum, Family, FieldAbsent, Handler, Item, Named, Ns, Record, Shape, Slot, Space,
    Ty, doc_lines, earlier_classes, lower, pass, public_name,
};
use super::text::{pascal, rust_ident};
use super::{Comment, File, SdkSpec, Target};

/// Writes the Node classes.
pub struct ObjectNapiTarget;

impl Target for ObjectNapiTarget {
    fn name(&self) -> &'static str {
        "object-napi"
    }

    fn generate(&self, spec: &SdkSpec) -> Result<Vec<File>, String> {
        let spaces = lower(spec)?;
        let names = Names::of(&spaces);
        let mut files = Vec::new();
        for space in &spaces {
            files.push(File {
                path: format!("rust-napi/{}.rs", space.ns.stem()),
                comment: Some(Comment::Slashes),
                text: render_space(space, &names),
            });
        }
        Ok(files)
    }
}

/// The JavaScript names of the classes: napi-rs keys a class by its name alone, so a class whose name an earlier namespace's class
/// has is named with its namespace (`StdClientCollection`).
struct Names {
    taken: Vec<(Ns, Vec<String>)>,
}

impl Names {
    fn of(spaces: &[Space]) -> Names {
        Names {
            taken: spaces
                .iter()
                .map(|space| (space.ns, earlier_classes(spaces, space.ns)))
                .collect(),
        }
    }

    /// The name of the class `name` of `ns` in JavaScript and in the binding crate.
    fn class(&self, ns: Ns, name: &str) -> String {
        let taken = self
            .taken
            .iter()
            .find(|(space, _)| *space == ns)
            .is_some_and(|(_, names)| names.iter().any(|other| other == name));
        if taken {
            format!("{}{name}", pascal(ns.stem()))
        } else {
            name.to_owned()
        }
    }
}

/// `on_name_changed` as `onNameChanged`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = !out.is_empty();
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// The namespace attribute of a declaration of `ns`, with a leading comma, or nothing for the core's.
fn namespace(ns: Ns) -> &'static str {
    match ns {
        Ns::Model => "",
        Ns::Std => ", namespace = \"std\"",
        Ns::Services => ", namespace = \"services\"",
    }
}

/// The attribute of a class or of its members' block in `ns`. Every item-level attribute names napi-rs by its full path: rustc resolves
/// it at once and expands the items in the order they are written, which napi-rs needs (a class before its members' block). Through
/// an import of the included file, it would wait for the import and expand them last first.
fn class_attr(ns: Ns) -> String {
    match ns {
        Ns::Model => "#[::napi_derive::napi]".to_owned(),
        ns => format!("#[::napi_derive::napi({})]", &namespace(ns)[2..]),
    }
}

/// The Rust type of a value the library hands out.
fn js_out(ty: &Ty, names: &Names) -> String {
    match ty {
        Ty::Bool => "bool".to_owned(),
        Ty::Int => "i64".to_owned(),
        Ty::Uint => "crate::glue::Uint".to_owned(),
        Ty::Double => "f64".to_owned(),
        Ty::Text => "String".to_owned(),
        Ty::Bytes => "::napi::bindgen_prelude::Buffer".to_owned(),
        Ty::Any => "crate::glue::Any".to_owned(),
        Ty::Enum(named) | Ty::Record(named) | Ty::Family(named) => format!("{}::{}", named.ns.module(), named.name),
        Ty::Handle(named) => format!("{}::{}", named.ns.module(), names.class(named.ns, &named.name)),
        Ty::List(inner) => format!("Vec<{}>", js_out(inner, names)),
        Ty::Callback(shape) => function_ref(shape, names),
    }
}

/// The Rust type of a value given to the library. A class that others extend takes any of them.
fn js_in(ty: &Ty, names: &Names) -> String {
    match ty {
        Ty::Handle(named) if !named.derived.is_empty() => {
            format!("{}::{}Arg", named.ns.module(), names.class(named.ns, &named.name))
        }
        Ty::List(inner) => format!("Vec<{}>", js_in(inner, names)),
        other => js_out(other, names),
    }
}

/// The reference to the JavaScript function a closure of `shape` calls.
fn function_ref(shape: &Shape, names: &Names) -> String {
    let mut args = vec!["crate::model::Gnoblin".to_owned()];
    args.extend(shape.params.iter().map(|slot| slot_out(slot, names)));
    let args = if args.len() == 1 {
        args.remove(0)
    } else {
        format!("::napi::bindgen_prelude::FnArgs<({})>", args.join(", "))
    };
    let returns = match &shape.returns {
        Some(ty) if shape.answers => js_in(ty, names),
        _ => "()".to_owned(),
    };
    format!("::napi::bindgen_prelude::FunctionRef<{args}, {returns}>")
}

fn slot_in(slot: &Slot, names: &Names) -> String {
    if slot.optional {
        format!("Option<{}>", js_in(&slot.ty, names))
    } else {
        js_in(&slot.ty, names)
    }
}

fn slot_out(slot: &Slot, names: &Names) -> String {
    if slot.optional {
        format!("Option<{}>", js_out(&slot.ty, names))
    } else {
        js_out(&slot.ty, names)
    }
}

/// The TypeScript name of a type of `named.ns`, seen from a declaration of `here`.
fn ts_named(named: &Named, js_name: &str, here: Ns) -> String {
    if named.ns == here || named.ns == Ns::Model {
        js_name.to_owned()
    } else {
        format!("{}.{js_name}", named.ns.stem())
    }
}

/// The TypeScript type of `ty`, seen from a declaration of `here`. `input` when the value is given to the library, so a class that
/// others extend is any of them.
fn ts(ty: &Ty, here: Ns, input: bool, names: &Names) -> String {
    match ty {
        Ty::Bool => "boolean".to_owned(),
        Ty::Int | Ty::Uint | Ty::Double => "number".to_owned(),
        Ty::Text => "string".to_owned(),
        Ty::Bytes => "Buffer".to_owned(),
        Ty::Any => "unknown".to_owned(),
        Ty::Enum(named) | Ty::Record(named) | Ty::Family(named) => ts_named(named, &named.name, here),
        Ty::Handle(named) => {
            let mut classes = vec![ts_named(named, &names.class(named.ns, &named.name), here)];
            if input {
                classes.extend(
                    named
                        .derived
                        .iter()
                        .map(|other| ts_named(named, &names.class(named.ns, &other.name), here)),
                );
            }
            classes.join(" | ")
        }
        Ty::List(inner) => format!("Array<{}>", ts(inner, here, input, names)),
        Ty::Callback(shape) => {
            let mut params = vec!["g: Gnoblin".to_owned()];
            for slot in &shape.params {
                params.push(format!("{}: {}", camel(&slot.name), ts_slot(slot, here, false, names)));
            }
            let returns = match &shape.returns {
                Some(ty) if shape.answers => ts(ty, here, true, names),
                _ => "void".to_owned(),
            };
            format!("({}) => {returns}", params.join(", "))
        }
    }
}

fn ts_slot(slot: &Slot, here: Ns, input: bool, names: &Names) -> String {
    let ty = ts(&slot.ty, here, input, names);
    if slot.optional {
        format!("{ty} | undefined | null")
    } else {
        ty
    }
}

/// Whether napi-rs cannot read the TypeScript type of `ty` from its Rust type.
fn needs_ts(ty: &Ty, input: bool) -> bool {
    match ty {
        Ty::Uint | Ty::Any | Ty::Callback(_) => true,
        Ty::Handle(named) => input && !named.derived.is_empty(),
        Ty::List(inner) => needs_ts(inner, input),
        _ => false,
    }
}

/// The attribute of a parameter whose TypeScript type napi-rs cannot read, or nothing.
fn ts_arg(slot: &Slot, here: Ns, names: &Names) -> String {
    if needs_ts(&slot.ty, true) {
        format!("#[napi(ts_arg_type = {:?})] ", ts_slot(slot, here, true, names))
    } else {
        String::new()
    }
}

/// A Rust identifier for a parameter of a generated function, kept off the names the function uses itself.
fn param_ident(name: &str) -> String {
    let ident = rust_ident(name);
    match ident.as_str() {
        "env" | "glue_objects" | "glue_out" | "value" | "run" | "timing" | "obj" => format!("{ident}_"),
        _ => ident,
    }
}

/// The closure the Rust API takes for `shape`, which calls the JavaScript function `f` (or the method `method` of the object `f`).
fn closure(shape: &Shape, method: Option<&str>, names: &Names) -> String {
    let mut params = vec!["glue_root: &::gnoblin::objects::Gnoblin".to_owned()];
    let mut args = vec!["crate::model::Gnoblin { inner: glue_root.clone() }".to_owned()];
    for (index, slot) in shape.params.iter().enumerate() {
        params.push(format!("a{index}: {}", slot.rust()));
        args.push(format!(
            "<{} as crate::glue::Glue>::from_rust(a{index})?",
            slot_out(slot, names)
        ));
    }
    let args = if args.len() == 1 {
        args.remove(0)
    } else {
        format!("::napi::bindgen_prelude::FnArgs::from(({}))", args.join(", "))
    };
    let call = match method {
        Some(name) => format!("crate::glue::call_method(&f, {name:?}, || Ok({args})"),
        None => format!("crate::glue::call(&f, || Ok({args})"),
    };
    if !shape.answers {
        return format!(
            "move |{}| {{ crate::glue::report({call}, |_: ()| Ok(()))) }}",
            params.join(", ")
        );
    }
    let (returns, answer) = match &shape.returns {
        Some(ty) => (
            ty.rust(),
            format!("|answer: {}| crate::glue::Glue::to_rust(&answer)", js_in(ty, names)),
        ),
        None => ("()".to_owned(), "|_: ()| Ok(())".to_owned()),
    };
    format!(
        "move |{}| -> ::gnoblin::Result<{returns}> {{ {call}, {answer}) }}",
        params.join(", ")
    )
}

/// The statement that converts the parameter `slot` (named `ident`) to the value the Rust member takes.
fn convert(slot: &Slot, ident: &str, names: &Names) -> String {
    match &slot.ty {
        Ty::Callback(shape) if slot.optional => format!(
            "        let {ident} = match {ident} {{ Some(f) => Some({}), None => None }};\n",
            closure(shape, None, names)
        ),
        Ty::Callback(shape) => format!(
            "        let {ident} = {{ let f = {ident}; {} }};\n",
            closure(shape, None, names)
        ),
        _ => format!("        let {ident} = crate::glue::Glue::to_rust(&{ident})?;\n"),
    }
}

enum Call<'a> {
    Own,
    Trait { class: &'a str, trait_path: &'a str },
}

impl Call<'_> {
    fn expr(&self, ident: &str, args: &str) -> String {
        match self {
            Call::Own => format!("self.inner.{ident}({args})"),
            Call::Trait { class, trait_path } => {
                let args = if args.is_empty() {
                    "&self.inner".to_owned()
                } else {
                    format!("&self.inner, {args}")
                };
                format!("<::gnoblin::objects::{class} as {trait_path}>::{ident}({args})")
            }
        }
    }
}

/// The `#[napi]` attribute of a member: its JavaScript name and, when napi-rs cannot read it, the TypeScript type of its result.
fn napi_attr(name: &str, returns: Option<String>) -> String {
    match returns {
        Some(ts) => format!("    #[napi(js_name = {:?}, ts_return_type = {ts:?})]\n", camel(name)),
        None => format!("    #[napi(js_name = {:?})]\n", camel(name)),
    }
}

fn item_source(out: &mut String, class: &Class, here: Ns, item: &Item, call: &Call<'_>, names: &Names) {
    match item {
        Item::Get { ident, ty, absent, doc } => {
            let returns = if *absent {
                format!("Option<{}>", js_out(ty, names))
            } else {
                js_out(ty, names)
            };
            let ts_return = needs_ts(ty, false).then(|| {
                let ts = ts(ty, here, false, names);
                if *absent { format!("{ts} | null") } else { ts }
            });
            let _ = write!(
                out,
                "{}{}    pub fn {}(&self) -> ::napi::Result<{returns}> {{\n        let glue_out = {}.map_err(crate::glue::err)?;\n        crate::glue::Glue::from_rust(glue_out)\n    }}\n\n",
                doc_lines("    ", doc),
                napi_attr(&item.name(), ts_return),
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
                "{}{}    pub fn {ident}(&self, {}value: {}) -> ::napi::Result<()> {{\n{}        {}.map_err(crate::glue::err)\n    }}\n\n",
                doc_lines("    ", doc),
                napi_attr(&item.name(), None),
                ts_arg(&slot, here, names),
                js_in(ty, names),
                convert(&slot, "value", names),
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
                "{}{}    pub fn {ident}(&self, {}value: {}, timing: crate::glue::Timing) -> ::napi::Result<()> {{\n{}        {}.map_err(crate::glue::err)\n    }}\n\n",
                doc_lines("    ", doc),
                napi_attr(&item.name(), None),
                ts_arg(&slot, here, names),
                js_in(ty, names),
                convert(&slot, "value", names),
                call.expr(ident, &args),
            );
        }
        Item::SetCallback { ident, shape, doc } => {
            let slot = Slot {
                name: "run".to_owned(),
                ty: Ty::Callback(Box::new(shape.clone())),
                optional: false,
            };
            let _ = write!(
                out,
                "{}{}    pub fn {ident}(&self, {}run: {}) -> ::napi::Result<()> {{\n        let f = run;\n        {}.map_err(crate::glue::err)\n    }}\n\n",
                doc_lines("    ", doc),
                napi_attr(&item.name(), None),
                ts_arg(&slot, here, names),
                function_ref(shape, names),
                call.expr(ident, &closure(shape, None, names)),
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
            listener_source(out, here, item, ident, &shape, doc, call, names);
        }
        Item::Signal { ident, fields, doc } => {
            let shape = Shape {
                params: fields.clone(),
                returns: None,
                answers: false,
            };
            listener_source(out, here, item, ident, &shape, doc, call, names);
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
            let mut declared = Vec::new();
            let mut converts = String::new();
            let mut args = Vec::new();
            for slot in params {
                let id = param_ident(&slot.name);
                declared.push(format!("{}{id}: {}", ts_arg(slot, here, names), slot_in(slot, names)));
                converts.push_str(&convert(slot, &id, names));
                args.push(pass(slot, &id, false));
            }
            let result = match returns {
                Some(ty) if *optional_return => format!("Option<{}>", js_out(ty, names)),
                Some(ty) => js_out(ty, names),
                None => "()".to_owned(),
            };
            let ts_return = returns.as_ref().filter(|ty| needs_ts(ty, false)).map(|ty| {
                let ts = ts(ty, here, false, names);
                if *optional_return { format!("{ts} | null") } else { ts }
            });
            let fn_ident = rust_ident(name);
            if *function {
                let _ = write!(
                    out,
                    "{}{}    pub fn {fn_ident}({}) -> ::napi::Result<{result}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n{converts}        let glue_out = {sdk}::{class}::{ident}(&glue_objects{args}).map_err(crate::glue::err)?;\n        crate::glue::Glue::from_rust(glue_out)\n    }}\n\n",
                    doc_lines("    ", doc),
                    napi_attr(name, ts_return),
                    declared.join(", "),
                    stem = class.ns.stem(),
                    sdk = class.ns.sdk(),
                    class = class.name,
                    args = args.iter().map(|arg| format!(", {arg}")).collect::<String>(),
                );
            } else {
                let declared = declared.iter().map(|param| format!(", {param}")).collect::<String>();
                let _ = write!(
                    out,
                    "{}{}    pub fn {fn_ident}(&self{declared}) -> ::napi::Result<{result}> {{\n{converts}        let glue_out = {}.map_err(crate::glue::err)?;\n        crate::glue::Glue::from_rust(glue_out)\n    }}\n\n",
                    doc_lines("    ", doc),
                    napi_attr(name, ts_return),
                    call.expr(ident, &args.join(", ")),
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn listener_source(
    out: &mut String,
    here: Ns,
    item: &Item,
    ident: &str,
    shape: &Shape,
    doc: &str,
    call: &Call<'_>,
    names: &Names,
) {
    let slot = Slot {
        name: "run".to_owned(),
        ty: Ty::Callback(Box::new(shape.clone())),
        optional: false,
    };
    let _ = write!(
        out,
        "{}{}    pub fn {ident}(&self, {}run: {}) -> ::napi::Result<crate::glue::Listener> {{\n        let f = run;\n        let glue_out = {}.map_err(crate::glue::err)?;\n        Ok(crate::glue::Listener::new(glue_out))\n    }}\n\n",
        doc_lines("    ", doc),
        napi_attr(&item.name(), None),
        ts_arg(&slot, here, names),
        function_ref(shape, names),
        call.expr(ident, &closure(shape, None, names)),
    );
}

fn enum_source(out: &mut String, declared: &Enum) {
    let sdk = format!("{}::{}", declared.ns.sdk(), declared.name);
    let name = &declared.name;
    let _ = write!(
        out,
        "{}#[::napi_derive::napi(string_enum{})]\n#[derive(Clone, Copy, PartialEq, Eq)]\npub enum {name} {{\n",
        doc_lines("", &declared.doc),
        namespace(declared.ns),
    );
    for (variant, value, doc) in &declared.values {
        let _ = write!(
            out,
            "{}    #[napi(value = {value:?})]\n    {variant},\n",
            doc_lines("    ", doc)
        );
    }
    out.push_str("}\n\n");
    let to: Vec<String> = declared
        .values
        .iter()
        .map(|(variant, _, _)| format!("            {name}::{variant} => {sdk}::{variant},"))
        .collect();
    let from: Vec<String> = declared
        .values
        .iter()
        .map(|(variant, _, _)| format!("            {sdk}::{variant} => {name}::{variant},"))
        .collect();
    let _ = write!(
        out,
        "impl crate::glue::Glue for {name} {{\n    type Rust = {sdk};\n\n    fn to_rust(&self) -> crate::glue::JsResult<{sdk}> {{\n        Ok(match self {{\n{}\n        }})\n    }}\n\n    fn from_rust(value: {sdk}) -> crate::glue::JsResult<{name}> {{\n        Ok(match value {{\n{}\n        }})\n    }}\n}}\n\n",
        to.join("\n"),
        from.join("\n"),
    );
}

/// The Rust type a field of a record object keeps: one the library fills when it is left out is optional in JavaScript.
fn field_store(ty: &Ty, absent: FieldAbsent, names: &Names) -> String {
    if absent == FieldAbsent::Required {
        js_in(ty, names)
    } else {
        format!("Option<{}>", js_in(ty, names))
    }
}

fn record_source(out: &mut String, record: &Record, names: &Names) {
    let sdk = format!("{}::{}", record.ns.sdk(), record.name);
    let name = &record.name;
    let _ = write!(
        out,
        "{}#[::napi_derive::napi(object{})]\n#[derive(Clone)]\npub struct {name} {{\n",
        doc_lines("", &record.doc),
        namespace(record.ns),
    );
    for field in &record.fields {
        let ident = rust_ident(&field.name);
        let ts_type = needs_ts(&field.ty, true).then(|| {
            let ts = ts(&field.ty, record.ns, true, names);
            format!(", ts_type = {ts:?}")
        });
        let _ = write!(
            out,
            "{}    #[napi(js_name = {:?}{})]\n    pub {ident}: {},\n",
            doc_lines("    ", &field.doc),
            camel(&field.name),
            ts_type.unwrap_or_default(),
            field_store(&field.ty, field.absent, names)
        );
    }
    out.push_str("}\n\n");
    let required: Vec<_> = record
        .fields
        .iter()
        .filter(|field| field.absent == FieldAbsent::Required)
        .collect();
    let start = if required.is_empty() {
        format!("<{sdk} as ::std::default::Default>::default()")
    } else {
        let args: Vec<String> = required
            .iter()
            .map(|field| format!("crate::glue::Glue::to_rust(&self.{})?", rust_ident(&field.name)))
            .collect();
        format!("{sdk}::new({})", args.join(", "))
    };
    let mut sets = String::new();
    for field in record
        .fields
        .iter()
        .filter(|field| field.absent != FieldAbsent::Required)
    {
        let ident = rust_ident(&field.name);
        if field.absent == FieldAbsent::None {
            let _ = writeln!(
                sets,
                "        value.{} = crate::glue::Glue::to_rust(&self.{ident})?;",
                field.ident
            );
        } else {
            let _ = writeln!(
                sets,
                "        if let Some(given) = &self.{ident} {{\n            value.{} = crate::glue::Glue::to_rust(given)?;\n        }}",
                field.ident
            );
        }
    }
    let reads: Vec<String> = record
        .fields
        .iter()
        .map(|field| {
            let ident = rust_ident(&field.name);
            let store = js_in(&field.ty, names);
            match field.absent {
                FieldAbsent::Default => format!(
                    "            {ident}: Some(<{store} as crate::glue::Glue>::from_rust(value.{})?),",
                    field.ident
                ),
                FieldAbsent::None => format!(
                    "            {ident}: <Option<{store}> as crate::glue::Glue>::from_rust(value.{})?,",
                    field.ident
                ),
                FieldAbsent::Required => format!(
                    "            {ident}: <{store} as crate::glue::Glue>::from_rust(value.{})?,",
                    field.ident
                ),
            }
        })
        .collect();
    let _ = write!(
        out,
        "impl crate::glue::Glue for {name} {{\n    type Rust = {sdk};\n\n    #[allow(unused_mut)]\n    fn to_rust(&self) -> crate::glue::JsResult<{sdk}> {{\n        let mut value = {start};\n{sets}        Ok(value)\n    }}\n\n    fn from_rust(value: {sdk}) -> crate::glue::JsResult<{name}> {{\n        Ok({name} {{\n{}\n        }})\n    }}\n}}\n\n",
        reads.join("\n"),
    );
}

fn family_source(out: &mut String, family: &Family, records: &[Record], names: &Names) {
    let sdk = format!("{}::{}", family.ns.sdk(), family.name);
    let name = &family.name;
    let _ = write!(
        out,
        "{}#[::napi_derive::napi(discriminant = {:?}{})]\n#[derive(Clone)]\npub enum {name} {{\n",
        doc_lines("", &family.doc),
        super::text::snake(&family.tag),
        namespace(family.ns),
    );
    let mut to = Vec::new();
    let mut from = Vec::new();
    for (member, class, _) in &family.variants {
        let Some(record) = records.iter().find(|record| &record.name == class) else {
            continue;
        };
        let idents: Vec<String> = record.fields.iter().map(|field| rust_ident(&field.name)).collect();
        let _ = writeln!(out, "    {member} {{");
        for field in &record.fields {
            let _ = writeln!(
                out,
                "        #[napi(js_name = {:?})]\n        {}: {},",
                camel(&field.name),
                rust_ident(&field.name),
                field_store(&field.ty, field.absent, names)
            );
        }
        out.push_str("    },\n");
        let fields = idents.join(", ");
        let copies: Vec<String> = idents.iter().map(|ident| format!("{ident}: {ident}.clone()")).collect();
        to.push(format!(
            "            {name}::{member} {{ {fields} }} => {sdk}::{member}(crate::glue::Glue::to_rust(&{} {{ {} }})?),",
            class,
            copies.join(", ")
        ));
        let moves: Vec<String> = idents.iter().map(|ident| format!("{ident}: variant.{ident}")).collect();
        from.push(format!(
            "            {sdk}::{member}(value) => {{\n                let variant = <{class} as crate::glue::Glue>::from_rust(value)?;\n                {name}::{member} {{ {} }}\n            }}",
            moves.join(", ")
        ));
    }
    out.push_str("}\n\n");
    let _ = write!(
        out,
        "impl crate::glue::Glue for {name} {{\n    type Rust = {sdk};\n\n    fn to_rust(&self) -> crate::glue::JsResult<{sdk}> {{\n        Ok(match self {{\n{}\n        }})\n    }}\n\n    fn from_rust(value: {sdk}) -> crate::glue::JsResult<{name}> {{\n        Ok(match value {{\n{}\n        }})\n    }}\n}}\n\n",
        to.join("\n"),
        from.join("\n"),
    );
}

/// The parameter type of a class that others extend: it takes the class or any class that extends it.
fn arg_source(out: &mut String, class: &Class, derived: &[super::glue::Derived], names: &Names) {
    let js = names.class(class.ns, &class.name);
    let sdk = format!("{}::{}", class.ns.sdk(), class.name);
    let tries: Vec<String> = derived
        .iter()
        .map(|other| {
            format!(
                "        if let Some(held) = crate::glue::instance::<{}>(env, value) {{\n            return Ok({js}Arg(held.inner.{}().map_err(crate::glue::err)?));\n        }}",
                names.class(class.ns, &other.name),
                other.as_base
            )
        })
        .collect();
    let _ = write!(
        out,
        r#"/// A `{js}`, or an object of a class that extends it, held as a `{js}`.
#[derive(Clone)]
pub struct {js}Arg(pub {sdk});

impl ::napi::bindgen_prelude::TypeName for {js}Arg {{
    fn type_name() -> &'static str {{
        {js:?}
    }}

    fn value_type() -> ::napi::ValueType {{
        ::napi::ValueType::Object
    }}
}}

impl ::napi::bindgen_prelude::FromNapiValue for {js}Arg {{
    unsafe fn from_napi_value(env: ::napi::sys::napi_env, value: ::napi::sys::napi_value) -> ::napi::Result<{js}Arg> {{
        if let Some(held) = crate::glue::instance::<{js}>(env, value) {{
            return Ok({js}Arg(held.inner.clone()));
        }}
{tries}
        Err(::napi::Error::new(::napi::Status::InvalidArg, "expected a `{js}` or a class that extends it"))
    }}
}}

impl ::napi::bindgen_prelude::ToNapiValue for {js}Arg {{
    unsafe fn to_napi_value(env: ::napi::sys::napi_env, value: {js}Arg) -> ::napi::Result<::napi::sys::napi_value> {{
        // SAFETY: `env` is the environment napi-rs converts the value in, as for the class itself.
        unsafe {{ <{js} as ::napi::bindgen_prelude::ToNapiValue>::to_napi_value(env, {js} {{ inner: value.0 }}) }}
    }}
}}

impl crate::glue::Glue for {js}Arg {{
    type Rust = {sdk};

    fn to_rust(&self) -> crate::glue::JsResult<{sdk}> {{
        Ok(self.0.clone())
    }}

    fn from_rust(value: {sdk}) -> crate::glue::JsResult<{js}Arg> {{
        Ok({js}Arg(value))
    }}
}}

"#,
        tries = tries.join("\n"),
    );
}

fn ctor_source(out: &mut String, class: &Class, names: &Names) {
    let Some(ctor) = &class.ctor else {
        return;
    };
    let js = names.class(class.ns, &class.name);
    let sdk = format!("{}::{}", class.ns.sdk(), class.name);
    let stem = class.ns.stem();
    if ctor.ident == "get" {
        let _ = write!(
            out,
            "    /// The service, for the running generation.\n    #[napi(factory)]\n    pub fn get() -> ::napi::Result<{js}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n        Ok({js} {{ inner: {sdk}::get(&glue_objects).map_err(crate::glue::err)? }})\n    }}\n\n",
        );
        return;
    }
    let mut declared = Vec::new();
    let mut converts = String::new();
    let mut args = Vec::new();
    for slot in &ctor.positional {
        let id = param_ident(&slot.name);
        declared.push(format!(
            "{}{id}: {}",
            ts_arg(slot, class.ns, names),
            slot_in(slot, names)
        ));
        converts.push_str(&convert(slot, &id, names));
        args.push(pass(slot, &id, true));
    }
    let call = match &ctor.options {
        Some((options, fields)) => {
            declared.push(format!("options: Option<{}::{options}>", class.ns.module()));
            let mut inits = Vec::new();
            for field in fields {
                let ident = rust_ident(&public_name(&field.name));
                match &field.ty {
                    Ty::Callback(shape) => inits.push(format!(
                        "{}: match options.{ident} {{ Some(f) => Some(Box::new({})), None => None }}",
                        field.name,
                        closure(shape, None, names)
                    )),
                    _ => inits.push(format!("{}: crate::glue::Glue::to_rust(&options.{ident})?", field.name)),
                }
            }
            converts.push_str(&format!(
                "        let options = options.unwrap_or_default();\n        let options = {}::{options} {{ {} }};\n",
                class.ns.sdk(),
                inits.join(", ")
            ));
            args.push("options".to_owned());
            format!("{sdk}::new_with(&glue_objects, {})", args.join(", "))
        }
        None => {
            let args = args.iter().map(|arg| format!(", {arg}")).collect::<String>();
            format!("{sdk}::new(&glue_objects{args})")
        }
    };
    let _ = write!(
        out,
        "    /// Makes the object.\n    #[napi(constructor)]\n    pub fn new({}) -> ::napi::Result<{js}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n{converts}        Ok({js} {{ inner: {call}.map_err(crate::glue::err)? }})\n    }}\n\n",
        declared.join(", "),
    );
}

/// The options object of a constructor: every field optional, read from JavaScript only.
fn options_source(out: &mut String, class: &Class, names: &Names) {
    let Some(Ctor {
        options: Some((options, fields)),
        ..
    }) = &class.ctor
    else {
        return;
    };
    let _ = write!(
        out,
        "/// The properties `new {}` sets in the call that makes the object. A property left out keeps the library's default.\n#[::napi_derive::napi(object, object_to_js = false{})]\n#[derive(Default)]\npub struct {options} {{\n",
        names.class(class.ns, &class.name),
        namespace(class.ns),
    );
    for field in fields {
        let public = public_name(&field.name);
        let ts_type =
            needs_ts(&field.ty, true).then(|| format!(", ts_type = {:?}", ts(&field.ty, class.ns, true, names)));
        let _ = writeln!(
            out,
            "    #[napi(js_name = {:?}{})]\n    pub {}: Option<{}>,",
            camel(&public),
            ts_type.unwrap_or_default(),
            rust_ident(&public),
            js_in(&field.ty, names)
        );
    }
    out.push_str("}\n\n");
}

fn handler_source(handler: &Handler, names: &Names) -> String {
    let method = camel(&public_name(&handler.field));
    let closure = closure(&handler.shape, Some(&method), names);
    if handler.required {
        format!(
            "            {}: {{ let f = held.clone(); Box::new({closure}) }},\n",
            handler.field
        )
    } else {
        format!(
            "            {}: if held.has({method:?})? {{ let f = held.clone(); Some(Box::new({closure})) }} else {{ None }},\n",
            handler.field
        )
    }
}

fn class_source(out: &mut String, class: &Class, derived: &[super::glue::Derived], names: &Names) {
    let js = names.class(class.ns, &class.name);
    let sdk = format!("{}::{}", class.ns.sdk(), class.name);
    options_source(out, class, names);
    out.push_str(&doc_lines("", &class.doc));
    let attr = class_attr(class.ns);
    match class.kind {
        ClassKind::Static => {
            let _ = write!(out, "{attr}\npub struct {js} {{}}\n\n");
        }
        _ => {
            let _ = write!(
                out,
                "{attr}\n#[derive(Clone)]\npub struct {js} {{\n    pub(crate) inner: {sdk},\n}}\n\n"
            );
            let _ = write!(
                out,
                "impl crate::glue::Glue for {js} {{\n    type Rust = {sdk};\n\n    fn to_rust(&self) -> crate::glue::JsResult<{sdk}> {{\n        Ok(self.inner.clone())\n    }}\n\n    fn from_rust(value: {sdk}) -> crate::glue::JsResult<{js}> {{\n        Ok({js} {{ inner: value }})\n    }}\n}}\n\n/// The class taken by value: a clone of the reference the instance holds.\nimpl ::napi::bindgen_prelude::FromNapiValue for {js} {{\n    unsafe fn from_napi_value(env: ::napi::sys::napi_env, value: ::napi::sys::napi_value) -> ::napi::Result<{js}> {{\n        // SAFETY: napi-rs hands this conversion the live environment and value of the call.\n        unsafe {{ ::napi::bindgen_prelude::ClassInstance::<{js}>::from_napi_value(env, value) }}.map(|held| (*held).clone())\n    }}\n}}\n\n"
            );
        }
    }
    if !derived.is_empty() {
        arg_source(out, class, derived, names);
    }
    let _ = write!(out, "{attr}\nimpl {js} {{\n");
    ctor_source(out, class, names);
    if let ClassKind::Interface(handlers) = &class.kind {
        let mut checks = String::new();
        for handler in handlers.iter().filter(|handler| handler.required) {
            let method = camel(&public_name(&handler.field));
            let _ = write!(
                checks,
                "        if !held.has({method:?})? {{\n            return Err(crate::glue::type_error(\"a `{js}` needs the method `{method}`\"));\n        }}\n"
            );
        }
        let fields: String = handlers.iter().map(|handler| handler_source(handler, names)).collect();
        let _ = write!(
            out,
            "    /// Makes the object the library calls the methods of `obj` through: each method of the interface that `obj` has, with the\n    /// root first. A method `obj` lacks is left to the library's own default, and one every `{js}` needs is refused here.\n    #[napi]\n    pub fn implement(obj: ::napi::bindgen_prelude::Object<'_>) -> ::napi::Result<{js}> {{\n        let glue_objects = crate::glue::objects_{stem}()?;\n        let held = crate::glue::Held::new(&obj)?;\n{checks}        let handlers = {sdk}Handlers {{\n{fields}        }};\n        Ok({js} {{ inner: handlers.implement(&glue_objects).map_err(crate::glue::err)? }})\n    }}\n\n",
            stem = class.ns.stem(),
        );
    }
    for item in &class.items {
        item_source(out, class, class.ns, item, &Call::Own, names);
    }
    for base in &class.bases {
        let base_js = names.class(class.ns, &base.name);
        let _ = write!(
            out,
            "    /// This object as a `{base_js}`, to pass where a `{base_js}` is taken.\n    #[napi(js_name = {:?})]\n    pub fn {as_base}(&self) -> ::napi::Result<{base_js}> {{\n        Ok({base_js} {{ inner: self.inner.{as_base}().map_err(crate::glue::err)? }})\n    }}\n\n",
            camel(&base.as_base),
            as_base = base.as_base,
        );
    }
    if class.downcast {
        let mut held = vec![js.clone()];
        held.extend(class.bases.iter().map(|base| names.class(class.ns, &base.name)));
        let tries: String = class
            .bases
            .iter()
            .map(|base| {
                format!(
                    "        if let Some(held) = crate::glue::instance::<{}>(glue_env, glue_raw) {{\n            return Ok({sdk}::downcast(&glue_objects, &held.inner).map_err(crate::glue::err)?.map(|inner| {js} {{ inner }}));\n        }}\n",
                    names.class(class.ns, &base.name)
                )
            })
            .collect();
        let _ = write!(
            out,
            "    /// `value` as a `{js}`, when the object it holds is of that class or of one that extends it, and `null` when it is of another.\n    #[napi]\n    pub fn downcast(#[napi(ts_arg_type = {:?})] value: ::napi::bindgen_prelude::Unknown<'_>) -> ::napi::Result<Option<{js}>> {{\n        let (glue_env, glue_raw) = crate::glue::parts(&value);\n        if let Some(held) = crate::glue::instance::<{js}>(glue_env, glue_raw) {{\n            return Ok(Some(held));\n        }}\n        let glue_objects = crate::glue::objects_{stem}()?;\n{tries}        let _ = &glue_objects;\n        Err(crate::glue::type_error(\"`{js}.downcast` takes a `{}`\"))\n    }}\n\n",
            held.join(" | "),
            held.join("`, `"),
            stem = class.ns.stem(),
        );
    }
    out.push_str("}\n\n");
}

/// The members a library adds to a core class, in a module of their own that names the class: napi-rs reads the class of a block of
/// members from its name.
fn augment_source(out: &mut String, augment: &Augment, model: &Class, names: &Names) {
    let js = names.class(Ns::Model, &augment.target);
    let _ = write!(
        out,
        "mod augment_{} {{\n    use ::napi_derive::napi;\n    use crate::model::{js};\n\n#[::napi_derive::napi]\nimpl {js} {{\n",
        super::text::snake(&augment.target)
    );
    let call = Call::Trait {
        class: &augment.target,
        trait_path: &augment.trait_path,
    };
    for item in &augment.items {
        item_source(out, model, Ns::Model, item, &call, names);
    }
    out.push_str("}\n}\n\n");
}

/// The classes of the namespace that extend `class`.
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

fn render_space(space: &Space, names: &Names) -> String {
    let mut out = String::from(
        "// The Node classes of one namespace over the typed Rust API. See `gnoblin-sdkgen`'s `object_napi` for what each kind of class becomes.\n\nuse ::napi_derive::napi;\n\n",
    );
    for declared in &space.enums {
        enum_source(&mut out, declared);
    }
    for record in &space.records {
        record_source(&mut out, record, names);
    }
    for family in &space.families {
        family_source(&mut out, family, &space.records, names);
    }
    for class in &space.classes {
        class_source(&mut out, class, &derived_of(space, class), names);
    }
    for augment in &space.augments {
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
        augment_source(&mut out, augment, &model, names);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_is_named_in_camel_case() {
        assert_eq!(camel("on_name_changed"), "onNameChanged");
        assert_eq!(camel("name"), "name");
        assert_eq!(camel("as_layout"), "asLayout");
    }

    #[test]
    fn every_namespace_renders_and_a_name_two_namespaces_share_is_kept_apart() {
        let spec = SdkSpec::load(&crate::workspace_root()).expect("the spec loads");
        let files = ObjectNapiTarget.generate(&spec).expect("the target renders");
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            ["rust-napi/model.rs", "rust-napi/std.rs", "rust-napi/services.rs"]
        );
        let std = &files[1].text;
        assert!(
            std.contains("pub struct Workspace {\n    pub(crate) inner: ::gnoblin::stdlib::objects::Workspace,"),
            "{std}"
        );
        assert!(
            std.contains("mod augment_client {"),
            "an augment is a member of the core class"
        );
        assert!(std.contains("    use crate::model::Client;"), "{std}");
        assert!(
            std.contains("pub struct StdClientCollection {"),
            "std's `ClientCollection` is named apart from the core's"
        );
    }
}
