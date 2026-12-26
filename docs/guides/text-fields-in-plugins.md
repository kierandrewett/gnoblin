# Text fields in plugins

A [plugin](/write-a-plugin) can see whether the window with the keyboard has a text field, find where its caret is, and
type text into it. A picker for emoji or symbols needs all three: it opens next to the caret, and puts the choice in the
field when it closes. Each example on this page is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin) shows how to
build it and load it into your session.

## Read the focused text field

A window tells the compositor about its text field through `zwp_text_input_v3`, the protocol that input methods use. The
compositor keeps what the field asked, with or without an input method running, and publishes it on the seat:

| Property     | Type              | Meaning                                                                             | Default |
| ------------ | ----------------- | ----------------------------------------------------------------------------------- | ------- |
| `text_input` | bool              | The window with the keyboard has an enabled text field                              | `false` |
| `caret`      | list of 4 numbers | The caret's rectangle: `x`, `y`, `width`, `height`, in logical pixels of the layout | empty   |

Both are read-only and take effect at once: the compositor publishes them once a turn, so a plugin hears one change
however many requests the application made. The rectangle is in the space a window's `x` and `y` are in, so it follows
the window when it moves. A caret drawn as a bar may have a `width` of `0`. `caret` is empty when no field is enabled,
when the enabled field has not said where its caret is, and when the field is in a popup or a subsurface of the window.

`text_input` goes back to `false` when the application disables the field and when the window loses the keyboard. A
plugin that takes the keyboard for its own card therefore sees `text_input` go `false`, and `true` again when the card
closes and the application enables its field again.

This plugin logs the caret each time the focused field changes:

```rust
use gnoblin::Gnoblin;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    // `text_input` changes when the window with the keyboard gains or loses an enabled text field.
    g.host().on_class_property_changed("seat", "text_input", |host, _seat, _value| -> gnoblin::Result<()> {
        let seat = host.seat()?;
        // The rectangle is `[x, y, width, height]`, or empty when the field did not say where its caret is.
        if let [x, y, width, height] = seat.caret()?[..] {
            host.log(&format!("caret at {x}, {y} ({width} by {height})"));
        }
        Ok(())
    })?;
    Ok(())
}
```

`Host::seat` is the seat the plugin's input is on. To hear the caret move while the field stays enabled, subscribe to
`caret` the same way.

## Type text into the field

`Seat::commit_text` types a string into the enabled text field of the window with the keyboard, as an input method's
`commit_string` does: the field takes it at its caret, in one step, whatever the text holds. It takes one argument:

| Argument | Type | Accepted values            | Effect                                   |
| -------- | ---- | -------------------------- | ---------------------------------------- |
| `text`   | text | any text that is not empty | the text the field receives at its caret |

Call it with `call_with` to hear the outcome. The answer's `error` is one of:

| Error           | Meaning                                                                  |
| --------------- | ------------------------------------------------------------------------ |
| `no-text-input` | No text field of the window with the keyboard is enabled                 |
| `locked`        | The session is locked                                                    |
| `refused`       | The text is empty, or the call is not the plugin host's on the main seat |

On success the answer has no error. The text never enters a batch of writes, because it may be a password.

This plugin types a smiley when you press `Super+e`, and logs why when it cannot:

```rust
use gnoblin::{Gnoblin, Value};

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    g.bind("Super+e", |g| -> gnoblin::Result<()> {
        let host = g.host().clone();
        let seat = host.seat()?;
        seat.call_with("commit_text", &[Value::Text("😀".to_owned())], move |answer| {
            if let Some(error) = answer.error {
                host.log(&format!("could not type: {error}"));
            }
        })?;
        Ok(())
    })?;
    Ok(())
}
```

Because the key binding holds `Super+e`, the keyboard stays with the application, and its field stays enabled. A plugin
that opens a card and takes the keyboard waits for `text_input` to be `true` again before it calls `commit_text`; see
[Read the focused text field](#read-the-focused-text-field). Give up after a time of your own and say so to the person,
since an application that has no text field never enables one.

## Limits

- Only the plugin host on the main seat can call `commit_text`. A client that connects to the session is refused.
- An application that does not use `zwp_text_input_v3`, such as one that reads the keyboard directly, has no text field
  here. A plugin can type keys into it with the seat's `send_key` instead.
