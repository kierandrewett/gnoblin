//! Workspaces and the layout driver of `JsShell`, over the shared fake compositor of `tests/common`.
//!
//! The shared fake applies every transaction to a node map at once and echoes it as a change batch. The tree has a root
//! (1) and a primary screen (2) of 1000 by 800; windows are made by `Script::create_window`, which publishes a window
//! with a title and an app id and no size of its own.

use std::fs;
use std::path::Path;
use std::time::Duration;

use gnoblin_js::{JsConfig, JsGeneration, JsShell, stock_modules_in};
use gnoblin_shell_host::supervisor::ManualClock;
use gnoblin_tree_client::tree_mirror::{MirrorValue, TxOp};
use tempfile::TempDir;

mod common;
use common::{FakeCompositor, ROOT, text, timed_config};

type Comp = FakeCompositor;

/// The compositor's script of these tests, over the shared fake: what the compositor does on its own while the shell
/// runs.
#[derive(Clone)]
struct Script(Comp);

impl Script {
    /// A native write of `node.key` the shell did not make.
    fn external_set(&self, node: u64, key: &str, value: MirrorValue) {
        self.0.external_set(node, key, value);
    }

    /// A window the compositor maps: created, parented under the root, with its title and app id.
    fn create_window(&self, id: u64, title: &str) {
        self.0.create_bare_window(id, title, "app");
    }

    /// The compositor destroys `node` on its own, as it does a window whose client closed.
    fn destroy(&self, node: u64) {
        self.0.destroy(node);
    }
}

/// A root and a primary screen of 1000 by 800 (and a window `3` at 10,20 sized 300x200 when `boot_window`).
fn compositor(boot_window: bool) -> Comp {
    let comp = FakeCompositor::new();
    comp.add_node(
        2,
        ROOT,
        "screen",
        vec![
            ("width", MirrorValue::Double(1000.0)),
            ("height", MirrorValue::Double(800.0)),
            ("primary", MirrorValue::Bool(true)),
        ],
    );
    if boot_window {
        comp.add_node(
            3,
            ROOT,
            "window",
            vec![
                ("title", text("term")),
                ("x", MirrorValue::Double(10.0)),
                ("y", MirrorValue::Double(20.0)),
                ("width", MirrorValue::Double(300.0)),
                ("height", MirrorValue::Double(200.0)),
            ],
        );
    }
    comp
}

fn prop(comp: &Comp, node: u64, key: &str) -> f64 {
    comp.number(node, key)
}

/// `x,y,width,height` of a window as the compositor holds it.
fn rect(comp: &Comp, node: u64) -> String {
    comp.rect(node)
}

fn sent(comp: &Comp) -> Vec<Vec<TxOp>> {
    comp.transactions()
}

/// A booted shell with its entry module loaded.
struct Rig {
    shell: JsShell,
    clock: ManualClock,
    /// The core and the std library the shell runs over.
    core: common::native::NativeCore,
    _dir: TempDir,
}

impl Rig {
    /// Moves the shell's clock forward by `ms` milliseconds: a slide is over when the test says so, not when the
    /// machine got there.
    fn advance(&self, ms: u64) {
        self.clock.advance(Duration::from_millis(ms));
    }

    fn frame(&mut self) -> Vec<String> {
        let diagnostics = self.shell.frame().expect("a frame").diagnostics;
        self.core.dispatch(&self.shell);
        diagnostics
    }

    /// Frames until the compositor's echo of the last transaction has been taken in.
    fn settle(&mut self) {
        for _ in 0..3 {
            let diagnostics = self.frame();
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
        }
    }

    fn eval(&mut self, source: &str) -> String {
        self.shell
            .eval(source)
            .expect("the script runs")
            .unwrap_or_else(|| "undefined".to_owned())
    }
}

fn rig(comp: &Comp, init: &str) -> Rig {
    let dir = tempfile::tempdir().expect("a temp dir");
    let root = fs::canonicalize(dir.path()).expect("the temp dir exists");
    fs::write(root.join("shell.ts"), init).expect("shell.ts is written");
    let (config, clock) = timed_config(&root);
    let (mut shell, core) = common::native::shell_over_core(comp, std::sync::Arc::new(clock.clone()), config);
    let diagnostics = shell.load_entry(Path::new("shell.ts")).expect("shell.ts loads");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    Rig {
        shell,
        clock,
        core,
        _dir: dir,
    }
}

const PRELUDE: &str = "import { ClientCollectionListener } from \"gnoblin-core\";\n\
                       import { Workspace, Layout, FloatingLayout, MasterStackLayout, GridLayout, DwindleLayout, \
                       MonocleLayout, StripLayout, CarouselLayout } from \"gnoblin-std\";\n\
                       import \"gnoblin-std\";\n\
                       const g = globalThis as any;\n\
                       g.g = g;\n\
                       g.Workspace = Workspace;\n\
                       g.FloatingLayout = FloatingLayout;\n\
                       g.computes = 0;\n";

fn init(body: &str) -> String {
    format!("{PRELUDE}{body}\n")
}

#[test]
fn workspaces_are_a_mutable_collection_of_objects_a_script_makes() {
    let comp = compositor(false);
    let mut rig = rig(
        &comp,
        &init(
            "const dev = new Workspace('dev', { name: 'Development', layout: new MasterStackLayout() });\n\
             g.dev = dev;\n\
             gnoblin.workspaces.add(dev);\n\
             gnoblin.workspaces.add(new Workspace('web', { layout: new GridLayout() }));\n",
        ),
    );
    assert_eq!(rig.eval("gnoblin.workspaces.length"), "2");
    assert_eq!(rig.eval("gnoblin.workspaces.byId('dev') === dev"), "true");
    assert_eq!(
        rig.eval("dev.name + ',' + gnoblin.workspaces.byId('web').name"),
        "Development,web"
    );
    assert_eq!(
        rig.eval("gnoblin.workspaces.list.map((w) => w.id + ':' + w.layout.constructor.name + ':' + w.index).join()"),
        "dev:MasterStackLayout:0,web:GridLayout:1"
    );
    assert_eq!(
        rig.eval("gnoblin.workspaces.list.find((w) => w.name === 'web').id"),
        "web"
    );
    assert_eq!(rig.eval("gnoblin.workspaces.list.filter((w) => w.active)[0].id"), "dev");
    assert_eq!(
        rig.eval("gnoblin.clients.mutable + ',' + gnoblin.clients.where({}).mutable"),
        "false,false"
    );
    assert_eq!(
        rig.eval("try { gnoblin.workspaces.add(new Workspace('dev')); 'no' } catch (e) { e.code }"),
        "already_exists"
    );
    assert_eq!(
        rig.eval("try { new Workspace(''); 'no' } catch (e) { e.name + ': ' + e.message }"),
        "TypeError: Workspace options.id must be a non-empty string"
    );
    assert_eq!(
        rig.eval("gnoblin.workspaces.remove(dev); gnoblin.workspaces.length"),
        "1"
    );
    assert_eq!(
        rig.eval("gnoblin.workspaces.list[0].active"),
        "true",
        "the active one moved to the first left"
    );
    assert_eq!(rig.eval("dev.index"), "-1");
    assert_eq!(
        rig.eval("gnoblin.workspaces.remove(gnoblin.workspaces.list[0]) + ',' + gnoblin.workspaces.length"),
        "false,1",
        "the last workspace is refused (before: `remove_workspace` of the last one is false)"
    );
    assert_eq!(
        rig.eval("gnoblin.workspaces.clear(); gnoblin.workspaces.length"),
        "0",
        "`clear` empties it"
    );
}

#[test]
fn a_config_with_no_workspace_gets_one_floating_desktop() {
    // Importing the workspace classes made the library the desktop, as in Python and Rust, and the entry declares no workspace: the
    // engine's `begin_desktop` when the entry has loaded gives it the floating `desktop` before anything else runs.
    let comp = compositor(false);
    let mut bare = rig(&comp, &init("export {};"));
    assert_eq!(
        bare.eval("gnoblin.workspaces.list.map((w) => w.id + ':' + w.layout.constructor.name + ':' + w.active).join()"),
        "desktop:FloatingLayout:true"
    );
}

#[test]
fn a_config_that_uses_the_workspaces_and_declares_none_has_the_desktop_once_its_entry_has_loaded() {
    // The entry reads the list and declares nothing: the desktop begins when the entry has loaded, not inside it, so a workspace the
    // entry declares after its first read is never beside a stock one.
    let comp = compositor(false);
    let mut rig = rig(&comp, &init("g.during = gnoblin.workspaces.length;"));
    assert_eq!(rig.eval("String(g.during)"), "0");
    assert_eq!(
        rig.eval("gnoblin.workspaces.list.map((w) => w.id + ':' + w.layout.constructor.name + ':' + w.active).join()"),
        "desktop:FloatingLayout:true"
    );
}

#[test]
fn declared_workspaces_are_the_workspaces_there_are() {
    let comp = compositor(false);
    let mut declared = rig(
        &comp,
        &init(
            "gnoblin.workspaces.add(new Workspace('a', { layout: new MasterStackLayout({ gap: 4 }), gaps: { inner: 4 } }));\n\
             gnoblin.workspaces.add(new Workspace('b', { layout: new GridLayout(), gaps: { inner: 4 } }));\n",
        ),
    );
    assert_eq!(
        declared
            .eval("gnoblin.workspaces.list.map((w) => w.id + ':' + w.layout.constructor.name + ':' + w.active).join()"),
        "a:MasterStackLayout:true,b:GridLayout:false"
    );
    assert_eq!(
        declared.eval("JSON.stringify(gnoblin.workspaces.byId('b').gaps)"),
        r#"{"inner":4,"outer":0}"#
    );
    assert_eq!(declared.eval("gnoblin.workspaces.byId('a') instanceof Object"), "true");
}

#[test]
fn a_workspaces_clients_are_the_same_client_objects_and_adding_one_transfers_it() {
    let comp = compositor(true);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "const a = new Workspace('a');\n\
             const b = new Workspace('b');\n\
             g.a = a; g.b = b; g.log = [];\n\
             gnoblin.workspaces.add(a);\n\
             gnoblin.workspaces.add(b);\n\
             b.on('clientAdded', (c: any) => { g.log.push('b+' + c.id); });\n\
             b.on('clientRemoved', (c: any) => { g.log.push('b-' + c.id); });\n",
        ),
    );
    rig.frame();
    // The window that was there at boot joined the shown workspace, and the second one does too.
    link.create_window(4, "web");
    rig.frame();
    assert_eq!(rig.eval("a.clients.length + ',' + b.clients.length"), "2,0");
    assert_eq!(
        rig.eval("a.clients.members.find((c) => c.id === '3') === gnoblin.clients.get('3')"),
        "true"
    );
    assert_eq!(
        rig.eval("a.clients.members.every((c, i) => c === gnoblin.clients.at(i))"),
        "true"
    );
    assert_eq!(rig.eval("gnoblin.clients.get('4').workspace === a"), "true");

    assert_eq!(
        rig.eval("b.clients.add(gnoblin.clients.get('4')); gnoblin.clients.get('4').workspace === b"),
        "true"
    );
    assert_eq!(rig.eval("a.clients.length + ',' + b.clients.length"), "1,1");
    assert_eq!(rig.eval("a.clients.contains(gnoblin.clients.get('4'))"), "false");
    assert_eq!(
        rig.eval("b.clients.members.find((c) => c.id === '4') === gnoblin.clients.get('4')"),
        "true"
    );
    rig.settle();
    assert_eq!(
        rig.eval("g.log.join()"),
        "b+4",
        "the collection listener hears the transfer"
    );

    // Removing the workspace moves its windows to the first one left; nothing is closed.
    assert_eq!(
        rig.eval("gnoblin.workspaces.remove(b); gnoblin.clients.get('4').workspace === a"),
        "true"
    );
    assert_eq!(
        rig.eval("gnoblin.clients.get('4').alive + ',' + gnoblin.clients.length"),
        "true,2"
    );
    // Taking a window out of a workspace leaves it alive and workspace-less.
    assert_eq!(
        rig.eval("a.clients.remove(gnoblin.clients.get('3')); String(gnoblin.clients.get('3').workspace)"),
        "undefined"
    );
    assert_eq!(rig.eval("gnoblin.clients.get('3').alive"), "true");
    // A window the compositor destroys leaves its workspace.
    link.destroy(4);
    rig.frame();
    assert_eq!(rig.eval("a.clients.length + ',' + gnoblin.clients.length"), "0,1");
    assert_eq!(rig.eval("gnoblin.clients.get('3').alive"), "true");
}

#[test]
fn a_workspace_can_be_subclassed_and_listened_to_through_its_clients() {
    let comp = compositor(true);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "g.log = [];\n\
             class Dev extends Workspace {\n\
             \x20   constructor() {\n\
             \x20       super('dev', { layout: new MasterStackLayout() });\n\
             \x20       this.on('clientAdded', (c: any) => { g.log.push('added ' + c.id); });\n\
             \x20       this.on('clientRemoved', (c: any) => { g.log.push('closed ' + c.id); });\n\
             \x20   }\n\
             }\n\
             g.Dev = Dev;\n\
             gnoblin.workspaces.add(new Dev());\n",
        ),
    );
    // The library hears of the window with the dispatch that follows the engine's frame, and tells the listeners with the next.
    rig.settle();
    assert_eq!(rig.eval("gnoblin.workspaces.list[0].id"), "dev");
    assert_eq!(
        rig.eval("g.log.join()"),
        "added 3",
        "the window that was there at boot joined and was announced"
    );
    link.create_window(4, "two");
    rig.settle();
    assert_eq!(rig.eval("g.log.join()"), "added 3,added 4");
    assert_eq!(rect(&comp, 3), "0,0,500,800");
    link.destroy(3);
    rig.settle();
    assert_eq!(rig.eval("g.log.join()"), "added 3,added 4,closed 3");
    assert_eq!(
        rect(&comp, 4),
        "0,0,1000,800",
        "the remaining window takes the whole area"
    );
}

#[test]
#[ignore = "vrnw: owner decision: the library keeps a workspace natively and the script's `Dev extends Workspace` instance is held weakly by the generated base (`live` in object_base.js), so a script that drops its reference gets a plain Workspace back from Workspaces.list. Fixing it means the runtime holding script instances of retained classes strongly, a lifetime change for every retained class (widgets, frames, views), or a new catalog key for it; either is the owner's call"]
fn the_workspace_collection_hands_back_the_script_subclass_instance() {
    let comp = compositor(false);
    let mut rig = rig(
        &comp,
        &init(
            "class Dev extends Workspace {\n\
             \x20   constructor() { super('dev', { layout: new MasterStackLayout() }); }\n\
             }\n\
             g.Dev = Dev;\n\
             gnoblin.workspaces.add(new Dev());\n",
        ),
    );
    rig.settle();
    assert_eq!(rig.eval("gnoblin.workspaces.list[0] instanceof g.Dev"), "true");
}

#[test]
fn a_new_window_joins_the_shown_workspace_and_show_switches_it() {
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "g.a = new Workspace('a');\n\
             g.b = new Workspace('b');\n\
             gnoblin.workspaces.add(g.a);\n\
             gnoblin.workspaces.add(g.b);\n",
        ),
    );
    rig.frame();
    link.create_window(4, "one");
    rig.frame();
    assert_eq!(rig.eval("gnoblin.clients.get('4').workspace.id"), "a");
    assert_eq!(rig.eval("b.show(); a.active + ',' + b.active"), "false,true");
    link.create_window(5, "two");
    rig.frame();
    assert_eq!(rig.eval("gnoblin.clients.get('5').workspace.id"), "b");
    assert_eq!(
        rig.eval("gnoblin.workspaces.showById('a'); gnoblin.workspaces.show(b); b.active"),
        "true"
    );
    assert_eq!(
        rig.eval("try { gnoblin.workspaces.showById('nowhere'); 'no' } catch (e) { e.code }"),
        "not_found"
    );
}

const COUNTING: &str = "class Counting extends Layout {\n\
                        \x20   inner = new MasterStackLayout();\n\
                        \x20   compute(context: any) { g.computes++; g.lastContext = context; return this.inner.compute(context); }\n\
                        \x20   revision() { return this.inner.revision(); }\n\
                        }\n";

#[test]
fn a_dirty_workspace_computes_once_per_frame_and_its_writes_are_one_transaction() {
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(&format!(
            "{COUNTING}g.tiles = new Workspace('tiles', {{ layout: new Counting() }});\n\
             gnoblin.workspaces.add(g.tiles);\n"
        )),
    );
    rig.settle();
    assert!(sent(&comp).is_empty(), "no window, nothing to write");
    let base = rig.eval("g.computes");

    // Two windows and a field edit in one frame: one compute, one transaction of eight writes.
    link.create_window(3, "one");
    link.create_window(4, "two");
    // The library hears of the windows with the dispatch of the frame, and lays them out in the turn that follows it.
    rig.frame();
    rig.frame();
    assert_eq!(
        rig.eval("g.computes"),
        (base.parse::<u32>().expect("a number") + 1).to_string()
    );
    let txs = sent(&comp);
    assert_eq!(txs.len(), 1, "one transaction");
    assert_eq!(
        txs[0].len(),
        7,
        "the values that differ: width and height of one, x, width, height of the other, and `tiled` on both"
    );
    assert_eq!(rect(&comp, 3), "0,0,500,800");
    assert_eq!(rect(&comp, 4), "500,0,500,800");
    assert_eq!(
        rig.eval(
            "JSON.stringify(g.lastContext.area) + JSON.stringify({ inner: g.lastContext.innerGap, outer: g.lastContext.outerGap }) + g.lastContext.children.length"
        ),
        r#"{"x":0,"y":0,"width":1000,"height":800}{"inner":0,"outer":0}2"#
    );
    rig.settle();
    let computed = rig.eval("g.computes");
    rig.frame();
    rig.frame();
    assert_eq!(
        rig.eval("g.computes"),
        computed,
        "an unchanged workspace is not laid out again"
    );

    // A handler's repeated writes and the layout's are one write per property, the last.
    rig.eval(
        "const c = gnoblin.clients.get('3'); c.x = 5; c.x = 6; c.width = 7;\n\
         g.tiles.layout.inner.ratio = 0.25; g.tiles.invalidate();",
    );
    let before = sent(&comp).len();
    rig.frame();
    // The script's own writes leave with the engine's frame; the library lays the workspace out in the turn that follows and sends
    // what the layout decides as a transaction of its own.
    rig.frame();
    rig.frame();
    let txs = sent(&comp);
    assert_eq!(
        txs.len(),
        before + 1,
        "the script's writes and the layout's leave as one transaction: {:?}",
        &txs[before..]
    );
    let x_writes: Vec<&TxOp> = txs[before]
        .iter()
        .filter(|op| matches!(op, TxOp::Set { node: 3, key, .. } if key == "x"))
        .collect();
    assert_eq!(x_writes.len(), 1, "one x write for node 3: {x_writes:?}");
    assert_eq!(rect(&comp, 3), "0,0,250,800", "the layout's value is the last write");
    assert_eq!(rect(&comp, 4), "250,0,750,800");
}

#[test]
fn the_area_follows_the_screen_and_a_screen_less_tree_lays_nothing_out() {
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut tiled = rig(
        &comp,
        &init(&format!(
            "{COUNTING}gnoblin.workspaces.add(new Workspace('tiles', {{ layout: new Counting() }}));\n"
        )),
    );
    link.create_window(3, "one");
    tiled.settle();
    assert_eq!(rect(&comp, 3), "0,0,1000,800");
    let before = tiled.eval("g.computes");
    link.external_set(2, "width", MirrorValue::Double(500.0));
    link.external_set(2, "height", MirrorValue::Double(300.0));
    tiled.settle();
    assert_eq!(rect(&comp, 3), "0,0,500,300", "the new area is laid out");
    assert_eq!(
        tiled.eval("g.computes"),
        (before.parse::<u32>().expect("a number") + 1).to_string(),
        "once for the two changes"
    );
    // The core's registry is one per process: a rig is gone before the next is made.
    drop(tiled);

    let bare = FakeCompositor::new();
    let mut rig = rig(
        &bare,
        &init(&format!(
            "{COUNTING}gnoblin.workspaces.add(new Workspace('tiles', {{ layout: new Counting() }}));\n"
        )),
    );
    rig.settle();
    assert_eq!(
        rig.eval("g.computes"),
        "0",
        "without a screen there is no area to lay out in"
    );
}

#[test]
#[ignore = "vrnw: TS internal: the TypeScript driver diffed a layout's own enumerable fields; the generated driver asks revision()"]
fn a_layouts_own_fields_are_diffed_and_private_fields_are_not_seen() {
    let comp = compositor(true);
    let mut rig = rig(
        &comp,
        &init(
            "class R extends Layout {\n\
             \x20   #hidden = 0;\n\
             \x20   constructor() { super(); (this as any).radius = 9; }\n\
             \x20   bump() { this.#hidden++; return this.#hidden; }\n\
             \x20   compute(context: any) {\n\
             \x20       g.computes++;\n\
             \x20       g.gap = { inner: context.innerGap, outer: context.outerGap };\n\
             \x20       return context.children.map((node: any, i: number) => ({\n\
             \x20           node,\n\
             \x20           bounds: { x: (this as any).radius * i, y: this.#hidden, width: 100, height: 100 },\n\
             \x20       }));\n\
             \x20   }\n\
             }\n\
             g.R = R;\n\
             g.ws = new Workspace('r', { layout: new R() });\n\
             gnoblin.workspaces.add(g.ws);\n",
        ),
    );
    rig.settle();
    assert_eq!(rig.eval("g.computes"), "1");
    assert_eq!(rect(&comp, 3), "0,0,100,100");
    rig.frame();
    assert_eq!(rig.eval("g.computes"), "1", "nothing changed");

    rig.eval("g.ws.layout.radius = 12");
    rig.settle();
    assert_eq!(
        rig.eval("g.computes"),
        "2",
        "a changed own field marks the workspace dirty"
    );
    assert_eq!(rig.eval("g.ws.layout.bump()"), "1");
    rig.settle();
    assert_eq!(
        rig.eval("g.computes"),
        "2",
        "a #private field is not an own enumerable field and is not seen"
    );
    assert_eq!(
        rect(&comp, 3),
        "0,0,100,100",
        "so the old placement stands until something else changes"
    );

    rig.eval("g.ws.gaps.inner = 8");
    rig.settle();
    assert_eq!(rig.eval("g.computes"), "3", "a gap change is a change");
    assert_eq!(rig.eval("JSON.stringify(g.gap)"), r#"{"inner":8,"outer":0}"#);
    assert_eq!(
        rect(&comp, 3),
        "0,1,100,100",
        "and the private field is read by the compute that follows"
    );

    rig.eval("g.ws.layout = new g.R()");
    rig.settle();
    assert_eq!(rig.eval("g.computes"), "4", "a new layout instance is laid out");
    rig.eval("g.ws.layout = new MonocleLayout()");
    rig.settle();
    assert_eq!(rect(&comp, 3), "0,0,1000,800", "a stock layout by name");
}

#[test]
fn a_workspace_that_is_not_shown_is_laid_out_when_it_is() {
    let comp = compositor(true);
    let mut rig = rig(
        &comp,
        &init(&format!(
            "{COUNTING}g.a = new Workspace('a');\n\
             g.b = new Workspace('b', {{ layout: new Counting() }});\n\
             gnoblin.workspaces.add(g.a);\n\
             gnoblin.workspaces.add(g.b);\n"
        )),
    );
    rig.settle();
    assert_eq!(rig.eval("g.computes"), "0", "b is not shown");
    rig.eval("g.b.clients.add(gnoblin.clients.get('3'))");
    rig.settle();
    assert_eq!(rig.eval("g.computes"), "0", "still not shown");
    assert_eq!(rect(&comp, 3), "10,20,300,200");
    rig.eval("g.b.show()");
    rig.settle();
    assert_eq!(rig.eval("g.computes"), "1");
    assert_eq!(rect(&comp, 3), "0,0,1000,800");
}

#[test]
fn floating_places_a_window_on_arrival_only_and_leaves_a_moved_window_alone() {
    let comp = compositor(true);
    let link = Script(comp.clone());
    {
        let mut c = comp.borrow_mut();
        let window = c.nodes.get_mut(&3).expect("the boot window");
        for (key, value) in [("x", 900.0), ("y", 700.0), ("width", 50.0), ("height", 50.0)] {
            window.props.insert(key.into(), MirrorValue::Double(value));
        }
    }
    let mut rig = rig(&comp, &init("gnoblin.workspaces.add(new Workspace('desktop'));\n"));
    rig.settle();
    assert!(
        sent(&comp).is_empty(),
        "the window that was there at boot is not placed again"
    );
    assert_eq!(rect(&comp, 3), "900,700,50,50");

    link.create_window(4, "new");
    rig.settle();
    assert_eq!(
        rect(&comp, 4),
        "0,0,800,600",
        "a new window is placed, at the default size until it has one"
    );
    let placed = sent(&comp).len();

    // The user moves it; the layout does not pull it back, nor does it touch the other window.
    link.external_set(4, "x", MirrorValue::Double(300.0));
    link.external_set(4, "y", MirrorValue::Double(40.0));
    link.create_window(5, "third");
    rig.settle();
    assert_eq!(rect(&comp, 4), "300,40,800,600");
    assert_eq!(rect(&comp, 3), "900,700,50,50");
    let txs = sent(&comp);
    assert_eq!(txs.len(), placed + 1, "only the third window was placed");
    assert!(
        txs[placed].iter().all(|op| matches!(op, TxOp::Set { node: 5, .. })),
        "{:?}",
        txs[placed]
    );
}

/// The entry of the reload tests: the workspaces `desktop` and `dev`.
fn desktop_and_dev() -> String {
    init(
        "gnoblin.workspaces.add(new Workspace('desktop'));\n\
         gnoblin.workspaces.add(new Workspace('dev', { layout: new MasterStackLayout() }));\n",
    )
}

/// A runtime role over the compositor whose entry declares `desktop` and `dev`; window 4 joins `desktop` and window 3 goes to `dev`: the
/// first generation. A reload of it is the library's own hand-over (`gnoblin-std-impl`, `workspace/carry.rs`).
fn first_generation(comp: &Comp) -> common::native::ReloadRig {
    let mut rig = common::native::ReloadRig::new(comp, &desktop_and_dev(), |root| common::honest_role_config(root));
    Script(comp.clone()).create_window(4, "web");
    rig.settle();
    assert_eq!(
        rig.eval("gnoblin.clients.get('3').workspace.id + gnoblin.clients.get('4').workspace.id"),
        "desktopdesktop"
    );
    rig.eval("gnoblin.workspaces.byId('dev').clients.add(gnoblin.clients.get('3'))");
    rig.settle();
    rig
}

#[test]
fn a_reload_keeps_the_windows_on_the_workspace_of_the_same_id() {
    let comp = compositor(true);
    let mut rig = first_generation(&comp);
    let before = sent(&comp).len();
    rig.reload(&desktop_and_dev());
    assert_eq!(rig.eval("gnoblin.workspaces.length"), "2", "no second desktop");
    assert_eq!(rig.eval("gnoblin.clients.get('3').workspace.id"), "dev");
    assert_eq!(rig.eval("gnoblin.clients.get('4').workspace.id"), "desktop");
    assert_eq!(rig.eval("gnoblin.workspaces.byId('dev').clients.length"), "1");
    assert_eq!(rig.eval("gnoblin.workspaces.byId('desktop').active"), "true");
    assert_eq!(
        sent(&comp).len(),
        before,
        "nothing is placed again, so nothing is written"
    );
}

#[test]
fn a_workspace_missing_from_the_new_config_drops_and_its_windows_go_to_the_first_one() {
    let comp = compositor(true);
    let mut rig = first_generation(&comp);
    let four = rect(&comp, 4);
    rig.reload(&init("gnoblin.workspaces.add(new Workspace('desktop'));\n"));
    assert_eq!(rig.eval("gnoblin.workspaces.length"), "1");
    assert_eq!(rig.eval("String(gnoblin.workspaces.byId('dev'))"), "undefined");
    assert_eq!(
        rig.eval("gnoblin.clients.toList().map((c) => c.workspace.id).join()"),
        "desktop,desktop"
    );
    assert_eq!(rig.eval("gnoblin.workspaces.byId('desktop').clients.length"), "2");
    // The window that moved arrives at a floating workspace and is placed there again; the other stays.
    assert_ne!(rect(&comp, 3), "10,20,300,200");
    assert_eq!(rect(&comp, 4), four);
}

/// Runs `body` with the stock library imported, for helpers that need no host.
fn pure(body: &str) -> String {
    let dir = tempfile::tempdir().expect("a temp dir");
    let root = fs::canonicalize(dir.path()).expect("the temp dir exists");
    let source = format!(
        "import {{ checkPlacements, checkWorkspaceOptions, fieldsChanged, initialWorkspace, layoutFields }} \
         from \"gnoblin-std/workspace\";\n\
         import {{ Layout, MasterStackLayout }} from \"gnoblin-std\";\n\
         const emit = (value: unknown) => {{ (globalThis as any).out = String(value); }};\n{body}\n"
    );
    fs::write(root.join("shell.ts"), source).expect("shell.ts is written");
    let mut config = JsConfig::new(&root);
    for (name, source) in stock_modules_in(&[std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/js")])
        .expect("the stock library reads")
    {
        config = config.embed(name, source);
    }
    let generation = JsGeneration::new(&config, 1).expect("a generation");
    generation
        .eval_module(Path::new("shell.ts"))
        .expect("shell.ts evaluates");
    generation
        .call_budgeted(Duration::from_secs(5), |ctx| ctx.globals().get::<_, String>("out"))
        .expect("the case called emit")
}

#[test]
fn the_pure_helpers_diff_fields_pick_the_initial_workspace_and_check_placements() {
    let got = pure(
        r#"
        const a = new MasterStackLayout();
        const before = layoutFields(a);
        const same = !fieldsChanged(before, layoutFields(a));
        a.ratio = 0.3;
        const edited = fieldsChanged(before, layoutFields(a));
        (a as any).extra = 1;
        const added = fieldsChanged(before, layoutFields(a));
        const thrown = (fn: () => void) => { try { fn(); return "ok"; } catch (e: any) { return e.name + ": " + e.message; } };
        const nodes = [{}, {}];
        emit([
            same, edited, added, fieldsChanged(null, before),
            initialWorkspace([{ active: false, n: 1 }, { active: true, n: 2 }])!.n,
            initialWorkspace([{ active: false, n: 1 }, { active: false, n: 2 }])!.n,
            String(initialWorkspace([])),
            JSON.stringify(checkPlacements([{ node: nodes[1], bounds: { x: 1, y: 2, width: 3, height: 4 } }, { node: nodes[0] }], nodes, "w")),
            thrown(() => checkPlacements({}, nodes, "w")),
            thrown(() => checkPlacements([{ node: {} }], nodes, "w")),
            thrown(() => checkPlacements([{ node: nodes[0], bounds: { x: NaN, y: 0, width: 1, height: 1 } }], nodes, "w")),
            thrown(() => checkPlacements([{ node: nodes[0], bounds: { x: 0, y: 0, width: -1, height: 1 } }], nodes, "w")),
            JSON.stringify(checkWorkspaceOptions({ id: "x", gaps: { inner: 2 } }).gaps),
            thrown(() => checkWorkspaceOptions({ id: "x", color: 1 } as any)),
        ].join("\n"));
        "#,
    );
    assert_eq!(
        got,
        [
            "true",
            "true",
            "true",
            "true",
            "2",
            "1",
            "null",
            r#"[{"node":{},"bounds":{"x":1,"y":2,"width":3,"height":4},"visible":true,"tiled":false,"z":0,"rotation":[0,0,0],"scale":[1,1,1],"offset":null},{"node":{},"bounds":null,"visible":true,"tiled":false,"z":0,"rotation":[0,0,0],"scale":[1,1,1],"offset":null}]"#,
            "TypeError: w: compute must return an array of placements, got [object Object]",
            "TypeError: w: placement 0 is not for one of the workspace's clients",
            "TypeError: w: placement 0 bounds.x must be a finite number",
            "TypeError: w: placement 0 bounds.width must be a finite number of at least 0",
            r#"{"inner":2,"outer":0}"#,
            "TypeError: Workspace options has no \"color\"; expected one of id, name, layout, gaps",
        ]
        .join("\n")
    );
}

/// The kind of a property the compositor holds as a flag.
fn flag(comp: &Comp, node: u64, key: &str) -> Option<bool> {
    match comp.borrow().nodes.get(&node).and_then(|n| n.props.get(key)) {
        Some(MirrorValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

/// The three numbers of a list property as the compositor holds them.
fn list(comp: &Comp, node: u64, key: &str) -> Option<Vec<f64>> {
    match comp.borrow().nodes.get(&node).and_then(|n| n.props.get(key)) {
        Some(MirrorValue::List(value)) => Some(value.clone()),
        _ => None,
    }
}

/// A shell with `layout` on the one workspace `w` and the windows 10, 11 and 12 mapped.
fn three_windows(layout: &str) -> (Comp, Script, Rig) {
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(&format!(
            "gnoblin.workspaces.add(new Workspace('w', {{ layout: {layout} }}));\n"
        )),
    );
    rig.settle();
    for (id, title) in [(10, "a"), (11, "b"), (12, "c")] {
        link.create_window(id, title);
    }
    rig.settle();
    (comp, link, rig)
}

#[test]
fn a_dwindle_workspace_places_its_windows_in_the_split_tree_and_marks_them_tiled() {
    // retired corpus tiling "Dwindle: 2 and 3 windows split the last cell by aspect" through the layout driver: the window
    // that maps second splits the first's cell; the third splits the second's, top and bottom.
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init("gnoblin.workspaces.add(new Workspace('d', { layout: new DwindleLayout() }));\n"),
    );
    rig.settle();
    link.create_window(10, "a");
    rig.settle();
    assert_eq!(rect(&comp, 10), "0,0,1000,800");
    link.create_window(11, "b");
    rig.settle();
    assert_eq!(
        (rect(&comp, 10), rect(&comp, 11)),
        ("0,0,500,800".into(), "500,0,500,800".into())
    );
    link.create_window(12, "c");
    rig.settle();
    assert_eq!(rect(&comp, 12), "500,400,500,400");
    assert_eq!(rect(&comp, 11), "500,0,500,400");
    for id in [10, 11, 12] {
        assert_eq!(flag(&comp, id, "tiled"), Some(true), "window {id} is tiled");
    }
    // The window that closes gives its cell to its sibling.
    link.destroy(11);
    rig.settle();
    assert_eq!(rect(&comp, 12), "500,0,500,800");
}

#[test]
fn a_kiosk_workspace_shows_the_focused_window_and_hides_the_rest_as_focus_moves() {
    // retired corpus tiling "Kiosk" and "Monocle: refocusing shows another window and hides the rest": a change of focus is a
    // reason to lay out again, and the placement's `visible` reaches the window.
    let (comp, link, mut rig) = three_windows("new MonocleLayout()");
    for id in [10, 11, 12] {
        assert_eq!(rect(&comp, id), "0,0,1000,800");
    }
    assert_eq!(
        [10, 11, 12].map(|id| flag(&comp, id, "visible").unwrap_or(true)),
        [true, false, false],
        "with no focus the first window is shown"
    );
    link.external_set(11, "focused", MirrorValue::Bool(true));
    rig.settle();
    assert_eq!(
        [10, 11, 12].map(|id| flag(&comp, id, "visible").unwrap_or(true)),
        [false, true, false]
    );
    link.external_set(11, "focused", MirrorValue::Bool(false));
    link.external_set(12, "focused", MirrorValue::Bool(true));
    rig.settle();
    assert_eq!(
        [10, 11, 12].map(|id| flag(&comp, id, "visible").unwrap_or(true)),
        [false, false, true]
    );
}

#[test]
fn a_strip_workspace_scrolls_to_keep_the_focused_column_in_view_as_focus_moves() {
    // retired corpus strip "a strip lays out one column per window and scrolls to keep the focused one in view": columns are
    // half the strip wide; the focused third column is brought in (x = 500) and the first when focus goes back.
    let (comp, link, mut rig) = three_windows("new StripLayout()");
    assert_eq!(
        [10, 11, 12].map(|id| rect(&comp, id)),
        ["0,0,500,800", "500,0,500,800", "1000,0,500,800"],
        "with no focus the view stays at the start"
    );
    link.external_set(12, "focused", MirrorValue::Bool(true));
    rig.settle();
    assert_eq!(
        [10, 11, 12].map(|id| rect(&comp, id)),
        ["-500,0,500,800", "0,0,500,800", "500,0,500,800"]
    );
    link.external_set(12, "focused", MirrorValue::Bool(false));
    link.external_set(10, "focused", MirrorValue::Bool(true));
    rig.settle();
    assert_eq!(rect(&comp, 10), "0,0,500,800");
    for id in [10, 11, 12] {
        assert!(!flag(&comp, id, "tiled").unwrap_or(false), "a strip does not tile");
    }
}

#[test]
fn a_carousel_workspace_writes_the_depth_and_rotation_of_its_cards_and_a_layout_change_clears_them() {
    let (comp, link, mut rig) = three_windows("new CarouselLayout()");
    link.external_set(10, "focused", MirrorValue::Bool(true));
    rig.settle();
    assert_eq!(
        list(&comp, 10, "rotation"),
        None,
        "the front card has the default rotation"
    );
    let side = list(&comp, 11, "rotation").expect("the next card is turned");
    assert_eq!((side[0], side[2]), (0.0, 0.0));
    assert!(
        (side[1] - std::f64::consts::TAU / 3.0).abs() < 1e-9,
        "a third of the ring: {side:?}"
    );
    assert!(
        prop(&comp, 11, "z") < prop(&comp, 10, "z"),
        "the side card is further back than the front one"
    );
    assert_eq!(rig.eval("gnoblin.clients.get('11').rotation[1] > 0"), "true");
    // Another layout puts every card back.
    rig.eval("gnoblin.workspaces.byId('w').layout = new FloatingLayout()");
    rig.settle();
    for id in [10, 11, 12] {
        assert_eq!(prop(&comp, id, "z"), 0.0);
    }
    assert_eq!(rig.eval("gnoblin.clients.get('11').rotation.join()"), "0,0,0");
    assert_eq!(rig.eval("gnoblin.clients.get('11').scale.join()"), "1,1,1");
}

#[test]
fn showing_a_workspace_hides_the_windows_of_the_one_it_replaces() {
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "gnoblin.workspaces.add(new Workspace('a'));\n\
             gnoblin.workspaces.add(new Workspace('b'));\n",
        ),
    );
    rig.settle();
    link.create_window(10, "a");
    link.create_window(11, "b");
    rig.settle();
    rig.eval("gnoblin.workspaces.byId('b').clients.add(gnoblin.clients.get('11'))");
    rig.settle();
    let visible = |comp: &Comp| [10, 11].map(|id| flag(comp, id, "visible").unwrap_or(true));
    assert_eq!(
        visible(&comp),
        [true, false],
        "only the shown workspace's windows are drawn"
    );
    rig.eval("gnoblin.workspaces.showById('b')");
    rig.settle();
    assert_eq!(visible(&comp), [false, true]);
    rig.eval("gnoblin.workspaces.byId('a').show()");
    rig.settle();
    assert_eq!(visible(&comp), [true, false]);
}

#[test]
fn a_slide_animates_both_workspaces_along_ease_out_and_hides_the_old_one_when_it_ends() {
    // Desk:show: the new workspace comes in from a screen's width away and the old one leaves the other way, over
    // 250 milliseconds on the CSS `ease-out` curve sampled 33 times; the old one is hidden when that is over.
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "gnoblin.workspaces.add(new Workspace('a'));\n\
             gnoblin.workspaces.add(new Workspace('b'));\n",
        ),
    );
    rig.settle();
    link.create_window(10, "a");
    link.create_window(11, "b");
    rig.settle();
    rig.eval("gnoblin.workspaces.byId('b').clients.add(gnoblin.clients.get('11'))");
    rig.settle();
    let (rest_a, rest_b) = (prop(&comp, 10, "x"), prop(&comp, 11, "x"));
    let before = sent(&comp).len();
    rig.eval("gnoblin.workspaces.showById('b', { duration: 300 })");
    rig.settle();
    let animated: Vec<(u64, f64, f64, usize, f64, f64)> = sent(&comp)[before..]
        .iter()
        .flatten()
        .filter_map(|op| match op {
            TxOp::Set {
                node,
                key,
                value: MirrorValue::Double(to),
                seconds: Some(seconds),
                samples: Some(samples),
                ..
            } if key == "x" => Some((
                *node,
                *to,
                *seconds,
                samples.len(),
                samples[0],
                samples[samples.len() - 1],
            )),
            _ => None,
        })
        .collect();
    // The new workspace's window goes to rest, the old one a screen's width left of it.
    assert!(animated.contains(&(11, rest_b, 0.3, 33, 0.0, 1.0)), "{animated:?}");
    assert!(
        animated.contains(&(10, rest_a - 1000.0, 0.3, 33, 0.0, 1.0)),
        "{animated:?}"
    );
    assert!(
        flag(&comp, 10, "visible").unwrap_or(true),
        "the leaving window is drawn while it slides"
    );
    rig.advance(450);
    rig.settle();
    assert_eq!(
        flag(&comp, 10, "visible"),
        Some(false),
        "and hidden when the slide is over"
    );
    assert_eq!(prop(&comp, 10, "x"), rest_a, "back at its rest place");
    assert!(flag(&comp, 11, "visible").unwrap_or(true));
    // The curve is `cubic-bezier(0, 0, 0.58, 1)`: the middle sample is 0.68464.
    let middle = sent(&comp)[before..]
        .iter()
        .flatten()
        .find_map(|op| match op {
            TxOp::Set {
                samples: Some(samples), ..
            } => Some(samples[16]),
            _ => None,
        })
        .expect("an animated write");
    assert!((middle - 0.684_643).abs() < 1e-5, "{middle}");
}

#[test]
fn set_checks_its_timing_and_values_and_writes_nothing_when_one_is_wrong() {
    let comp = compositor(true);
    let mut rig = rig(&comp, &init("export {};"));
    rig.settle();
    let thrown = |rig: &mut Rig, body: &str| {
        rig.eval(&format!(
            "try {{ {body}; 'no' }} catch (e) {{ e.name + ': ' + e.message }}"
        ))
    };
    let before = sent(&comp).len();
    let c = "gnoblin.clients.get('3')";
    assert_eq!(
        thrown(&mut rig, &format!("{c}.set({{ x: 1 }}, {{ duration: -1 }})")),
        "TypeError: gnoblin.requestTransition: duration must be a finite number of milliseconds of at least 0"
    );
    assert_eq!(
        thrown(
            &mut rig,
            &format!("{c}.set({{ x: 1 }}, {{ duration: 1, easing: 'bouncy' }})")
        ),
        "TypeError: \"bouncy\" is not a value of easing (linear, ease, ease-in, ease-out, ease-in-out)"
    );
    assert_eq!(
        thrown(
            &mut rig,
            &format!("{c}.set({{ x: 1, rotation: [1, 2] }}, {{ duration: 1 }})")
        ),
        "TypeError: Client#3.rotation: must be three finite numbers"
    );
    assert_eq!(
        thrown(&mut rig, &format!("{c}.set({{ x: NaN }}, {{ duration: 1 }})")),
        "TypeError: Client#3.x: must be a finite number"
    );
    rig.settle();
    assert_eq!(sent(&comp).len(), before, "a refused set queued nothing");
    // A zero duration is an instant write, and rotation and scale take three numbers.
    rig.eval(&format!(
        "{c}.set({{ x: 42, rotation: [0, 1, 0], scale: [2, 2, 1] }}, {{ duration: 0 }})"
    ));
    rig.settle();
    assert_eq!(prop(&comp, 3, "x"), 42.0);
    assert_eq!(list(&comp, 3, "rotation"), Some(vec![0.0, 1.0, 0.0]));
    assert_eq!(list(&comp, 3, "scale"), Some(vec![2.0, 2.0, 1.0]));
    assert_eq!(
        thrown(&mut rig, &format!("{c}.rotation = [1, 2]")),
        "TypeError: Client#3.rotation: must be three finite numbers"
    );
}

#[test]
fn timers_after_runs_its_function_once_at_the_first_frame_past_the_time() {
    let comp = compositor(false);
    let mut rig = rig(
        &comp,
        &init("g.ran = 0;\ngnoblin.timers.after(200, () => { g.ran += 1; });\n"),
    );
    rig.settle();
    assert_eq!(rig.eval("g.ran"), "0", "not before its time");
    rig.advance(300);
    rig.settle();
    assert_eq!(rig.eval("g.ran"), "1");
    rig.settle();
    assert_eq!(rig.eval("g.ran"), "1", "once");
    assert_eq!(
        rig.eval("try { gnoblin.timers.after(-1, () => {}); 'no' } catch (e) { e.message }"),
        "gnoblin.timers.after: ms must be a finite number from 0 to 86400000"
    );
}

#[test]
#[ignore = "vrnw: TS internal: the engine and the library had two registries, so a window could be known to one and not yet the other; the generated library has one"]
fn a_window_the_library_has_not_heard_of_yet_is_moved_when_it_has() {
    // The engine hears of a window a turn before the library: a script that answers it at once names a window the library does not
    // know, and the move waits for the library to.
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "g.a = new Workspace('a'); g.b = new Workspace('b');\n\
             gnoblin.workspaces.add(g.a); gnoblin.workspaces.add(g.b);\n",
        ),
    );
    rig.settle();
    link.create_window(4, "new");
    // The engine's frame alone: the library has not been dispatched.
    rig.shell.frame().expect("a frame");
    assert_eq!(
        rig.eval("g.b.clients.add(gnoblin.clients.get('4')); 'added'"),
        "added",
        "no error for a window the library does not know yet"
    );
    rig.settle();
    assert_eq!(rig.eval("gnoblin.clients.get('4').workspace.id"), "b");
}

#[test]
fn a_floating_workspace_leaves_a_window_where_the_shell_put_it_when_it_joined() {
    // A listener that places every window at (300, 200) as it is added, and gives it floating bounds there: the floating layout
    // places a window once, when it joins, and a window the shell already put somewhere is where the user wants it.
    let comp = compositor(false);
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        &init(
            "import { ClientState } from 'gnoblin-std';\n\
             gnoblin.workspaces.add(new Workspace('desk', { layout: new FloatingLayout() }));\n\
             gnoblin.clients.addListener({\n\
                 onAdded(client: any): void {\n\
                     client.x = 300; client.y = 200; client.width = 200; client.height = 150;\n\
                     ClientState.of(client).floatingBounds = { x: 300, y: 200, width: 200, height: 150 };\n\
                 },\n\
             });\n",
        ),
    );
    rig.settle();
    link.create_window(10, "under");
    link.create_window(11, "over");
    rig.settle();
    assert_eq!(
        [10, 11].map(|id| rect(&comp, id)),
        ["300,200,200,150", "300,200,200,150"],
        "both windows sit where the listener put them, not in the first free space"
    );
}

/// The `(node, key)` of every write the compositor was sent, in order.
fn written_keys(comp: &Comp) -> Vec<(u64, String)> {
    comp.ops_since(0)
        .into_iter()
        .filter_map(|op| match op {
            TxOp::Set { node, key, .. } => Some((node, key)),
            _ => None,
        })
        .collect()
}

/// A screen, window 3 there at boot and a seat (5), for the shells below that use no workspace.
fn world_with_a_seat() -> Comp {
    let comp = compositor(true);
    comp.add_node(5, ROOT, "seat", vec![]);
    comp
}

#[test]
fn a_shell_that_imports_the_library_and_uses_none_of_it_is_the_desktop_its_python_version_is() {
    // Importing `gnoblin-std` opens its namespace (`B.open`, as Python's `_B.open`), which attaches the library and makes it the
    // desktop in both languages; it begins at the first turn, so a later window is placed. The engine's `begin_desktop` when the entry
    // has loaded adds nothing to that: it never reads `gnoblin.workspaces`, so the seat is not told an active workspace, which only a
    // shell that uses the workspace list gets.
    let comp = world_with_a_seat();
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        "import { gnoblin } from \"gnoblin-core\";\n\
         import \"gnoblin-std\";\n\
         (globalThis as any).root = gnoblin;\n",
    );
    rig.settle();
    link.create_window(10, "late");
    rig.settle();
    let keys = written_keys(&comp);
    assert!(
        keys.contains(&(10, "x".to_owned())),
        "the desktop the import made places a later window: {keys:?}"
    );
    assert!(
        !keys.contains(&(5, "active_workspace".to_owned())),
        "only a shell that uses the workspace list tells the seat its active workspace: {keys:?}"
    );
}

#[test]
fn a_shell_that_imports_the_library_only_for_a_shader_is_the_desktop_its_python_and_rust_versions_are() {
    // examples/19-shader-tint: the shell puts a `ShaderFilter` on the style of every window and uses no workspace. Importing the library
    // attaches it, and the attach makes it the desktop in every language (TypeScript and Python through `gnoblin-std-dyn`'s `object_api`
    // when the module opens its namespace, Rust through `Std::open`), which begins at the first turn: a later window is placed. What only
    // a shell that uses the workspace list gets is not done: the seat is not told an active workspace.
    let comp = world_with_a_seat();
    let link = Script(comp.clone());
    let mut rig = rig(
        &comp,
        "import { gnoblin } from \"gnoblin-core\";\n\
         import { ShaderFilter } from \"gnoblin-std\";\n\
         const TINT = 'fn effect(c: vec4<f32>, uv: vec2<f32>, p: array<f32, 8>, t: f32) -> vec4<f32> { return c; }';\n\
         gnoblin.clients.style.filter = [new ShaderFilter({ source: TINT, params: [1.0, 0.55, 0.2, 0.25] })];\n",
    );
    rig.settle();
    link.create_window(10, "late");
    rig.settle();
    let keys = written_keys(&comp);
    assert!(
        keys.contains(&(3, "effects".to_owned())) && keys.contains(&(10, "effects".to_owned())),
        "the shader reached both windows: {keys:?}"
    );
    assert!(
        keys.contains(&(10, "x".to_owned())),
        "the desktop the attach made places a later window, as in Python and Rust: {keys:?}"
    );
    assert!(
        !keys.contains(&(5, "active_workspace".to_owned())),
        "only a shell that uses the workspace list tells the seat its active workspace: {keys:?}"
    );
}
