//! Bundled plugin `night-light` (opt-in): warms the colours of every output at night.
//!
//! ```kdl
//! night-light {
//!     temperature 4000        // the night's white, in kelvin (1000 to 10000)
//!     day-temperature 6500    // the day's white: the screen's own colours
//!     from "20:00"            // the night, in local time (24-hour)
//!     to "07:00"
//!     // or, instead of from and to, sunset to sunrise here (degrees; north and east are positive):
//!     // latitude 53.38
//!     // longitude -1.47
//!     transition 30           // minutes the night takes to fade in after it starts and out before it ends
//! }
//! ```
//!
//! The plugin writes each output's `colour_matrix` (the screen node's colour transform, applied after the accessibility colour
//! filter and on the lock screen too): each channel scaled by the white of the moment over the day's, moving evenly in mireds.
//! It works out the moment every ten seconds, and when an output comes or the block is saved. By day it writes the matrix empty,
//! which is no transform; when the plugin stops it writes every output's matrix empty.
//!
//! The local time is the std library's `time_format`, read in the session's zone (`TZ`, else `/etc/localtime`) as the lock
//! screen's clock is; sunset and sunrise come from NOAA's sunrise equation for the day.
//!
//! The plugin is opt-in (`gnoblin_kdl::OPT_IN`): with no `night-light` section it is off. `night-light false` turns it off.

mod config;
mod schedule;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::Gnoblin;
use gnoblin::config::Block;
use gnoblin::host::{Host, LogLevel};
use gnoblin::std::TimeFormat;
use gnoblin::std::prelude::*;

use config::Settings;

/// How often the plugin works out the moment: often enough that each step of a fade is too small to see.
const TICK_MS: u32 = 10_000;

/// What the plugin keeps.
struct NightLight {
    settings: Settings,
    /// The matrix last written to every output; `None` writes it again.
    written: Option<Vec<f64>>,
    g: Gnoblin,
}

type Shared = Rc<RefCell<NightLight>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let settings = read(g, &g.config()?);
    let shared: Shared = Rc::new(RefCell::new(NightLight {
        settings,
        written: None,
        g: g.clone(),
    }));
    apply(&shared, g.host());
    {
        let shared = Rc::clone(&shared);
        g.on_config(move |g, block| {
            let settings = read(g, block);
            {
                let mut night_light = shared.borrow_mut();
                night_light.settings = settings;
                night_light.written = None;
            }
            apply(&shared, g.host());
        })?;
    }
    {
        let shared = Rc::clone(&shared);
        g.on_output_connected(move |g, _| {
            shared.borrow_mut().written = None;
            apply(&shared, g.host());
        })?
        .keep();
    }
    {
        let shared = Rc::clone(&shared);
        g.host().every(TICK_MS, move |host| apply(&shared, host))?;
    }
    g.host().on_shutdown(|host| write_all(host, &[]))?;
    Ok(())
}

/// The settings of `block`; every mistake is logged with its place.
fn read(g: &Gnoblin, block: &Block) -> Settings {
    let (settings, problems) = config::read(block);
    for problem in &problems {
        g.report_config(problem);
    }
    settings
}

/// Writes the matrix of this moment to every output, unless it is the one already written.
fn apply(shared: &Shared, host: &Host) {
    let (settings, g) = {
        let night_light = shared.borrow();
        (night_light.settings, night_light.g.clone())
    };
    let Some(clock) = now(&g) else {
        host.log_at(LogLevel::Warn, "night-light: the local time could not be read");
        return;
    };
    let matrix = schedule::matrix(&settings, schedule::night_share(&settings, clock));
    if shared.borrow().written.as_ref() == Some(&matrix) {
        return;
    }
    write_all(host, &matrix);
    shared.borrow_mut().written = Some(matrix);
}

/// Writes `matrix` as every output's `colour_matrix`; an output that refuses it is logged.
fn write_all(host: &Host, matrix: &[f64]) {
    let outputs = match host.outputs() {
        Ok(outputs) => outputs,
        Err(error) => {
            host.log_at(
                LogLevel::Warn,
                &format!("night-light: the outputs could not be read: {error}"),
            );
            return;
        }
    };
    for output in outputs {
        if let Err(error) = output.set_colour_matrix(matrix) {
            host.log_at(
                LogLevel::Warn,
                &format!("night-light: an output's colour_matrix was not written: {error}"),
            );
        }
    }
}

/// The local clock now, from the std library's `time_format`.
fn now(g: &Gnoblin) -> Option<schedule::LocalClock> {
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs_f64()
        * 1000.0;
    let objects = g.objects().ok()?.std().ok()?;
    let formatted = TimeFormat::format_time(&objects, "%Y %j %H %M", unix_ms).ok()?;
    schedule::local_clock(&formatted, unix_ms)
}
