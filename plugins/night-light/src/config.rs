//! The plugin's block of `config.kdl` (`g.config()`, `g.on_config`): how warm the night is, how white the day is, and when the
//! night starts and ends: at fixed times, or at sunset and sunrise where the latitude and longitude say. A key with a mistake is
//! reported with its place and keeps its default.

use gnoblin::config::{Block, Problem};

/// The keys of the block.
const KEYS: &[&str] = &[
    "temperature",
    "day-temperature",
    "from",
    "to",
    "latitude",
    "longitude",
    "transition",
];

/// The colour temperatures the block takes, in kelvin.
pub(crate) const KELVIN: std::ops::RangeInclusive<i64> = 1000..=10000;

/// When the night is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Schedule {
    /// From and to these local times, in minutes after midnight.
    Fixed { from: u32, to: u32 },
    /// From sunset to sunrise at this place, in degrees (north and east are positive).
    Sun { latitude: f64, longitude: f64 },
}

/// What the block says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    /// The white point of the night, in kelvin.
    pub(crate) temperature: u32,
    /// The white point of the day, in kelvin: the screen's own colours are this.
    pub(crate) day_temperature: u32,
    pub(crate) schedule: Schedule,
    /// The minutes the night takes to fade in after it starts, and to fade out before it ends.
    pub(crate) transition: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            temperature: 4000,
            day_temperature: 6500,
            schedule: Schedule::Fixed {
                from: 20 * 60,
                to: 7 * 60,
            },
            transition: 30,
        }
    }
}

/// The settings `block` says, and a problem for each mistake in it.
pub(crate) fn read(block: &Block) -> (Settings, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut settings = Settings::default();
    let mut keep = |result: Result<(), Problem>| {
        if let Err(problem) = result {
            problems.push(problem);
        }
    };
    keep(kelvin(block, "temperature").map(|found| {
        if let Some(found) = found {
            settings.temperature = found;
        }
    }));
    keep(kelvin(block, "day-temperature").map(|found| {
        if let Some(found) = found {
            settings.day_temperature = found;
        }
    }));
    keep(block.get("transition").and_then(|found| {
        found.map_or(Ok(()), |node| {
            let minutes = node.int()?;
            settings.transition = u32::try_from(minutes)
                .ok()
                .filter(|minutes| *minutes <= 720)
                .ok_or_else(|| node.problem(format!("`transition` takes minutes from 0 to 720, got {minutes}")))?;
            Ok(())
        })
    }));
    let mut from = None;
    let mut to = None;
    keep(time(block, "from").map(|found| from = found));
    keep(time(block, "to").map(|found| to = found));
    let mut latitude = None;
    let mut longitude = None;
    keep(degrees(block, "latitude", 90.0).map(|found| latitude = found));
    keep(degrees(block, "longitude", 180.0).map(|found| longitude = found));
    let place = |name: &str| block.get(name).ok().flatten();
    match (latitude, longitude) {
        (Some(latitude), Some(longitude)) => {
            if let Some(node) = place("from").or_else(|| place("to")) {
                problems.push(node.problem(
                    "`from` and `to` are not read with a `latitude` and `longitude`: the night runs from sunset to sunrise",
                ));
            }
            settings.schedule = Schedule::Sun { latitude, longitude };
        }
        (Some(_), None) | (None, Some(_)) => {
            if let Some(node) = place("latitude").or_else(|| place("longitude")) {
                problems.push(node.problem("write `latitude` and `longitude` together; the times are used"));
            }
        }
        (None, None) => {}
    }
    if let Schedule::Fixed {
        from: stock_from,
        to: stock_to,
    } = settings.schedule
    {
        settings.schedule = Schedule::Fixed {
            from: from.unwrap_or(stock_from),
            to: to.unwrap_or(stock_to),
        };
    }
    (settings, problems)
}

/// The kelvin of `name`, if the block has it.
fn kelvin(block: &Block, name: &str) -> Result<Option<u32>, Problem> {
    let Some(node) = block.get(name)? else {
        return Ok(None);
    };
    let value = node.int()?;
    if !KELVIN.contains(&value) {
        return Err(node.problem(format!(
            "`{name}` takes kelvin from {} to {}, got {value}",
            KELVIN.start(),
            KELVIN.end()
        )));
    }
    Ok(u32::try_from(value).ok())
}

/// The time of `name` (`"HH:MM"`, 24-hour) in minutes after midnight, if the block has it.
fn time(block: &Block, name: &str) -> Result<Option<u32>, Problem> {
    let Some(node) = block.get(name)? else {
        return Ok(None);
    };
    let text = node.string()?;
    parse_time(text)
        .map(Some)
        .ok_or_else(|| node.problem(format!("`{name}` takes a time as \"HH:MM\" (24-hour), got \"{text}\"")))
}

/// Minutes after midnight of `HH:MM`.
pub(crate) fn parse_time(text: &str) -> Option<u32> {
    let (hours, minutes) = text.split_once(':')?;
    if hours.is_empty() || hours.len() > 2 || minutes.len() != 2 {
        return None;
    }
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// The degrees of `name`, from `-limit` to `limit`, if the block has it.
fn degrees(block: &Block, name: &str, limit: f64) -> Result<Option<f64>, Problem> {
    let Some(node) = block.get(name)? else {
        return Ok(None);
    };
    let value = node.float()?;
    if !(-limit..=limit).contains(&value) {
        return Err(node.problem(format!("`{name}` takes degrees from -{limit} to {limit}, got {value}")));
    }
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use gnoblin_kdl::{Options, load, read_sections};

    use super::*;

    /// The settings and mistakes of a `config.kdl` holding `text`, as the core hands the block to the plugin. Each call reads
    /// from a directory of its own, so tests that run in parallel never share or remove one another's file.
    fn read_text(text: &str) -> (Settings, Vec<String>) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("night-light-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).expect("the file");
        let loaded = load(&path, &Options::default());
        let mut found = Vec::new();
        let sections = read_sections(&loaded.nodes, &[], &loaded.sources, &mut found);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(found.is_empty(), "the section reads: {found:?}");
        let block = sections
            .iter()
            .find(|section| section.name == "night-light")
            .map(|section| Block::from_records(&section.block).expect("the records"))
            .unwrap_or_default();
        let (settings, problems) = read(&block);
        (settings, problems.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn no_keys_is_the_stock_night() {
        let (settings, problems) = read_text("night-light true\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn every_key_is_read() {
        let (settings, problems) = read_text(
            "night-light {\n    temperature 3400\n    day-temperature 6000\n    from \"22:30\"\n    to \"6:15\"\n    transition 45\n}\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings,
            Settings {
                temperature: 3400,
                day_temperature: 6000,
                schedule: Schedule::Fixed {
                    from: 22 * 60 + 30,
                    to: 6 * 60 + 15
                },
                transition: 45,
            }
        );
        let (settings, problems) = read_text("night-light {\n    latitude 53.38\n    longitude -1.47\n}\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            settings.schedule,
            Schedule::Sun {
                latitude: 53.38,
                longitude: -1.47
            }
        );
    }

    #[test]
    fn a_mistake_is_reported_at_its_line_and_that_key_keeps_its_default() {
        let (settings, problems) = read_text(
            "night-light {\n    temperature 200\n    from \"9pm\"\n    latitude 53\n    transition -1\n    shade 3\n}\n",
        );
        assert_eq!(problems.len(), 5, "{problems:?}");
        for (line, text) in [
            (2, "kelvin from 1000 to 10000, got 200"),
            (3, "\"HH:MM\" (24-hour), got \"9pm\""),
            (4, "`latitude` and `longitude` together"),
            (5, "minutes from 0 to 720, got -1"),
            (6, "shade"),
        ] {
            assert!(
                problems
                    .iter()
                    .any(|problem| problem.contains(&format!("config.kdl:{line}")) && problem.contains(text)),
                "line {line}: {problems:?}"
            );
        }
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn times_with_a_place_are_reported_and_the_sun_is_used() {
        let (settings, problems) =
            read_text("night-light {\n    from \"21:00\"\n    latitude 10\n    longitude 20\n}\n");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("config.kdl:2"), "{problems:?}");
        assert_eq!(
            settings.schedule,
            Schedule::Sun {
                latitude: 10.0,
                longitude: 20.0
            }
        );
    }

    #[test]
    fn times_are_24_hour_hours_and_two_digit_minutes() {
        assert_eq!(parse_time("00:00"), Some(0));
        assert_eq!(parse_time("7:05"), Some(425));
        assert_eq!(parse_time("23:59"), Some(1439));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("12:60"), None);
        assert_eq!(parse_time("12:5"), None);
        assert_eq!(parse_time("1200"), None);
    }
}
