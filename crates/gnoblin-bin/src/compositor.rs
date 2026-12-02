//! The compositor role: `gnoblin --role compositor`.
//!
//! The role builds the [`SessionConfig`] from the environment and the accepted documents, puts the stock desktop policy in
//! the provider slots ([`crate::stock`]) and runs the session in the foreground until it ends. The shell is not in this
//! process: it is a program of its own that connects to the compositor's socket, which the guardian starts after the
//! services (`gnoblin-session`).

use gnoblin_compositor::{
    Compositor, LOGOUT_EXIT_CODE, Privileged, SessionConfig, SessionEnd, guardian_from_environment,
};

use crate::{Exit, log, stock};

/// Runs the compositor in the foreground and returns how it ended.
///
/// # Errors
///
/// [`Exit`] 1 when the session cannot start or its loop fails, with the reason in the log; the logout code when a logout ended
/// the session, which the guardian reads as "end the session" and not as a crash to restart from.
pub(crate) fn serve() -> Result<(), Exit> {
    // The guardian keeps one control socket open to this process and sends each privileged child's connection down it,
    // tagged with the role it was made for. A control socket that cannot be adopted is a refusal rather than a session
    // without privileged children: every child the guardian starts after it would talk into a socket nobody reads.
    let guardian = guardian_from_environment().map_err(|error| {
        log::error!("{error}");
        Exit(1)
    })?;
    let mut config = SessionConfig {
        privileged: Privileged::declared(),
        guardian,
        power: Some(gnoblin_services_role::power::system_power_backend()),
        ..SessionConfig::default()
    };
    // The privileged socket is the one door a user-declared tool uses to reach screencopy. It lives in the runtime
    // directory and is owner-only, so it is reachable by this user's own processes and nobody else. Sandboxed clients
    // never get it: they connect through their own listener, which carries no privileged role.
    config.wayland.privileged_socket_path = gnoblin_compositor::default_privileged_socket_path();
    // The compat adapters are served with the session's default mode until a configuration key selects one. A failure to
    // build them starts the session without them.
    if let Err(error) = gnoblin_compat_host::session::configure(&mut config, gnoblin_compat_host::Mode::default()) {
        log::warn!("compat adapters not loaded, starting without them: {error:?}");
    }
    // The accepted document is read once, and every start-up setting comes from it: the cursor, the session tables, the
    // monitors, the X11 session, the renderer and then the backend, which also reads the environment. A refusal of the
    // backend (a value no backend has, a nested session with no host) ends the start with the reason rather than starting
    // headless. The running session keeps what a client commits in the same place.
    gnoblin_compositor::StartupDocument::from_environment()
        .apply(&mut config)
        .map_err(|error| {
            log::error!("{error}");
            Exit(1)
        })?;
    config.providers = stock::slots();
    match Compositor::run(config) {
        Ok(SessionEnd::Stopped) => Ok(()),
        // The guardian reads this code as a logout and ends the session rather than restarting it.
        Ok(SessionEnd::LoggedOut) => Err(Exit(LOGOUT_EXIT_CODE)),
        Err(error) => {
            log::error!("{error}");
            Err(Exit(1))
        }
    }
}
