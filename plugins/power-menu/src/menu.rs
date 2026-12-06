//! The menu as data: what it shows, and where a key or a click takes it. Nothing here touches the session, so every path is a unit
//! test.

/// What the menu can do, in the order of its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Logout,
    Lock,
    Suspend,
    Reboot,
    PowerOff,
}

impl Action {
    pub(crate) const ALL: [Action; 5] = [
        Action::Logout,
        Action::Lock,
        Action::Suspend,
        Action::Reboot,
        Action::PowerOff,
    ];

    /// The row's text, and the confirm button's.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Action::Logout => "Log out",
            Action::Lock => "Lock",
            Action::Suspend => "Suspend",
            Action::Reboot => "Restart",
            Action::PowerOff => "Power off",
        }
    }

    /// Whether the menu asks before it acts. Locking loses nothing, so it acts at once; everything else ends the session, stops
    /// the machine or leaves it.
    pub(crate) fn asks(self) -> bool {
        self != Action::Lock
    }

    /// The question the menu asks before it acts.
    pub(crate) fn question(self) -> &'static str {
        match self {
            Action::Logout => "Log out now?",
            Action::Lock => "Lock now?",
            Action::Suspend => "Suspend now?",
            Action::Reboot => "Restart now?",
            Action::PowerOff => "Power off now?",
        }
    }

    /// What acting means for the user's work, under the question.
    pub(crate) fn consequence(self) -> &'static str {
        match self {
            Action::Suspend => "The session locks first. Your windows stay open.",
            Action::Lock => "Your windows stay open.",
            Action::Logout | Action::Reboot | Action::PowerOff => "Every app closes. Work you have not saved is lost.",
        }
    }
}

/// The two buttons of the question, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Cancel,
    Confirm,
}

/// What the menu shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The list of actions, with the row the keyboard is on.
    Choosing { picked: Action },
    /// The question before `action`, with the button the keyboard is on. It opens on Cancel, so Return alone never acts.
    Asking { action: Action, picked: Answer },
}

impl Stage {
    /// The stage the menu opens in: the list, on its first row.
    pub(crate) const OPENED: Stage = Stage::Choosing { picked: Action::Logout };
}

/// What the user did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    /// Down, Right or Tab: the next row or button, round to the first after the last.
    Next,
    /// Up, Left or Shift+Tab.
    Previous,
    /// Return or Space: the row or button the keyboard is on.
    Activate,
    /// Escape: back from the question to the list, or close the list.
    Back,
    /// A click on a row of the list.
    Row(Action),
    /// A click on a button of the question.
    Button(Answer),
    /// A click outside the card.
    Outside,
}

/// Where an input takes the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Show(Stage),
    Close,
    /// Close the menu and do this.
    Act(Action),
}

/// The input a key names, if the menu takes it.
pub(crate) fn key_input(key: &str) -> Option<Input> {
    match key {
        "Down" | "Right" | "Tab" => Some(Input::Next),
        "Up" | "Left" | "ISO_Left_Tab" => Some(Input::Previous),
        "Return" | "KP_Enter" | "space" => Some(Input::Activate),
        "Escape" => Some(Input::Back),
        _ => None,
    }
}

/// Where `input` takes the menu from `stage`.
pub(crate) fn step(stage: Stage, input: Input) -> Outcome {
    match (stage, input) {
        (_, Input::Outside) => Outcome::Close,
        (Stage::Choosing { .. }, Input::Back) => Outcome::Close,
        (Stage::Choosing { picked }, Input::Next) => Outcome::Show(Stage::Choosing {
            picked: moved(picked, 1),
        }),
        (Stage::Choosing { picked }, Input::Previous) => Outcome::Show(Stage::Choosing {
            picked: moved(picked, Action::ALL.len() - 1),
        }),
        (Stage::Choosing { picked }, Input::Activate) | (Stage::Choosing { .. }, Input::Row(picked)) => choose(picked),
        (Stage::Choosing { .. }, Input::Button(_)) => Outcome::Show(stage),
        (Stage::Asking { action, .. }, Input::Back | Input::Button(Answer::Cancel)) => {
            Outcome::Show(Stage::Choosing { picked: action })
        }
        (Stage::Asking { action, .. }, Input::Button(Answer::Confirm)) => Outcome::Act(action),
        (Stage::Asking { action, picked }, Input::Next | Input::Previous) => Outcome::Show(Stage::Asking {
            action,
            picked: match picked {
                Answer::Cancel => Answer::Confirm,
                Answer::Confirm => Answer::Cancel,
            },
        }),
        (Stage::Asking { action, picked }, Input::Activate) => match picked {
            Answer::Cancel => Outcome::Show(Stage::Choosing { picked: action }),
            Answer::Confirm => Outcome::Act(action),
        },
        (Stage::Asking { .. }, Input::Row(_)) => Outcome::Show(stage),
    }
}

/// A chosen row: the question for an action that asks, the action itself for one that does not.
fn choose(action: Action) -> Outcome {
    if action.asks() {
        Outcome::Show(Stage::Asking {
            action,
            picked: Answer::Cancel,
        })
    } else {
        Outcome::Act(action)
    }
}

/// The action `by` rows after `from`, round the list.
fn moved(from: Action, by: usize) -> Action {
    let at = Action::ALL.iter().position(|action| *action == from).unwrap_or(0);
    Action::ALL[(at + by) % Action::ALL.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The failure this prevents: a key or a click powers the machine off without the user saying yes to the question.
    #[test]
    fn power_off_needs_the_question_answered_yes() {
        let asked = step(Stage::OPENED, Input::Row(Action::PowerOff));
        assert_eq!(
            asked,
            Outcome::Show(Stage::Asking {
                action: Action::PowerOff,
                picked: Answer::Cancel
            })
        );
        let Outcome::Show(asking) = asked else { unreachable!() };
        assert_eq!(
            step(asking, Input::Activate),
            Outcome::Show(Stage::Choosing {
                picked: Action::PowerOff
            }),
            "Return on the question opens on Cancel"
        );
        assert_eq!(
            step(asking, Input::Button(Answer::Confirm)),
            Outcome::Act(Action::PowerOff)
        );
        let Outcome::Show(on_yes) = step(asking, Input::Next) else {
            panic!("Tab moves to the confirm button")
        };
        assert_eq!(step(on_yes, Input::Activate), Outcome::Act(Action::PowerOff));
    }

    #[test]
    fn every_action_but_lock_asks_first() {
        for action in Action::ALL {
            let outcome = step(Stage::OPENED, Input::Row(action));
            if action == Action::Lock {
                assert_eq!(outcome, Outcome::Act(Action::Lock));
            } else {
                assert!(matches!(outcome, Outcome::Show(Stage::Asking { action: asked, .. }) if asked == action));
            }
        }
    }

    #[test]
    fn the_keyboard_walks_the_rows_round() {
        let mut stage = Stage::OPENED;
        let mut seen = Vec::new();
        for _ in 0..Action::ALL.len() + 1 {
            let Stage::Choosing { picked } = stage else {
                unreachable!()
            };
            seen.push(picked);
            let Outcome::Show(next) = step(stage, Input::Next) else {
                panic!("Down stays in the list")
            };
            stage = next;
        }
        assert_eq!(&seen[..5], &Action::ALL);
        assert_eq!(seen[5], Action::Logout, "after the last row comes the first");
        assert_eq!(
            step(Stage::OPENED, Input::Previous),
            Outcome::Show(Stage::Choosing {
                picked: Action::PowerOff
            })
        );
    }

    #[test]
    fn escape_goes_back_then_closes_and_a_click_outside_closes() {
        let asking = Stage::Asking {
            action: Action::Reboot,
            picked: Answer::Confirm,
        };
        assert_eq!(
            step(asking, Input::Back),
            Outcome::Show(Stage::Choosing { picked: Action::Reboot })
        );
        assert_eq!(step(Stage::OPENED, Input::Back), Outcome::Close);
        assert_eq!(step(asking, Input::Outside), Outcome::Close);
        assert_eq!(
            step(asking, Input::Button(Answer::Cancel)),
            Outcome::Show(Stage::Choosing { picked: Action::Reboot })
        );
    }

    #[test]
    fn keys_name_inputs() {
        assert_eq!(key_input("Tab"), Some(Input::Next));
        assert_eq!(key_input("ISO_Left_Tab"), Some(Input::Previous));
        assert_eq!(key_input("KP_Enter"), Some(Input::Activate));
        assert_eq!(key_input("Escape"), Some(Input::Back));
        assert_eq!(key_input("a"), None);
    }
}
