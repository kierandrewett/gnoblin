//! The rules as data: what a rule matches, what it does, and what the rules that match one window add up to. Nothing here touches
//! the session, so every case is a unit test.

pub(crate) use gnoblin_window_match::{Facts, Match};

/// A length on the work area: pixels, or a share of the work area's width or height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Length {
    Pixels(f64),
    Percent(f64),
}

impl Length {
    /// The length in pixels, on a side of the work area `of` pixels long.
    pub(crate) fn resolve(self, of: f64) -> f64 {
        match self {
            Self::Pixels(pixels) => pixels,
            Self::Percent(percent) => of * percent / 100.0,
        }
    }
}

/// When an idle inhibition of a rule holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleInhibit {
    /// While the window is open.
    Open,
    /// While the window has the keyboard.
    Focused,
    /// While the window is fullscreen.
    Fullscreen,
}

/// A border or a shadow of a rule's look, with the values it names.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Border {
    pub(crate) width: f64,
    pub(crate) colour: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Shadow {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) blur: f64,
    pub(crate) spread: f64,
    pub(crate) colour: String,
}

/// What a window gets once, when it first maps.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OnOpen {
    pub(crate) floating: Option<bool>,
    pub(crate) size: Option<(Length, Length)>,
    pub(crate) position: Option<(Length, Length)>,
    pub(crate) centre: Option<bool>,
    /// `cascade true`: a window the rule centres or positions steps down and right, [`CASCADE_STEP`] at a time, off the windows
    /// already there ([`cascade`]).
    pub(crate) cascade: Option<bool>,
    pub(crate) workspace: Option<String>,
    pub(crate) output: Option<String>,
    pub(crate) focus: Option<bool>,
    pub(crate) fullscreen: Option<bool>,
    pub(crate) maximised: Option<bool>,
}

impl OnOpen {
    fn over(&mut self, later: &Self) {
        over(&mut self.floating, &later.floating);
        over(&mut self.size, &later.size);
        over(&mut self.position, &later.position);
        over(&mut self.centre, &later.centre);
        over(&mut self.cascade, &later.cascade);
        over(&mut self.workspace, &later.workspace);
        over(&mut self.output, &later.output);
        over(&mut self.focus, &later.focus);
        over(&mut self.fullscreen, &later.fullscreen);
        over(&mut self.maximised, &later.maximised);
    }

    /// Whether the window is placed by the rule: a size, a position or centring floats it.
    pub(crate) fn places(&self) -> bool {
        self.size.is_some() || self.position.is_some() || self.centre == Some(true)
    }
}

/// How far, in logical pixels, `cascade true` moves a window down and right at each step.
pub(crate) const CASCADE_STEP: f64 = 32.0;

/// The most steps `cascade true` takes before the window stays where it is.
const MAX_CASCADE_STEPS: usize = 32;

/// A rectangle in the compositor's logical pixels: the frame of a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl Frame {
    fn centre(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Where `frame` goes with `cascade true`: moved down and right by [`CASCADE_STEP`] while one of `others` (the frames of the
/// windows already on the same output and workspace) has its top-left corner or its centre less than a step away on both axes, so
/// two windows centred alike (whatever their sizes) or given one position never cover each other exactly. A step that would push
/// the frame past the right or bottom edge of `area` starts again from the area's top-left corner plus one step; after
/// [`MAX_CASCADE_STEPS`] steps the frame stays where it got to.
pub(crate) fn cascade(frame: Frame, others: &[Frame], area: Frame) -> Frame {
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < CASCADE_STEP && (a.1 - b.1).abs() < CASCADE_STEP;
    let taken = |spot: &Frame| {
        others
            .iter()
            .any(|other| near((other.x, other.y), (spot.x, spot.y)) || near(other.centre(), spot.centre()))
    };
    let mut spot = frame;
    for _ in 0..MAX_CASCADE_STEPS {
        if !taken(&spot) {
            break;
        }
        spot.x += CASCADE_STEP;
        spot.y += CASCADE_STEP;
        if spot.x + spot.width > area.x + area.width || spot.y + spot.height > area.y + area.height {
            spot.x = area.x + CASCADE_STEP;
            spot.y = area.y + CASCADE_STEP;
        }
    }
    spot
}

/// What a window has while it matches, and loses when it stops matching.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WhileMatched {
    pub(crate) keep_above: Option<bool>,
    pub(crate) sticky: Option<bool>,
    /// `decoration "none"`: the window has no frame.
    pub(crate) frameless: Option<bool>,
    pub(crate) idle_inhibit: Option<IdleInhibit>,
    pub(crate) opacity: Option<f64>,
    pub(crate) corner_radius: Option<f64>,
    pub(crate) background: Option<String>,
    pub(crate) border: Option<Border>,
    pub(crate) shadow: Option<Shadow>,
}

impl WhileMatched {
    fn over(&mut self, later: &Self) {
        over(&mut self.keep_above, &later.keep_above);
        over(&mut self.sticky, &later.sticky);
        over(&mut self.frameless, &later.frameless);
        over(&mut self.idle_inhibit, &later.idle_inhibit);
        over(&mut self.opacity, &later.opacity);
        over(&mut self.corner_radius, &later.corner_radius);
        over(&mut self.background, &later.background);
        over(&mut self.border, &later.border);
        over(&mut self.shadow, &later.shadow);
    }

    /// Whether the look of the window is the rules' to set.
    pub(crate) fn styles(&self) -> bool {
        self.opacity.is_some()
            || self.corner_radius.is_some()
            || self.background.is_some()
            || self.border.is_some()
            || self.shadow.is_some()
    }
}

/// A later value replaces an earlier one; a value the later rule leaves out keeps the earlier.
fn over<T: Clone>(earlier: &mut Option<T>, later: &Option<T>) {
    if later.is_some() {
        earlier.clone_from(later);
    }
}

/// One `rule` of the block.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rule {
    pub(crate) name: String,
    pub(crate) test: Match,
    pub(crate) on_open: OnOpen,
    pub(crate) while_matched: WhileMatched,
    /// The rule's open actions run again on every window it matches when the block changes.
    pub(crate) reapply_on_reload: bool,
}

/// What every rule that matches `facts` adds up to, in the order they were written: a later rule wins.
pub(crate) fn resolve<'a>(rules: impl IntoIterator<Item = &'a Rule>, facts: &Facts) -> (OnOpen, WhileMatched) {
    let mut on_open = OnOpen::default();
    let mut while_matched = WhileMatched::default();
    for rule in rules {
        if rule.test.matches(facts) {
            on_open.over(&rule.on_open);
            while_matched.over(&rule.while_matched);
        }
    }
    (on_open, while_matched)
}

#[cfg(test)]
mod tests {
    use gnoblin_window_match::Text;
    use regex::Regex;

    use super::*;

    fn facts(app_id: &str, title: &str) -> Facts {
        Facts {
            app_id: app_id.to_owned(),
            title: title.to_owned(),
            kind: "normal".to_owned(),
            ..Facts::default()
        }
    }

    #[test]
    fn a_rule_with_no_test_matches_every_window_and_a_later_rule_wins() {
        let all = Rule {
            while_matched: WhileMatched {
                opacity: Some(0.9),
                keep_above: Some(true),
                ..WhileMatched::default()
            },
            ..Rule::default()
        };
        let editor = Rule {
            test: Match {
                app_id: Some(Text::Exact("editor".to_owned())),
                ..Match::default()
            },
            while_matched: WhileMatched {
                opacity: Some(1.0),
                ..WhileMatched::default()
            },
            ..Rule::default()
        };
        let (_, editor_look) = resolve([&all, &editor], &facts("editor", "a"));
        assert_eq!(editor_look.opacity, Some(1.0));
        assert_eq!(
            editor_look.keep_above,
            Some(true),
            "a value the later rule leaves out is kept"
        );
        let (_, other_look) = resolve([&all, &editor], &facts("other", "a"));
        assert_eq!(other_look.opacity, Some(0.9));
        let (_, reversed) = resolve([&editor, &all], &facts("editor", "a"));
        assert_eq!(reversed.opacity, Some(0.9), "order decides, not how narrow a rule is");
    }

    #[test]
    fn every_test_given_must_hold() {
        let test = Match {
            app_id: Some(Text::Exact("firefox".to_owned())),
            title: Some(Text::Regex(Regex::new("^Picture-in-Picture$").expect("a regex"))),
            ..Match::default()
        };
        assert!(test.matches(&facts("firefox", "Picture-in-Picture")));
        assert!(!test.matches(&facts("firefox", "Mozilla Firefox")));
        assert!(!test.matches(&facts("chromium", "Picture-in-Picture")));
    }

    #[test]
    fn x11_class_instance_and_xwayland_are_tested() {
        let window = Facts {
            class: "Gimp".to_owned(),
            instance: "gimp".to_owned(),
            xwayland: true,
            ..facts("gimp", "GIMP")
        };
        let test = Match {
            class: Some(Text::Exact("Gimp".to_owned())),
            instance: Some(Text::Regex(Regex::new("^gi").expect("a regex"))),
            xwayland: Some(true),
            ..Match::default()
        };
        assert!(test.matches(&window));
        assert!(!test.matches(&Facts {
            xwayland: false,
            ..window.clone()
        }));
        let wayland_only = Match {
            xwayland: Some(false),
            ..Match::default()
        };
        assert!(!wayland_only.matches(&window));
    }

    #[test]
    fn a_dialog_test_takes_in_a_modal_dialog_and_a_parent_is_tested_by_its_app_id() {
        let modal = Facts {
            kind: "modal".to_owned(),
            parent_app_id: Some("org.gnome.TextEditor".to_owned()),
            ..facts("org.gnome.TextEditor", "Save?")
        };
        let dialogs = Match {
            kind: Some("dialog".to_owned()),
            parent_app_id: Some(Text::Exact("org.gnome.TextEditor".to_owned())),
            ..Match::default()
        };
        assert!(dialogs.matches(&modal));
        let normal = Match {
            kind: Some("normal".to_owned()),
            ..Match::default()
        };
        assert!(!normal.matches(&modal));
        assert!(!dialogs.matches(&facts("org.gnome.TextEditor", "Untitled")));
    }

    #[test]
    fn workspace_and_output_are_tested_by_name() {
        let window = Facts {
            workspace: Some("2".to_owned()),
            output: Some("DP-1".to_owned()),
            ..facts("foot", "~")
        };
        let test = Match {
            workspace: Some("2".to_owned()),
            output: Some("DP-1".to_owned()),
            ..Match::default()
        };
        assert!(test.matches(&window));
        assert!(!test.matches(&Facts {
            workspace: None,
            ..window
        }));
    }

    #[test]
    fn a_percent_is_a_share_of_the_work_area() {
        assert_eq!(Length::Percent(50.0).resolve(1000.0), 500.0);
        assert_eq!(Length::Pixels(300.0).resolve(1000.0), 300.0);
    }

    const AREA: Frame = Frame {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };

    fn frame(x: f64, y: f64, width: f64, height: f64) -> Frame {
        Frame { x, y, width, height }
    }

    /// The failure this prevents: every window `centre true` places lands on the one before it, so only the top one shows.
    #[test]
    fn a_centred_window_steps_off_the_windows_centred_before_it() {
        let first = frame(660.0, 340.0, 600.0, 400.0);
        assert_eq!(cascade(first, &[], AREA), first, "nothing there: it stays centred");
        let second = cascade(first, &[first], AREA);
        assert_eq!(second, frame(692.0, 372.0, 600.0, 400.0));
        let third = cascade(first, &[first, second], AREA);
        assert_eq!(third, frame(724.0, 404.0, 600.0, 400.0));
    }

    #[test]
    fn windows_of_other_sizes_centred_alike_step_too() {
        let small = frame(860.0, 440.0, 200.0, 200.0);
        let large = frame(560.0, 240.0, 800.0, 600.0);
        assert_eq!(cascade(large, &[small], AREA), frame(592.0, 272.0, 800.0, 600.0));
    }

    #[test]
    fn a_window_well_away_from_the_others_stays() {
        let there = frame(100.0, 100.0, 600.0, 400.0);
        let wanted = frame(660.0, 340.0, 600.0, 400.0);
        assert_eq!(cascade(wanted, &[there], AREA), wanted);
    }

    #[test]
    fn a_step_past_the_edge_starts_again_from_the_top_left() {
        let area = frame(0.0, 0.0, 800.0, 600.0);
        let wanted = frame(180.0, 180.0, 600.0, 400.0);
        let placed = cascade(wanted, &[wanted, frame(212.0, 212.0, 600.0, 400.0)], area);
        assert_eq!(placed, frame(32.0, 32.0, 600.0, 400.0));
    }
}
