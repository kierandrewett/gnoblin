//! A fullscreen window covers the panel level of its output: a bar of the `top` layer (a layer-shell client such as Waybar) and a
//! panel a plugin draws in the `top` band are not shown over it, and what is at `overlay` (an on-screen display) still is. The
//! panels are back when the window leaves fullscreen, and when another window takes the keyboard.
//!
//! What is asserted is what the session draws: the colour of three points in the frame `wlr-screencopy` copies, as a person sees it.
//! The plugin's panel is the program fixture's `panel` mode, a red strip along the top; the bar is a green layer surface along the
//! bottom and the display a blue one in the middle, both from a real client. Each test runs on the software renderer and on GLES.

use crate::support::frames::FrameRecorder;
use crate::support::native_plugin::{Gnoblin, Prefix, program_plugins};
use crate::support::{Mapper, flag_of};

use super::blur_tagged_nodes::draws_programs;
use super::bundled_plugins::start;
use super::desktop_windows::{NO_PINGS, SCREEN, wait_focused, window_of};

/// The colours of what the test draws, as a frame holds them (no alpha), and the alpha a client paints them with.
const RED: u32 = 0x00ff_0000;
const GREEN: u32 = 0x0000_ff00;
const BLUE: u32 = 0x0000_00ff;
const WHITE: u32 = 0x00ff_ffff;
const GREY: u32 = 0x0080_8080;
const OPAQUE: u32 = 0xff00_0000;

// The points are written for this output: the plugin's panel is the top 40 pixels, the bar the bottom 30 and the display 120 by 60
// at the middle.
const _: () = assert!(SCREEN.0 == 1024 && SCREEN.1 == 768);

/// A point in the plugin's panel, one in the bar and one in the display.
const POINTS: [(i32, i32); 3] = [(500, 10), (500, 753), (512, 384)];

/// A session of the bundled plugins and the fixture's panel on `renderer`.
fn start_session(renderer: &str) -> (Prefix, Gnoblin) {
    let fixture = &program_plugins().fixture;
    let (prefix, mut session) = start(&format!(
        "{NO_PINGS}compositor {{\n    renderer \"{renderer}\"\n}}\nfixture {{\n    path \"{}\"\n    mode \"panel\"\n}}\n",
        fixture.display()
    ));
    session.wait_log("the plugin made its panel", |line| {
        line.contains("fixture: ready in mode panel")
    });
    (prefix, session)
}

/// The colours of the panel, the bar and the display in the frame the session shows now.
fn seen(session: &Gnoblin) -> [Option<u32>; 3] {
    FrameRecorder::start(&session.wayland(), |shot| POINTS.map(|(x, y)| shot.pixel(x, y)))
        .finish()
        .remove(0)
}

/// The clients of the panel level: a bar on the `top` layer and a display on the `overlay` layer. They stay mapped as long as they are
/// kept.
fn bar_and_display(session: &Gnoblin) -> (Mapper, Mapper) {
    let mut bar = Mapper::connect(&session.wayland()).painting(OPAQUE | GREEN);
    bar.map_dock("test-bar", 30);
    let mut display = Mapper::connect(&session.wayland()).painting(OPAQUE | BLUE);
    display.map_osd("test-display", 120, 60);
    (bar, display)
}

/// Waits until the panel, the bar and the display are all shown.
#[track_caller]
fn wait_for_the_panels(session: &mut Gnoblin) {
    session.wait_for("the panel, the bar and the display are shown", |session| {
        seen(session) == [Some(RED), Some(GREEN), Some(BLUE)]
    });
}

/// Maps a white window that is not fullscreen, and waits until the panels are still shown over it.
#[track_caller]
fn windowed(session: &mut Gnoblin) -> Mapper {
    let mut video = Mapper::connect(&session.wayland()).painting(OPAQUE | WHITE);
    video.map_window_sized("video", "video", 400, 300);
    session.wait_for("the window is mapped", |session| window_of(session, "video").is_some());
    wait_for_the_panels(session);
    video
}

/// Makes the window fullscreen, as its client asks, and waits until the frame shows it over the panel and the bar and the display
/// over it.
#[track_caller]
fn fullscreen(session: &mut Gnoblin, video: &mut Mapper) {
    video.fullscreen(0);
    session.wait_for(
        "the fullscreen window covers the panel and the bar, and the display is over it",
        |session| {
            // The client draws the size it is configured to, as a video player does.
            video.answer_in_cells(0, (1, 1));
            flag_of(&session.ipc(), "video", "fullscreen") && seen(session) == [Some(WHITE), Some(WHITE), Some(BLUE)]
        },
    );
}

/// The window goes fullscreen and comes back: the panel and the bar are covered, the display never is, and the panel and the bar are
/// back when the window leaves fullscreen.
#[track_caller]
fn covers_and_uncovers(renderer: &str) {
    let (_prefix, mut session) = start_session(renderer);
    if renderer == "gles" && !draws_programs(&session.ipc()) {
        println!("skipping the GLES session test: the session fell back to a renderer that draws no program");
        return;
    }
    let _clients = bar_and_display(&session);
    wait_for_the_panels(&mut session);
    let mut video = windowed(&mut session);

    fullscreen(&mut session, &mut video);

    video.unfullscreen(0);
    session.wait_for(
        "the panel and the bar are back over the window that left fullscreen",
        |session| {
            video.answer_in_cells(0, (1, 1));
            !flag_of(&session.ipc(), "video", "fullscreen") && seen(session) == [Some(RED), Some(GREEN), Some(BLUE)]
        },
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Another window takes the keyboard from the fullscreen one: the panel and the bar are back, so the window can be reached.
#[track_caller]
fn uncovers_for_another_window(renderer: &str) {
    let (_prefix, mut session) = start_session(renderer);
    if renderer == "gles" && !draws_programs(&session.ipc()) {
        println!("skipping the GLES session test: the session fell back to a renderer that draws no program");
        return;
    }
    let _clients = bar_and_display(&session);
    wait_for_the_panels(&mut session);
    let mut video = windowed(&mut session);
    fullscreen(&mut session, &mut video);

    let mut other = Mapper::connect(&session.wayland()).painting(OPAQUE | GREY);
    other.map_window_sized("other", "other", 400, 300);
    wait_focused(&mut session, "other");
    session.wait_for(
        "the panel and the bar are back while another window has the keyboard",
        |session| seen(session) == [Some(RED), Some(GREEN), Some(BLUE)],
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn on_the_software_renderer_a_fullscreen_window_covers_the_panel_and_the_bar_and_not_the_display() {
    covers_and_uncovers("software");
}

#[test]
fn on_the_gles_renderer_a_fullscreen_window_covers_the_panel_and_the_bar_and_not_the_display() {
    covers_and_uncovers("gles");
}

#[test]
fn on_the_software_renderer_another_window_with_the_keyboard_brings_the_panel_and_the_bar_back() {
    uncovers_for_another_window("software");
}

#[test]
fn on_the_gles_renderer_another_window_with_the_keyboard_brings_the_panel_and_the_bar_back() {
    uncovers_for_another_window("gles");
}
