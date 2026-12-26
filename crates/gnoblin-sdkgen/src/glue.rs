//! What the two binding targets (`object-pyo3`, `object-napi`) render from: the classes, records, enums and members of each namespace,
//! lowered to the calls a binding makes on the typed Rust API that `object-api` writes.
//!
//! The lowering names every member as `object_api` does (the same helpers decide `set_<stem>`, `<name>_with`, `on_<signal>` and the
//! options struct), so a binding always calls a Rust member that exists, and a catalog change that `object-api` renders reaches both
//! bindings with no change here. A binding never sends a value itself: each member converts its arguments to the Rust types, calls the
//! Rust member and converts the answer back.

use std::collections::BTreeMap;

use gnoblin_schema::{Catalog, Field, Method, Namespace, ObjectKind, ObjectType, Property, Type};

use super::SdkSpec;
use super::docs::{NamespaceDocs, base_of};
use super::object_api::{class_name, member_ident, property_ident, property_stem, with_ident};
use super::objects::stem_of;
use super::objects::{
    Member, augment_target, augments_of, check_foreign, ctor_properties, foreign_handle, options_type_name, slots_of,
};
use super::text::{pascal, reads_absent, rust_ident, snake};
use super::values::{self, Absent, absent, is_family};

/// A namespace a library serves, and where each binding and the Rust SDK keep its types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Ns {
    Model,
    Std,
    Services,
}

impl Ns {
    pub(super) fn of(namespace: &Namespace) -> Result<Ns, String> {
        Ok(match stem_of(namespace)? {
            "model" => Ns::Model,
            "std" => Ns::Std,
            _ => Ns::Services,
        })
    }

    /// The stem of the namespace's generated files.
    pub(super) fn stem(self) -> &'static str {
        match self {
            Ns::Model => "model",
            Ns::Std => "std",
            Ns::Services => "services",
        }
    }

    /// The module of the `gnoblin` crate that holds the namespace's typed classes.
    pub(super) fn sdk(self) -> &'static str {
        match self {
            Ns::Model => "::gnoblin::objects",
            Ns::Std => "::gnoblin::stdlib::objects",
            Ns::Services => "::gnoblin::services::objects",
        }
    }

    /// The module of a binding crate that holds the namespace's binding types.
    pub(super) fn module(self) -> &'static str {
        match self {
            Ns::Model => "crate::model",
            Ns::Std => "crate::std_lib",
            Ns::Services => "crate::services",
        }
    }
}

/// A type as a binding converts it.
#[derive(Clone, Debug)]
pub(super) enum Ty {
    Bool,
    Int,
    Uint,
    Double,
    Text,
    Bytes,
    Any,
    Enum(Named),
    Record(Named),
    /// The family of a tagged value: any of its variants.
    Family(Named),
    /// A handle, a service or an interface. `derived` are the classes of its namespace that extend it.
    Handle(Named),
    List(Box<Ty>),
    Callback(Box<Shape>),
}

/// A type the namespace `ns` declares, under its Rust name.
#[derive(Clone, Debug)]
pub(super) struct Named {
    pub ns: Ns,
    pub name: String,
    /// For a handle: the classes that extend it, each with its `as_<base>` method for this class.
    pub derived: Vec<Derived>,
}

/// A class that extends a handle, and the method that holds it as that handle.
#[derive(Clone, Debug)]
pub(super) struct Derived {
    pub name: String,
    pub as_base: String,
}

/// The signature of a closure the library calls: the root first, then `params`.
#[derive(Clone, Debug)]
pub(super) struct Shape {
    pub params: Vec<Slot>,
    pub returns: Option<Ty>,
    /// Whether the closure answers a `Res`: every callback and handler does, a listener does not.
    pub answers: bool,
}

/// A parameter, a field or an argument.
#[derive(Clone, Debug)]
pub(super) struct Slot {
    /// The name as the catalog spells it, in snake case.
    pub name: String,
    pub ty: Ty,
    pub optional: bool,
}

impl Ty {
    /// The type as the Rust SDK spells it, for the parameter of a closure.
    pub(super) fn rust(&self) -> String {
        match self {
            Ty::Bool => "bool".to_owned(),
            Ty::Int => "i64".to_owned(),
            Ty::Uint => "u64".to_owned(),
            Ty::Double => "f64".to_owned(),
            Ty::Text => "String".to_owned(),
            Ty::Bytes => "::gnoblin::Octets".to_owned(),
            Ty::Any => "::gnoblin::Val".to_owned(),
            Ty::Enum(named) | Ty::Record(named) | Ty::Family(named) | Ty::Handle(named) => {
                format!("{}::{}", named.ns.sdk(), named.name)
            }
            Ty::List(inner) => format!("Vec<{}>", inner.rust()),
            Ty::Callback(_) => "()".to_owned(),
        }
    }

    pub(super) fn is_string_list(&self) -> bool {
        matches!(self, Ty::List(inner) if matches!(**inner, Ty::Text))
    }
}

impl Slot {
    /// The slot's type as the Rust SDK spells it, an `Option` when it may be left out.
    pub(super) fn rust(&self) -> String {
        if self.optional {
            format!("Option<{}>", self.ty.rust())
        } else {
            self.ty.rust()
        }
    }
}

/// How a converted argument is handed to the Rust member: the typed API borrows text, bytes, lists and objects, takes an `Option` of a
/// borrow for an optional one, and takes the rest by value. `setter` is the form of a setter or a constructor, which takes a list as a
/// slice and never as an iterable.
pub(super) fn pass(slot: &Slot, value: &str, setter: bool) -> String {
    match (&slot.ty, slot.optional) {
        (Ty::Callback(_), _) => value.to_owned(),
        (ty, false) if ty.is_string_list() && !setter => value.to_owned(),
        (ty, true) if ty.is_string_list() => value.to_owned(),
        (Ty::Text | Ty::List(_), false) => format!("&{value}"),
        (Ty::Text | Ty::List(_), true) => format!("{value}.as_deref()"),
        (Ty::Bytes | Ty::Record(_) | Ty::Family(_) | Ty::Handle(_), false) => format!("&{value}"),
        (Ty::Bytes | Ty::Record(_) | Ty::Family(_) | Ty::Handle(_), true) => format!("{value}.as_ref()"),
        _ => value.to_owned(),
    }
}

/// The name a member has in a binding: the Rust identifier without the escape a Rust keyword needs (`where_` is `where`).
pub(super) fn public_name(ident: &str) -> String {
    let bare = ident.trim_start_matches("r#");
    if let Some(stem) = bare.strip_suffix('_')
        && rust_ident(stem) == bare
    {
        return stem.to_owned();
    }
    bare.to_owned()
}

/// What a binding writes for one member of a handle.
#[derive(Clone, Debug)]
pub(super) enum Item {
    /// A property read: `ident()`. `absent` when it reads as an `Option`.
    Get {
        ident: String,
        ty: Ty,
        absent: bool,
        doc: String,
    },
    /// A property write: `ident(value)`.
    Set { ident: String, ty: Ty, doc: String },
    /// A property write over a time: `ident(value, timing)`.
    SetTimed { ident: String, ty: Ty, doc: String },
    /// A property that holds a closure, set with `ident(run)`.
    SetCallback { ident: String, shape: Shape, doc: String },
    /// A watch of a property: `ident(run)`, with the value the getter reads.
    Watch {
        ident: String,
        ty: Ty,
        absent: bool,
        doc: String,
    },
    /// A signal: `ident(run)` with its fields.
    Signal {
        ident: String,
        fields: Vec<Slot>,
        doc: String,
    },
    /// A method or a function of the class. `ident` is the Rust member called (`name_with` when some parameters are optional) and
    /// `name` the member's name in a binding.
    Method {
        ident: String,
        name: String,
        params: Vec<Slot>,
        returns: Option<Ty>,
        optional_return: bool,
        function: bool,
        doc: String,
    },
}

impl Item {
    /// The member's Rust identifier on the typed class, which a binding's member is named after.
    pub(super) fn name(&self) -> String {
        match self {
            Item::Method { name, .. } => name.clone(),
            Item::Get { ident, .. }
            | Item::Set { ident, .. }
            | Item::SetTimed { ident, .. }
            | Item::SetCallback { ident, .. }
            | Item::Watch { ident, .. }
            | Item::Signal { ident, .. } => public_name(ident),
        }
    }
}

/// What kind of binding class a class of the catalog becomes.
#[derive(Clone, Debug)]
pub(super) enum ClassKind {
    /// A handle: made with `new`, compared and hashed by the object it holds.
    Handle,
    /// A service: got with `get`.
    Service,
    /// A class with functions only, which has no instance.
    Static,
    /// An interface the plugin implements: made with `implement`.
    Interface(Vec<Handler>),
}

/// A method of an interface, as a field of its struct of handlers.
#[derive(Clone, Debug)]
pub(super) struct Handler {
    /// The field of the handlers struct and the method a binding looks up on the plugin's object.
    pub field: String,
    pub shape: Shape,
    pub required: bool,
}

/// The constructor of a handle or a service.
#[derive(Clone, Debug)]
pub(super) struct Ctor {
    /// `new` or `get`.
    pub ident: &'static str,
    pub positional: Vec<Slot>,
    /// The options struct `new_with` takes and its fields, when the class has one.
    pub options: Option<(String, Vec<Slot>)>,
}

/// A class of a namespace with instances or functions.
#[derive(Clone, Debug)]
pub(super) struct Class {
    pub ns: Ns,
    pub name: String,
    pub doc: String,
    pub kind: ClassKind,
    pub ctor: Option<Ctor>,
    pub items: Vec<Item>,
    /// The classes it extends, within its namespace, each with its `as_<base>` method.
    pub bases: Vec<Derived>,
    /// Whether it has `downcast`.
    pub downcast: bool,
}

/// A record or a variant of a family: a value class.
#[derive(Clone, Debug)]
pub(super) struct Record {
    pub ns: Ns,
    pub name: String,
    pub doc: String,
    pub fields: Vec<RecordField>,
}

#[derive(Clone, Debug)]
pub(super) struct RecordField {
    /// The Rust field (`r#type` for a keyword).
    pub ident: String,
    /// The field's name in a binding.
    pub name: String,
    pub ty: Ty,
    pub absent: FieldAbsent,
    pub doc: String,
}

/// What a record has in a field it is not given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FieldAbsent {
    /// The field's default.
    Default,
    /// None: the field is an `Option`.
    None,
    /// Nothing: a value is made with it.
    Required,
}

/// The family of a tagged value: its variants, as `(member of the Rust enum, class of the variant, tag)`.
#[derive(Clone, Debug)]
pub(super) struct Family {
    pub ns: Ns,
    pub name: String,
    pub doc: String,
    /// The property that says which variant a value is (`kind`).
    pub tag: String,
    pub variants: Vec<(String, String, String)>,
}

/// An enum: its values as `(Rust variant, catalog value, description)`.
#[derive(Clone, Debug)]
pub(super) struct Enum {
    pub ns: Ns,
    pub name: String,
    pub doc: String,
    pub values: Vec<(String, String, String)>,
}

/// The members a library adds to a core class: the class, the extension trait and the members.
#[derive(Clone, Debug)]
pub(super) struct Augment {
    pub target: String,
    pub trait_path: String,
    pub items: Vec<Item>,
}

/// Everything a binding renders for one namespace.
#[derive(Clone, Debug)]
pub(super) struct Space {
    pub ns: Ns,
    pub enums: Vec<Enum>,
    pub records: Vec<Record>,
    pub families: Vec<Family>,
    pub classes: Vec<Class>,
    pub augments: Vec<Augment>,
}

/// Lowers every namespace of the spec's object catalog, in namespace order.
pub(super) fn lower(spec: &SdkSpec) -> Result<Vec<Space>, String> {
    let catalog = &spec.objects;
    let mut spaces = Vec::new();
    for namespace in catalog.namespaces() {
        let lowering = Lowering::new(catalog, &namespace, spec.docs.namespace(&namespace))?;
        spaces.push(lowering.space()?);
    }
    spaces.sort_by_key(|space| space.ns);
    Ok(spaces)
}

/// The classes of every namespace, by name, for the types that name them.
fn objects_of<'a>(catalog: &'a Catalog, namespace: &'a Namespace) -> BTreeMap<&'a str, &'a ObjectType> {
    catalog
        .objects(namespace)
        .map(|object| (object.name.as_str(), object))
        .collect()
}

struct Lowering<'a> {
    catalog: &'a Catalog,
    namespace: &'a Namespace,
    ns: Ns,
    objects: BTreeMap<&'a str, &'a ObjectType>,
    docs: &'a NamespaceDocs,
}

impl<'a> Lowering<'a> {
    fn new(catalog: &'a Catalog, namespace: &'a Namespace, docs: &'a NamespaceDocs) -> Result<Lowering<'a>, String> {
        Ok(Lowering {
            catalog,
            namespace,
            ns: Ns::of(namespace)?,
            objects: objects_of(catalog, namespace),
            docs,
        })
    }

    fn member_doc(&self, class: &str, member: &str) -> String {
        self.docs
            .member(class, member, |owner| base_of(&self.objects, owner))
            .to_owned()
    }

    /// The classes of `objects` that extend `name` (through any number of bases), each with its `as_<name>`.
    fn derived(objects: &BTreeMap<&str, &ObjectType>, name: &str) -> Vec<Derived> {
        let mut found = Vec::new();
        for other in objects.values() {
            if other.kind != ObjectKind::Handle {
                continue;
            }
            let mut above = base_of(objects, &other.name);
            let mut steps = 0;
            while let Some(base) = above {
                if base == name {
                    found.push(Derived {
                        name: class_name(other),
                        as_base: format!("as_{}", snake(name)),
                    });
                    break;
                }
                steps += 1;
                if steps > objects.len() {
                    break;
                }
                above = base_of(objects, base);
            }
        }
        found
    }

    fn ty(&self, ty: &Type) -> Result<Ty, String> {
        Ok(match ty {
            Type::Bool => Ty::Bool,
            Type::Int => Ty::Int,
            Type::Uint => Ty::Uint,
            Type::Double => Ty::Double,
            Type::Text => Ty::Text,
            Type::Bytes => Ty::Bytes,
            Type::Any => Ty::Any,
            Type::Enum(name) => {
                if name.contains('.') {
                    return Err(format!(
                        "`{name}` is an enum of another namespace, which no binding takes"
                    ));
                }
                Ty::Enum(Named {
                    ns: self.ns,
                    name: pascal(name),
                    derived: Vec::new(),
                })
            }
            Type::ObjectRef(name) if name.contains('.') => {
                let (home, class) = foreign_handle(self.catalog, name)?;
                let home_objects = objects_of(self.catalog, &home);
                Ty::Handle(Named {
                    ns: Ns::of(&home)?,
                    name: class_name(class),
                    derived: Self::derived(&home_objects, &class.name),
                })
            }
            Type::ObjectRef(name) => {
                let class = self
                    .objects
                    .get(name.as_str())
                    .ok_or_else(|| format!("`{name}` is not a class of `{}`", self.namespace))?;
                let named = |derived| Named {
                    ns: self.ns,
                    name: class_name(class),
                    derived,
                };
                match class.kind {
                    ObjectKind::Record if is_family(class) => Ty::Family(named(Vec::new())),
                    ObjectKind::Record => Ty::Record(named(Vec::new())),
                    ObjectKind::Handle | ObjectKind::Service | ObjectKind::Interface => {
                        Ty::Handle(named(Self::derived(&self.objects, &class.name)))
                    }
                }
            }
            Type::List(inner) => Ty::List(Box::new(self.ty(inner)?)),
            Type::Callback(name) => {
                let declared = self
                    .catalog
                    .callbacks(self.namespace)
                    .find(|declared| &declared.name == name)
                    .ok_or_else(|| format!("`{name}` is not a callback of `{}`", self.namespace))?;
                Ty::Callback(Box::new(Shape {
                    params: self.slots(&declared.params)?,
                    returns: declared.returns.as_ref().map(|ty| self.ty(ty)).transpose()?,
                    answers: true,
                }))
            }
        })
    }

    fn slot(&self, field: &Field) -> Result<Slot, String> {
        Ok(Slot {
            name: snake(&field.name),
            ty: self.ty(&field.ty)?,
            optional: field.optional,
        })
    }

    fn slots(&self, fields: &[Field]) -> Result<Vec<Slot>, String> {
        fields.iter().map(|field| self.slot(field)).collect()
    }

    fn property_slot(&self, property: &Property) -> Result<Slot, String> {
        Ok(Slot {
            name: public_name(&property_ident(property)),
            ty: self.ty(&property.ty)?,
            optional: false,
        })
    }

    fn space(&self) -> Result<Space, String> {
        let mut space = Space {
            ns: self.ns,
            enums: Vec::new(),
            records: Vec::new(),
            families: Vec::new(),
            classes: Vec::new(),
            augments: Vec::new(),
        };
        for declared in self.catalog.enums(self.namespace) {
            space.enums.push(Enum {
                ns: self.ns,
                name: pascal(&declared.name),
                doc: self.docs.enum_doc(&declared.name).to_owned(),
                values: declared
                    .values
                    .iter()
                    .map(|value| {
                        (
                            pascal(value),
                            value.clone(),
                            self.docs.enum_value(&declared.name, value).to_owned(),
                        )
                    })
                    .collect(),
            });
        }
        for object in self.objects.values() {
            match object.kind {
                ObjectKind::Record => self.record(object, &mut space)?,
                ObjectKind::Handle | ObjectKind::Service => {
                    if augment_target(self.catalog, object)?.is_none() {
                        space.classes.push(self.handle(object)?);
                    }
                }
                ObjectKind::Interface => space.classes.push(self.interface(object)?),
            }
        }
        for (class, target) in augments_of(self.catalog, &self.objects)? {
            space.augments.push(self.augment(class, target)?);
        }
        Ok(space)
    }

    fn record(&self, object: &ObjectType, space: &mut Space) -> Result<(), String> {
        for class in values::value_classes([object]) {
            let mut fields = Vec::new();
            for property in class.properties {
                let ident = values::rust_field(property);
                fields.push(RecordField {
                    name: public_name(&ident),
                    ident,
                    ty: self.ty(&property.ty)?,
                    absent: match absent(property) {
                        Absent::Default(_) => FieldAbsent::Default,
                        Absent::None => FieldAbsent::None,
                        Absent::Required => FieldAbsent::Required,
                    },
                    doc: match class.of {
                        Some((family, variant)) => self
                            .docs
                            .variant_property(&family.name, &variant.name, &property.name)
                            .to_owned(),
                        None => self.member_doc(class.name, &property.name),
                    },
                });
            }
            space.records.push(Record {
                ns: self.ns,
                name: class.rust(),
                doc: match class.of {
                    Some((family, variant)) => self.docs.variant(&family.name, &variant.name).to_owned(),
                    None => self.docs.class(class.name).to_owned(),
                },
                fields,
            });
        }
        if is_family(object) {
            space.families.push(Family {
                ns: self.ns,
                name: class_name(object),
                doc: self.docs.class(&object.name).to_owned(),
                tag: object
                    .tag
                    .clone()
                    .ok_or_else(|| format!("the family `{}` has no `tag` property", object.name))?,
                variants: object
                    .variants
                    .iter()
                    .map(|variant| {
                        (
                            pascal(&variant.tag),
                            values::rust_class(&variant.name, &variant.export),
                            variant.tag.clone(),
                        )
                    })
                    .collect(),
            });
        }
        Ok(())
    }

    /// The members of a property: its read, write, timed write and watch, or the setter of a closure.
    fn property_items(&self, class: &str, property: &Property, items: &mut Vec<Item>) -> Result<(), String> {
        let doc = self.member_doc(class, &property.name);
        let stem = property_stem(property);
        if let Type::Callback(_) = property.ty {
            let Ty::Callback(shape) = self.ty(&property.ty)? else {
                return Err(format!("`{class}.{}` is not a callback", property.name));
            };
            items.push(Item::SetCallback {
                ident: format!("set_{stem}"),
                shape: *shape,
                doc,
            });
            return Ok(());
        }
        let ty = self.ty(&property.ty)?;
        let absent = reads_absent(property);
        items.push(Item::Get {
            ident: property_ident(property),
            ty: ty.clone(),
            absent,
            doc: doc.clone(),
        });
        if !property.readonly {
            items.push(Item::Set {
                ident: format!("set_{stem}"),
                ty: ty.clone(),
                doc: doc.clone(),
            });
            if property.animated {
                items.push(Item::SetTimed {
                    ident: format!("set_{stem}_timed"),
                    ty: ty.clone(),
                    doc: doc.clone(),
                });
            }
        }
        items.push(Item::Watch {
            ident: format!("on_{stem}_changed"),
            ty,
            absent,
            doc,
        });
        Ok(())
    }

    /// A method of a class: one member, which calls `<name>_with` when it has optional parameters.
    fn method_item(&self, class: &str, method: &Method, params: &[Field]) -> Result<Item, String> {
        let base = member_ident(&method.name, &method.extras.export.rust);
        let ident = if params.iter().any(|field| field.optional) {
            with_ident(&base)
        } else {
            base.clone()
        };
        Ok(Item::Method {
            ident,
            name: public_name(&base),
            params: self.slots(params)?,
            returns: method.returns.as_ref().map(|ty| self.ty(ty)).transpose()?,
            optional_return: method.optional,
            function: method.function,
            doc: self.member_doc(class, &method.name),
        })
    }

    fn handle(&self, object: &'a ObjectType) -> Result<Class, String> {
        let name = class_name(object);
        let slots = slots_of(self.catalog, &self.objects, object);
        for slot in &slots {
            check_foreign(&object.name, slot)?;
        }
        let has_instance_members = object.kind == ObjectKind::Handle
            || slots.iter().any(|slot| match &slot.member {
                Member::Method(method) => !method.function,
                _ => true,
            });
        let mut items = Vec::new();
        for slot in &slots {
            match &slot.member {
                Member::Property(property) => self.property_items(&object.name, property, &mut items)?,
                Member::Method(method) => items.push(self.method_item(&object.name, method, &method.params)?),
                Member::Signal(signal) => items.push(Item::Signal {
                    ident: format!("on_{}", member_ident(&signal.name, &signal.extras.export.rust)),
                    fields: self.slots(&signal.fields)?,
                    doc: self.member_doc(&object.name, &signal.name),
                }),
            }
        }
        let ctor = if has_instance_members {
            let properties = ctor_properties(object, &slots)?;
            let positional = properties
                .positional
                .iter()
                .map(|property| self.property_slot(property))
                .collect::<Result<Vec<_>, _>>()?;
            let options = if object.kind != ObjectKind::Service && !properties.options.is_empty() {
                let fields = properties
                    .options
                    .iter()
                    .map(|property| {
                        Ok(Slot {
                            name: property_ident(property),
                            ty: self.ty(&property.ty)?,
                            optional: true,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Some((self.options_type(object)?, fields))
            } else {
                None
            };
            Some(Ctor {
                ident: if object.kind == ObjectKind::Service {
                    "get"
                } else {
                    "new"
                },
                positional,
                options,
            })
        } else {
            None
        };
        let mut bases = Vec::new();
        if has_instance_members {
            let mut above = object.base.as_deref();
            while let Some(base) = above.filter(|base| !base.contains('.')) {
                let Some(base_object) = self.objects.get(base) else {
                    break;
                };
                bases.push(Derived {
                    name: class_name(base_object),
                    as_base: format!("as_{}", snake(base)),
                });
                above = base_object.base.as_deref();
            }
        }
        Ok(Class {
            ns: self.ns,
            name,
            doc: self.docs.class(&object.name).to_owned(),
            kind: if !has_instance_members {
                ClassKind::Static
            } else if object.kind == ObjectKind::Service {
                ClassKind::Service
            } else {
                ClassKind::Handle
            },
            ctor,
            items,
            bases,
            downcast: has_instance_members && object.kind == ObjectKind::Handle,
        })
    }

    /// The name of the options struct of `object`'s constructor, as `object_api` names it.
    fn options_type(&self, object: &ObjectType) -> Result<String, String> {
        options_type_name(&class_name(object), |name| {
            self.objects.values().any(|other| {
                class_name(other) == name
                    || other
                        .variants
                        .iter()
                        .any(|variant| values::rust_class(&variant.name, &variant.export) == name)
            }) || self
                .catalog
                .enums(self.namespace)
                .any(|declared| pascal(&declared.name) == name)
        })
    }

    fn interface(&self, object: &ObjectType) -> Result<Class, String> {
        if !object.properties.is_empty() || !object.signals.is_empty() {
            return Err(format!(
                "the interface `{}` declares members that are not methods",
                object.name
            ));
        }
        let mut handlers = Vec::new();
        for method in &object.methods {
            handlers.push(Handler {
                field: rust_ident(&snake(&method.name)),
                shape: Shape {
                    params: self.slots(&method.params)?,
                    returns: method.returns.as_ref().map(|ty| self.ty(ty)).transpose()?,
                    answers: true,
                },
                required: method.required,
            });
        }
        Ok(Class {
            ns: self.ns,
            name: class_name(object),
            doc: self.docs.class(&object.name).to_owned(),
            kind: ClassKind::Interface(handlers),
            ctor: None,
            items: Vec::new(),
            bases: Vec::new(),
            downcast: false,
        })
    }

    fn augment(&self, class: &ObjectType, target: &ObjectType) -> Result<Augment, String> {
        let mut items = Vec::new();
        for property in &class.properties {
            items.push(Item::Get {
                ident: property_ident(property),
                ty: self.ty(&property.ty)?,
                absent: false,
                doc: self.member_doc(&class.name, &property.name),
            });
        }
        let receiver = class.augment_getters.is_some();
        for method in &class.methods {
            let own = if receiver {
                &method.params[1..]
            } else {
                &method.params[..]
            };
            items.push(self.method_item(&class.name, method, own)?);
        }
        Ok(Augment {
            target: class_name(target),
            trait_path: format!("{}::{}StdExt", self.ns.sdk(), class_name(target)),
            items,
        })
    }
}

/// `///` lines for `text` at `indent`, or nothing for an empty text.
pub(super) fn doc_lines(indent: &str, text: &str) -> String {
    let mut out = String::new();
    for line in text.trim().lines() {
        let line = line.trim_end();
        if line.is_empty() {
            out.push_str(indent);
            out.push_str("///\n");
        } else {
            out.push_str(indent);
            out.push_str("/// ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Names a class of one namespace may not take in a binding that keys classes by name alone (napi-rs): the classes of every namespace
/// before it in `spaces`.
pub(super) fn earlier_classes(spaces: &[Space], ns: Ns) -> Vec<String> {
    spaces
        .iter()
        .filter(|space| space.ns < ns)
        .flat_map(|space| space.classes.iter().map(|class| class.name.clone()))
        .collect()
}
