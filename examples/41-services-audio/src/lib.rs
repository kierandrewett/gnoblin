//! Example 41: volume keys and the indicators of a bar, from the services library (`libgnoblin-services`).
//!
//! The plugin binds `Super+Up` and `Super+Down` to the default output's volume, `Super+m` to its mute and `Super+n` to the next output
//! device as the default, and logs what the audio and privacy services read when it starts and when they change. It uses the core and
//! the services library and no std. Every line it logs starts with `audio` or `privacy`.
//!
//! Build it with `cargo build -p gnoblin-example-services-audio` and turn it on with a `services-audio` block in `config.kdl`;
//! `examples/README.md` shows how.

use gnoblin::services::audio::{Audio, AudioDirection};
use gnoblin::services::prelude::*;
use gnoblin::services::privacy::Privacy;

/// How far one press moves the volume, on the cubic scale the service reads (1 is full volume).
const STEP: f64 = 0.05;

fn audio(g: &Gnoblin) -> gnoblin::Result<Audio> {
    Audio::get(&g.objects()?.services()?)
}

/// One line of what the audio service reads.
fn show_audio(g: &Gnoblin, why: &str) -> gnoblin::Result<()> {
    let audio = audio(g)?;
    let mut devices = Vec::new();
    for device in audio.devices()? {
        devices.push(format!("{}:{}:{}", device.name()?, device.volume()?, device.muted()?));
    }
    let output = default_name(g)?;
    g.log(&format!(
        "audio {why}: available={} reason={} devices={} default={output}",
        audio.available()?,
        audio.reason()?,
        devices.join(","),
    ));
    Ok(())
}

/// One line of what the privacy service reads.
fn show_privacy(g: &Gnoblin, why: &str) -> gnoblin::Result<()> {
    let privacy = Privacy::get(&g.objects()?.services()?)?;
    g.log(&format!(
        "privacy {why}: available={} reason={} microphone={} camera={}",
        privacy.available()?,
        privacy.reason()?,
        privacy.microphone_in_use()?,
        privacy.camera_in_use()?,
    ));
    Ok(())
}

/// Moves the default output's volume by `step`, within 0 to 1.
fn nudge(g: &Gnoblin, step: f64) -> gnoblin::Result<()> {
    if let Some(output) = audio(g)?.default_output()? {
        output.set_volume((output.volume()? + step).clamp(0.0, 1.0))?;
        g.log(&format!("audio volume: {} {}", output.name()?, output.volume()?));
    }
    Ok(())
}

/// Mutes the default output, or unmutes it.
fn toggle_mute(g: &Gnoblin) -> gnoblin::Result<()> {
    if let Some(output) = audio(g)?.default_output()? {
        output.set_muted(!output.muted()?)?;
        g.log(&format!("audio muted: {} {}", output.name()?, output.muted()?));
    }
    Ok(())
}

/// Makes the output device after the default the default, and logs how the request settled.
fn next_default(g: &Gnoblin) -> gnoblin::Result<()> {
    let audio = audio(g)?;
    let mut outputs = Vec::new();
    for device in audio.devices()? {
        if device.direction()? == AudioDirection::Output {
            outputs.push(device);
        }
    }
    if outputs.is_empty() {
        return Ok(());
    }
    let current = audio.default_output()?;
    let next = outputs
        .iter()
        .position(|device| Some(device) == current.as_ref())
        .map_or(0, |index| (index + 1) % outputs.len());
    let operation = audio.set_default(&outputs[next])?;
    operation.then(|g| {
        g.log("audio default set: ok");
        Ok(())
    })?;
    operation.catch(|g, _error, code| {
        g.log(&format!("audio default set: {code}"));
        Ok(())
    })?;
    Ok(())
}

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let objects = g.objects()?;
    let context = Gnoblin::get(&objects)?.input()?.primary()?;
    context.bind_with(
        "Super+Up",
        Some(|g: &Gnoblin, _| {
            nudge(g, STEP)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+Down",
        Some(|g: &Gnoblin, _| {
            nudge(g, -STEP)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+m",
        Some(|g: &Gnoblin, _| {
            toggle_mute(g)?;
            Ok(true)
        }),
        None,
    )?;
    context.bind_with(
        "Super+n",
        Some(|g: &Gnoblin, _| {
            next_default(g)?;
            Ok(true)
        }),
        None,
    )?;

    let audio = audio(g)?;
    audio
        .on_available_changed(|g, _| {
            let _ = show_audio(g, "changed");
        })?
        .keep();
    audio
        .on_default_changed(|g, direction| {
            let output = default_name(g).unwrap_or_else(|_| "none".to_owned());
            g.log(&format!("audio default_changed: {} {output}", direction.as_str()));
        })?
        .keep();
    Privacy::get(&objects.services()?)?
        .on_changed(|g| {
            let _ = show_privacy(g, "changed");
        })?
        .keep();
    show_audio(g, "read")?;
    show_privacy(g, "read")?;
    Ok(())
}

/// The name of the default output, or `none`.
fn default_name(g: &Gnoblin) -> gnoblin::Result<String> {
    Ok(match audio(g)?.default_output()? {
        Some(output) => output.name()?,
        None => "none".to_owned(),
    })
}
