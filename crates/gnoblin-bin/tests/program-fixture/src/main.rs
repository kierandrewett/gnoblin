//! The program plugin of the tests of program plugins (`tests/modular/program_plugins.rs`). It exports `fixture::ping`, which answers
//! `pong`, and does what the `mode` of its block says:
//!
//! - `hang`: `<Super>h` runs a callback that never returns, so the program stops answering while the compositor goes on;
//! - `refused`: it asks for each thing a program plugin may not have (the hooks, a served protocol, a provider, a write stage, a
//!   tracker) and logs `fixture: refused WHAT: CODE` for each, or `fixture: allowed WHAT` when one is not refused.
//!
//! It logs `fixture: ready in mode MODE` when its entry function is done.
#![allow(unsafe_code)]

use std::ffi::c_void;

use gnoblin::__private::{abi, api_of, ctx_of, last_error};
use gnoblin::hooks::{Hit, Verdict};
use gnoblin::host::CoreError;
use gnoblin::{Gnoblin, Val};

/// A protocol to ask to serve: the request is refused before the XML is read.
const XML: &str = r#"<protocol name="fixture"><interface name="fixture_v1" version="1"><request name="ping"/></interface></protocol>"#;

#[gnoblin::export("fixture::ping")]
fn ping(_g: &Gnoblin, _args: &[Val]) -> gnoblin::Result<Val> {
    Ok(Val::Text("pong".to_owned()))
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
        _ => {}
    }
    g.log(&format!("fixture: ready in mode {mode}"));
    Ok(())
}
