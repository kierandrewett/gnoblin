//! Bundled plugin `media-keys`: the volume, microphone and media player keys, each running one command (`wpctl` for the
//! default sink and source, `playerctl` for the player).
//!
//! To learn from: the smallest bundled plugin that binds keys, one seat binding per key, each starting a program.
//!
//! Turn it off with `media-keys false` in `config.kdl`.

use gnoblin::Gnoblin;

/// Each media key and the one command it runs.
const MEDIA_KEYS: [(&str, &[&str]); 7] = [
    (
        "XF86AudioRaiseVolume",
        &["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%+"],
    ),
    (
        "XF86AudioLowerVolume",
        &["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"],
    ),
    (
        "XF86AudioMute",
        &["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"],
    ),
    (
        "XF86AudioMicMute",
        &["wpctl", "set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"],
    ),
    ("XF86AudioPlay", &["playerctl", "play-pause"]),
    ("XF86AudioNext", &["playerctl", "next"]),
    ("XF86AudioPrev", &["playerctl", "previous"]),
];

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let seat = g.input()?.primary()?;
    for (key, command) in MEDIA_KEYS {
        let command: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        seat.bind_with(
            key,
            Some(move |g: &Gnoblin, _event| {
                g.spawn(&command)?;
                Ok(true)
            }),
            None,
        )?;
    }
    Ok(())
}
