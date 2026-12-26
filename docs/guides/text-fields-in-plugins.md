# Text fields in plugins

A [plugin](/write-a-plugin) can see whether the window with the keyboard has a text field, find where its caret is, and
type text into it. A picker for emoji or symbols needs all three: it opens next to the caret, and puts the choice in the
field when it closes.

Each example on this page is a whole `src/lib.rs`; [Write a plugin](/write-a-plugin) shows how to build it and load it
into your session.

## Read the focused text field

A window tells the compositor about its text field through `zwp_text_input_v3`, the protocol that input methods use. The
compositor keeps what the field asked, with or without an input method running, and publishes it on the seat:

| Property     | Type              | Meaning                                                                             | Default |
| ------------ | ----------------- | ----------------------------------------------------------------------------------- | ------- |
| `text_input` | bool              | The window with the keyboard has an enabled text field                              | `false` |
| `caret`      | list of 4 numbers | The caret's rectangle: `x`, `y`, `width`, `height`, in logical pixels of the layout | empty   |

Both are read-only: the compositor publishes them once a turn, so a plugin hears one change however many requests the
application made. The rectangle is in the space a window's `x` and `y` are in, so it follows the window when it moves.

A caret drawn as a bar may have a `width` of `0`. `caret` is empty when no field is enabled, when the enabled field has
not said where its caret is, and when the field belongs to a layer surface or to a popup of one.

A field in a popup of a window, such as a popover or an address-bar popup that takes the keyboard, has its caret placed
like a field in the window itself: the compositor adds the place of the popup. A plugin needs no case of its own for it.

`text_input` goes back to `false` when the application disables the field and when the window loses the keyboard, and
`caret` goes empty with it. A plugin that takes the keyboard for its own card therefore sees `text_input` go `false`, and
`true` again when the card closes and the application enables its field again.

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
use gnoblin::Gnoblin;
use gnoblin::tree::Value;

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

A card of your own that takes the keyboard, such as an emoji picker, changes what the seat says, so the order of the steps
matters:

1. Read `text_input` and `caret` before the card takes the keyboard, because both change when it does. If `text_input`
   is `false`, the window has no field to type into, and the plugin copies the choice instead.
2. If `text_input` is `true`, open the card next to the `caret` you read, and remember which window has the keyboard (the
   seat's `focus`).
3. When the card gives the keyboard back, the application enables its field again and `text_input` turns `true`. Call
   `commit_text` after that change; until then `text_input` is `false` and `commit_text` answers `no-text-input`.

An application that never enables its field again would leave the plugin waiting, so the wait also ends on an event: the
card gave the keyboard back and the seat's `focus` names another window than the one that had it when the card opened.

Drop the choice, or copy it, at that point. It must not be typed into a window the person did not choose.

## Limits

- Only the plugin host on the main seat can call `commit_text`. A client that connects to the session is refused.
- An application that does not use `zwp_text_input_v3`, such as one that reads the keyboard directly, has no text field
  here. A plugin can type keys into it with the seat's `send_key` instead.
