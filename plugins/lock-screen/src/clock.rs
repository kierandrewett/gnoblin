//! The time the card shows: hours and minutes in local time, written by the std library's `time_format`, which reads the zone as
//! the rest of the session does (`TZ`, else `/etc/localtime`).

use gnoblin::Gnoblin;
use gnoblin::stdlib::TimeFormat;
use gnoblin::stdlib::prelude::*;

/// The local time now as `HH:MM`, or `--:--` when the std library cannot say.
pub(crate) fn now_hours_minutes(g: &Gnoblin) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0);
    let Some(objects) = g.objects().ok().and_then(|objects| objects.std().ok()) else {
        return "--:--".to_owned();
    };
    TimeFormat::format_time(&objects, "%H:%M", now).unwrap_or_else(|_| "--:--".to_owned())
}
