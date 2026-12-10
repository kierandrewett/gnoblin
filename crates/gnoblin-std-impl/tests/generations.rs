#![allow(unsafe_code)]
//! The library over the generations of one plugin, in this process, over the real core and the fake compositor: a generation that is
//! staged and thrown away (a reload whose `init` failed) retires in the library though its shutdown hooks never run, a retiring
//! generation hands its windows to its successor and to no generation that was thrown away, and a generation that retires leaves no
//! entry behind in the maps the library keeps per generation.

use std::sync::{Mutex, MutexGuard, PoisonError};

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinStr};
use gnoblin_core_impl::host::{self, AttachMode, TreeLinkProvider};
use gnoblin_object::Val;
use gnoblin_object::client::Api;
use gnoblin_std_abi::{
    ABI_MAJOR, ABI_MINOR, GnoblinStdApi, GnoblinStdBuiltin, GnoblinStdStats, GnoblinStdWorkspace,
    GnoblinStdWorkspaceSpec,
};
use gnoblin_testkit::compositor::FakeCompositor;
use gnoblin_tree_client::tree_mirror::{LinkError, TreeLink};

/// The window every test has.
const WINDOW: u64 = 3;

/// What the core opens when a generation attaches: a clone of the fake compositor.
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

/// A session of the core over a desktop with one window, and the std library's table. The generations are the test's.
struct Session {
    std: &'static GnoblinStdApi,
    /// The compositor the core attaches to.
    comp: FakeCompositor,
    _lock: MutexGuard<'static, ()>,
}

impl Session {
    fn new() -> Session {
        let lock = process_lock();
        host::reset_session();
        let comp = FakeCompositor::new();
        comp.add_desktop(1000.0, 800.0);
        comp.add_window(WINDOW, "win1", "foot");
        host::set_tree_link_provider(Box::new(Provider(comp.clone())));
        let mut table: *const GnoblinStdApi = std::ptr::null();
        // SAFETY: `table` is a live local the library writes.
        let code = unsafe { gnoblin_std_impl::gnoblin_std_get_api(ABI_MAJOR, ABI_MINOR, &raw mut table) };
        assert_eq!(code, abi::E_OK);
        Session {
            // SAFETY: the library's table is static.
            std: unsafe { &*table },
            comp,
            _lock: lock,
        }
    }

    /// Opens the library's desktop on `ctx` and begins it, as a plugin's `init` does.
    fn open_desktop(&self, ctx: GnoblinCtx) {
        // SAFETY: `open` and `begin_desktop` take only the context.
        assert_eq!(unsafe { (self.std.open)(ctx) }, abi::E_OK, "{}", last_error());
        // SAFETY: as above.
        assert_eq!(unsafe { (self.std.begin_desktop)(ctx) }, abi::E_OK, "{}", last_error());
    }

    /// Makes the workspace `id` on `ctx` and adds it to the list.
    fn workspace(&self, ctx: GnoblinCtx, id: &str) -> GnoblinStdWorkspace {
        let spec = GnoblinStdWorkspaceSpec {
            size: size_of::<GnoblinStdWorkspaceSpec>() as u32,
            reserved: 0,
            id: GnoblinStr::borrowed(id),
            name: GnoblinStr::borrowed(id),
            gap_inner: 0.0,
            gap_outer: 0.0,
            layout: std::ptr::null(),
        };
        let mut workspace = 0;
        // SAFETY: `spec` and `workspace` are live locals for the call.
        let code = unsafe { (self.std.workspace_new)(ctx, &raw const spec, &raw mut workspace) };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        // SAFETY: plain values.
        let code = unsafe { (self.std.workspace_add)(ctx, workspace) };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        workspace
    }

    /// The workspace the library of `ctx` has the window on.
    fn workspace_of_window(&self, ctx: GnoblinCtx) -> GnoblinStdWorkspace {
        let mut workspace = 0;
        // SAFETY: `workspace` is a live local.
        let code = unsafe { (self.std.client_workspace)(ctx, WINDOW, &raw mut workspace) };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        workspace
    }

    /// One turn of the core on `ctx`: what is posted runs and the compositor's changes are heard.
    fn dispatch(&self, ctx: GnoblinCtx) {
        // SAFETY: the core's table is static and `dispatch` takes plain values.
        unsafe { (host::api().dispatch)(ctx, 0) };
    }

    /// The code `stats` answers for `ctx`.
    fn stats_code(&self, ctx: GnoblinCtx) -> i32 {
        let mut stats = GnoblinStdStats {
            size: size_of::<GnoblinStdStats>() as u32,
            reserved: 0,
            workspaces: 0,
            clients: 0,
            collections: 0,
            registrations: 0,
            layout_passes: 0,
            computes: 0,
        };
        // SAFETY: `stats` is a live local whose first field is its size.
        unsafe { (self.std.stats)(ctx, &raw mut stats) }
    }

    /// The object protocol of `gnoblin.std` (`std`) or of the core (`gnoblin.model`) for `ctx`.
    fn objects(&self, ctx: GnoblinCtx, namespace: &str) -> Api {
        let mut raw: *const abi::GnoblinObjectApi = std::ptr::null();
        // SAFETY: `raw` is a live local the library or the core writes.
        let code = unsafe {
            if namespace == "gnoblin.std" {
                (self.std.object_api)(ctx, GnoblinStr::borrowed(namespace), &raw mut raw)
            } else {
                (host::api().object_api)(ctx, GnoblinStr::borrowed(namespace), &raw mut raw)
            }
        };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        // SAFETY: the table `object_api` returns is static.
        Api::new(unsafe { &*raw }, ctx, last_error)
    }

    /// Gives `ctx` one entry in each map the library keeps per generation: a style object, the style of the core's list of windows, a
    /// transition object that has not settled, a built-in layout, and a runtime with a policy running on it (the focus policy, which a
    /// plugin starts: opening the desktop starts none).
    fn hold_one_of_each(&self, ctx: GnoblinCtx) {
        let std = self.objects(ctx, "gnoblin.std");
        let style = std.class("style").expect("the style class");
        let of_clients = std
            .member(style, abi::MEMBER_METHOD, "of_clients")
            .expect("`style.of_clients`");
        std.call_static(style, of_clients, &[])
            .expect("the style of every window");
        let core = self.objects(ctx, "gnoblin.model");
        let service = core.class("gnoblin").expect("the core's root class");
        let root = core.create(service, &[]).expect("the core's root object");
        let clients = core
            .member(service, abi::MEMBER_PROPERTY, "clients")
            .and_then(|member| core.get(root, member))
            .expect("the core's list of windows");
        let augment = std
            .class("client_collection_augment")
            .expect("the augment of the core's collections");
        let held = std.create(augment, &[]).expect("the augment's object");
        let style_of = std
            .member(augment, abi::MEMBER_METHOD, "style")
            .expect("`collection.style`");
        std.call(held, style_of, &[clients])
            .expect("the style of the list of windows");
        let transition = std.class("transition").expect("the transition class");
        let begin = std
            .member(transition, abi::MEMBER_METHOD, "begin")
            .expect("`transition.begin`");
        let commit = std
            .member(transition, abi::MEMBER_METHOD, "commit")
            .expect("`transition.commit`");
        // Default options: a record that names none of its fields.
        let defaults = Val::Record {
            class: 0,
            fields: Vec::new(),
        };
        std.call_static(transition, begin, &[defaults, Val::None])
            .expect("a transition begins");
        let made = std.call_static(transition, commit, &[]).expect("a transition commits");
        assert!(
            matches!(made, Val::Object { .. }),
            "the commit gives the transition: {made:?}"
        );
        let mut builtin: GnoblinStdBuiltin = 0;
        // SAFETY: no options; `builtin` is a live local.
        let code = unsafe {
            (self.std.builtin_new)(
                ctx,
                gnoblin_std_abi::STD_BUILTIN_GRID,
                std::ptr::null(),
                0,
                &raw mut builtin,
            )
        };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        let policy = std.class("focus_policy").expect("the focus policy class");
        let start = std
            .member(policy, abi::MEMBER_METHOD, "start")
            .expect("`focus_policy.start`");
        let focus = std.create(policy, &[]).expect("the focus policy's object");
        std.call(focus, start, &[]).expect("the focus policy starts");
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        host::reset_session();
    }
}

/// What the library keeps for `ctx` that is not empty.
fn kept(ctx: GnoblinCtx) -> Vec<(&'static str, usize)> {
    gnoblin_std_impl::kept_for(ctx)
        .into_iter()
        .filter(|(_, count)| *count != 0)
        .collect()
}

/// How many calls the core refused because their generation had retired, over every generation.
fn stale_calls(ctx: GnoblinCtx) -> u64 {
    let mut stats = abi::GnoblinStats {
        size: size_of::<abi::GnoblinStats>() as u32,
        reserved: 0,
        registrations: 0,
        callbacks: 0,
        panics: 0,
        retired_generations: 0,
        stale_calls: 0,
    };
    // SAFETY: `stats` fills the struct up to the `size` it carries; `stats` is a live local.
    let code = unsafe { (host::api().stats)(ctx, &raw mut stats) };
    assert!(code >= 0);
    stats.stale_calls
}

#[test]
fn an_abandoned_generation_is_retired_in_the_library() {
    let session = Session::new();
    let serving = host::open_generation("serving").expect("a generation opens");
    session.open_desktop(serving);
    // A reload: the new generation opens the library in its `init`, and then fails.
    let staged = host::stage_generation("staged");
    session.open_desktop(staged);
    session.hold_one_of_each(staged);
    assert_eq!(session.stats_code(staged), abi::E_OK);
    host::abandon_generation(staged);
    assert_eq!(
        session.stats_code(staged),
        abi::E_RETIRED,
        "the library refuses the abandoned generation: {}",
        last_error()
    );
    assert_eq!(
        kept(staged),
        [],
        "the library keeps nothing of the abandoned generation"
    );
    // The serving generation is untouched.
    assert_eq!(session.stats_code(serving), abi::E_OK, "{}", last_error());
    host::close_generation(serving);
}

#[test]
fn a_retiring_generation_hands_its_windows_to_its_successor_and_not_to_an_abandoned_one() {
    let session = Session::new();
    let old = host::open_generation("old").expect("a generation opens");
    session.open_desktop(old);
    // The first workspace added replaces the internal one and takes the window; `away` is the one it is moved to.
    let _home = session.workspace(old, "home");
    let away = session.workspace(old, "away");
    // SAFETY: plain values.
    let moved = unsafe { (session.std.client_move_to_workspace)(old, WINDOW, away) };
    assert_eq!(moved, 1, "the window moved: {}", last_error());
    // A reload that failed after its `init` opened the library.
    let failed = host::stage_generation("failed");
    session.open_desktop(failed);
    host::abandon_generation(failed);
    // The next reload commits: the new generation declares the same workspace, the old one ends and retires.
    let new = host::stage_generation("new");
    // SAFETY: `open` takes only the context.
    assert_eq!(unsafe { (session.std.open)(new) }, abi::E_OK, "{}", last_error());
    let away_again = session.workspace(new, "away");
    let refused = stale_calls(new);
    host::end_generation(old);
    host::take_over(new).expect("the new generation takes over");
    host::close_generation(old);
    assert_eq!(
        stale_calls(new),
        refused,
        "the retiring generation called nothing of a generation that had retired"
    );
    // SAFETY: `begin_desktop` takes only the context.
    assert_eq!(
        unsafe { (session.std.begin_desktop)(new) },
        abi::E_OK,
        "{}",
        last_error()
    );
    assert_eq!(
        session.workspace_of_window(new),
        away_again,
        "the successor has the window where the old generation left it"
    );
    host::close_generation(new);
}

/// Opens a generation, gives it one entry in each map kept per generation, and retires it the way a reload or a stop does: its
/// shutdown hooks run, then its registrations go. Returns what the library still keeps for it.
fn kept_after_retire() -> Vec<(&'static str, usize)> {
    let session = Session::new();
    let ctx = host::open_generation("retiring").expect("a generation opens");
    session.open_desktop(ctx);
    session.hold_one_of_each(ctx);
    let before = gnoblin_std_impl::kept_for(ctx);
    for part in [
        "generation",
        "state",
        "objects",
        "style objects",
        "collection styles",
        "transition handles",
        "clients held",
        "runtime",
        "standalone layouts",
    ] {
        assert_ne!(count(&before, part), 0, "{part} is kept before the retire: {before:?}");
    }
    host::close_generation(ctx);
    gnoblin_std_impl::kept_for(ctx)
}

fn count(kept: &[(&'static str, usize)], name: &str) -> usize {
    kept.iter()
        .find(|(part, _)| *part == name)
        .map_or_else(|| panic!("no part named {name}"), |(_, count)| *count)
}

#[test]
fn a_retired_generation_leaves_no_style_object_entry() {
    assert_eq!(count(&kept_after_retire(), "style objects"), 0);
}

#[test]
fn a_retired_generation_leaves_no_collection_style_entry() {
    assert_eq!(count(&kept_after_retire(), "collection styles"), 0);
}

#[test]
fn a_retired_generation_leaves_no_entry_for_a_transition_that_never_settled() {
    assert_eq!(count(&kept_after_retire(), "transition handles"), 0);
}

#[test]
fn a_retired_generation_leaves_nothing_in_the_library() {
    let kept: Vec<_> = kept_after_retire()
        .into_iter()
        .filter(|(_, count)| *count != 0)
        .collect();
    assert_eq!(kept, []);
}

/// The id of the window the library of `ctx` tells of first, read through `ctx`'s own handle of the core's `Client`.
fn first_window_id(session: &Session, ctx: GnoblinCtx) -> String {
    let std = session.objects(ctx, "gnoblin.std");
    let collection = std.class("client_collection").expect("the collection class");
    let all = std
        .member(collection, abi::MEMBER_METHOD, "all")
        .expect("`client_collection.all`");
    let Val::Object { obj: list, .. } = std.call_static(collection, all, &[]).expect("every window") else {
        panic!("`all` answers a collection");
    };
    let members = std
        .member(collection, abi::MEMBER_PROPERTY, "members")
        .and_then(|member| std.get(list, member))
        .expect("the collection's members");
    let Some(Val::Foreign { obj, .. }) = members.list().expect("a list").first().cloned() else {
        panic!("the window is the core's object: {members:?}");
    };
    let core = session.objects(ctx, "gnoblin.model");
    core.class_of(obj)
        .and_then(|class| core.member(class, abi::MEMBER_PROPERTY, "id"))
        .and_then(|member| core.get(obj, member))
        .expect("the client's id")
        .text()
        .expect("the id is text")
        .to_owned()
}

/// Two plugins over the plugin host's one std model see one window: the same id, through a handle each of its own, and the same
/// workspace, before and after one of them moves it.
#[test]
fn two_plugins_see_the_same_window_id_and_the_same_workspace_membership() {
    let session = Session::new();
    let host_ctx = host::open_generation("host").expect("the host's generation opens");
    assert_eq!(
        gnoblin_std_impl::gnoblin_std_init(host_ctx),
        abi::E_OK,
        "{}",
        last_error()
    );
    session.open_desktop(host_ctx);
    let one = host::open_generation("one").expect("a plugin opens");
    let two = host::open_generation("two").expect("a plugin opens");
    session.open_desktop(one);
    session.open_desktop(two);

    let id_one = first_window_id(&session, one);
    let id_two = first_window_id(&session, two);
    assert_eq!(id_one, WINDOW.to_string(), "the first plugin sees the window");
    assert_eq!(id_one, id_two, "both plugins see the same window id");
    assert_eq!(
        session.workspace_of_window(one),
        session.workspace_of_window(two),
        "both plugins have the window on the same workspace"
    );

    // The first workspace added replaces the internal one and takes the window; `away` is the one it is moved to.
    let _home = session.workspace(one, "home");
    let away = session.workspace(one, "away");
    // SAFETY: plain values.
    let moved = unsafe { (session.std.client_move_to_workspace)(one, WINDOW, away) };
    assert_eq!(moved, 1, "the window moved: {}", last_error());
    assert_eq!(
        session.workspace_of_window(two),
        away,
        "the other plugin sees the window on the workspace the first moved it to"
    );
    host::close_generation(two);
    host::close_generation(one);
    host::close_generation(host_ctx);
}

/// A plugin over the plugin host's model that makes a workspace after a window opened is still told, on that workspace, when the window
/// closes: the signal names the window's `Client`, which the core hands out only while the window is open, so the plugin's generation
/// has to have looked the window up before it closed. The plugin's own workspace is the first object of the plugin that tells of windows.
#[test]
fn a_plugin_that_made_its_workspace_after_a_window_opened_hears_the_window_leave_it() {
    let session = Session::new();
    let host_ctx = host::open_generation("host").expect("the host's generation opens");
    assert_eq!(
        gnoblin_std_impl::gnoblin_std_init(host_ctx),
        abi::E_OK,
        "{}",
        last_error()
    );
    session.open_desktop(host_ctx);
    let plugin = host::open_generation("plugin").expect("a plugin opens");
    session.open_desktop(plugin);

    // The workspace takes the window while the plugin holds no object that tells of windows, so the plugin is told nothing of the window
    // coming. Its first such object, the workspace it reads from the list, comes after the window is open.
    session.workspace(host_ctx, "mine");
    session.dispatch(host_ctx);
    let std = session.objects(plugin, "gnoblin.std");
    let core = session.objects(plugin, "gnoblin.model");
    let list_class = std.class("workspaces").expect("the list class");
    let list = std.create(list_class, &[]).expect("the list of workspaces");
    let items = std
        .member(list_class, abi::MEMBER_PROPERTY, "list")
        .and_then(|member| std.get(list, member))
        .expect("the workspaces in the list");
    let Some(Val::Object {
        class: workspace_class,
        obj: workspace,
    }) = items.list().expect("a list").first().cloned()
    else {
        panic!("the list holds the workspace: {items:?}");
    };

    let heard = std::rc::Rc::new(std::cell::Cell::new(None));
    let told = std::rc::Rc::clone(&heard);
    let left = std
        .member(workspace_class, abi::MEMBER_SIGNAL, "client_removed")
        .expect("`workspace.client_removed`");
    std.listen(workspace, left, move |_, args| {
        let Some(Val::Foreign { obj, .. }) = args.first() else {
            panic!("the client that left is the core's object: {args:?}");
        };
        let id = core
            .class_of(*obj)
            .and_then(|class| core.member(class, abi::MEMBER_PROPERTY, "id"))
            .and_then(|member| core.get(*obj, member))
            .expect("the closed window's client can be read");
        told.set(Some((*obj, id.text().expect("the id is text").to_owned())));
        core.release(*obj).unwrap();
        Ok(Val::None)
    })
    .expect("the plugin listens");

    session.comp.destroy(WINDOW);
    for _ in 0..4 {
        session.dispatch(host_ctx);
    }
    let (client, id) = heard
        .take()
        .expect("the workspace told its plugin that the window left");
    assert_eq!(id, WINDOW.to_string());
    let core = session.objects(plugin, "gnoblin.model");
    assert!(
        core.class_of(client).is_err(),
        "once the turn was over the library let go of the plugin's `Client` of the closed window"
    );
    host::close_generation(plugin);
    host::close_generation(host_ctx);
}
