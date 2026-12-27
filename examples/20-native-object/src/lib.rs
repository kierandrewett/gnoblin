//! Example 20: the typed object API of `libgnoblin-std`.
//!
//! The classes of `gnoblin.std` (an output profile, the profiles the session keeps, the focus policy, the records and enums they take)
//! are not functions of the library's table: they are served through one object table, and `gnoblin::stdlib` has them as typed Rust classes
//! written from the library's catalog. This plugin uses them the way a settings plugin would:
//!
//! - makes an [`OutputProfile`] from a record, sets its `id` and reads its properties back;
//! - adds it to the session's profiles and listens to their `changed` signal, which the library tells from its next turn and never inside
//!   the call that caused it;
//! - calls a static function of the focus policy with records and an enum, and reads the record it answers with (a field the library
//!   leaves out is an `Option`, one it always sends is the type itself);
//! - keeps the profile in the closure of a chord: `<Super>e` takes it out of the profiles and puts it back.
//!
//! Every line it logs starts with `object:`. Build it with `cargo build -p gnoblin-example-native-object` and turn it on with a
//! `native-object` block in `config.kdl`; `examples/README.md` shows how.

use std::cell::Cell;
use std::rc::Rc;

use gnoblin::Gnoblin;
use gnoblin::stdlib::prelude::*;
use gnoblin::stdlib::{FocusEvent, FocusEventKind, FocusMode, FocusPolicy, FocusSettings, OutputMatch, OutputProfile};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let model = Gnoblin::get(&g.objects()?)?;
    let objects = g.objects()?.std()?;
    let profiles = model.outputs()?.profiles()?;

    // Made from a record that names a connector no output of this session has, so adding it changes no screen.
    let profile = OutputProfile::new(
        &objects,
        &OutputMatch {
            connector: Some("HDMI-A-9".to_owned()),
            ..OutputMatch::default()
        },
    )?;
    profile.set_id("example")?;
    g.log(&format!(
        "object: made the profile {:?}, listed {}",
        profile.id()?,
        profile.listed()?
    ));

    // The library tells `changed` from its next turn, so these lines come after the ones above and below.
    let heard = Rc::new(Cell::new(0_u32));
    let counter = Rc::clone(&heard);
    profiles
        .on_changed(move |g| {
            counter.set(counter.get() + 1);
            g.log(&format!("object: heard changed #{}", counter.get()));
        })?
        .keep();

    profiles.add(&profile)?;
    g.log(&format!(
        "object: the profile is listed {}, the session holds {} profile(s)",
        profile.listed()?,
        profiles.length()?
    ));

    // A function of the focus policy: records go in, a record comes out, and a field the caller leaves out has its default.
    let settings = FocusSettings {
        mode: FocusMode::Sloppy,
        ..FocusSettings::default()
    };
    let event = FocusEvent {
        held: Some(false),
        ..FocusEvent::new(FocusEventKind::Enter)
    };
    let action = FocusPolicy::focus_decision(&objects, &settings, &event)?;
    g.log(&format!(
        "object: a pointer entering a window under sloppy focus: focus {:?}, raise {:?}",
        action.focus, action.raise
    ));

    g.bind("<Super>e", move |g| {
        let before = heard.get();
        let moved = profiles
            .remove(&profile)
            .and_then(|removed| profiles.add(&profile).map(|()| removed));
        match moved {
            Ok(removed) => g.log(&format!(
                "object: took the profile out ({removed}) and put it back, heard {before} so far"
            )),
            Err(error) => g.log(&format!("object: cannot move the profile: {error}")),
        }
    })?;

    g.log("object: running");
    Ok(())
}
