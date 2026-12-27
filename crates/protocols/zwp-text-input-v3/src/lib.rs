//! XML protocol `text_input_unstable_v3` (`<protocol name="text_input_unstable_v3">`); interfaces served: `zwp_text_input_manager_v3`.
//!
//! `zwp_text_input_manager_v3` and `zwp_text_input_v3` (XML `text-input-unstable-v3`).
//!
//! A client that wants to type in a language an input method serves creates a
//! `zwp_text_input_v3` and enables it while its surface has focus. Smithay carries the
//! conversation through `TextInputHandle`; this module owns the two things a compositor
//! must decide for it:
//!
//! - **Focus.** `enter` and `leave` are sent when the keyboard focus moves, once each, because a text
//!   input that is not told it has focus never asks to be enabled. Smithay sends them while an input
//!   method is bound; the compositor sends them itself while none is.
//! - **The initial `enter`.** A text input created on a surface that already has focus is
//!   announced by [`announce_new_text_inputs`].
//! - **An input method that arrives late.** Smithay discards a text input's requests while no
//!   input method is bound, so an input method that starts (or restarts) after the application
//!   enabled its text field would never hear of it. [`hold`] keeps those requests and
//!   [`replay`] gives them to Smithay once an input method binds.
//!
//! # Failure modes
//!
//! 1. **A text input is never told it has focus.** Focus moves set the handle and send
//!    `enter`, so a client's `enable` is accepted rather than discarded:
//!    `text_input_enter_and_commit_round_trip` in `tests/protocols.rs`.
//! 2. **A committed string never reaches the client.** An input method's `commit_string`
//!    goes to the active text input of the focused surface, and only there: the same test
//!    proves the round trip end to end.
//! 3. **An enabled text field is forgotten.** An application's `enable` and `commit` can reach
//!    the compositor before the input method's `get_input_method`, because the two connections
//!    are served as they arrive: `a_text_field_enabled_before_the_input_method_binds_is_activated`.
//!    The input method is activated with the state the application committed, and the
//!    application's serial still counts every commit it made, so the input method's `commit`
//!    is accepted.
//! 4. **A text field outlives its focus.** `leave` resets a text input, so what was held for it
//!    is dropped when the keyboard focus moves (`set_keyboard_focus`), and a field enabled on a
//!    window that has since lost the keyboard is not activated for the input method:
//!    `a_text_field_enabled_before_the_input_method_binds_is_not_activated_after_it_lost_focus`.
//! 5. **The held state grows without bound.** With no input method an application can send its
//!    surrounding text at every keystroke, so only the newest request of each kind is kept.
//! 6. **A text input hears `leave` and `enter` twice for one move of the keyboard.** With an input method bound
//!    Smithay sends both as the keyboard focus moves, and the compositor's own sweep that serves the case with none
//!    must not add a second pair, whose `leave` would also name the surface that is arriving:
//!    `a_text_input_hears_one_leave_and_one_enter_when_the_keyboard_changes_windows` in `tests/real_client.rs`.
//! 7. **The order of `enter` and the window's configure.** The text input enters a window when the keyboard does, which
//!    is when it maps, after its initial configure (xdg-shell lets a client map only after acknowledging it), and
//!    a popup that grabs takes the keyboard at `xdg_popup.grab`, before its first configure. The protocol states
//!    no order between `enter` and a configure; the compositor's is pinned by
//!    `a_text_input_enters_a_window_when_it_maps_after_the_window_was_configured` and
//!    `a_grabbed_popup_takes_the_text_input_with_the_keyboard_before_it_is_configured`.
//! 8. **A plugin cannot find the text field or its caret.** Smithay keeps what a text input asked out of reach, and drops it
//!    while no input method is bound. [`observe`] records, for each text input of the focused client, whether it is enabled and
//!    where its caret is as of its last commit, with or without an input method, and [`enabled_field`] reads it:
//!    `a_plugin_reads_the_enabled_text_field_and_its_caret` in `gnoblin-compositor/tests/text_input.rs`. An `enable` resets
//!    the caret, as the protocol says.
//! 9. **Typed text reaches no text field.** [`commit_string`] sends the enabled text input a `commit_string` and the `done`
//!    that carries the number of commits the client made, which the client needs to take the string. It counts every
//!    commit, also one made while the client was not focused, as Smithay's own serial does:
//!    `a_plugin_commits_text_into_the_enabled_text_field` in `gnoblin-compositor/tests/text_input.rs`.

use std::collections::{HashMap, HashSet};

use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};
use smithay::input::{Seat, SeatHandler};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ContentHint, ContentPurpose, Request, ZwpTextInputV3,
};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::{DataInit, Dispatch, DisplayHandle, GlobalDispatch, Resource};
use smithay::wayland::Dispatch2;
use smithay::wayland::GlobalData;
use smithay::wayland::input_method::InputMethodSeat;
use smithay::wayland::text_input::{TextInputActivation, TextInputManagerState, TextInputUserData};

gnoblin_log::logger!(log = "wayland");

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "zwp-text-input-v3",
    interfaces: &[ServedInterface::new("zwp_text_input_manager_v3", 1)],
    privilege: Privilege::Core,
};

/// What the protocol needs of the compositor: the seat, and where it keeps what it has told and held.
pub trait Host: SeatHandler + TextInputActivation + Sized + 'static {
    /// The session's seat.
    fn seat(&self) -> &Seat<Self>;

    /// The text inputs that have been told they have focus.
    fn announced_text_inputs(&mut self) -> &mut HashSet<ObjectId>;

    /// The text inputs whose requests are held until an input method binds.
    fn held_text_inputs(&mut self) -> &mut HashMap<ObjectId, HeldTextInput>;

    /// What each text input asked, as far as a plugin needs it: whether it is enabled, and where its caret is.
    fn text_fields(&mut self) -> &mut HashMap<ObjectId, TextField>;
}

/// Creates the `zwp_text_input_manager_v3` global.
pub fn register<D>(registrar: &Registrar<'_>) -> TextInputManagerState
where
    D: GlobalDispatch<ZwpTextInputManagerV3, GlobalData>
        + Dispatch<ZwpTextInputManagerV3, GlobalData>
        + Dispatch<ZwpTextInputV3, TextInputUserData>
        + 'static,
{
    TextInputManagerState::new::<D>(registrar.display())
}

/// Tells a `zwp_text_input_v3` it has focus when it was created on a surface that already
/// had it.
///
/// `enter` normally follows the keyboard focus, and Smithay sends it for a newly created
/// text input only when an input method already exists. An ordinary session starts its
/// input method after the first window is focused, so a text input created then would wait
/// for a focus change that never comes and its `enable` would never be answered. This is
/// run after every dispatch, which is the only place a new text input can appear, and it
/// remembers what it told so an object hears `enter` once.
pub fn announce_new_text_inputs<H: Host>(state: &mut H) {
    use smithay::wayland::text_input::{TextInputHandle, TextInputSeat};
    let handle: TextInputHandle = state.seat().text_input().clone();
    let announced = std::mem::take(state.announced_text_inputs());
    let mut fresh = Vec::new();
    let mut current = HashSet::new();
    handle.with_focused_text_input(|input, surface| {
        let id = input.id();
        if !announced.contains(&id) {
            fresh.push((input.clone(), surface.clone()));
        }
        current.insert(id);
    });
    // Outside the handle's lock: writing to a client is the client's own lock, and taking
    // it while holding this one is the shape of a dispatch deadlock.
    for (input, surface) in fresh {
        input.enter(&surface);
    }
    *state.announced_text_inputs() = current;
}

/// Records that the text inputs on the focus have been told it, without telling them.
///
/// With an input method bound Smithay sends `enter` itself when the keyboard focus moves, so the sweep of
/// [`announce_new_text_inputs`] has to know they heard it: a text input that is created afterwards is still its to
/// announce.
pub fn record_entered_text_inputs<H: Host>(state: &mut H) {
    use smithay::wayland::text_input::{TextInputHandle, TextInputSeat};
    let handle: TextInputHandle = state.seat().text_input().clone();
    let mut entered = HashSet::new();
    handle.with_focused_text_input(|input, _| {
        entered.insert(input.id());
    });
    *state.announced_text_inputs() = entered;
}

/// A client enabled its text input.
pub fn activated<H: Host>(host: &mut H, content_type: Option<(ContentHint, ContentPurpose)>) {
    log::debug!(area = "text-input", hint = ?content_type.map(|(hint, _)| hint),
        "a client enabled its text input"
    );
    // A client enables a text input only after it was told it has focus, and the sweep
    // after the dispatch that created it is what told it.
    announce_new_text_inputs(host);
}

/// The active text input was disabled.
pub fn deactivated() {
    log::debug!(area = "text-input", "the active text input was disabled");
}

/// What a text input asked while no input method was bound, as far as an input method needs it.
pub struct HeldTextInput {
    resource: ZwpTextInputV3,
    /// How many commits the client made. Smithay numbers the `done` events it answers a text input with by the
    /// commits it saw, so a replay makes as many.
    commits: u32,
    /// The newest request of each kind as of the last commit.
    committed: RequestSlots,
    /// The newest request of each kind since the last commit, which no commit has applied yet.
    pending: RequestSlots,
}

/// The newest request of each kind that a commit applies, in the order Smithay forwards them to an input method:
/// enable or disable, surrounding text, change cause, content type and cursor rectangle.
#[derive(Default)]
struct RequestSlots([Option<Request>; 5]);

impl RequestSlots {
    /// The slot a request belongs to, or `None` for one that is not state (`commit`, `destroy`).
    fn index(request: &Request) -> Option<usize> {
        Some(match request {
            Request::Enable | Request::Disable => 0,
            Request::SetSurroundingText { .. } => 1,
            Request::SetTextChangeCause { .. } => 2,
            Request::SetContentType { .. } => 3,
            Request::SetCursorRectangle { .. } => 4,
            _ => return None,
        })
    }

    /// Whether the text input is enabled as of these requests.
    fn enabled(&self) -> bool {
        matches!(self.0[0], Some(Request::Enable))
    }

    /// Takes `newer`'s request wherever it has one: the later request of a kind wins.
    fn overlay(&mut self, newer: RequestSlots) {
        for (old, new) in self.0.iter_mut().zip(newer.0) {
            if new.is_some() {
                *old = new;
            }
        }
    }

    fn into_requests(self) -> impl Iterator<Item = Request> {
        self.0.into_iter().flatten()
    }
}

/// Keeps a text input's request that Smithay would discard because no input method is bound.
///
/// The request comes back when it is not kept, so the caller passes it on to Smithay as before, and `None` means it was
/// kept for [`replay`]. A request is kept only when Smithay would have discarded it for want of an input method and not
/// for any other reason: its client has the text-input focus. A `destroy` is never kept, and drops what was.
pub fn hold<H: Host>(state: &mut H, input: &ZwpTextInputV3, request: Request) -> Option<Request> {
    use smithay::wayland::text_input::TextInputSeat;
    // These are the two conditions under which Smithay discards a text input's request for want of an input method.
    if state.seat().input_method().has_instance() || state.seat().text_input().compositor_input_method() {
        return Some(request);
    }
    if matches!(request, Request::Destroy) {
        state.held_text_inputs().remove(&input.id());
        return Some(request);
    }
    let focused = state
        .seat()
        .text_input()
        .focus()
        .is_some_and(|focus| focus.id().same_client_as(&input.id()));
    if !focused {
        return Some(request);
    }
    state.held_text_inputs().retain(|_, held| held.resource.is_alive());
    let held = state
        .held_text_inputs()
        .entry(input.id())
        .or_insert_with(|| HeldTextInput {
            resource: input.clone(),
            commits: 0,
            committed: RequestSlots::default(),
            pending: RequestSlots::default(),
        });
    if matches!(request, Request::Commit) {
        held.commits = held.commits.saturating_add(1);
        let newer = std::mem::take(&mut held.pending);
        held.committed.overlay(newer);
        return None;
    }
    match RequestSlots::index(&request) {
        Some(slot) => {
            held.pending.0[slot] = Some(request);
            None
        }
        None => Some(request),
    }
}

/// Ends the conversation of a text input that is destroyed while it is the active one.
///
/// Smithay deactivates the input method when a destroyed text input was the focused client's last, so a client with a
/// second text input that destroys the enabled one leaves its input method activated for a field that is gone. A
/// `disable` and a `commit` through Smithay's own path make the same deactivation the client would have asked for.
pub fn end_if_active<H: Host>(
    state: &mut H,
    input: &ZwpTextInputV3,
    dhandle: &DisplayHandle,
    data_init: &mut DataInit<'_, H>,
) {
    use smithay::wayland::text_input::TextInputSeat;
    let mut active = false;
    state
        .seat()
        .text_input()
        .with_active_text_input(|held, _| active |= held == input);
    if !active {
        return;
    }
    let (Some(client), Some(data)) = (input.client(), input.data::<TextInputUserData>()) else {
        return;
    };
    data.request(state, &client, input, Request::Disable, dhandle, data_init);
    data.request(state, &client, input, Request::Commit, dhandle, data_init);
}

/// Gives what [`hold`] kept to Smithay once an input method is bound, so the input method is activated and is sent
/// the committed state as if it had been bound all along.
///
/// Smithay never saw the commits, so it makes them now: all but the last carry nothing and only number the `done`
/// events, then the last carries the state. A text input that was not enabled as of its last commit has nothing to
/// tell an input method, and only has its serial brought up to its commit count. What was asked since the last
/// commit follows as pending state.
pub fn replay<H: Host>(state: &mut H, dhandle: &DisplayHandle, data_init: &mut DataInit<'_, H>) {
    if state.held_text_inputs().is_empty() || !state.seat().input_method().has_instance() {
        return;
    }
    for (_, held) in std::mem::take(state.held_text_inputs()) {
        let HeldTextInput {
            resource,
            commits,
            committed,
            pending,
        } = held;
        let (Some(client), Some(data)) = (resource.client(), resource.data::<TextInputUserData>()) else {
            continue;
        };
        let mut feed = |state: &mut H, request: Request| {
            data.request(state, &client, &resource, request, dhandle, data_init);
        };
        if committed.enabled() {
            for _ in 1..commits {
                feed(state, Request::Commit);
            }
            for request in committed.into_requests() {
                feed(state, request);
            }
            feed(state, Request::Commit);
        } else {
            for _ in 0..commits {
                feed(state, Request::Commit);
            }
        }
        for request in pending.into_requests() {
            feed(state, request);
        }
    }
}

/// Where a text input's caret is, in the coordinates of the surface that has the text input's focus: the rectangle
/// `set_cursor_rectangle` told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    /// The left edge.
    pub x: i32,
    /// The top edge.
    pub y: i32,
    /// The width, which a caret that is a bar may leave at 0.
    pub width: i32,
    /// The height of the line.
    pub height: i32,
}

/// What the compositor keeps of one text input, whether or not an input method is bound.
pub struct TextField {
    resource: ZwpTextInputV3,
    /// How many commits the client made. It is the serial a `done` must carry for the client to take it.
    commits: u32,
    /// Whether the client's last commit left the text input enabled.
    enabled: bool,
    /// The caret as of the last commit, `None` until the text input says where it is.
    caret: Option<Caret>,
    /// What the client asked since its last commit.
    pending: PendingField,
}

/// The requests of a text input that its next commit applies.
#[derive(Default)]
struct PendingField {
    enable: Option<bool>,
    caret: Option<Caret>,
}

/// The text field a plugin may read and type into: the enabled text input of the client that has the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnabledField {
    /// Where its caret is, if it said.
    pub caret: Option<Caret>,
}

/// Why [`commit_string`] typed nothing: no text input of the client that has the keyboard is enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoEnabledField;

/// Records a request of a text input: whether it is enabled and where its caret is, as of its commits.
///
/// Smithay keeps the same for an input method and drops it when there is none, so a plugin reads this record instead. What a
/// client asks while it does not have the keyboard is not state (`leave` reset it), so only its commits are counted.
pub fn observe<H: Host>(state: &mut H, input: &ZwpTextInputV3, request: &Request) {
    use smithay::wayland::text_input::TextInputSeat;
    let id = input.id();
    if matches!(request, Request::Destroy) {
        state.text_fields().remove(&id);
        return;
    }
    let commit = matches!(request, Request::Commit);
    let focused = state
        .seat()
        .text_input()
        .focus()
        .is_some_and(|focus| focus.id().same_client_as(&id));
    if !focused && !commit {
        return;
    }
    let fields = state.text_fields();
    fields.retain(|_, field| field.resource.is_alive());
    let field = fields.entry(id.clone()).or_insert_with(|| TextField {
        resource: input.clone(),
        commits: 0,
        enabled: false,
        caret: None,
        pending: PendingField::default(),
    });
    match request {
        // `enable` and `disable` reset everything asked before them, the caret included.
        Request::Enable => {
            field.pending = PendingField {
                enable: Some(true),
                caret: None,
            };
        }
        Request::Disable => {
            field.pending = PendingField {
                enable: Some(false),
                caret: None,
            };
        }
        Request::SetCursorRectangle { x, y, width, height } => {
            field.pending.caret = Some(Caret {
                x: *x,
                y: *y,
                width: *width,
                height: *height,
            });
        }
        Request::Commit => {
            field.commits = field.commits.wrapping_add(1);
            // Only a client that has the keyboard has state to apply.
            let pending = std::mem::take(&mut field.pending);
            match pending.enable {
                Some(true) => {
                    field.enabled = true;
                    field.caret = pending.caret;
                }
                Some(false) => {
                    field.enabled = false;
                    field.caret = None;
                }
                None => {
                    if pending.caret.is_some() {
                        field.caret = pending.caret;
                    }
                }
            }
            // A seat has one enabled text input: the one that was enabled last.
            if field.enabled {
                for (other, field) in state.text_fields().iter_mut() {
                    if *other != id {
                        field.enabled = false;
                        field.caret = None;
                    }
                }
            }
        }
        _ => {}
    }
}

/// Forgets what the text inputs asked: `leave` resets a text input, and nothing it asked while the keyboard was elsewhere is
/// true. How many commits each made is kept, because the client's own count does not reset.
pub fn forget_fields<H: Host>(state: &mut H) {
    for field in state.text_fields().values_mut() {
        field.enabled = false;
        field.caret = None;
        field.pending = PendingField::default();
    }
}

/// The enabled text input of the client that has the keyboard, if there is one.
pub fn enabled_field<H: Host>(state: &mut H) -> Option<EnabledField> {
    let (_, caret) = enabled_of_focus(state)?;
    Some(EnabledField { caret })
}

/// The enabled text input of the focused client and its caret.
fn enabled_of_focus<H: Host>(state: &mut H) -> Option<(ZwpTextInputV3, Option<Caret>)> {
    use smithay::wayland::text_input::TextInputSeat;
    let focus = state.seat().text_input().focus()?;
    let client = focus.id();
    state
        .text_fields()
        .values()
        .find(|field| field.enabled && field.resource.is_alive() && field.resource.id().same_client_as(&client))
        .map(|field| (field.resource.clone(), field.caret))
}

/// Types `text` into the enabled text input of the client that has the keyboard, as an input method's `commit_string` does:
/// the text input is sent the string and a `done` that carries the serial the client expects.
///
/// # Errors
///
/// No text input of the focused client is enabled.
pub fn commit_string<H: Host>(state: &mut H, text: &str) -> Result<(), NoEnabledField> {
    let (resource, _) = enabled_of_focus(state).ok_or(NoEnabledField)?;
    let serial = state.text_fields().get(&resource.id()).map_or(0, |field| field.commits);
    resource.commit_string(Some(text.to_owned()));
    resource.done(serial);
    Ok(())
}
