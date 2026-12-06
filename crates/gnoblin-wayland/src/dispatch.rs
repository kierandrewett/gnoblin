//! The state's dispatch glue: `Dispatch` and `GlobalDispatch` for every protocol object, with
//! the one registry gate that narrows a single-purpose role.
//!
//! Smithay's `delegate_dispatch2!(State)` would write these two impls, and the `Dispatch` one
//! below is what it writes, with one addition: [`crate::request_guard`] sees a request first. The
//! `GlobalDispatch` one differs in `can_view`, which is where the `view` role is kept off every
//! global it has no business with.
//!
//! ## Why here rather than in each global's own filter
//!
//! A privileged global carries a per-client filter its own module wires to the roster
//! ([`gnoblin_wayland_api::access::decide`]). A *core* global does not: `wl_compositor`, `wl_seat`,
//! `xdg_wm_base` and `ext_session_lock_manager_v1` are created by Smithay's own states with no
//! filter. A role that must see none of them (the `view` role), or only some (a sandbox), cannot be
//! expressed in a filter that is not there, and wiring a filter into each of fifty globals
//! would leave the next global added to default to visible.
//!
//! Every global the state serves, Smithay's and this crate's and a compat extension's, is
//! bound through `State: GlobalDispatch<I, U>`, so this is the one place every global passes.
//! The gate asks [`gnoblin_wayland_api::access::Access::allows_interface`], which for the `view`
//! role and for a sandbox is an allow-list by interface name: a global added later is hidden
//! from them until someone adds the name on purpose. It runs *in addition to* the global's own
//! filter, never instead of it.
//!
//! The backend asks `can_view` both when it lists the registry and when a client binds, so a
//! hidden global is neither advertised nor bindable by a guessed name: the backend refuses the
//! bind with a protocol error.

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

use crate::State;
use crate::glue::ClientState as WlCompositorClientState;
use crate::request_guard::Screened;

impl<I, UserData> Dispatch<I, UserData> for State
where
    I: Resource + 'static,
    I::Request: 'static,
    UserData: Dispatch2<I, State>,
{
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &I,
        request: <I as Resource>::Request,
        data: &UserData,
        dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        // A rule Smithay's handler does not enforce is checked first; a request it refuses has had its
        // protocol error posted and goes no further.
        let (created, charged, adopted) = match crate::request_guard::screen(state, client, resource, &request) {
            Screened::Consumed => return,
            Screened::Forward => (None, None, None),
            Screened::ForwardThenTrack(created) => (Some(created), None, None),
            Screened::ForwardThenCharge(charge) => (None, Some(charge), None),
            Screened::ForwardThenAdopt(adopt) => (None, None, Some(adopt)),
        };
        // What the compositor must see of a request Smithay keeps out of reach is taken after the screen, so a refused
        // request is never recorded, and before Smithay sees it; what an input method that just bound is owed is given
        // after.
        let Some(request) = crate::request_tap::before(state, resource, request, dhandle, data_init) else {
            return;
        };
        data.request(state, client, resource, request, dhandle, data_init);
        crate::request_tap::after(state, dhandle, data_init);
        if let Some(created) = created {
            created.track(client, dhandle);
        }
        if let Some(charge) = charged {
            charge.record(state, client, dhandle);
        }
        if let Some(adopt) = adopted {
            adopt.adopt(client, dhandle);
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, resource: &I, data: &UserData) {
        // Whatever the object cost the memory ledger is given back, whether the client destroyed it or went away
        // (every object of a gone client is destroyed, so nothing a dead client held stays counted).
        crate::gpu_memory::release(&*state, &client, resource);
        data.destroyed(state, client, resource);
    }
}

impl<I, UserData> GlobalDispatch<I, UserData> for State
where
    I: Resource,
    UserData: GlobalDispatch2<I, State>,
{
    fn bind(
        state: &mut Self,
        dhandle: &DisplayHandle,
        client: &Client,
        resource: New<I>,
        data: &UserData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        data.bind(state, dhandle, client, resource, data_init);
    }

    fn can_view(client: Client, data: &UserData) -> bool {
        role_sees_interface(&client, I::interface().name) && data.can_view(&client)
    }
}

/// Whether the connection's role may see the global named `interface` at all.
///
/// The answer comes from the roster through the registration kept in the client's own data,
/// which takes no call back into the backend, so it is safe inside a filter. A connection
/// that did not come through the accept path has no registration and no role to narrow.
fn role_sees_interface(client: &Client, interface: &str) -> bool {
    client
        .get_data::<WlCompositorClientState>()
        .is_none_or(|data| data.registration.allows_interface(interface))
}
