//! The portal screens driven by key events, through the same plugin the compositor uses.

use gnoblin_dialog_api::style::{DialogScheme, DialogStyle};
use gnoblin_portal::PortalScreen;
use gnoblin_portal_core::model::{
    ARM_DELAY_MS, AppChoice, AppChooser, Consent, Dialog, FileChooser, FileChooserMode, Grant, ScreenKey, Settled,
};
use gnoblin_portal_ui::ui::Setup;
use gnoblin_types::Tick;

const WIDTH: usize = 320;
const HEIGHT: usize = 160;

fn setup() -> Setup {
    Setup {
        width: WIDTH,
        height: HEIGHT,
        reduced_motion: true,
        scheme: DialogScheme::Dark,
        style: DialogStyle::default(),
    }
}

fn consent_screen() -> PortalScreen {
    let consent = Consent::open("org.example.App", "Share your screen?", Tick::new(0));
    PortalScreen::new(Dialog::Consent(consent), setup(), Tick::new(0))
}

#[test]
fn allow_is_ignored_until_the_arm_delay_has_passed() {
    let mut screen = consent_screen();
    screen.render();
    assert_eq!(
        screen.key(ScreenKey::Tab, false),
        None,
        "Allow cannot take focus until armed"
    );
    assert!(screen.settled().is_none());

    screen.tick(Tick::new(ARM_DELAY_MS));
    screen.render();
    assert_eq!(screen.key(ScreenKey::Tab, false), None);
    assert_eq!(
        screen.key(ScreenKey::Enter, false),
        Some(Settled::Granted(Grant::Allowed))
    );
    assert_eq!(screen.settled(), Some(&Settled::Granted(Grant::Allowed)));
}

#[test]
fn escape_denies_consent_once_armed() {
    let mut screen = consent_screen();
    screen.tick(Tick::new(ARM_DELAY_MS));
    screen.render();
    assert_eq!(screen.key(ScreenKey::Escape, false), Some(Settled::Denied));
}

#[test]
fn a_settled_screen_ignores_later_input() {
    let mut screen = consent_screen();
    screen.tick(Tick::new(ARM_DELAY_MS));
    screen.render();
    assert!(screen.key(ScreenKey::Escape, false).is_some());
    assert_eq!(screen.key(ScreenKey::Enter, false), None);
    assert_eq!(screen.cancel(), None);
    assert!(screen.settled().is_some());
}

#[test]
fn the_compositor_can_cancel_a_screen_once() {
    let mut screen = consent_screen();
    assert_eq!(screen.cancel(), Some(Settled::Cancelled));
    assert_eq!(screen.cancel(), None);
}

#[test]
fn escape_cancels_a_file_chooser() {
    let chooser = FileChooser::new(FileChooserMode::Open, false, "/home/user", Vec::new(), "");
    let mut screen = PortalScreen::new(Dialog::Files(chooser), setup(), Tick::new(0));
    screen.render();
    assert_eq!(screen.key(ScreenKey::Escape, false), Some(Settled::Cancelled));
}

#[test]
fn escape_cancels_an_app_chooser() {
    let choices = vec![AppChoice {
        desktop_file_id: "org.example.Edit.desktop".to_string(),
        name: "Edit".to_string(),
    }];
    let chooser = AppChooser::new("text/plain", choices, None, "");
    let mut screen = PortalScreen::new(Dialog::App(chooser), setup(), Tick::new(0));
    screen.render();
    assert_eq!(screen.key(ScreenKey::Escape, false), Some(Settled::Cancelled));
}

#[test]
fn a_rendered_dialog_is_not_one_flat_colour() {
    let mut screen = consent_screen();
    let frame = screen.render();
    // The frame is the measured content: the 360 px minimum width clamped to the
    // 320 px output, and a height shorter than the output.
    let (width, height) = screen.size();
    assert_eq!(width, WIDTH, "the minimum width is clamped to the bounds");
    assert!(
        height > 0 && height < HEIGHT,
        "the frame fits the content, not the output"
    );
    assert_eq!((frame.width(), frame.height()), (width, height));
    let bytes = frame.bytes();
    assert_eq!(bytes.len(), width * height * 4);
    assert!(
        bytes.iter().any(|&byte| byte != bytes[0]),
        "the dialog paints text and buttons"
    );
}

/// A consent screen past its arm delay, drawn once.
fn armed_consent_screen() -> PortalScreen {
    let mut screen = consent_screen();
    screen.tick(Tick::new(ARM_DELAY_MS));
    screen.render();
    screen
}

/// The first frame pixel, on a grid from the bottom up (the buttons are the last row), where a click on a fresh armed
/// screen settles it as `wanted`.
fn click_that_settles(wanted: &Settled) -> Option<(f32, f32)> {
    let (width, height) = armed_consent_screen().size();
    for y in (0..height).rev().step_by(8) {
        for x in (0..width).step_by(8) {
            let mut screen = armed_consent_screen();
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let settled = screen.pointer_press(fx, fy).or_else(|| screen.pointer_release(fx, fy));
            if settled.as_ref() == Some(wanted) {
                return Some((fx, fy));
            }
        }
    }
    None
}

#[test]
fn a_click_on_allow_grants_and_a_click_on_deny_denies() {
    assert!(
        click_that_settles(&Settled::Granted(Grant::Allowed)).is_some(),
        "some click on the armed consent screen allows"
    );
    assert!(
        click_that_settles(&Settled::Denied).is_some(),
        "some click on the consent screen denies"
    );
}

/// The failure this prevents (gnoblin-fxl2): the consent dialog's buttons showed no hover, because the pointer's
/// motion never reached the dialog.
#[test]
fn the_pointer_over_a_button_hovers_it_and_off_the_dialog_hovers_nothing() {
    let allow = click_that_settles(&Settled::Granted(Grant::Allowed)).expect("a click that allows");
    let mut screen = armed_consent_screen();
    let plain = screen.render().bytes().to_vec();
    assert_eq!(
        screen.pointer_motion(allow.0, allow.1),
        None,
        "a motion settles nothing"
    );
    let hovered = screen.render().bytes().to_vec();
    assert_ne!(hovered, plain, "Allow is drawn hovered while the pointer is over it");
    assert_eq!(screen.pointer_motion(-10.0, -10.0), None);
    assert_eq!(
        screen.render().bytes().to_vec(),
        plain,
        "nothing is hovered once the pointer has left the dialog"
    );
}
