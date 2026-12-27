//! The schema facts the tree transaction layer checks against, read from the schema catalog.
//!
//! [`TreeClasses`] is the [`ClassInfo`] of the `tree` namespace: which classes, properties and methods exist, each
//! property's [`ValueType`] and flags, and its default. The compositor builds it from the catalog it embeds; a test
//! that stands in for the compositor (`gnoblin-testkit`'s fake) builds it from the same schema files, so both refuse
//! the same writes.

use gnoblin_schema::{Catalog, DefaultValue, Namespace, ObjectType, Type as SchemaType};

use crate::transaction::{ClassInfo, PropertyInfo, TreeValue, ValueType};

/// The transaction kind a schema type maps to, or `None` when the tree cannot hold it.
fn value_type(ty: &SchemaType) -> Option<ValueType> {
    Some(match ty {
        SchemaType::Bool => ValueType::Bool,
        SchemaType::Int => ValueType::Int,
        SchemaType::Uint => ValueType::Uint,
        SchemaType::Double => ValueType::Double,
        SchemaType::Text => ValueType::Text,
        SchemaType::Bytes => ValueType::Bytes,
        SchemaType::ObjectRef(class) => ValueType::Node(class.clone()),
        // The tree's namespaces are the compositor's: enums, callbacks and `any` belong to the namespaces a library serves.
        SchemaType::Enum(_) | SchemaType::Callback(_) | SchemaType::Any => return None,
        SchemaType::List(inner) => match inner.as_ref() {
            SchemaType::Double => ValueType::ListDouble,
            SchemaType::Text => ValueType::ListText,
            SchemaType::ObjectRef(class) if class == "effect" => ValueType::Effects,
            _ => return None,
        },
    })
}

/// The schema facts for the `tree` namespace, read from the catalog. The plugin hands this
/// to the transaction layer as its [`ClassInfo`].
#[derive(Debug)]
pub struct TreeClasses {
    catalog: Catalog,
    namespace: Namespace,
}

impl TreeClasses {
    /// Read the `tree` namespace of `catalog`. Every property of every class must have a
    /// [`ValueType`]; `Err` names the first one that does not, and `Err` also covers an
    /// invalid namespace name.
    pub fn new(catalog: Catalog) -> Result<Self, String> {
        let classes = Self {
            catalog,
            namespace: Namespace::parse("tree")?,
        };
        for object in classes.catalog.objects(&classes.namespace) {
            if !classes.is_a(&object.name, "node") {
                continue;
            }
            for property in &object.properties {
                if value_type(&property.ty).is_none() {
                    return Err(format!(
                        "{}.{} has schema type {:?}, which the tree cannot hold",
                        object.name, property.name, property.ty
                    ));
                }
            }
        }
        Ok(classes)
    }

    /// The object type named `class` in the tree namespace. Its members already include
    /// every inherited member, so the lookup never walks the chain.
    fn object(&self, class: &str) -> Option<&ObjectType> {
        self.catalog
            .objects(&self.namespace)
            .find(|object| object.name == class)
    }

    /// The default of property `key` of `class`, as a value of its kind, or `None` when the
    /// schema gives it no default or the default does not convert.
    pub fn default_of(&self, class: &str, key: &str) -> Option<TreeValue> {
        let property = self
            .object(class)?
            .properties
            .iter()
            .find(|property| property.name == key)?;
        tree_default(&value_type(&property.ty)?, property.default.as_ref()?)
    }
}

impl ClassInfo for TreeClasses {
    fn has_class(&self, class: &str) -> bool {
        self.object(class).is_some()
    }

    fn property(&self, class: &str, key: &str) -> Option<PropertyInfo> {
        let property = self
            .object(class)?
            .properties
            .iter()
            .find(|property| property.name == key)?;
        Some(PropertyInfo {
            kind: value_type(&property.ty)?,
            readonly: property.readonly,
            animated: property.animated,
        })
    }

    fn is_a(&self, class: &str, ancestor: &str) -> bool {
        // The chain is bounded by the object count, so a cyclic schema cannot loop here.
        let mut current = Some(class);
        for _ in 0..=self.catalog.objects(&self.namespace).count() {
            match current {
                Some(name) if name == ancestor => return true,
                Some(name) => current = self.object(name).and_then(|object| object.base.as_deref()),
                None => return false,
            }
        }
        false
    }

    fn has_method(&self, class: &str, method: &str) -> bool {
        self.object(class)
            .is_some_and(|object| object.methods.iter().any(|candidate| candidate.name == method))
    }
}

/// A schema default as the value a tree property of kind `kind` holds, or `None` when the two
/// do not match.
fn tree_default(kind: &ValueType, default: &DefaultValue) -> Option<TreeValue> {
    Some(match (kind, default) {
        (ValueType::Bool, DefaultValue::Bool(value)) => TreeValue::Bool(*value),
        (ValueType::Int, DefaultValue::Int(value)) => TreeValue::Int(*value),
        (ValueType::Uint, DefaultValue::Uint(value)) => TreeValue::Uint(*value),
        (ValueType::Double, DefaultValue::Double(value)) => TreeValue::Double(*value),
        (ValueType::Text, DefaultValue::Text(value)) => TreeValue::Text(value.clone()),
        (ValueType::ListDouble, DefaultValue::List(items)) => TreeValue::ListDouble(
            items
                .iter()
                .map(|item| match item {
                    DefaultValue::Double(value) => Some(*value),
                    _ => None,
                })
                .collect::<Option<Vec<f64>>>()?,
        ),
        (ValueType::ListText, DefaultValue::List(items)) => TreeValue::ListText(
            items
                .iter()
                .map(|item| match item {
                    DefaultValue::Text(value) => Some(value.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<String>>>()?,
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// The schema files the compositor embeds (`gnoblin-compositor`'s `build.rs` reads the same directory).
    fn schema_catalog() -> Catalog {
        Catalog::load_dir(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../gnoblin-schema/schema"
        )))
        .expect("the schema catalog loads")
    }

    #[test]
    fn node_class_matches_schema() {
        let classes = TreeClasses::new(schema_catalog()).expect("tree namespace");
        assert!(classes.has_class("node"));
        assert!(!classes.has_class("no-such-class"));
        let node = classes.object("node").expect("node class");

        let defaults = [
            ("id", None),
            ("parent", None),
            ("name", Some(DefaultValue::Text(String::new()))),
            ("x", Some(DefaultValue::Double(0.0))),
            ("y", Some(DefaultValue::Double(0.0))),
            ("z", Some(DefaultValue::Double(0.0))),
            ("rotation", Some(DefaultValue::List(vec![DefaultValue::Double(0.0); 3]))),
            ("scale", Some(DefaultValue::List(vec![DefaultValue::Double(1.0); 3]))),
            ("pivot_x", Some(DefaultValue::Double(0.5))),
            ("pivot_y", Some(DefaultValue::Double(0.5))),
            ("width", Some(DefaultValue::Double(0.0))),
            ("height", Some(DefaultValue::Double(0.0))),
            ("opacity", Some(DefaultValue::Double(1.0))),
            ("corner_radius", Some(DefaultValue::Double(0.0))),
            ("visible", Some(DefaultValue::Bool(true))),
            ("clip", Some(DefaultValue::Bool(false))),
            ("input", Some(DefaultValue::Bool(true))),
            ("input_mode", Some(DefaultValue::Text("forward".to_owned()))),
            ("yield_to_windows", Some(DefaultValue::Bool(false))),
            ("secure", Some(DefaultValue::Bool(false))),
            ("band", Some(DefaultValue::Text("normal".to_owned()))),
            ("tags", Some(DefaultValue::List(Vec::new()))),
            ("effects", Some(DefaultValue::List(Vec::new()))),
            ("skipped", Some(DefaultValue::List(Vec::new()))),
            ("mesh", Some(DefaultValue::List(Vec::new()))),
            ("pin", Some(DefaultValue::List(Vec::new()))),
            ("pin_offset", Some(DefaultValue::List(Vec::new()))),
        ];
        assert_eq!(node.properties.len(), defaults.len());
        for (key, default) in defaults {
            let property = node.properties.iter().find(|property| property.name == key).expect(key);
            assert_eq!(property.default, default, "{key}");
        }

        let readonly = ["id", "parent", "skipped"];
        let animated = [
            "x",
            "y",
            "z",
            "rotation",
            "scale",
            "pivot_x",
            "pivot_y",
            "width",
            "height",
            "opacity",
            "corner_radius",
        ];
        for property in &node.properties {
            assert_eq!(
                property.readonly,
                readonly.contains(&property.name.as_str()),
                "{}",
                property.name
            );
            assert_eq!(
                property.animated,
                animated.contains(&property.name.as_str()),
                "{}",
                property.name
            );
        }

        assert_eq!(
            classes.property("node", "x"),
            Some(PropertyInfo {
                kind: ValueType::Double,
                readonly: false,
                animated: true
            })
        );
        assert_eq!(
            classes.property("node", "id"),
            Some(PropertyInfo {
                kind: ValueType::Uint,
                readonly: true,
                animated: false
            })
        );
        assert_eq!(
            classes.property("node", "visible"),
            Some(PropertyInfo {
                kind: ValueType::Bool,
                readonly: false,
                animated: false
            })
        );
        // Every schema type of a class property has a kind.
        assert_eq!(
            classes.property("node", "name"),
            Some(PropertyInfo {
                kind: ValueType::Text,
                readonly: false,
                animated: false
            })
        );
        assert_eq!(
            classes.property("node", "parent"),
            Some(PropertyInfo {
                kind: ValueType::Node("node".to_owned()),
                readonly: true,
                animated: false
            })
        );
        assert_eq!(
            classes.property("node", "tags"),
            Some(PropertyInfo {
                kind: ValueType::ListText,
                readonly: false,
                animated: false
            })
        );
        assert_eq!(
            classes.property("node", "effects"),
            Some(PropertyInfo {
                kind: ValueType::Effects,
                readonly: false,
                animated: false
            })
        );
        assert_eq!(
            classes.property("node", "skipped"),
            Some(PropertyInfo {
                kind: ValueType::ListText,
                readonly: true,
                animated: false
            })
        );
        assert_eq!(classes.property("node", "no-such-property"), None);
    }

    /// Every property of every tree class in the real catalog maps to a [`ValueType`], so a
    /// `set` can name any of them, and the mapped kind and flags match the schema.
    #[test]
    fn every_tree_property_has_a_property_info() {
        let classes = TreeClasses::new(schema_catalog()).expect("the tree namespace is valid");
        let mut checked = 0;
        for object in classes.catalog.objects(&classes.namespace) {
            if !classes.is_a(&object.name, "node") {
                continue;
            }
            for property in &object.properties {
                let info = classes.property(&object.name, &property.name).unwrap_or_else(|| {
                    panic!(
                        "{}.{} ({:?}) has no PropertyInfo",
                        object.name, property.name, property.ty
                    )
                });
                assert_eq!(info.readonly, property.readonly, "{}.{}", object.name, property.name);
                assert_eq!(info.animated, property.animated, "{}.{}", object.name, property.name);
                checked += 1;
            }
        }
        assert!(checked > 0, "the tree namespace has class properties");
    }

    /// A catalog built from one inline schema file, for cases the real catalog does not show.
    fn synthetic_catalog(source: &str) -> Catalog {
        let schema = gnoblin_schema::parse_schema("synthetic.toml", source).expect("the schema parses");
        Catalog::new(vec![schema]).expect("the catalog builds")
    }

    /// A namespace function is a method the host installs without a receiver. `has_method`
    /// reports it like any other method, so a call to it is not refused as unknown.
    #[test]
    fn has_method_sees_namespace_functions() {
        let classes = TreeClasses::new(synthetic_catalog(
            r#"
namespace = "tree"
version = "0.2.0"

[[object]]
name = "node"
since = "0.2.0"

[[object.method]]
name = "ping"
since = "0.2.0"
function = true
"#,
        ))
        .expect("the tree namespace is valid");
        assert!(classes.has_method("node", "ping"), "a namespace function is a method");
        assert!(!classes.has_method("node", "missing"), "an unknown method is not one");
    }

    /// A property whose schema type has no value kind fails the catalog load, so the gap
    /// cannot reach a `set` at run time.
    #[test]
    fn unmapped_schema_type_is_a_construction_error() {
        let error = TreeClasses::new(synthetic_catalog(
            r#"
namespace = "tree"
version = "0.2.0"

[[object]]
name = "node"
since = "0.2.0"

[[object.property]]
name = "nums"
type = "list<uint>"
since = "0.2.0"
"#,
        ))
        .expect_err("list<uint> has no value kind");
        assert!(error.contains("node.nums"), "the error names the property: {error}");
    }
}
