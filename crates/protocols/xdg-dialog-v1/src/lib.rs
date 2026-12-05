//! XML protocol `xdg_dialog_v1` (`<protocol name="xdg_dialog_v1">`); interfaces served: `xdg_wm_dialog_v1`.
//!
//! `xdg_wm_dialog_v1`: a client says a toplevel is a dialog, and whether it is modal.
//!
//! The hint is kept on the toplevel's role (Smithay's `XdgToplevelSurfaceData`, `dialog_hint`). Each change is
//! forwarded to the window record through `State::sync_window_role`, which records the window's kind as `Modal` or
//! `Dialog` when the window has a parent, and as `Normal` otherwise. The kind is exposed on the session snapshot as
//! `modal`, so a plugin can read whether a window asked to be modal.
//!
//! The hint is only honoured for a toplevel with a parent. The protocol makes the hint
//! advisory for a parentless toplevel, so a parentless dialog is a normal window.
//!
//! Modality is enforced by the no-plugin fallback, which is why this global is advertised: an
//! open modal child takes focus from its parent, and a parent's focus request is redirected
//! to that child until the child is no longer modal. A dialog stays a transient above its
//! parent, so it is never tiled over the window it belongs to. While the plugin host holds the tree
//! the stock plugin makes a dialog a child of its parent and the compositor stacks it above.
//!
//! The protocol is served here rather than by Smithay's `XdgDialogState`. Smithay's dialog object held its toplevel,
//! and the toplevel's object data held the dialog object until the client destroyed it: a client that left with its
//! dialog object still alive, as every GTK 4 window does when its process ends, left the two objects holding each
//! other and its surface alive with them, with every buffer the surface's state named (gnoblin-guhi: one
//! `memfd:gdk-wayland` icon pool per GTK 4 window, open in the compositor for good). Here every link from a dialog
//! object to its toplevel, and from the toplevel back, is weak.
//!
//! # Failure modes
//!
//! 1. **A second dialog object for one toplevel.** The second is refused with
//!    `xdg_wm_dialog_v1.already_used`; the first dialog keeps the toplevel.
//! 2. **A hint outlives its toplevel.** The hint lives on the toplevel's role, so it is
//!    dropped with the toplevel and the window manager forgets the window's kind with it. A dialog object whose
//!    toplevel is gone is inert: its requests change nothing.
//! 3. **A hint with no parent.** The window manager records `Normal`, because a dialog
//!    without a parent has nothing to be modal to.
//! 4. **The parent is blocked only while the modal is open.** Unsetting modality, or
//!    closing the child, releases the parent to take focus again.
//! 5. **A client leaves without destroying its dialog object.** Nothing it made is kept: no object of this protocol
//!    holds a surface or a toplevel strongly (`a_gone_dialogs_window_leaves_no_pool_open` in `gnoblin-bin`'s modular
//!    tests).

use std::cell::RefCell;

use gnoblin_wayland_api::host::WindowHost;
use smithay::reexports::wayland_protocols::xdg::dialog::v1::server::xdg_dialog_v1::{self, XdgDialogV1};
use smithay::reexports::wayland_protocols::xdg::dialog::v1::server::xdg_wm_dialog_v1::{self, XdgWmDialogV1};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel;
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, Weak,
};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::dialog::ToplevelDialogHint;
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellHandler, XdgToplevelSurfaceData};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use gnoblin_wayland_api::{Privilege, ProtocolInfo, Registrar, ServedInterface};

/// The version of `xdg_wm_dialog_v1` this session serves.
pub const VERSION: u32 = 1;

/// What this protocol advertises.
pub const PROTOCOL: ProtocolInfo = ProtocolInfo {
    name: "xdg-dialog-v1",
    interfaces: &[ServedInterface::new("xdg_wm_dialog_v1", VERSION)],
    privilege: Privilege::Core,
};

/// The global data of `xdg_wm_dialog_v1`.
pub struct XdgWmDialogV1GlobalData;

/// The user data of a bound `xdg_wm_dialog_v1`.
pub struct XdgWmDialogV1UserData;

/// The user data of one `xdg_dialog_v1`: the toplevel it describes, weakly.
pub struct XdgDialogV1UserData {
    toplevel: Weak<XdgToplevel>,
}

/// The dialog object a toplevel has, kept in its surface's data so that a second one is refused. Weak both ways: the
/// surface's data must not keep a dialog object, nor through it the toplevel, past the client.
#[derive(Default)]
struct DialogOfToplevel(RefCell<Option<(Weak<XdgToplevel>, Weak<XdgDialogV1>)>>);

/// Creates the `xdg_wm_dialog_v1` global.
pub fn register<D>(registrar: &Registrar<'_>) -> GlobalId
where
    D: GlobalDispatch<XdgWmDialogV1, XdgWmDialogV1GlobalData> + 'static,
{
    registrar
        .display()
        .create_global::<D, XdgWmDialogV1, _>(VERSION, XdgWmDialogV1GlobalData)
}

/// The dialog hint of the toplevel owning `surface` changed: the window's kind is read again.
pub fn dialog_hint_changed<H: WindowHost>(host: &mut H, surface: &WlSurface) {
    if let Some(window) = host.window_of(surface) {
        host.sync_window_role(window);
    }
}

/// The live toplevel an `xdg_toplevel` object is, or `None` once it is destroyed.
fn live_toplevel<D: XdgShellHandler>(state: &mut D, toplevel: &Weak<XdgToplevel>) -> Option<ToplevelSurface> {
    let toplevel = toplevel.upgrade().ok()?;
    state.xdg_shell_state().get_toplevel(&toplevel)
}

/// Writes `hint` to the role of `surface`'s toplevel, and tells the window record when it changed.
fn set_hint<D: WindowHost>(state: &mut D, surface: &WlSurface, hint: ToplevelDialogHint) {
    let changed = with_states(surface, |states| {
        let Some(role) = states.data_map.get::<XdgToplevelSurfaceData>() else {
            return false;
        };
        let mut role = role.lock().expect("the toplevel's role lock is never poisoned");
        let changed = role.dialog_hint != hint;
        role.dialog_hint = hint;
        changed
    });
    if changed {
        dialog_hint_changed(state, surface);
    }
}

/// Runs `change` on the record of `surface`'s dialog object.
fn with_dialog_of<R>(
    surface: &WlSurface,
    change: impl FnOnce(&mut Option<(Weak<XdgToplevel>, Weak<XdgDialogV1>)>) -> R,
) -> R {
    with_states(surface, |states| {
        states.data_map.insert_if_missing(DialogOfToplevel::default);
        let record = states
            .data_map
            .get::<DialogOfToplevel>()
            .expect("the record was just inserted");
        change(&mut record.0.borrow_mut())
    })
}

impl<D> GlobalDispatch2<XdgWmDialogV1, D> for XdgWmDialogV1GlobalData
where
    D: Dispatch<XdgWmDialogV1, XdgWmDialogV1UserData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<XdgWmDialogV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, XdgWmDialogV1UserData);
    }
}

impl<D> Dispatch2<XdgWmDialogV1, D> for XdgWmDialogV1UserData
where
    D: WindowHost + XdgShellHandler + Dispatch<XdgDialogV1, XdgDialogV1UserData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        manager: &XdgWmDialogV1,
        request: xdg_wm_dialog_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        let xdg_wm_dialog_v1::Request::GetXdgDialog { id, toplevel } = request else {
            // `destroy` ends the manager object only.
            return;
        };
        let weak = toplevel.downgrade();
        let Some(live) = live_toplevel(state, &weak) else {
            // A destroyed toplevel's dialog is inert from the start.
            data_init.init(id, XdgDialogV1UserData { toplevel: weak });
            return;
        };
        let surface = live.wl_surface().clone();
        let used = with_dialog_of(&surface, |record| {
            record.as_ref().is_some_and(|(of, dialog)| {
                of.upgrade().is_ok_and(|of| of == toplevel) && dialog.upgrade().is_ok_and(|dialog| dialog.is_alive())
            })
        });
        if used {
            manager.post_error(
                xdg_wm_dialog_v1::Error::AlreadyUsed,
                "the toplevel already has an xdg_dialog_v1 object",
            );
            return;
        }
        let dialog = data_init.init(id, XdgDialogV1UserData { toplevel: weak.clone() });
        with_dialog_of(&surface, |record| *record = Some((weak, dialog.downgrade())));
        set_hint(state, &surface, ToplevelDialogHint::Dialog);
    }
}

impl<D> Dispatch2<XdgDialogV1, D> for XdgDialogV1UserData
where
    D: WindowHost + XdgShellHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _dialog: &XdgDialogV1,
        request: xdg_dialog_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        let Some(live) = live_toplevel(state, &self.toplevel) else {
            return;
        };
        let surface = live.wl_surface().clone();
        match request {
            xdg_dialog_v1::Request::SetModal => set_hint(state, &surface, ToplevelDialogHint::Modal),
            xdg_dialog_v1::Request::UnsetModal => set_hint(state, &surface, ToplevelDialogHint::Dialog),
            xdg_dialog_v1::Request::Destroy => {
                with_dialog_of(&surface, |record| *record = None);
                set_hint(state, &surface, ToplevelDialogHint::Unknown);
            }
            _ => {}
        }
    }
}
