//! The arithmetic of the night light, with no host: how far into the night a local time is, when the sun sets and rises, and the
//! colour matrix of a temperature.

use crate::config::{Schedule, Settings};

/// Minutes in a day.
const DAY: u32 = 24 * 60;

/// The local clock now, as `time_format` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalClock {
    /// 1 is the first of January.
    pub(crate) day_of_year: u32,
    /// Minutes after local midnight.
    pub(crate) minute: u32,
    /// The minutes local time is ahead of UTC.
    pub(crate) utc_offset: i32,
}

/// The local clock read from `"%Y %j %H %M"` of `unix_ms`: the offset from UTC is what local time differs from the UTC time of
/// the same instant.
pub(crate) fn local_clock(formatted: &str, unix_ms: f64) -> Option<LocalClock> {
    let mut fields = formatted.split(' ').map(str::parse::<i64>);
    let (year, day_of_year, hour, minute) = (
        fields.next()?.ok()?,
        fields.next()?.ok()?,
        fields.next()?.ok()?,
        fields.next()?.ok()?,
    );
    #[allow(clippy::cast_possible_truncation)] // the clock is not past i64 minutes
    let utc_minutes = (unix_ms / 60_000.0).floor() as i64;
    let local_days = days_from_civil(year, 1, 1) + day_of_year - 1;
    let local_minutes = local_days * i64::from(DAY) + hour * 60 + minute;
    Some(LocalClock {
        day_of_year: u32::try_from(day_of_year).ok()?,
        minute: u32::try_from(hour * 60 + minute).ok()?,
        utc_offset: i32::try_from(local_minutes - utc_minutes).ok()?,
    })
}

/// The days from 1970-01-01 to `year-month-day` (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// When the sun sets and rises on a day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Sun {
    /// Sunset and sunrise, in local minutes after midnight.
    SetsAndRises { sunset: u32, sunrise: u32 },
    /// The sun does not set (a polar summer).
    Up,
    /// The sun does not rise (a polar winter).
    Down,
}

/// The sun of `day_of_year` at `latitude` and `longitude` (degrees), by NOAA's sunrise equation, in local time `utc_offset`
/// minutes ahead of UTC. Sunset and sunrise are when the sun's centre is 0.833° below the horizon.
pub(crate) fn sun(day_of_year: u32, latitude: f64, longitude: f64, utc_offset: i32) -> Sun {
    let gamma = std::f64::consts::TAU / 365.0 * (f64::from(day_of_year) - 1.0);
    let equation_of_time = 229.18
        * (0.000_075 + 0.001_868 * gamma.cos()
            - 0.032_077 * gamma.sin()
            - 0.014_615 * (2.0 * gamma).cos()
            - 0.040_849 * (2.0 * gamma).sin());
    let declination = 0.006_918 - 0.399_912 * gamma.cos() + 0.070_257 * gamma.sin() - 0.006_758 * (2.0 * gamma).cos()
        + 0.000_907 * (2.0 * gamma).sin()
        - 0.002_697 * (3.0 * gamma).cos()
        + 0.001_48 * (3.0 * gamma).sin();
    let latitude = latitude.to_radians();
    let cos_hour_angle =
        90.833_f64.to_radians().cos() / (latitude.cos() * declination.cos()) - latitude.tan() * declination.tan();
    if cos_hour_angle > 1.0 {
        return Sun::Down;
    }
    if cos_hour_angle < -1.0 || !cos_hour_angle.is_finite() {
        return Sun::Up;
    }
    let hour_angle = cos_hour_angle.acos().to_degrees();
    let local = |utc: f64| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // rem_euclid keeps it in 0..1440
        let minute = (utc + f64::from(utc_offset)).round().rem_euclid(f64::from(DAY)) as u32;
        minute % DAY
    };
    Sun::SetsAndRises {
        sunrise: local(720.0 - 4.0 * (longitude + hour_angle) - equation_of_time),
        sunset: local(720.0 - 4.0 * (longitude - hour_angle) - equation_of_time),
    }
}

/// How far into the night `clock` is: 0 by day, 1 at full night. The night fades in over `transition` minutes from its start and
/// fades out over `transition` minutes up to its end.
pub(crate) fn night_share(settings: &Settings, clock: LocalClock) -> f64 {
    let (from, to) = match settings.schedule {
        Schedule::Fixed { from, to } => (from, to),
        Schedule::Sun { latitude, longitude } => match sun(clock.day_of_year, latitude, longitude, clock.utc_offset) {
            Sun::SetsAndRises { sunset, sunrise } => (sunset, sunrise),
            Sun::Up => return 0.0,
            Sun::Down => return 1.0,
        },
    };
    let length = (to + DAY - from) % DAY;
    let into = (clock.minute + DAY - from) % DAY;
    if length == 0 || into >= length {
        return 0.0;
    }
    if settings.transition == 0 {
        return 1.0;
    }
    let transition = f64::from(settings.transition);
    (f64::from(into) / transition)
        .min(f64::from(length - into) / transition)
        .min(1.0)
}

/// The white point between the day's and the night's at `share` of the night, in kelvin. It moves evenly in mireds (a million
/// over the kelvin), which is how the eye sees a white change.
pub(crate) fn temperature(settings: &Settings, share: f64) -> f64 {
    let day = 1e6 / f64::from(settings.day_temperature);
    let night = 1e6 / f64::from(settings.temperature);
    1e6 / (day + (night - day) * share)
}

/// The red, green and blue of a black body at `kelvin`, from 0 to 1 (Tanner Helland's fit).
pub(crate) fn white_point(kelvin: f64) -> [f64; 3] {
    let t = kelvin / 100.0;
    let red = if t <= 66.0 {
        255.0
    } else {
        329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2)
    };
    let green = if t <= 66.0 {
        99.470_802_586_1 * t.ln() - 161.119_568_166_1
    } else {
        288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
    };
    let blue = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
    };
    [red, green, blue].map(|channel| (channel / 255.0).clamp(0.0, 1.0))
}

/// The screen's `colour_matrix` for `share` of the night: each channel scaled by the night's white over the day's, so the day
/// itself is no transform (empty).
pub(crate) fn matrix(settings: &Settings, share: f64) -> Vec<f64> {
    if share <= 0.0 || settings.temperature == settings.day_temperature {
        return Vec::new();
    }
    let day = white_point(f64::from(settings.day_temperature));
    let now = white_point(temperature(settings, share));
    let mut matrix = vec![0.0; 20];
    for channel in 0..3 {
        matrix[channel * 6] = if day[channel] > 0.0 {
            (now[channel] / day[channel]).min(1.0)
        } else {
            1.0
        };
    }
    matrix[18] = 1.0;
    matrix
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(from: u32, to: u32, transition: u32) -> Settings {
        Settings {
            schedule: Schedule::Fixed { from, to },
            transition,
            ..Settings::default()
        }
    }

    fn at(minute: u32) -> LocalClock {
        LocalClock {
            day_of_year: 172,
            minute,
            utc_offset: 0,
        }
    }

    #[test]
    fn a_fixed_night_across_midnight_fades_in_and_out() {
        let settings = fixed(22 * 60, 6 * 60, 60);
        assert_eq!(night_share(&settings, at(12 * 60)), 0.0);
        assert_eq!(night_share(&settings, at(22 * 60)), 0.0);
        assert_eq!(night_share(&settings, at(22 * 60 + 30)), 0.5);
        assert_eq!(night_share(&settings, at(2 * 60)), 1.0);
        assert_eq!(night_share(&settings, at(5 * 60 + 45)), 0.25);
        assert_eq!(night_share(&settings, at(6 * 60)), 0.0);
        assert_eq!(
            night_share(&fixed(22 * 60, 6 * 60, 0), at(22 * 60)),
            1.0,
            "no transition is a step"
        );
        assert_eq!(
            night_share(&fixed(60, 60, 0), at(60)),
            0.0,
            "an empty night is no night"
        );
    }

    #[test]
    fn the_sun_sets_and_rises_where_almanacs_say() {
        // London on 21 June 2026: sunrise 04:43, sunset 21:21 (BST, UTC+1).
        let Sun::SetsAndRises { sunset, sunrise } = sun(172, 51.5074, -0.1278, 60) else {
            panic!("the sun sets in London in June");
        };
        assert!(sunrise.abs_diff(4 * 60 + 43) <= 3, "sunrise {sunrise}");
        assert!(sunset.abs_diff(21 * 60 + 21) <= 3, "sunset {sunset}");
        // Sydney on 21 December: sunrise 05:41, sunset 20:05 (AEDT, UTC+11).
        let Sun::SetsAndRises { sunset, sunrise } = sun(355, -33.8688, 151.2093, 660) else {
            panic!("the sun sets in Sydney");
        };
        assert!(sunrise.abs_diff(5 * 60 + 41) <= 3, "sunrise {sunrise}");
        assert!(sunset.abs_diff(20 * 60 + 5) <= 3, "sunset {sunset}");
        assert_eq!(sun(172, 78.2, 15.6, 120), Sun::Up, "Svalbard in June");
        assert_eq!(sun(355, 78.2, 15.6, 60), Sun::Down, "Svalbard in December");
    }

    #[test]
    fn the_local_clock_knows_its_offset_from_utc() {
        // 2026-12-06 10:00 UTC.
        let unix_ms = (days_from_civil(2026, 12, 6) * 86_400 + 10 * 3600) as f64 * 1000.0;
        assert_eq!(
            local_clock("2026 340 10 00", unix_ms),
            Some(LocalClock {
                day_of_year: 340,
                minute: 600,
                utc_offset: 0
            })
        );
        assert_eq!(
            local_clock("2026 340 23 00", unix_ms).map(|clock| clock.utc_offset),
            Some(13 * 60)
        );
        assert_eq!(
            local_clock("2026 339 23 30", unix_ms).map(|clock| clock.utc_offset),
            Some(-630)
        );
        // New Year's Eve in UTC, New Year's Day ahead of it.
        let eve = (days_from_civil(2026, 12, 31) * 86_400 + 23 * 3600) as f64 * 1000.0;
        assert_eq!(
            local_clock("2027 001 01 00", eve).map(|clock| clock.utc_offset),
            Some(120)
        );
        assert_eq!(local_clock("12:00", unix_ms), None);
    }

    #[test]
    fn the_day_is_no_transform_and_the_night_is_warmer() {
        let settings = Settings::default();
        assert!(matrix(&settings, 0.0).is_empty());
        let night = matrix(&settings, 1.0);
        assert_eq!(night.len(), 20);
        assert!((night[0] - 1.0).abs() < 1e-9, "red stays: {night:?}");
        assert!(night[6] < 0.9 && night[6] > 0.7, "green drops: {night:?}");
        assert!(night[12] < night[6], "blue drops most: {night:?}");
        assert_eq!(night[18], 1.0);
        let half = matrix(&settings, 0.5);
        assert!(
            half[12] > night[12] && half[12] < 1.0,
            "half the night is between: {half:?}"
        );
        let diagonal = [0, 6, 12, 18];
        assert!(
            night
                .iter()
                .enumerate()
                .all(|(index, value)| diagonal.contains(&index) || *value == 0.0)
        );
        assert!((temperature(&settings, 1.0) - 4000.0).abs() < 1e-6);
        assert!((temperature(&settings, 0.0) - 6500.0).abs() < 1e-6);
    }
}
