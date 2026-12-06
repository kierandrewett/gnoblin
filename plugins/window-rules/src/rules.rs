//! The rules as data: what a rule matches, what it does, and what the rules that match one window add up to. Nothing here touches
//! the session, so every case is a unit test.

use regex::Regex;

/// What a rule can test of a window, read from the window when it is matched.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub(crate) app_id: String,
    pub(crate) title: String,
    /// The class and instance of an X11 window's `WM_CLASS`; empty for a Wayland window.
    pub(crate) class: String,
    pub(crate) instance: String,
    /// `normal`, `dialog` or `modal`.
    pub(crate) kind: String,
    pub(crate) xwayland: bool,
    /// The app id of the window this one is a dialog of.
    pub(crate) parent_app_id: Option<String>,
    /// The id of the window's workspace, and the name of the output that shows it.
    pub(crate) workspace: Option<String>,
    pub(crate) output: Option<String>,
}

/// A test of one text: equal to a string, or found by a regular expression.
#[derive(Clone, Debug)]
pub(crate) enum Text {
    Exact(String),
    Regex(Regex),
}

impl Text {
    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(want) => want == text,
            Self::Regex(regex) => regex.is_match(text),
        }
    }
}

/// The tests of a rule's `match`: a window matches when every test that is given holds. A rule with none matches every window.
#[derive(Clone, Debug, Default)]
pub(crate) struct Match {
    pub(crate) app_id: Option<Text>,
    pub(crate) title: Option<Text>,
    pub(crate) class: Option<Text>,
    pub(crate) instance: Option<Text>,
    pub(crate) kind: Option<String>,
    pub(crate) xwayland: Option<bool>,
    pub(crate) parent_app_id: Option<Text>,
    pub(crate) workspace: Option<String>,
    pub(crate) output: Option<String>,
}

impl Match {
    pub(crate) fn matches(&self, facts: &Facts) -> bool {
        let text = |test: &Option<Text>, value: &str| test.as_ref().is_none_or(|test| test.matches(value));
        text(&self.app_id, &facts.app_id)
            && text(&self.title, &facts.title)
            && text(&self.class, &facts.class)
            && text(&self.instance, &facts.instance)
            // `dialog` takes in a modal dialog too: a modal dialog is a dialog that also blocks its parent.
            && self.kind.as_ref().is_none_or(|kind| {
                kind == &facts.kind || (kind == "dialog" && facts.kind == "modal")
            })
            && self.xwayland.is_none_or(|xwayland| xwayland == facts.xwayland)
            && self.parent_app_id.as_ref().is_none_or(|test| {
                facts.parent_app_id.as_deref().is_some_and(|parent| test.matches(parent))
            })
            && self.workspace.as_ref().is_none_or(|want| facts.workspace.as_ref() == Some(want))
            && self.output.as_ref().is_none_or(|want| facts.output.as_ref() == Some(want))
    }
}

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
}
