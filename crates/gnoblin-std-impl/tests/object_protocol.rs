#![allow(unsafe_code)]
//! The object protocol of `libgnoblin-std` through its C table, in this process: `output_profile`, `output_profiles` and `focus_policy`
//! made, edited and listened to the way a plugin does, over a real core generation. The `#[ignore]`d test measures what a call costs.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use gnoblin_core_abi::{self as abi, GnoblinStr};
use gnoblin_core_impl::host::{self, AttachMode, TreeLinkProvider};
use gnoblin_object::client::{Api, closure};
use gnoblin_object::{ClassId, MemberId, Val};
use gnoblin_std_abi::{ABI_MAJOR, ABI_MINOR, GnoblinStdApi};
use gnoblin_testkit::compositor::FakeCompositor;
use gnoblin_tree_client::tree_mirror::{LinkError, TreeLink};

/// What the core opens when a generation attaches: a clone of the fake compositor. An output profile lives in the display manager,
/// which reads the outputs from the tree.
struct Provider(FakeCompositor);

impl TreeLinkProvider for Provider {
    fn open(&self, _mode: AttachMode) -> Result<Box<dyn TreeLink>, LinkError> {
        Ok(Box::new(self.0.clone()))
    }
}

/// The core's registry is one per process, so the tests of this file take turns.
fn process_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn last_error() -> String {
    // SAFETY: with a null buffer and zero capacity the call only returns the length.
    let len = unsafe { gnoblin_std_impl::gnoblin_std_last_error(std::ptr::null_mut(), 0) };
    let mut buf = vec![0_u8; len + 1];
    // SAFETY: `buf` is writable for `len + 1` bytes.
    let written = unsafe { gnoblin_std_impl::gnoblin_std_last_error(buf.as_mut_ptr(), buf.len()) };
    buf.truncate(written.min(len));
    String::from_utf8_lossy(&buf).into_owned()
}

/// A generation of the core with the std object protocol over it.
struct Rig {
    api: Api,
    ctx: u64,
    _lock: MutexGuard<'static, ()>,
}

impl Rig {
    fn new() -> Rig {
        let lock = process_lock();
        host::reset_session();
        let comp = FakeCompositor::new();
        comp.add_desktop(1000.0, 800.0);
        host::set_tree_link_provider(Box::new(Provider(comp)));
        let ctx = host::open_generation("object-protocol").expect("a generation opens");
        let mut table: *const GnoblinStdApi = std::ptr::null();
        // SAFETY: `table` is a live local the library writes.
        let code = unsafe { gnoblin_std_impl::gnoblin_std_get_api(ABI_MAJOR, ABI_MINOR, &raw mut table) };
        assert_eq!(code, abi::E_OK);
        // SAFETY: the library's table is static.
        let table = unsafe { &*table };
        let mut raw: *const abi::GnoblinObjectApi = std::ptr::null();
        // SAFETY: `raw` is a live local the library writes.
        let code = unsafe { (table.object_api)(ctx, GnoblinStr::borrowed("gnoblin.std"), &raw mut raw) };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        // SAFETY: the table `object_api` returns is static.
        let api = Api::new(unsafe { &*raw }, ctx, last_error);
        Rig { api, ctx, _lock: lock }
    }

    /// Runs the turn: what the library queued is told to the listeners.
    fn turn(&self) {
        // SAFETY: the core's table is static and `dispatch` takes plain values.
        unsafe { (host::api().dispatch)(self.ctx, 0) };
    }

    fn member(&self, class: ClassId, kind: u32, name: &str) -> MemberId {
        self.api
            .member(class, kind, name)
            .expect("the member is in the catalog")
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        host::close_generation(self.ctx);
        host::reset_session();
    }
}

fn texts(value: &Val) -> String {
    value.text().expect("text").to_owned()
}

/// An `output_match` record that names a connector.
fn connector(name: &str) -> Val {
    Val::Record {
        class: 0,
        fields: vec![Val::from(name), Val::None, Val::None, Val::None],
    }
}

#[test]
fn an_output_profile_is_made_edited_and_heard() {
    let rig = Rig::new();
    let api = rig.api;
    let class = api.class("output_profile").expect("the class");
    let matcher = rig.member(class, abi::MEMBER_PROPERTY, "match");
    let id = rig.member(class, abi::MEMBER_PROPERTY, "id");
    let listed = rig.member(class, abi::MEMBER_PROPERTY, "listed");
    let profiles_class = api.class("output_profiles").expect("the class");
    let length = rig.member(profiles_class, abi::MEMBER_PROPERTY, "length");
    let add = rig.member(profiles_class, abi::MEMBER_METHOD, "add");
    let remove = rig.member(profiles_class, abi::MEMBER_METHOD, "remove");
    let by_id = rig.member(profiles_class, abi::MEMBER_METHOD, "by_id");
    let changed = rig.member(profiles_class, abi::MEMBER_SIGNAL, "changed");

    let obj = api
        .create(class, &[(matcher, connector("DP-1"))])
        .expect("an output profile");
    let profiles = api.create(profiles_class, &[]).expect("the profiles");
    assert!(
        !api.get(obj, listed).unwrap().bool().unwrap(),
        "a new profile is in no manager"
    );

    // A listener hears `changed` from the next turn, never inside the call that caused it; a property listener hears the new value.
    let heard = Rc::new(RefCell::new(0_u32));
    let counter = Rc::clone(&heard);
    api.listen(profiles, changed, move |_, _| {
        *counter.borrow_mut() += 1;
        Ok(Val::None)
    })
    .expect("a listener");
    let named = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&named);
    api.listen(obj, id, move |_, args| {
        seen.borrow_mut().push(args[0].text().expect("the new id").to_owned());
        Ok(Val::None)
    })
    .expect("a property listener");

    api.set(obj, id, &Val::from("desk")).expect("the id is writable");
    assert!(
        named.borrow().is_empty(),
        "a listener never runs inside the call that caused the change"
    );
    assert_eq!(texts(&api.get(obj, id).unwrap()), "desk");
    rig.turn();
    assert_eq!(*named.borrow(), vec!["desk".to_owned()]);

    // The list's `changed` comes from the library's notices, which this rig does not pump: what is checked is that the add does not
    // run a listener inside the call.
    let before = *heard.borrow();
    api.call(profiles, add, &[Val::Object { class, obj }])
        .expect("add takes the profile");
    assert_eq!(*heard.borrow(), before, "nothing is told inside the call");
    rig.turn();
    assert_eq!(api.get(profiles, length).unwrap().uint().unwrap(), 1);
    assert!(api.get(obj, listed).unwrap().bool().unwrap());
    assert!(!api.call(profiles, by_id, &[Val::from("desk")]).unwrap().is_none());

    // The checks the catalog implies, and the one the class makes.
    let failure = api
        .set(obj, listed, &Val::Bool(false))
        .expect_err("`listed` is read-only");
    assert_eq!(failure.code, abi::E_TYPE, "{failure}");
    let failure = api.set(obj, id, &Val::Bool(true)).expect_err("the id is text");
    assert_eq!(failure.code, abi::E_TYPE, "{failure}");
    let failure = api.call(profiles, add, &[]).expect_err("add needs its argument");
    assert_eq!(failure.code, abi::E_TYPE, "{failure}");
    let failure = api
        .set(obj, id, &Val::from("elsewhere"))
        .expect_err("a listed profile keeps its id");
    assert!(
        failure
            .message
            .contains("cannot change while the profile is in the manager"),
        "{failure}"
    );

    assert!(
        api.call(profiles, remove, &[Val::Object { class, obj }])
            .unwrap()
            .bool()
            .unwrap()
    );
    rig.turn();

    // A destroyed object's handle is stale for good, even when its slot is used again.
    api.destroy(obj).unwrap();
    assert_eq!(api.get(obj, id).expect_err("stale").code, abi::E_STALE);
    let again = api.create(class, &[(matcher, connector("DP-2"))]).unwrap();
    assert_ne!(again, obj);
    assert_eq!(api.get(obj, id).expect_err("still stale").code, abi::E_STALE);
    api.release(again).unwrap();
    api.release(profiles).unwrap();
}

#[test]
fn the_focus_decisions_cross_as_records_and_enums() {
    let rig = Rig::new();
    let api = rig.api;
    let class = api.class("focus_policy").expect("the class");
    let decision = rig.member(class, abi::MEMBER_METHOD, "focus_decision");
    let mode = api.class("focus_mode").expect("the enum");
    let kind = api.class("focus_event_kind").expect("the enum");
    let value = |class: ClassId, name: &str| Val::Enum {
        class,
        value: api.member(class, abi::MEMBER_VALUE, name).expect("an enum value"),
    };
    // Sloppy focus with rest-to-focus on: an entry asks for the delayed focus, and a held button asks for nothing.
    let settings = Val::Record {
        class: 0,
        fields: vec![
            value(mode, "sloppy"),
            Val::None,
            Val::None,
            Val::Bool(true),
            Val::Double(250.0),
            Val::Bool(true),
        ],
    };
    let event = |name: &str, held: bool| Val::Record {
        class: 0,
        fields: vec![value(kind, name), Val::None, Val::Bool(held)],
    };
    let answer = api
        .call_static(class, decision, &[settings.clone(), event("enter", false)])
        .unwrap();
    let fields = answer.record().unwrap();
    assert!(!fields[0].bool().unwrap(), "rest-to-focus does not focus at once");
    assert_eq!(fields[3].double().unwrap(), 200.0, "it asks for the rest delay");
    assert_eq!(fields[4].double().unwrap(), 250.0, "and auto raise starts on entry");
    let answer = api
        .call_static(class, decision, &[settings, event("enter", true)])
        .unwrap();
    assert!(
        answer
            .record()
            .unwrap()
            .iter()
            .all(|field| matches!(field, Val::Bool(false) | Val::None))
    );
    // A value of the wrong type is refused with the member's name.
    let failure = api
        .call_static(class, decision, &[Val::Bool(true), Val::None])
        .expect_err("not a record");
    assert_eq!(failure.code, abi::E_TYPE, "{failure}");
}

#[test]
fn a_generation_ending_drops_what_a_closure_holds() {
    let rig = Rig::new();
    let api = rig.api;
    let class = api.class("output_profile").unwrap();
    let matcher = rig.member(class, abi::MEMBER_PROPERTY, "match");
    let id = rig.member(class, abi::MEMBER_PROPERTY, "id");
    let obj = api.create(class, &[(matcher, connector("DP-1"))]).unwrap();
    let dropped = Rc::new(RefCell::new(false));
    struct Flag(Rc<RefCell<bool>>);
    impl Drop for Flag {
        fn drop(&mut self) {
            *self.0.borrow_mut() = true;
        }
    }
    let flag = Flag(Rc::clone(&dropped));
    api.listen(obj, id, move |_, _| {
        let _ = &flag;
        Ok(Val::None)
    })
    .unwrap();
    assert!(!*dropped.borrow());
    api.destroy(obj).unwrap();
    assert!(
        *dropped.borrow(),
        "the listener's `drop_user` ran when its object ended"
    );
    // A closure given in a call that fails is not adopted: the caller still owns it.
    let dropped_here = Rc::new(RefCell::new(false));
    let guard = Flag(Rc::clone(&dropped_here));
    let callback = closure(move |_, _| {
        let _ = &guard;
        Ok(Val::None)
    });
    let object = api.create(class, &[(matcher, connector("DP-1"))]).unwrap();
    assert!(api.set(object, id, &Val::Closure(callback)).is_err());
    assert!(
        *dropped_here.borrow(),
        "the failed call's closure was freed by its owner"
    );
}

/// What a call costs across the C table, in nanoseconds. Run it with
/// `cargo test -p gnoblin-std-impl --release --test object_protocol -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn what_a_call_costs() {
    let rig = Rig::new();
    let api = rig.api;
    let class = api.class("output_profile").unwrap();
    let matcher = rig.member(class, abi::MEMBER_PROPERTY, "match");
    let id = rig.member(class, abi::MEMBER_PROPERTY, "id");
    let listed = rig.member(class, abi::MEMBER_PROPERTY, "listed");
    let profiles_class = api.class("output_profiles").unwrap();
    let add = rig.member(profiles_class, abi::MEMBER_METHOD, "add");
    let remove = rig.member(profiles_class, abi::MEMBER_METHOD, "remove");
    let clear = rig.member(profiles_class, abi::MEMBER_METHOD, "clear");
    let changed = rig.member(profiles_class, abi::MEMBER_SIGNAL, "changed");
    let obj = api.create(class, &[(matcher, connector("DP-1"))]).unwrap();
    let profiles = api.create(profiles_class, &[]).unwrap();
    let n: u32 = 200_000;
    let each = |label: &str, run: &mut dyn FnMut()| {
        run();
        let start = Instant::now();
        for _ in 0..n {
            run();
        }
        println!(
            "object-protocol {label}: {:.0} ns",
            start.elapsed().as_nanos() as f64 / f64::from(n)
        );
    };
    each(
        "baseline, an existing typed table function (the core's stats)",
        &mut || {
            let mut counters = abi::GnoblinStats {
                size: size_of::<abi::GnoblinStats>() as u32,
                reserved: 0,
                registrations: 0,
                callbacks: 0,
                panics: 0,
                retired_generations: 0,
                stale_calls: 0,
            };
            // SAFETY: `stats` fills the struct up to the `size` it carries; `counters` is a live local.
            let code = unsafe { (host::api().stats)(rig.ctx, &raw mut counters) };
            assert!(code >= 0);
        },
    );
    each("get of a bool (listed)", &mut || {
        let _ = api.get(obj, listed).unwrap();
    });
    each("get of text (id)", &mut || {
        let _ = api.get(obj, id).unwrap();
    });
    each("set of text (id)", &mut || {
        api.set(obj, id, &Val::from("a profile id")).unwrap()
    });
    each("call of a method, no arguments (clear)", &mut || {
        let _ = api.call(profiles, clear, &[]).unwrap();
    });
    each("lookup of a member id by name", &mut || {
        let _ = api.member(class, abi::MEMBER_PROPERTY, "listed").unwrap();
    });
    each("lookup of a class id by name", &mut || {
        let _ = api.class("output_profile").unwrap();
    });
    // The list does not grow: an add and a remove of one profile, so what is timed is the call and not a longer list.
    each("two calls with an object argument (add, remove)", &mut || {
        let _ = api.call(profiles, add, &[Val::Object { class, obj }]).unwrap();
        let _ = api.call(profiles, remove, &[Val::Object { class, obj }]).unwrap();
    });
    each("subscribe and unsubscribe", &mut || {
        let reg = api.listen(profiles, changed, |_, _| Ok(Val::None)).unwrap();
        api.unlisten(reg).unwrap();
    });
    let heard = Rc::new(RefCell::new(0_u32));
    let counter = Rc::clone(&heard);
    api.listen(profiles, changed, move |_, _| {
        *counter.borrow_mut() += 1;
        Ok(Val::None)
    })
    .unwrap();
    each("the turn with nothing to tell (dispatch)", &mut || rig.turn());
    *heard.borrow_mut() = 0;
    let start = Instant::now();
    for _ in 0..n {
        api.call(profiles, add, &[Val::Object { class, obj }]).unwrap();
        rig.turn();
        api.call(profiles, remove, &[Val::Object { class, obj }]).unwrap();
        rig.turn();
    }
    let per = start.elapsed().as_nanos() as f64 / f64::from(n);
    println!("object-protocol two calls that change, two signals delivered into a closure, two turns: {per:.0} ns");
    assert_eq!(*heard.borrow(), 2 * n);
}
