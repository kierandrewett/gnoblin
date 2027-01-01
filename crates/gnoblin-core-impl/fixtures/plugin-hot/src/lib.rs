//! A plugin for the reload scenarios. Every generation registers one callback that prints its label when the lock is
//! requested. The generation labelled `bad` registers first and then fails its `init`, which is how the tests prove a
//! half-initialised generation is cleaned up and the running one keeps serving; the one labelled `panic` registers first
//! and then panics in `init`.
//!
//! Three labels leave something behind that the loader must see before it unmaps a retired library: `poster` starts a thread
//! that posts to its generation every 100 ms and ends at the first refusal, `forever` starts a thread that never ends, and
//! `pinned` touches a thread-local that needs `Drop`, which glibc then holds the library for until the thread ends.
//!
//! Two features build the other ways a replacement can be unusable: `wrong-abi` exports an entry descriptor built for another
//! ABI major, and `newer-symbol` calls a symbol the core does not export, as a plugin built against a newer core would.

use std::cell::RefCell;
use std::io::Write as _;
use std::time::Duration;

use gnoblin::Gnoblin;

const LABEL: &str = env!("FIXTURE_LABEL");

fn say(line: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

#[cfg(feature = "newer-symbol")]
#[allow(unsafe_code)]
unsafe extern "C" {
    /// A function of a later core: this core does not export it, so the library does not load.
    fn gnoblin_future_call() -> i32;
}

#[cfg_attr(not(feature = "wrong-abi"), gnoblin::main)]
#[cfg_attr(feature = "wrong-abi", allow(dead_code))]
fn main(root: &Gnoblin) -> Result<(), String> {
    let g = root.host();
    g.log(&format!("plugin-hot {LABEL} init"));
    match LABEL {
        "poster" => {
            let poster = g.poster();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(100));
                    if poster.post(|_| {}).is_err() {
                        return;
                    }
                }
            });
        }
        "forever" => {
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                }
            });
        }
        "pinned" => {
            thread_local! {
                static PIN: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
            }
            PIN.with(|pin| pin.borrow_mut().push(1));
        }
        _ => {}
    }
    g.on_signal_named("lock", "requested", |_, _event| {
        say(&format!("[plugin-hot {LABEL}] lock.requested"))
    })
    .map_err(|error| error.to_string())?;
    // The build labelled `rooted` says which root its callbacks are handed: the chord's (`Gnoblin::bind`) and a window listener's (a
    // callback of the generated model) must each be the root its own entry function was given, the root of the generation the callback
    // runs in, and never one of the generation it replaced.
    if LABEL == "rooted" {
        // The address of the root the entry function was given, which a callback's root is compared with.
        let entry: *const Gnoblin = root;
        root.bind("<Super>g", move |g| {
            say(&format!(
                "[plugin-hot {LABEL}] the chord's root is its generation's: {}",
                std::ptr::eq(g, entry)
            ));
        })
        .map_err(|error| error.to_string())?;
        root.on_client_created(move |g, client, _| {
            say(&format!(
                "[plugin-hot {LABEL}] the root of the listener for window {} is its generation's: {}",
                client.id().unwrap_or_default(),
                std::ptr::eq(g, entry)
            ));
        })
        .map_err(|error| error.to_string())?
        .keep();
    }
    if LABEL == "bad" {
        return Err("simulated init failure (bad plugin)".to_owned());
    }
    if LABEL == "panic" {
        panic!("simulated panic in init");
    }
    #[cfg(feature = "newer-symbol")]
    {
        // SAFETY: never reached: the dynamic loader refuses the library for this undefined symbol before `init` runs.
        #[allow(unsafe_code)]
        let _ = unsafe { gnoblin_future_call() };
    }
    Ok(())
}

/// An entry descriptor built for ABI major 2, minor 3: what a plugin written for a future core exports.
#[cfg(feature = "wrong-abi")]
mod foreign {
    use gnoblin::__private::{GnoblinPluginEntry, GnoblinStr, entry};

    static ENTRY: GnoblinPluginEntry = {
        let mut descriptor = entry(GnoblinStr::borrowed("plugin-hot-wrong-abi"));
        descriptor.abi_major = 2;
        descriptor.abi_minor_built = 3;
        descriptor
    };

    #[allow(unsafe_code)]
    #[unsafe(no_mangle)]
    pub extern "C" fn gnoplugin_entry_v1() -> *const GnoblinPluginEntry {
        &ENTRY
    }
}
