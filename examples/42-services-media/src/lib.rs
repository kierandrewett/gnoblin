//! Example 42: media keys and a now-playing line, from the services library (`libgnoblin-services`).
//!
//! The plugin binds `Super+p` to play or pause the active player and `Super+Right` to seek it forward 10 seconds, and logs what the media
//! service reads when it starts and what it is told after: players that come and go, the active player, and each player's track,
//! playback and position. It uses the core and the services library and no std. Every line it logs starts with `media`.
//!
//! Build it with `cargo build -p gnoblin-example-services-media` and turn it on with a `services-media` block in `config.kdl`;
//! `examples/README.md` shows how.

use gnoblin::services::media::{Media, MediaPlayer};
use gnoblin::services::prelude::*;

fn media(g: &Gnoblin) -> gnoblin::Result<Media> {
    Media::get(&g.objects()?.services()?)
}

/// `identity:playback:title:artists` of `player`.
fn describe(player: &MediaPlayer) -> gnoblin::Result<String> {
    Ok(format!(
        "{}:{}:{}:{}",
        player.identity()?,
        player.playback()?.as_str(),
        player.title()?,
        player.artist()?.join("+"),
    ))
}

/// The identity of the active player, or `none`.
fn active_name(g: &Gnoblin) -> gnoblin::Result<String> {
    Ok(match media(g)?.active()? {
        Some(player) => player.identity()?,
        None => "none".to_owned(),
    })
}

/// One line of what the media service reads.
fn show_media(g: &Gnoblin, why: &str) -> gnoblin::Result<()> {
    let media = media(g)?;
    let mut players = Vec::new();
    let mut lengths = Vec::new();
    for player in media.players()? {
        players.push(describe(&player)?);
        let length = player
            .length()?
            .map_or("none".to_owned(), |seconds| seconds.to_string());
        lengths.push(format!("{}={length}", player.identity()?));
    }
    g.log(&format!(
        "media {why}: available={} reason={} players={} lengths={} active={}",
        media.available()?,
        media.reason()?,
        players.join(","),
        lengths.join(","),
        active_name(g)?,
    ));
    Ok(())
}

/// Logs what `player` tells from now on.
fn watch(player: &MediaPlayer) -> gnoblin::Result<()> {
    let name = player.identity()?;
    player
        .on_track_changed({
            let (name, player) = (name.clone(), player.clone());
            move |g| {
                let artists = player.artist().unwrap_or_default().join("+");
                g.log(&format!(
                    "media track: {name} {} by {artists}",
                    player.title().unwrap_or_default()
                ));
            }
        })?
        .keep();
    player
        .on_playback_changed({
            let name = name.clone();
            move |g, playback| g.log(&format!("media playback: {name} {}", playback.as_str()))
        })?
        .keep();
    player
        .on_position_changed({
            let name = name.clone();
            move |g, position| g.log(&format!("media position: {name} {position:.0}"))
        })?
        .keep();
    player
        .on_removed(move |g| g.log(&format!("media left: {name}")))?
        .keep();
    Ok(())
}

/// Plays or pauses the active player, and logs how the request settled.
fn toggle(g: &Gnoblin) -> gnoblin::Result<()> {
    let Some(player) = media(g)?.active()? else {
        return Ok(());
    };
    let name = player.identity()?;
    let operation = player.toggle()?;
    operation.then({
        let name = name.clone();
        move |g| {
            g.log(&format!("media toggle: {name} ok"));
            Ok(())
        }
    })?;
    operation.catch(move |g, _error, code| {
        g.log(&format!("media toggle: {name} {code}"));
        Ok(())
    })?;
    Ok(())
}

/// Seeks the active player forward 10 seconds, and logs how the request settled.
fn seek_forward(g: &Gnoblin) -> gnoblin::Result<()> {
    let Some(player) = media(g)?.active()? else {
        return Ok(());
    };
    let name = player.identity()?;
    let operation = player.seek(10.0)?;
    operation.then({
        let name = name.clone();
        move |g| {
            g.log(&format!("media seek: {name} ok"));
            Ok(())
        }
    })?;
    operation.catch(move |g, _error, code| {
        g.log(&format!("media seek: {name} {code}"));
        Ok(())
    })?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let context = Gnoblin::get(&objects)?.input()?.primary()?;
    context.bind_with(
        "Super+p",
        Some(|g: &Gnoblin, _| {
            toggle(g)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+Right",
        Some(|g: &Gnoblin, _| {
            seek_forward(g)?;
            Ok(true)
        }),
        None,
    )?;

    let media = media(g)?;
    media
        .on_available_changed(|g, _| {
            let _ = show_media(g, "changed");
        })?
        .keep();
    media
        .on_player_added(|g, player| {
            let _ = watch(&player);
            g.log(&format!("media added: {}", player.identity().unwrap_or_default()));
        })?
        .keep();
    media
        .on_player_removed(|g, player| g.log(&format!("media removed: {}", player.identity().unwrap_or_default())))?
        .keep();
    media
        .on_active_changed(|g, _| {
            g.log(&format!(
                "media active: {}",
                active_name(g).unwrap_or_else(|_| "none".to_owned())
            ));
        })?
        .keep();
    for player in media.players()? {
        watch(&player)?;
    }
    show_media(g, "read")?;
    Ok(())
}
