#![allow(unsafe_code)]
//! A style that selects on the session's colour scheme (`style_query.scheme`): it applies while the appearance prefers it, comes off when
//! the preference changes, and costs a plugin that never names `scheme` nothing.
//!
//! The compositor's `settings` object is a fake owner connection the test publishes to, as the core's own tests do; the windows are the
//! fake compositor's, so what a style wrote is read back from the window's node.

#[path = "ui/rig.rs"]
mod rig;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use gnoblin_core_abi::MEMBER_METHOD;
use gnoblin_core_impl::host;
use gnoblin_core_impl::verbs::{self, VerbCall, VerbLink, VerbLinkProvider};
use gnoblin_model::Value;
use gnoblin_object::{Fail, Val};
use gnoblin_tree_client::tree_mirror::MirrorValue;
use rig::{Rig, W, d, t};

/// The properties of the compositor's `settings` object, and how often a plugin opened a connection to read them.
#[derive(Clone, Default)]
struct Settings {
    published: Arc<Mutex<BTreeMap<String, Value>>>,
    opened: Arc<AtomicUsize>,
}

impl Settings {
    fn publish(&self, name: &str, value: Value) {
        self.published
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), value);
        verbs::property_changed("settings", name);
    }
}

impl VerbLink for Settings {
    fn call(&mut self, _call: VerbCall) -> Result<(), String> {
        Err("this connection makes no calls".to_owned())
    }

    fn property(&self, class: &str, name: &str) -> Option<Value> {
        if class != "settings" {
            return None;
        }
        self.published
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned()
    }
}

impl VerbLinkProvider for Settings {
    fn open(&self) -> Result<Box<dyn VerbLink>, String> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(self.clone()))
    }
}

/// A generation over one window (node 3) with the library open and the settings connection the test publishes to.
fn world() -> (Rig, Settings) {
    let rig = Rig::scratch_policy(1);
    let settings = Settings::default();
    host::set_verb_link_provider(Box::new(settings.clone()));
    // SAFETY: the table's functions take the generation's context.
    assert_eq!(unsafe { (rig.std.open)(rig.ctx) }, 0);
    (rig, settings)
}

fn sfn(rig: &Rig, name: &str, args: &[Val]) -> Result<Val, Fail> {
    let class = rig.api.class("style").expect("the class");
    let member = rig.api.member(class, MEMBER_METHOD, name).expect("the function");
    rig.api.call_static(class, member, args)
}

fn handle(rig: &Rig, value: Val) -> W {
    match value {
        Val::Object { class, obj } => W {
            api: rig.api,
            class,
            obj,
        },
        other => panic!("not an object: {other:?}"),
    }
}

/// The style of every window.
fn clients(rig: &Rig) -> W {
    handle(rig, sfn(rig, "of_clients", &[]).expect("the style of every window"))
}

/// A `style_query` that names only `scheme`.
fn scheme_query(scheme: &str) -> Val {
    let mut fields = vec![Val::None; 15];
    fields.push(t(scheme));
    Val::Record { class: 0, fields }
}

/// The opacity the window's node holds, which is what a style wrote.
fn opacity(rig: &Rig) -> f64 {
    match rig
        .comp
        .borrow()
        .nodes
        .get(&3)
        .and_then(|node| node.props.get("opacity"))
    {
        Some(MirrorValue::Double(value)) => *value,
        other => panic!("the window has no opacity: {other:?}"),
    }
}

fn prefer(settings: &Settings, rig: &mut Rig, scheme: u64) {
    settings.publish("color_scheme", Value::Uint(scheme));
    rig.settle();
}

/// The style a plugin wrote by the scheme applies while the session prefers it, and comes off when the preference changes: with `default`
/// and `prefer-light` both `light`, and with no code of the plugin's running at the change.
#[test]
fn a_style_selected_by_scheme_applies_while_the_session_prefers_it_and_stops_when_it_does_not() {
    let (mut rig, settings) = world();
    rig.settle();
    let global = clients(&rig);
    let dark = handle(&rig, global.call("where", &[scheme_query("dark")]));
    dark.set("opacity", d(0.5));
    let light = handle(&rig, global.call("where", &[scheme_query("light")]));
    light.set("opacity", d(0.9));
    rig.settle();
    assert_eq!(opacity(&rig), 0.9, "a session that states no preference is light");

    prefer(&settings, &mut rig, 1);
    assert_eq!(opacity(&rig), 0.5, "prefer-dark is dark");

    prefer(&settings, &mut rig, 2);
    assert_eq!(opacity(&rig), 0.9, "prefer-light is light");

    prefer(&settings, &mut rig, 1);
    assert_eq!(opacity(&rig), 0.5);
    prefer(&settings, &mut rig, 0);
    assert_eq!(opacity(&rig), 0.9, "default is light");
}

/// The scheme is the session's when the selection was made: a session that already prefers dark starts dark.
#[test]
fn a_selection_made_while_the_session_prefers_dark_applies_at_once() {
    let (mut rig, settings) = world();
    settings.publish("color_scheme", Value::Uint(1));
    rig.settle();
    let global = clients(&rig);
    handle(&rig, global.call("where", &[scheme_query("dark")])).set("opacity", d(0.4));
    rig.settle();
    assert_eq!(opacity(&rig), 0.4);
    prefer(&settings, &mut rig, 2);
    assert_eq!(
        opacity(&rig),
        1.0,
        "nothing sets the opacity while the session prefers light"
    );
}

#[test]
fn a_scheme_that_is_neither_dark_nor_light_is_refused() {
    let (rig, _settings) = world();
    let global = clients(&rig);
    let refused = global
        .try_call("where", &[scheme_query("prefer-dark")])
        .expect_err("not a scheme a query names");
    assert!(refused.message.contains("StyleQuery.scheme"), "{refused}");
    assert!(refused.message.contains("prefer-dark"), "{refused}");
}

/// The library asks the core for its connection to the compositor only for a selection that names `scheme`.
#[test]
fn the_appearance_is_followed_only_once_a_selection_names_the_scheme() {
    let (mut rig, settings) = world();
    let global = clients(&rig);
    handle(
        &rig,
        global.call(
            "where",
            &[Val::Record {
                class: 0,
                fields: vec![Val::None, t("foot")],
            }],
        ),
    )
    .set("opacity", d(0.8));
    rig.settle();
    assert_eq!(settings.opened.load(Ordering::SeqCst), 0, "no selection names `scheme`");
    handle(&rig, global.call("where", &[scheme_query("dark")])).set("opacity", d(0.5));
    rig.settle();
    assert_eq!(settings.opened.load(Ordering::SeqCst), 1);
}
