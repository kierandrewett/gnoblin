//! Bundled plugin `lock-screen`: a clock and a password entry over the screen while the session is locked.
//!
//! When the session locks (the core's `session_lock` leaves `not-locked`) the plugin puts its card under the tree's `lock` node,
//! which the compositor shows over the lock cover, gives it the keyboard and tells the compositor its lock screen is up
//! (`engage`). Typed characters are kept by the plugin and shown as dots; Return sends them to the compositor to check
//! (`authenticate`), which unlocks the session itself on an accepted password.
//!
//! The card keeps the keyboard while it is up: something that took it is remembered, and is the one that has it again when the
//! session unlocks.
//!
//! Gnoblin draws no UI: the plugin renders the card with iced (the tiny-skia renderer, on the CPU) into a `buffer` node whose
//! `label` is what the card says (the time and the message), never the password.
//!
//! To learn from: the session lock (`engage`, `authenticate`) and a card that keeps the keyboard while it is up.
//!
//! Turn it off with `lock-screen false` in `config.kdl`: a locked session then shows the blank cover, nothing reaches a window
//! and nothing unlocks it until a lock screen runs again (the lock screen guide says how to get one back).

mod clock;
mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::host::{Host, Node, NodeEvent, NodeId, Subscription};
use gnoblin::{Gnoblin, LockAnswer, LockCondition, SessionLock};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::{Background, Border, Color, Element, Length, Theme};
use iced_renderer::Renderer;
use iced_widget::{column, container, text};

use picture::Painter;

/// How often the plugin looks at the lock while the session is locked, in milliseconds: the clock follows the minute and the card
/// takes the keyboard back. A session that is not locked is not looked at: its lock's state changing starts the timer.
const TICK_MS: u32 = 250;

/// The card, in logical pixels: its size, and where it sits on the screen (a third of the way down).
const CARD_WIDTH: f64 = 360.0;
const CARD_HEIGHT: f64 = 220.0;
const CARD_TOP: f64 = 1.0 / 3.0;
/// The most characters the entry holds.
const ENTRY_LIMIT: usize = 1024;

const CARD_FILL: Color = Color::from_rgb8(0x1e, 0x1e, 0x2e);
const CLOCK_COLOR: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const ENTRY_FILL: Color = Color::from_rgb8(0x31, 0x32, 0x44);
const ENTRY_COLOR: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const HINT_COLOR: Color = Color::from_rgb8(0xa6, 0xad, 0xc8);
const ERROR_COLOR: Color = Color::from_rgb8(0xf3, 0x8b, 0xa8);

const HINT: &str = "Enter your password.";
const CHECKING: &str = "Checking...";
const DENIED: &str = "Wrong password.";
const BUSY: &str = "Checking the previous attempt.";
const FAILED: &str = "The password could not be checked.";

/// What the card says under the entry, and in which colour.
#[derive(Clone, PartialEq)]
struct StatusLine {
    text: String,
    error: bool,
}

impl StatusLine {
    fn hint(text: &str) -> StatusLine {
        StatusLine {
            text: text.to_owned(),
            error: false,
        }
    }

    fn error(text: impl Into<String>) -> StatusLine {
        StatusLine {
            text: text.into(),
            error: true,
        }
    }
}

/// What the card shows: it is drawn again only when this changes.
#[derive(Clone, PartialEq)]
struct CardLook {
    time: String,
    dots: usize,
    message: StatusLine,
    scale: f64,
}

/// The card while it is up.
struct LockCard {
    node: Node,
    /// The node that had the keyboard before the card took it, given back when the session unlocks.
    before: Option<Node>,
    /// The typed characters. Wiped when the card goes or the password is sent.
    typed: Vec<char>,
    message: StatusLine,
    /// The token of the check in flight: a second Return while it runs is not a second attempt.
    checking: Option<u64>,
    drawn: Option<CardLook>,
    /// Where the card sits, which follows the screen's size.
    placement: Placement,
    listening: Subscription,
}

/// Where the card sits on the screen: centred across and a third of the way down, for the screen's size now. A screen
/// changes size while the session is locked (a monitor's mode change, a hotplug, a nested window resized), so every draw
/// looks again, whether a tick or a key asked for it.
#[derive(Default)]
struct Placement {
    at: Option<(f64, f64)>,
}

impl Placement {
    /// The position the card has to move to for a screen of `width` by `height`, or [`None`] when it already sits there.
    fn follow(&mut self, width: f64, height: f64) -> Option<(f64, f64)> {
        let at = (((width - CARD_WIDTH) / 2.0).floor(), (height * CARD_TOP).floor());
        if self.at == Some(at) {
            return None;
        }
        self.at = Some(at);
        Some(at)
    }
}

/// Where the lock screen is. The session's lock state moves it:
///
/// - `Down` -> `Up` when the session is locked and the tree has a lock node and a screen (`show`);
/// - `Up` -> `Accepted` when the compositor accepts a password (`settle`): the card comes down at once, before the state says so;
/// - `Up` or `Accepted` -> `Down` when the state is `not-locked` again, or the plugin stops (`hide`).
enum CardPhase {
    /// No card: the session is not locked, or the card could not be put up yet.
    Down,
    /// The card is up. Boxed: it is far larger than the other two phases.
    Up(Box<LockCard>),
    /// A password was accepted: nothing is shown until the session's state says `not-locked`.
    Accepted,
}

/// The plugin's state.
struct LockScreen {
    g: Gnoblin,
    lock: Rc<SessionLock>,
    painter: Painter,
    phase: CardPhase,
    /// The timer that looks at the lock again, which runs only while the session is locked: an unlocked session has nothing to
    /// look at until the lock's state changes, and that change is what starts it.
    ticker: Option<Subscription>,
}

impl LockScreen {
    fn card(&mut self) -> Option<&mut LockCard> {
        match &mut self.phase {
            CardPhase::Up(card) => Some(card.as_mut()),
            CardPhase::Down | CardPhase::Accepted => None,
        }
    }
}

type Shared = Rc<RefCell<LockScreen>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let lock = Rc::new(SessionLock::get(&g.objects()?)?);
    let shared: Shared = Rc::new(RefCell::new(LockScreen {
        g: g.clone(),
        lock: Rc::clone(&lock),
        painter: Painter::new(),
        phase: CardPhase::Down,
        ticker: None,
    }));
    let host = g.host();
    {
        let shared = Rc::clone(&shared);
        let answered = lock.on_answered(move |_, answer| {
            if let Err(error) = settle(&shared, &answer) {
                let g = shared.borrow().g.clone();
                g.log(&format!("lock-screen: the answer could not be shown: {error}"));
            }
        })?;
        host.on_shutdown(move |_| drop(answered))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_class_property_changed("lock", "state", move |host, _, _| turn(&shared, host))?;
    }
    {
        let shared = Rc::clone(&shared);
        host.on_shutdown(move |_| hide(&shared))?;
    }
    turn(&shared, host)
}

/// The tree's seat.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// The node that has the keyboard.
fn focused(host: &Host) -> Option<Node> {
    seat(host).and_then(|seat| seat.get_node("focus").ok().flatten())
}

/// One look at the lock: the card goes up while the session is locked and comes down once it is not; while it is up it keeps the
/// keyboard and follows the clock.
fn turn(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let state = shared.borrow().lock.state()?;
    if state == LockCondition::NotLocked {
        hide(shared);
        stop_ticker(shared);
        return Ok(());
    }
    start_ticker(shared, host)?;
    if matches!(shared.borrow().phase, CardPhase::Down) {
        show(shared, host)?;
    }
    if !matches!(shared.borrow().phase, CardPhase::Up(_)) {
        return Ok(());
    }
    hold_keyboard(shared, host)?;
    draw(shared)?;
    Ok(())
}

/// Starts the timer that keeps the card up to date, unless it runs.
fn start_ticker(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    if shared.borrow().ticker.is_some() {
        return Ok(());
    }
    let ticker = {
        let shared = Rc::clone(shared);
        host.every(TICK_MS, move |host| turn(&shared, host))?
    };
    shared.borrow_mut().ticker = Some(ticker);
    Ok(())
}

/// Stops the timer: the session is not locked, so there is nothing to follow. Called from the timer's own turn too, which the
/// core allows.
fn stop_ticker(shared: &Shared) {
    let ticker = shared.borrow_mut().ticker.take();
    if let Some(ticker) = ticker {
        let _ = ticker.unsubscribe();
    }
}

/// Puts the card up under the lock node. The tree has no lock node or no screen yet: it waits for the next turn.
fn show(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let (lock_node, screen) = {
        let screen = shared.borrow();
        (screen.lock.node()?, screen.lock.screen()?)
    };
    let Some(screen) = screen.filter(|screen| screen.width > 0.0 && screen.height > 0.0) else {
        return Ok(());
    };
    if lock_node == 0 {
        return Ok(());
    }
    let parent = host.node(NodeId(lock_node));
    let node = host.create_node("buffer")?;
    node.set("name", "lock-screen")?;
    let mut placement = Placement::default();
    if let Some((x, y)) = placement.follow(screen.width, screen.height) {
        node.set("x", x)?;
        node.set("y", y)?;
    }
    node.set("width", CARD_WIDTH)?;
    node.set("height", CARD_HEIGHT)?;
    node.set("input", true)?;
    node.set("secure", true)?;
    node.insert_into(&parent, None)?;
    let listening = {
        let shared = Rc::clone(shared);
        host.on_node_event(&node, move |host, event| on_key(&shared, host, event))?
    };
    let before = focused(host);
    shared.borrow_mut().phase = CardPhase::Up(Box::new(LockCard {
        node: node.clone(),
        before,
        typed: Vec::new(),
        message: StatusLine::hint(HINT),
        checking: None,
        drawn: None,
        placement,
        listening,
    }));
    if let Some(seat) = seat(host) {
        seat.set("focus", node.id())?;
    }
    shared.borrow().lock.engage(true)?;
    host.log("lock-screen: the lock screen is up");
    Ok(())
}

/// While the card is up the keyboard is on it. Whoever took it is the one the card gives it back to.
fn hold_keyboard(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let Some(node) = shared.borrow_mut().card().map(|card| card.node.clone()) else {
        return Ok(());
    };
    let held = focused(host);
    if held.as_ref().is_some_and(|held| held.id() == node.id()) {
        return Ok(());
    }
    if let Some(held) = held
        && let Some(card) = shared.borrow_mut().card()
    {
        card.before = Some(held);
    }
    if let Some(seat) = seat(host) {
        seat.set("focus", node.id())?;
    }
    Ok(())
}

/// Places the card for the screen's size now, and draws it when what it shows changed.
fn draw(shared: &Shared) -> gnoblin::Result<()> {
    let mut guard = shared.borrow_mut();
    let screen = &mut *guard;
    let size = screen.lock.screen()?;
    let CardPhase::Up(card) = &mut screen.phase else {
        return Ok(());
    };
    if let Some(size) = size.filter(|size| size.width > 0.0 && size.height > 0.0)
        && let Some((x, y)) = card.placement.follow(size.width, size.height)
    {
        card.node.set("x", x)?;
        card.node.set("y", y)?;
    }
    let look = CardLook {
        time: clock::now_hours_minutes(&screen.g),
        dots: card.typed.len(),
        message: card.message.clone(),
        scale: card.node.get_f64("buffer_scale").unwrap_or(1.0).max(1.0),
    };
    if card.drawn.as_ref() == Some(&look) {
        return Ok(());
    }
    card.node
        .set("label", format!("{}\n{}", look.time, look.message.text))?;
    screen
        .painter
        .paint(&card.node, view(&look), CARD_WIDTH, CARD_HEIGHT, look.scale)?;
    card.drawn = Some(look);
    Ok(())
}

/// The card: the clock, the entry with a dot for each typed character, and the message.
fn view(look: &CardLook) -> Element<'static, (), Theme, Renderer> {
    let dots = "\u{2022}".repeat(look.dots.min(64));
    let entry = container(text(dots).size(15).color(ENTRY_COLOR))
        .padding([0, 14])
        .width(Length::Fill)
        .height(44)
        .align_y(Vertical::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(ENTRY_FILL)),
            border: Border {
                radius: 10.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        });
    let message_color = if look.message.error { ERROR_COLOR } else { HINT_COLOR };
    let content = column![
        text(look.time.clone()).size(44).color(CLOCK_COLOR),
        entry,
        text(look.message.text.clone()).size(13).color(message_color),
    ]
    .spacing(12)
    .align_x(Horizontal::Center);
    container(content)
        .padding(20)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(CARD_FILL)),
            border: Border {
                radius: 16.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// A key while the card has the keyboard: characters go into the entry, BackSpace takes the last one, Escape clears it, Return
/// sends it to be checked.
fn on_key(shared: &Shared, _host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    if event.kind != "key" || !event.pressed {
        return Ok(());
    }
    {
        let mut screen = shared.borrow_mut();
        let Some(card) = screen.card() else {
            return Ok(());
        };
        match event.key.as_str() {
            "Return" | "KP_Enter" => {
                drop(screen);
                return submit(shared);
            }
            key => edit(&mut card.typed, key, &event.text),
        }
    }
    draw(shared)
}

/// A key that is not Return, on the entry: BackSpace takes the last character, Escape clears it, any other adds its text.
fn edit(typed: &mut Vec<char>, key: &str, text: &str) {
    match key {
        "BackSpace" => {
            if let Some(last) = typed.last_mut() {
                *last = '\0';
            }
            typed.pop();
        }
        "Escape" => wipe(typed),
        _ => {
            for character in text.chars().filter(|c| !c.is_control()) {
                if typed.len() < ENTRY_LIMIT {
                    typed.push(character);
                }
            }
        }
    }
}

/// Overwrites the typed characters and empties the entry.
fn wipe(typed: &mut Vec<char>) {
    typed.iter_mut().for_each(|typed| *typed = '\0');
    typed.clear();
}

/// Return: what was typed goes to the compositor to be checked. An empty entry, or one while a check runs, sends nothing.
fn submit(shared: &Shared) -> gnoblin::Result<()> {
    let (lock, mut password) = {
        let mut guard = shared.borrow_mut();
        let screen = &mut *guard;
        let CardPhase::Up(card) = &mut screen.phase else {
            return Ok(());
        };
        if card.checking.is_some() || card.typed.is_empty() {
            return Ok(());
        }
        let password: String = card.typed.iter().collect();
        wipe(&mut card.typed);
        (Rc::clone(&screen.lock), password.into_bytes())
    };
    let sent = std::str::from_utf8(&password).map_or(Err(None), |text| lock.authenticate(text).map_err(Some));
    password.fill(0);
    if let Some(card) = shared.borrow_mut().card() {
        card.message = match sent {
            Ok(token) => {
                card.checking = Some(token);
                StatusLine::hint(CHECKING)
            }
            Err(_) => StatusLine::error(FAILED),
        };
    }
    draw(shared)
}

/// The compositor answered a check: an accepted one has unlocked the session and the card comes down; any other says why.
fn settle(shared: &Shared, answer: &LockAnswer) -> gnoblin::Result<()> {
    {
        let mut screen = shared.borrow_mut();
        let Some(card) = screen.card() else {
            return Ok(());
        };
        if card.checking != Some(answer.token) {
            return Ok(());
        }
        card.checking = None;
    }
    if answer.result == "ok" && answer.error.is_empty() {
        take_down(shared, CardPhase::Accepted);
        return Ok(());
    }
    let message = match answer.error.as_str() {
        "rate-limited" => {
            let wait = answer
                .result
                .parse::<f64>()
                .ok()
                .filter(|wait| wait.is_finite())
                .unwrap_or(0.0);
            StatusLine::error(format!("Too many attempts. Try again in {} s.", (wait / 1000.0).ceil()))
        }
        "denied" => StatusLine::error(DENIED),
        "busy" => StatusLine::error(BUSY),
        _ => StatusLine::error(FAILED),
    };
    if let Some(card) = shared.borrow_mut().card() {
        card.message = message;
    }
    draw(shared)
}

/// The session is not locked, or the plugin stops: nothing is shown.
fn hide(shared: &Shared) {
    take_down(shared, CardPhase::Down);
}

/// Takes the card down, if it is up, and moves to `next`: the entry is wiped, the keyboard goes back to what had it if the card still
/// held it, and the lock screen is no longer engaged.
fn take_down(shared: &Shared, next: CardPhase) {
    let previous = std::mem::replace(&mut shared.borrow_mut().phase, next);
    let CardPhase::Up(mut card) = previous else {
        return;
    };
    wipe(&mut card.typed);
    let _ = card.listening.unsubscribe();
    let host = card.node.gnoblin().clone();
    let held = focused(&host).is_some_and(|held| held.id() == card.node.id());
    let _ = card.node.destroy();
    if held
        && let Some(before) = card.before.filter(Node::is_alive)
        && let Some(seat) = seat(&host)
    {
        let _ = seat.set("focus", before.id());
    }
    let _ = shared.borrow().lock.engage(false);
}

#[cfg(test)]
mod tests {
    //! The card's place on a screen that changes size while the session is locked. A tick and a key both end in [`draw`],
    //! which asks [`Placement::follow`] where the card goes before it paints; these tests drive that path without a session:
    //! [`edit`] is what a key does to the entry before `draw`.

    use super::{CARD_HEIGHT, CARD_TOP, CARD_WIDTH, Placement, edit};

    /// Asserts the card at `at` is centred across a screen of `width` by `height` and a third of the way down it.
    #[track_caller]
    fn assert_centred(at: Option<(f64, f64)>, (width, height): (f64, f64)) {
        let (x, y) = at.expect("the card has a place");
        assert!(
            (x + CARD_WIDTH / 2.0 - width / 2.0).abs() <= 0.5,
            "the card at x {x} is not centred on a screen {width} wide"
        );
        assert!(
            (y - (height * CARD_TOP).floor()).abs() < f64::EPSILON,
            "the card at y {y} is not a third of the way down a screen {height} high"
        );
        assert!(x >= 0.0 && x + CARD_WIDTH <= width && y + CARD_HEIGHT <= height);
    }

    const BEFORE: (f64, f64) = (1024.0, 768.0);
    const AFTER: (f64, f64) = (800.0, 600.0);

    #[test]
    fn the_card_is_centred_on_the_screen_it_is_shown_on() {
        let mut placement = Placement::default();
        let moved = placement.follow(BEFORE.0, BEFORE.1);
        assert_centred(moved, BEFORE);
        assert_eq!(
            placement.follow(BEFORE.0, BEFORE.1),
            None,
            "a draw on the same screen moves nothing"
        );
    }

    #[test]
    fn a_resized_screen_moves_the_card_before_and_after_a_key() {
        let mut placement = Placement::default();
        placement.follow(BEFORE.0, BEFORE.1);

        // Before any key: the next tick's draw sees the new size and moves the card.
        let moved = placement.follow(AFTER.0, AFTER.1);
        assert_centred(moved, AFTER);
        assert_centred(placement.at, AFTER);

        // A key, then its draw: the card stays where the new size puts it.
        let mut typed = Vec::new();
        edit(&mut typed, "a", "a");
        assert_eq!(typed, vec!['a']);
        assert_eq!(placement.follow(AFTER.0, AFTER.1), None, "the key moved the card");
        assert_centred(placement.at, AFTER);
    }

    #[test]
    fn a_key_first_after_a_resize_moves_the_card_to_the_new_size() {
        let mut placement = Placement::default();
        placement.follow(BEFORE.0, BEFORE.1);

        // The screen changes size and a key comes before any tick: the key's draw places the card.
        let mut typed = Vec::new();
        edit(&mut typed, "h", "h");
        let moved = placement.follow(AFTER.0, AFTER.1);
        assert_centred(moved, AFTER);

        // And the screen growing back moves it back.
        edit(&mut typed, "BackSpace", "");
        assert!(typed.is_empty());
        assert_centred(placement.follow(BEFORE.0, BEFORE.1), BEFORE);
    }
}
