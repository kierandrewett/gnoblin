//! Many plugins in one host: each plugin has its own chain of generations, an event reaches the plugins in load order and each
//! plugin's registrations in the order they were made, and a reload or a failure of one plugin leaves every other plugin's
//! registrations and place in the order as they were.

use std::sync::{Arc, Mutex};

use gnoblin_plugin_host::generation::{
    CallbackOutcome, GenerationHost, GenerationId, GenerationInfo, GenerationState, Listener, PluginId,
};

type Event = u32;

/// Who heard an event, in the order they heard it: `plugin/label`.
type Heard = Arc<Mutex<Vec<String>>>;

/// A staged generation of `plugin`.
fn staged(host: &GenerationHost<Event>, plugin: PluginId, name: &str) -> GenerationId {
    host.new_generation(GenerationInfo {
        plugin,
        plugin_name: name.to_owned(),
        module_path: format!("/plugins/lib{name}.so"),
        ..GenerationInfo::default()
    })
}

/// An active generation of `plugin`.
fn active(host: &GenerationHost<Event>, plugin: PluginId, name: &str) -> GenerationId {
    let id = staged(host, plugin, name);
    host.activate(id).expect("a staged generation activates");
    id
}

/// Registers a listener of `owner` that writes `label` to `heard` for every event.
fn listen(host: &GenerationHost<Event>, owner: GenerationId, label: &str, heard: &Heard) {
    let heard = Arc::clone(heard);
    let label = label.to_owned();
    host.register_listener(
        owner,
        Listener {
            matches: Box::new(|_| true),
            call: Arc::new(move |_| {
                heard.lock().expect("the list").push(label.clone());
                CallbackOutcome::Handled
            }),
        },
        None,
    )
    .unwrap_or_else(|(error, _)| panic!("registers: {error:?}"));
}

/// Publishes one event, dispatches it through `through` and returns who heard it, in order.
fn deliver(host: &GenerationHost<Event>, through: GenerationId, heard: &Heard) -> Vec<String> {
    host.publish(1);
    host.dispatch(through, 0).expect("the dispatch runs");
    std::mem::take(&mut *heard.lock().expect("the list"))
}

#[test]
fn two_plugins_hear_an_event_in_load_order_then_registration_order() {
    let host = GenerationHost::new();
    let heard = Heard::default();
    // The second plugin loads and registers first; the load order still puts the first plugin first.
    let b = active(&host, 2, "b");
    let a = active(&host, 1, "a");
    listen(&host, b, "b1", &heard);
    listen(&host, a, "a1", &heard);
    listen(&host, b, "b2", &heard);
    listen(&host, a, "a2", &heard);
    host.set_order(&[1, 2]);
    assert_eq!(deliver(&host, a, &heard), vec!["a1", "a2", "b1", "b2"]);
    host.set_order(&[2, 1]);
    assert_eq!(deliver(&host, a, &heard), vec!["b1", "b2", "a1", "a2"]);
}

#[test]
fn a_reload_of_one_plugin_keeps_its_place_and_leaves_the_others_registrations() {
    let host = GenerationHost::new();
    let heard = Heard::default();
    host.set_order(&[1, 2, 3]);
    let first = active(&host, 1, "first");
    let second = active(&host, 2, "second");
    let third = active(&host, 3, "third");
    listen(&host, first, "first", &heard);
    listen(&host, second, "second/old", &heard);
    listen(&host, third, "third", &heard);
    assert_eq!(deliver(&host, first, &heard), vec!["first", "second/old", "third"]);

    // The second plugin reloads: its new generation registers after every other registration was made, and still hears the
    // event between the first and the third plugin.
    let next = staged(&host, 2, "second");
    listen(&host, next, "second/new", &heard);
    assert_eq!(
        deliver(&host, first, &heard),
        vec!["first", "second/old", "third"],
        "a staged generation hears nothing"
    );
    host.activate(next).expect("the reload takes over");
    host.run_shutdown_hooks(second);
    assert_eq!(
        host.finish_retire(second),
        1,
        "only the old generation's own registration goes"
    );
    assert_eq!(deliver(&host, first, &heard), vec!["first", "second/new", "third"]);
    assert_eq!((host.registrations_of(first), host.registrations_of(third)), (1, 1));
    assert_eq!(host.plugin_of(next), Some(2));
}

#[test]
fn a_failed_or_stopped_plugin_leaves_the_others_serving_in_their_order() {
    let host = GenerationHost::new();
    let heard = Heard::default();
    host.set_order(&[1, 2, 3]);
    let first = active(&host, 1, "first");
    let second = active(&host, 2, "second");
    let third = active(&host, 3, "third");
    for (owner, label) in [(first, "first"), (second, "second"), (third, "third")] {
        listen(&host, owner, label, &heard);
    }
    // A reload of the third plugin whose `init` failed: the staged generation is abandoned with what it registered.
    let failed = staged(&host, 3, "third");
    listen(&host, failed, "third/failed", &heard);
    assert_eq!(host.finish_retire(failed), 1);
    assert_eq!(host.state_of(third), Some(GenerationState::Active));
    assert_eq!(deliver(&host, second, &heard), vec!["first", "second", "third"]);

    // The first plugin is switched off: its generation retires, and the event goes on reaching the other two.
    host.run_shutdown_hooks(first);
    host.finish_retire(first);
    assert_eq!(deliver(&host, second, &heard), vec!["second", "third"]);
    assert_eq!(
        host.active_on_this_thread(),
        vec![second, third],
        "the running generations of this thread, in load order"
    );
}
