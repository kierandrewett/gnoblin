//! The program plugin of the tests of program plugins (`tests/modular/program_plugins.rs`). It exports `fixture::ping`, which answers
//! `pong`, and does what the `mode` of its block says:
//!
//! - `hang`: `<Super>h` runs a callback that never returns, so the program stops answering while the compositor goes on;
//! - `refused`: it asks for each thing a program plugin may not have (the hooks, a served protocol, a provider, a write stage, a
//!   tracker) and logs `fixture: refused WHAT: CODE` for each, or `fixture: allowed WHAT` when one is not refused;
//! - `hover`: it makes a node at ([`HOVER`]) in the tree, listens to the pointer over it (`fixture: hover enter X Y`, `fixture: hover
//!   leave`, `fixture: hover motion X Y`; the place is the node's own) and keeps its entry function open for [`HOLD`] after the
//!   node is sent, as a program that is slow to start does.
//! - `panel`: it makes a red strip [`PANEL_HEIGHT`] high along the top of every output, in the `top` band, as a bar that a plugin
//!   draws is.
//!
//! It logs `fixture: ready in mode MODE` when its entry function is done.
#![allow(unsafe_code)]

use std::ffi::c_void;

use gnoblin::__private::{abi, api_of, ctx_of, last_error};
use gnoblin::hooks::{Hit, Verdict};
use gnoblin::tree::Pixels;
use gnoblin::{CoreError, Gnoblin, Val};

/// A protocol to ask to serve: the request is refused before the XML is read.
const XML: &str = r#"<protocol name="fixture"><interface name="fixture_v1" version="1"><request name="ping"/></interface></protocol>"#;

#[gnoblin::export("fixture::ping")]
fn ping(_g: &Gnoblin, _args: &[Val]) -> gnoblin::Result<Val> {
    Ok(Val::Text("pong".to_owned()))
}

/// The node of mode `hover` in the output's logical pixels: left, top, width, height.
const HOVER: (f64, f64, f64, f64) = (100.0, 100.0, 200.0, 200.0);

/// How long mode `hover` keeps its entry function open once the node is in the compositor: the generation is staged all that time.
const HOLD: std::time::Duration = std::time::Duration::from_secs(2);

/// Makes the node of mode `hover`, listens to the pointer over it and holds the entry function open.
fn hover(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    let node = host.create_node("buffer")?;
    // The listener comes first: a program's writes reach the compositor while its entry function runs, and the node is
    // pickable as soon as it is inserted.
    let heard = host.on_node_event(&node, |host, event| -> gnoblin::Result<()> {
        match event.kind.as_str() {
            "enter" | "motion" => host.log(&format!("fixture: hover {} {} {}", event.kind, event.x, event.y)),
            "leave" => host.log("fixture: hover leave"),
            _ => {}
        }
        Ok(())
    })?;
    node.set("name", "fixture-hover")?;
    node.set("x", HOVER.0)?;
    node.set("y", HOVER.1)?;
    node.set("width", HOVER.2)?;
    node.set("height", HOVER.3)?;
    host.insert_on_top(&node)?;
    // The listener lives as long as the program does.
    std::mem::forget(heard);
    // Send the node now, so the compositor has it (and the pointer over it) while this generation is still staged.
    host.flush(|_| {})?;
    std::thread::sleep(HOLD);
    Ok(())
}

/// The height of the strip of mode `panel`, in logical pixels.
const PANEL_HEIGHT: f64 = 40.0;

/// One red pixel, premultiplied; the compositor stretches it over the node.
const RED: [u8; 4] = [255, 0, 0, 255];

/// Makes the strip of mode `panel` on every output: a node of the plugin's own in the `top` band, over the windows.
fn panel(g: &Gnoblin) -> gnoblin::Result<()> {
    let host = g.host();
    for output in host.outputs()? {
        let node = host.create_node("buffer")?;
        node.set("name", "fixture-panel")?;
        node.set("x", output.get_f64("x")?)?;
        node.set("y", output.get_f64("y")?)?;
        node.set("width", output.get_f64("width")?)?;
        node.set("height", PANEL_HEIGHT)?;
        node.set("input", false)?;
        node.set("band", "top")?;
        node.set_pixels(&Pixels {
            width: 1,
            height: 1,
            rows: &RED,
            damage: &[],
        })?;
        host.insert_on_top(&node)?;
    }
    Ok(())
}

/// Logs what became of the request `what`: the kind of error it was refused with.
fn say<T>(g: &Gnoblin, what: &str, outcome: Result<T, CoreError>) {
    match outcome {
        Ok(_) => g.log(&format!("fixture: allowed {what}")),
        Err(error) => g.log(&format!("fixture: refused {what}: {:?}", error.kind())),
    }
}

/// Asks for each thing a program plugin may not have.
fn ask_for_the_refused(g: &Gnoblin) {
    let host = g.host();
    say(g, "hook_input", host.input_filter(0, |_, _| Verdict::Pass).map(|_| ()));
    say(g, "hook_hit_test", host.hit_test(0, |_, _| Hit::Default).map(|_| ()));
    say(g, "hook_frame", host.frame_hook(None, |_| false).map(|_| ()));
    say(
        g,
        "protocol_serve",
        host.serve_protocol(XML, "fixture_v1", 1, |_, _| {}).map(|_| ()),
    );
    say(g, "set_write_stage", host.observe_writes(|_, _, _| {}).map(|_| ()));

    let api = api_of(host);
    let ctx = ctx_of(host);
    // SAFETY: the table's own context; a null vtable is never read by a refusal, and a registration would be removed at once.
    let reg = unsafe { (api.provider_register)(ctx, 0, std::ptr::null(), std::ptr::null_mut(), None) };
    if reg == 0 {
        g.log(&format!(
            "fixture: refused provider_register: {}",
            code_of(&last_error())
        ));
    } else {
        // SAFETY: the registration this call made.
        unsafe { (api.remove)(reg) };
        g.log("fixture: allowed provider_register");
    }

    unsafe extern "C" fn tell(
        _user: *mut c_void,
        _obj: abi::GnoblinObj,
        _class: abi::GnoblinClassId,
        _member: abi::GnoblinMemberId,
    ) {
    }
    let mut table: *const abi::GnoblinObjectApi = std::ptr::null();
    // SAFETY: the name is borrowed for the call and `table` is writable.
    let rc = unsafe { (api.object_api)(ctx, abi::GnoblinStr::borrowed("gnoblin.model"), &raw mut table) };
    // SAFETY: a table the core gave.
    match unsafe { table.as_ref() } {
        Some(table) if rc == abi::E_OK => {
            // SAFETY: `tell` ignores its arguments and `user` is never read.
            let rc = unsafe { (table.track)(ctx, Some(tell), std::ptr::null_mut()) };
            if rc == abi::E_OK {
                // SAFETY: clears the tracker this call installed.
                unsafe { (table.track)(ctx, None, std::ptr::null_mut()) };
                g.log("fixture: allowed track");
            } else {
                g.log(&format!("fixture: refused track: {}", code_of(&last_error())));
            }
        }
        _ => g.log(&format!(
            "fixture: the core's object table did not open: {}",
            last_error()
        )),
    }
}

/// The ABI code a last-error text starts with (`E_UNSUPPORTED: ...`), as the SDK's error kinds are spelt.
fn code_of(error: &str) -> String {
    match error.split_once(':').map(|(code, _)| code) {
        Some("E_UNSUPPORTED") => "Unsupported".to_owned(),
        Some(code) => code.to_owned(),
        None => error.to_owned(),
    }
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let block = g.config()?;
    let mode = match block.get("mode") {
        Ok(Some(node)) => node.string().map(str::to_owned).unwrap_or_default(),
        _ => String::new(),
    };
    g.export(ping)?;
    match mode.as_str() {
        "hang" => {
            g.bind("<Super>h", |g| -> () {
                g.log("fixture: hanging");
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            })?;
        }
        "refused" => ask_for_the_refused(g),
        "hover" => hover(g)?,
        "panel" => panel(g)?,
        _ => {}
    }
    g.log(&format!("fixture: ready in mode {mode}"));
    Ok(())
}
