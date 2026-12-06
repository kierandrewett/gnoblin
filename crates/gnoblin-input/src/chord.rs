//! The one chord grammar for every shortcut mechanism.
//!
//! A chord is zero or more modifiers in angle brackets, then one key:
//! `<Super><Alt>F9`, `<Control>q`, `XF86AudioMute`, and the bare word `Super`.
//! [`docs/guides/shortcuts.md`](../../../docs/guides/shortcuts.md) publishes the
//! syntax; this module accepts that language, so a chord written for an earlier
//! Gnoblin build means the same thing to the Rust compositor.
//!
//! # Accepted forms
//!
//! Modifiers, in angle brackets, any order, any case, each at most once:
//!
//! | Written | Means | Notes |
//! | --- | --- | --- |
//! | `<Shift>`, `<Control>`, `<Alt>`, `<Meta>`, `<Super>`, `<Hyper>` | that modifier | the six Gnoblin accepts |
//! | `<Shft>` | `<Shift>` | legacy GTK abbreviation |
//! | `<Ctrl>`, `<Ctl>`, `<Primary>` | `<Control>` | legacy GTK abbreviations |
//! | `<Mod1>` | `<Alt>` | the only X11 mask name with a portable meaning |
//! | `<Mod2>`, `<Mod3>`, `<Mod4>`, `<Mod5>` | nothing | refused: the key behind the mask depends on the keymap |
//!
//! The key after the modifiers is one of:
//!
//! | Form | Example | Notes |
//! | --- | --- | --- |
//! | an XKB keysym name | `Return`, `F9`, `q`, `XF86AudioMute` | resolved through [`Keysyms`] |
//! | a keysym name without the `XF86` prefix | `AudioMute` | same identity as `XF86AudioMute` |
//! | the key above Tab | `Above_Tab` | layout independent |
//! | a hardware key code | `0x3f` | exactly two hex digits, `0x01` to `0xff` |
//! | a pointer button | `Button1` to `Button9` | [`ChordKind::Pointer`] only; needs a modifier unless it is `Button8` or `Button9` |
//! | a scroll direction | `ScrollUp`, `ScrollDown`, `ScrollLeft`, `ScrollRight` | [`ChordKind::Pointer`] only; needs a modifier; X11's wheel buttons 4 to 7, and written this way |
//!
//! The bare word `Super`, with no angle brackets, is a chord only for
//! [`ChordKind::Key`]: Super pressed and released with no other key between. A
//! mechanism that does not implement that gesture must not accept the chord, which
//! is why the grammar refuses it for pointer chords.
//!
//! # The plus form
//!
//! `Super+Alt+F9`, `Ctrl+q` and `Super+Button1` are read as `<Super><Alt>F9`, `<Control>q` and `<Super>Button1`: the words
//! before the last plus must be the modifiers above (no brackets, any case), and a key that is the plus sign is `plus`
//! (`Super++`). It is one grammar, so the SDK and the configuration read a chord the same way.
//! The bracket form stays the written form (`Display`), and a chord with both brackets and plus signs is refused.
//!
//! # Refused forms
//!
//! Everything else is an error that names the form to write. Notably: spaces and dashes
//! (`Super Alt F9`, `ctrl-q`), an unknown `<Windows>` modifier, a modifier after
//! the key, two keys, an empty `<>`, a duplicate modifier, a trailing modifier with
//! no key, a key code outside `0x01` to `0xff`, and a pointer chord with no
//! modifier.
//!
//! **There is no sequence syntax.** The published syntax says a chord is one key,
//! so `<Super>a<Super>b` is refused as two keys rather than read as two chords.
//! Sequences would need their own grammar (a separator, a timeout, a partial-match
//! state machine) and their own documented semantics; inventing one here would
//! make the written form ambiguous with the modifiers-plus-key form.
//!
//! # Identity and written form
//!
//! A chord has one identity and one written form, and both come from this module:
//!
//! - Modifiers compare as a set, so `<Alt><Super>` and `<Super><Alt>` are one chord.
//! - Aliases compare as the modifier they name, so `<Ctrl>` and `<Control>` are one
//!   chord.
//! - Key names compare by keysym, so `AudioMute` and `XF86AudioMute` are one chord.
//! - A letter is one key whichever case is written, and is written small: `<Super>Q`
//!   is `<Super>q`. With `<Shift>` the chord fires on the capital, which is the symbol
//!   the key gives while Shift is held ([`Keysyms::letter_case`]), so `<Super><Shift>e`
//!   and `<Super><Shift>E` are one chord and Super+Shift+E fires it.
//! - The written form orders modifiers `<Shift><Control><Alt><Meta><Super><Hyper>`
//!   and uses the table's canonical key name, so writing a chord back and parsing
//!   it again yields the same chord and the same text.
//!
//! Two spellings therefore never become two bindings that shadow each other: the
//! configuration can only ever compare canonical chords.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;

/// The longest accepted chord, in bytes.
pub const MAX_CHORD_LENGTH: usize = 128;

/// The longest accepted key name, in bytes. Matches the C `key[64]` field.
pub const MAX_KEY_NAME_LENGTH: usize = 64;

/// The example every error message ends with, for keyboard chords.
pub const CHORD_EXAMPLE: &str = "<Super><Alt>F9";

/// The example every error message ends with, for pointer chords.
pub const POINTER_CHORD_EXAMPLE: &str = "<Super>Button1";

/// The first pointer button a chord may name without a modifier: `Button8`, the back button.
const FIRST_BARE_BUTTON: u8 = 8;

/// How a chord is read.
///
/// The two kinds are separate languages on purpose: a keyboard chord that ended in
/// `Button1` and a pointer chord that ended in `q` are both mistakes, and each gets
/// a message that names the form to write instead of a silently different binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChordKind {
    /// Modifiers and one key.
    Key,
    /// Modifiers and one pointer button.
    Pointer,
}

/// Per-kind wording, so a keyboard error and a pointer error each name their own example.
///
impl ChordKind {
    /// The example chord written in error messages for this kind.
    pub const fn example(self) -> &'static str {
        match self {
            Self::Key => CHORD_EXAMPLE,
            Self::Pointer => POINTER_CHORD_EXAMPLE,
        }
    }
}

/// A set of modifier keys, in the one layout `gnoblin-types` documents.
///
/// Re-exported from `gnoblin-types` rather than declared here: an event mask the
/// router compares a chord against is built by the mechanism layer from the same
/// bit layout, so a chord and an event cannot disagree about which bit Alt is.
pub use gnoblin_types::Modifiers;

/// The order every written chord uses, and the order the error suggestions use.
const WRITTEN_ORDER: [Modifiers; 6] = [
    Modifiers::SHIFT,
    Modifiers::CONTROL,
    Modifiers::ALT,
    Modifiers::META,
    Modifiers::SUPER,
    Modifiers::HYPER,
];

/// The name a single-modifier set is written as, or an empty string otherwise.
fn written_name(modifier: Modifiers) -> &'static str {
    match modifier {
        Modifiers::SHIFT => "Shift",
        Modifiers::CONTROL => "Control",
        Modifiers::ALT => "Alt",
        Modifiers::META => "Meta",
        Modifiers::SUPER => "Super",
        Modifiers::HYPER => "Hyper",
        _ => "",
    }
}

/// An XKB keysym value, from `gnoblin-types`.
///
/// Shared with the accessibility machines: a key a chord names and a key the
/// screen reader grabs are the same symbol, so they are the same type.
pub use gnoblin_types::Keysym;

/// A keysym together with the name Gnoblin writes it as.
///
/// Equality, ordering and hashing use the keysym only, so a table that writes one
/// key two ways cannot split a chord into two. The name is presentation.
#[derive(Clone, Debug)]
pub struct Symbol {
    symbol: Keysym,
    name: String,
}

/// Constructors and accessors. The name is kept only for display and never compared.
///
impl Symbol {
    /// Build a symbol from a keysym and its canonical name.
    pub fn new(symbol: Keysym, name: &str) -> Self {
        Self {
            symbol,
            name: name.to_owned(),
        }
    }

    /// The keysym.
    pub const fn symbol(&self) -> Keysym {
        self.symbol
    }

    /// The canonical name, as written in a chord.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Identity is the keysym alone, so a name written two ways is one symbol.
impl PartialEq for Symbol {
    fn eq(&self, other: &Self) -> bool {
        self.symbol == other.symbol
    }
}

impl Eq for Symbol {}

/// Hashes the keysym only, matching [`PartialEq`] so equal symbols hash equally.
impl Hash for Symbol {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.symbol.hash(state);
    }
}

/// Orders by keysym only, consistent with [`PartialEq`] and [`Ord`].
impl PartialOrd for Symbol {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Symbol {
    fn cmp(&self, other: &Self) -> Ordering {
        self.symbol.cmp(&other.symbol)
    }
}

/// A hardware key code, from `gnoblin-types`.
///
/// The grammar accepts the `0x01` to `0xff` range only (a written chord names a key
/// a person can write in two hex digits), while the type holds libinput's 32-bit
/// codes so the router carries a key past 255 unchanged.
pub use gnoblin_types::KeyCode;

/// The key part of a chord.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    /// A keysym and its canonical name.
    Symbol(Symbol),
    /// A hardware key code, from `0x3f`.
    KeyCode(KeyCode),
    /// The key above Tab, whatever the layout calls it.
    AboveTab,
    /// A pointer button, 1 to 9.
    Button(u8),
    /// The bare word `Super`: Super pressed and released alone.
    BareSuper,
}

/// The written form of a key, in the form a chord would spell it.
impl fmt::Display for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Symbol(symbol) => formatter.write_str(symbol.name()),
            Self::KeyCode(code) => write!(formatter, "0x{:02x}", code.get()),
            Self::AboveTab => formatter.write_str("Above_Tab"),
            Self::Button(button) => match scroll_name(*button) {
                Some(name) => formatter.write_str(name),
                None => write!(formatter, "Button{button}"),
            },
            Self::BareSuper => formatter.write_str("Super"),
        }
    }
}

/// One parsed chord.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chord {
    modifiers: Modifiers,
    key: Key,
    /// The capital a letter key gives while Shift is held, for a letter chord with `<Shift>`: what a key event of the chord
    /// carries. A raw keysym, never zero (`NoSymbol`), so the chord is no larger than one without it.
    shifted: Option<NonZeroU32>,
}

/// Parsing, and the accessors that matching uses.
///
impl Chord {
    /// Parse `text` as a chord of `kind`.
    ///
    /// Key names are resolved through `keysyms`. Everything else is decided here,
    /// so two calls with two tables that agree on a key always agree on the chord.
    pub fn parse(text: &str, kind: ChordKind, keysyms: &dyn Keysyms) -> Result<Self, ParseError> {
        let fail = |reason: Reason| ParseError {
            text: text.to_owned(),
            kind,
            reason,
        };

        if text.is_empty() {
            return Err(fail(Reason::Empty));
        }
        if text.len() > MAX_CHORD_LENGTH {
            return Err(fail(Reason::TooLong { length: text.len() }));
        }
        if text
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(fail(Reason::Whitespace));
        }
        // `Super` alone has no angle brackets, so it is recognised before the bracket loop
        // would look for a modifier that is not there.
        if kind == ChordKind::Key && text == "Super" {
            return Ok(Self {
                modifiers: Modifiers::SUPER,
                key: Key::BareSuper,
                shifted: None,
            });
        }

        // The plus form (`Super+Alt+F9`, `Ctrl+q`) is the same chord as `<Super><Alt>F9`: it is spelled with brackets and read as
        // that, so every language that hands a chord over reads it one way. Errors still quote the text as it was written.
        let spelled = plus_form(text);
        let body = spelled.as_deref().unwrap_or(text);
        let mut modifiers = Modifiers::NONE;
        let mut rest = body;
        while let Some(stripped) = rest.strip_prefix('<') {
            let Some(end) = stripped.find('>') else {
                return Err(fail(Reason::UnclosedModifier));
            };
            let written = &stripped[..end];
            if written.is_empty() {
                return Err(fail(Reason::EmptyModifier));
            }
            let lowered = written.to_ascii_lowercase();
            let Some((modifier, hint)) = modifier_named(&lowered) else {
                return Err(fail(Reason::UnknownModifier {
                    name: written.to_owned(),
                }));
            };
            if let Some(hint) = hint {
                return Err(fail(Reason::UnportableModifier {
                    name: written.to_owned(),
                    hint,
                }));
            }
            if modifiers.contains(modifier) {
                return Err(fail(Reason::DuplicateModifier {
                    name: written.to_owned(),
                }));
            }
            modifiers = modifiers.union(modifier);
            rest = &stripped[end + 1..];
        }

        if rest.is_empty() {
            return Err(fail(Reason::MissingKey));
        }
        if rest.contains('<') || rest.contains('>') {
            return Err(fail(Reason::MoreThanOneKey));
        }

        // Pointer chords use their own button table, so a key name never reaches the
        // pointer path and a button name never reaches the keyboard path.
        if kind == ChordKind::Pointer {
            let Some(button) = button_named(rest) else {
                return Err(fail(Reason::NotAButton));
            };
            // A bare Button1 to Button7 would swallow every click, drag and wheel notch the seat sees, so those
            // need a modifier. The two side buttons are a chord of their own.
            if modifiers.is_empty() && button < FIRST_BARE_BUTTON {
                return Err(fail(Reason::PointerNeedsModifier));
            }
            return Ok(Self {
                modifiers,
                key: Key::Button(button),
                shifted: None,
            });
        }

        // Above_Tab is layout independent, so it is matched by name before keysym
        // resolution. A table lookup would make its meaning depend on the keymap.
        if rest.eq_ignore_ascii_case("above_tab") {
            return Ok(Self {
                modifiers,
                key: Key::AboveTab,
                shifted: None,
            });
        }
        // Key codes are tried before keysyms: `0x3f` is not a keysym name, and the table
        // should never be asked to resolve hexadecimal text.
        if let Some(code) = key_code(rest) {
            if code == 0 {
                return Err(fail(Reason::ZeroKeyCode));
            }
            return Ok(Self {
                modifiers,
                key: Key::KeyCode(KeyCode::new(u32::from(code))),
                shifted: None,
            });
        }
        // Length is checked after the cheap forms and before the table, so an over-long
        // name never reaches the keysym table.
        if rest.len() > MAX_KEY_NAME_LENGTH {
            return Err(fail(Reason::KeyNameTooLong { length: rest.len() }));
        }
        let Some(symbol) = resolve(keysyms, rest) else {
            return Err(fail(Reason::UnknownKey { name: rest.to_owned() }));
        };
        // A letter is its small letter whichever case was written. A key event carries the symbol under the modifiers held, so
        // with Shift the key arrives as the capital (Super+Shift+E is `E`), and that is what the chord fires on.
        let symbol = keysyms.letter_case(&symbol, false).unwrap_or(symbol);
        let shifted = if modifiers.contains(Modifiers::SHIFT) {
            keysyms
                .letter_case(&symbol, true)
                .and_then(|capital| NonZeroU32::new(capital.symbol().get()))
        } else {
            None
        };
        Ok(Self {
            modifiers,
            key: Key::Symbol(symbol),
            shifted,
        })
    }

    /// The modifiers held by this chord.
    pub const fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// The key part.
    pub const fn key(&self) -> &Key {
        &self.key
    }

    /// Whether this is a pointer-button chord.
    pub const fn is_pointer(&self) -> bool {
        matches!(self.key, Key::Button(_))
    }

    /// Whether this chord is the bare `Super` chord.
    ///
    /// Such a chord is never matched by a key or button edge: it fires when Super
    /// is pressed and released with nothing in between, which is shortcut-session
    /// state rather than a single event.
    pub const fn is_bare_super(&self) -> bool {
        matches!(self.key, Key::BareSuper)
    }

    /// Whether a key event with this keysym and exactly these modifiers is this chord.
    ///
    /// The modifier set matches exactly, as a GTK accelerator does: `<Super>q` fires
    /// while Super is held and not while Super and Shift are. A letter chord with
    /// `<Shift>` fires on the capital the key gives while Shift is held, and on the
    /// small letter for a layout whose Shift leaves the letter as it is.
    pub fn matches_key(&self, symbol: Keysym, modifiers: Modifiers) -> bool {
        match &self.key {
            Key::Symbol(expected) => {
                (expected.symbol() == symbol || self.shifted.map(NonZeroU32::get) == Some(symbol.get()))
                    && self.modifiers == modifiers
            }
            _ => false,
        }
    }

    /// Whether a button event with this number and exactly these modifiers is this chord.
    pub fn matches_button(&self, button: u8, modifiers: Modifiers) -> bool {
        match self.key {
            Key::Button(expected) => expected == button && self.modifiers == modifiers,
            _ => false,
        }
    }
}

/// The written form: the bare `Super`, or the modifiers in [`WRITTEN_ORDER`] then the key.
impl fmt::Display for Chord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_bare_super() {
            return formatter.write_str("Super");
        }
        for modifier in WRITTEN_ORDER {
            if self.modifiers.contains(modifier) {
                write!(formatter, "<{}>", written_name(modifier))?;
            }
        }
        write!(formatter, "{}", self.key)
    }
}

/// The key-name table the grammar resolves written key names against.
///
/// The grammar knows the syntax, the modifier aliases, the key-code and button
/// forms and the canonical written order, but not which keysyms exist: that depends
/// on xkbcommon. The mechanism layer implements this trait over
/// `xkb_keysym_from_name(name, XKB_KEYSYM_CASE_INSENSITIVE)`, which is what makes a
/// chord resolve to the same key as the C tree and as Mutter.
///
/// An implementation must be case-insensitive, as xkbcommon is, and must return one
/// canonical name per keysym: two writings of one key that returned two names would
/// give the chord two written forms.
pub trait Keysyms {
    /// The keysym `name` means, with the name to write it as, or `None`.
    fn resolve(&self, name: &str) -> Option<Symbol>;

    /// The other case of `symbol` when it is a letter in the wrong one: its capital when `upper`, else its small letter, with
    /// the name to write it as. `None` when `symbol` is not a letter with two cases, or is in that case already. The default
    /// knows no letters.
    fn letter_case(&self, _symbol: &Symbol, _upper: bool) -> Option<Symbol> {
        None
    }
}

/// A refused chord, with the text that was refused and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    text: String,
    kind: ChordKind,
    reason: Reason,
}

impl ParseError {
    /// The refused text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The chord kind the text was read as.
    pub const fn kind(&self) -> ChordKind {
        self.kind
    }

    /// Why it was refused.
    pub const fn reason(&self) -> &Reason {
        &self.reason
    }

    /// The message to show the user: what is wrong and the form to write instead.
    pub fn message(&self) -> String {
        match suggest(&self.text, self.kind) {
            Some(suggestion) => format!(
                "\"{}\" is not a chord: put each modifier in angle brackets before the key. Write {suggestion}",
                self.text
            ),
            None => format!(
                "\"{}\" is not a chord: {}. Write modifiers in angle brackets before one key, for example {}",
                self.text,
                self.reason.explain(),
                self.kind.example()
            ),
        }
    }
}

/// Displays the same message as [`ParseError::message`].
impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for ParseError {}

/// Why a chord was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The text is empty.
    Empty,
    /// The text is longer than [`MAX_CHORD_LENGTH`] bytes.
    TooLong {
        /// The length of the refused text.
        length: usize,
    },
    /// The text contains a space or control character. A chord has no spaces.
    Whitespace,
    /// A modifier opened with `<` and never closed.
    UnclosedModifier,
    /// An empty `<>`.
    EmptyModifier,
    /// A name in angle brackets that is not a modifier.
    UnknownModifier {
        /// The name as written, without the brackets.
        name: String,
    },
    /// An X11 mask name whose key depends on the keymap.
    UnportableModifier {
        /// The name as written, without the brackets.
        name: String,
        /// What to write instead.
        hint: &'static str,
    },
    /// The same modifier twice.
    DuplicateModifier {
        /// The name as written, without the brackets.
        name: String,
    },
    /// Modifiers and no key.
    MissingKey,
    /// More than one key, or a modifier after the key.
    MoreThanOneKey,
    /// A pointer chord that does not end in `Button1`, `Button2` or `Button3`.
    NotAButton,
    /// A pointer chord with no modifier, which would swallow plain clicks.
    PointerNeedsModifier,
    /// A key name the table does not know.
    UnknownKey {
        /// The name as written.
        name: String,
    },
    /// A key name longer than [`MAX_KEY_NAME_LENGTH`] bytes.
    KeyNameTooLong {
        /// The length of the refused name.
        length: usize,
    },
    /// The key code `0x00`, which no key has.
    ZeroKeyCode,
}

/// One clause per refusal, used in the long message.
///
impl Reason {
    /// One clause describing the refusal.
    fn explain(&self) -> String {
        match self {
            Self::Empty => "it is empty".to_owned(),
            Self::TooLong { length } => {
                format!("it is {length} bytes; the limit is {MAX_CHORD_LENGTH}")
            }
            Self::Whitespace => "it has a space or control character".to_owned(),
            Self::UnclosedModifier => "a modifier has no closing >".to_owned(),
            Self::EmptyModifier => "it has an empty <> modifier".to_owned(),
            Self::UnknownModifier { name } => format!(
                "<{name}> is not a modifier; the modifiers are <Shift>, <Control>, <Alt>, <Super>, <Hyper> and <Meta>"
            ),
            Self::UnportableModifier { hint, .. } => (*hint).to_owned(),
            Self::DuplicateModifier { name } => format!("<{name}> appears twice"),
            Self::MissingKey => "it has no key after the modifiers".to_owned(),
            Self::MoreThanOneKey => "it has more than one key, or a modifier after the key".to_owned(),
            Self::NotAButton => {
                "a pointer chord ends with a button, Button1 to Button9, or a scroll direction, ScrollUp, ScrollDown, \
                 ScrollLeft or ScrollRight"
                    .to_owned()
            }
            Self::PointerNeedsModifier => {
                "a pointer chord needs at least one modifier before its button, except Button8 and Button9".to_owned()
            }
            Self::UnknownKey { name } => {
                format!("\"{name}\" is not a key name; use an XKB keysym name such as Return, F9, q or XF86AudioMute")
            }
            Self::KeyNameTooLong { length } => {
                format!("its key name is {length} bytes; the limit is {MAX_KEY_NAME_LENGTH}")
            }
            Self::ZeroKeyCode => "0x00 is not a key code; key codes are 0x01 to 0xff".to_owned(),
        }
    }
}

/// The modifier a written name means, with the hint to give when it has none.
///
/// One table for the parser and for the suggestions: an alias cannot be accepted in
/// one place and unknown in the other.
fn modifier_named(lowered: &str) -> Option<(Modifiers, Option<&'static str>)> {
    let found = match lowered {
        "shift" | "shft" => (Modifiers::SHIFT, None),
        "control" | "ctrl" | "ctl" | "primary" => (Modifiers::CONTROL, None),
        "alt" | "mod1" => (Modifiers::ALT, None),
        "meta" => (Modifiers::META, None),
        "super" => (Modifiers::SUPER, None),
        "hyper" => (Modifiers::HYPER, None),
        "mod4" => (
            Modifiers::NONE,
            Some("<Mod4> is an X11 mask name whose key depends on the keymap; write <Super>"),
        ),
        "mod2" | "mod3" | "mod5" => (
            Modifiers::NONE,
            Some("<Mod2> to <Mod5> are X11 mask names whose key depends on the keymap; there is no portable form"),
        ),
        _ => return None,
    };
    Some(found)
}

/// The modifier a word outside angle brackets means, for the suggestion path.
fn modifier_word(lowered: &str) -> Option<Modifiers> {
    Some(match lowered {
        "shift" | "shft" => Modifiers::SHIFT,
        "control" | "ctrl" | "ctl" | "primary" => Modifiers::CONTROL,
        "alt" | "mod1" | "option" => Modifiers::ALT,
        "meta" => Modifiers::META,
        "super" | "win" | "windows" | "logo" | "cmd" | "command" => Modifiers::SUPER,
        "hyper" => Modifiers::HYPER,
        _ => return None,
    })
}

/// The scroll directions, by X11's wheel button numbers: 4 up, 5 down, 6 left, 7 right.
const SCROLLS: [(u8, &str); 4] = [
    (4, "ScrollUp"),
    (5, "ScrollDown"),
    (6, "ScrollLeft"),
    (7, "ScrollRight"),
];

/// The written name of a wheel button, `ScrollUp` for 4; `None` for a button that is not the wheel's.
fn scroll_name(button: u8) -> Option<&'static str> {
    SCROLLS
        .iter()
        .find(|(number, _)| *number == button)
        .map(|(_, name)| *name)
}

/// The button a written name means, for pointer chords: `Button1` to `Button9`, the numbers X11 and GTK give them
/// (1 left, 2 middle, 3 right, 8 back, 9 forward), or a scroll direction, which is X11's wheel button (`ScrollUp` is 4,
/// `ScrollDown` 5, `ScrollLeft` 6, `ScrollRight` 7).
fn button_named(text: &str) -> Option<u8> {
    if let Some((number, _)) = SCROLLS.iter().find(|(_, name)| *name == text) {
        return Some(*number);
    }
    let digits = text.strip_prefix("Button")?;
    if digits.len() != 1 {
        return None;
    }
    match digits.as_bytes()[0] {
        b'1'..=b'9' => Some(digits.as_bytes()[0] - b'0'),
        _ => None,
    }
}

/// The key code `0x3f` means, accepting either case of the `x`.
fn key_code(text: &str) -> Option<u8> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))?;
    if digits.len() != 2 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(digits, 16).ok()
}

/// The keysym a name means, retrying with the `XF86` prefix.
fn resolve(keysyms: &dyn Keysyms, name: &str) -> Option<Symbol> {
    if let Some(symbol) = keysyms.resolve(name) {
        return Some(symbol);
    }
    keysyms.resolve(&format!("XF86{name}"))
}

/// The bracket form of a plus-form chord (`Super+Alt+F9` is `<Super><Alt>F9`), or `None` for text that is not one: it has an angle
/// bracket, no plus, or a word before the last plus that is not a modifier (the parser then refuses it as it always did, with the
/// form to write). A key that is the plus sign is written `plus`, and `Super++` is read as `Super` and that key.
fn plus_form(text: &str) -> Option<String> {
    if text.contains('<') || !text.contains('+') {
        return None;
    }
    let (modifiers, key) = match text.strip_suffix('+') {
        Some("") => ("", "plus"),
        Some(head) => (head.strip_suffix('+')?, "plus"),
        None => text.rsplit_once('+')?,
    };
    let mut spelled = String::with_capacity(text.len() + 8);
    if !modifiers.is_empty() {
        for word in modifiers.split('+') {
            // `<Mod4>` and the like are refused in brackets with a reason of their own: leave them to that path.
            let (_, hint) = modifier_named(&word.to_ascii_lowercase())?;
            hint.is_none().then_some(())?;
            spelled.push('<');
            spelled.push_str(word);
            spelled.push('>');
        }
    }
    spelled.push_str(key);
    Some(spelled)
}

/// The chord a copy-pasted `Super+Alt+F9`, `ctrl-q` or `ctrl alt q` means, if any.
///
/// This exists only to turn a common mistake into a message that shows the form to
/// write. It never succeeds for text the parser would accept, because a chord with a
/// separator is not a chord at all.
fn suggest(text: &str, kind: ChordKind) -> Option<String> {
    let separator = if text.contains('+') {
        '+'
    } else if text.contains(' ') {
        ' '
    } else if text.contains('-') && text.len() > 1 {
        '-'
    } else {
        return None;
    };
    let parts: Vec<&str> = text.split(separator).map(str::trim).collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let (key, words) = parts.split_last()?;
    let mut modifiers = Modifiers::NONE;
    for word in words {
        modifiers = modifiers.union(modifier_word(&word.to_ascii_lowercase())?);
    }
    let key = if kind == ChordKind::Pointer {
        Key::Button(button_named(key)?)
    } else if key.eq_ignore_ascii_case("above_tab") {
        Key::AboveTab
    } else if let Some(code) = key_code(key) {
        if code == 0 {
            return None;
        }
        Key::KeyCode(KeyCode::new(u32::from(code)))
    } else {
        Key::Symbol(PLACEHOLDER_KEYSYMS.resolve(key)?)
    };
    Some(
        Chord {
            modifiers,
            key,
            shifted: None,
        }
        .to_string(),
    )
}

/// A table that can name a key but not resolve one.
///
/// Suggestions only need the name to appear in the message, so this parses a
/// suggestion with no keysym table: the keysym it reports is unused because the
/// resulting chord is only ever formatted.
struct PlaceholderKeysyms;

/// Accepts any printable name, so suggestions can be formatted without xkbcommon.
///
impl Keysyms for PlaceholderKeysyms {
    fn resolve(&self, name: &str) -> Option<Symbol> {
        if name.is_empty() || name.len() > MAX_KEY_NAME_LENGTH {
            return None;
        }
        if !name.chars().all(|character| character.is_ascii_graphic()) {
            return None;
        }
        Some(Symbol::new(Keysym::new(0), name))
    }
}

/// The placeholder table, as a value.
static PLACEHOLDER_KEYSYMS: PlaceholderKeysyms = PlaceholderKeysyms;

#[cfg(test)]
mod tests {
    use super::{Chord, ChordKind, Keysym, Keysyms, Modifiers, Reason, Symbol};

    struct Table;

    /// A table like the seat's: a letter resolves to the case it is written in, and the
    /// other names in any case.
    impl Keysyms for Table {
        fn resolve(&self, name: &str) -> Option<Symbol> {
            if let [letter @ (b'q' | b'Q' | b'e' | b'E')] = name.as_bytes() {
                return Some(Symbol::new(Keysym::new(u32::from(*letter)), name));
            }
            let lowered = name.to_ascii_lowercase();
            let (symbol, canonical) = match lowered.as_str() {
                "return" => (0xff0d, "Return"),
                "f9" => (0xffc6, "F9"),
                "super_l" => (0xffeb, "Super_L"),
                "xf86audiomute" => (0x1008_ff13, "XF86AudioMute"),
                _ => return None,
            };
            Some(Symbol::new(Keysym::new(symbol), canonical))
        }

        fn letter_case(&self, symbol: &Symbol, upper: bool) -> Option<Symbol> {
            let letter = char::from_u32(symbol.symbol().get()).filter(char::is_ascii_alphabetic)?;
            let cased = if upper {
                letter.to_ascii_uppercase()
            } else {
                letter.to_ascii_lowercase()
            };
            (cased != letter).then(|| Symbol::new(Keysym::new(u32::from(cased)), &cased.to_string()))
        }
    }

    fn parse(text: &str) -> Result<Chord, super::ParseError> {
        Chord::parse(text, ChordKind::Key, &Table)
    }

    fn pointer(text: &str) -> Result<Chord, super::ParseError> {
        Chord::parse(text, ChordKind::Pointer, &Table)
    }

    #[test]
    fn every_accepted_form_parses_to_its_written_form() {
        for (written, canonical) in [
            ("<Super>Return", "<Super>Return"),
            ("<super>return", "<Super>Return"),
            ("<Super><Shift>q", "<Shift><Super>q"),
            ("<Shift><Super>q", "<Shift><Super>q"),
            ("<Primary>q", "<Control>q"),
            ("<Ctrl>q", "<Control>q"),
            ("<Ctl>q", "<Control>q"),
            ("<Shft>q", "<Shift>q"),
            ("<Mod1>q", "<Alt>q"),
            ("AudioMute", "XF86AudioMute"),
            ("XF86AudioMute", "XF86AudioMute"),
            ("Above_Tab", "Above_Tab"),
            ("above_tab", "Above_Tab"),
            ("0x3f", "0x3f"),
            ("0X3F", "0x3f"),
            ("Super", "Super"),
            ("q", "q"),
        ] {
            assert_eq!(parse(written).expect(written).to_string(), canonical, "{written}");
        }
        assert_eq!(
            pointer("<Super>Button1").expect("pointer").to_string(),
            "<Super>Button1"
        );
        assert_eq!(
            pointer("<ctrl><alt>Button3").expect("pointer").to_string(),
            "<Control><Alt>Button3"
        );
    }

    #[test]
    fn every_refusal_names_the_reason() {
        for (written, reason) in [
            ("", Reason::Empty),
            ("<Super>", Reason::MissingKey),
            ("<Super", Reason::UnclosedModifier),
            ("<>q", Reason::EmptyModifier),
            (
                "<Windows>q",
                Reason::UnknownModifier {
                    name: "Windows".to_owned(),
                },
            ),
            (
                "<Super><super>q",
                Reason::DuplicateModifier {
                    name: "super".to_owned(),
                },
            ),
            ("q<Super>", Reason::MoreThanOneKey),
            ("<Super>a<Super>b", Reason::MoreThanOneKey),
            ("Super q", Reason::Whitespace),
            ("0x00", Reason::ZeroKeyCode),
            (
                "nonsense",
                Reason::UnknownKey {
                    name: "nonsense".to_owned(),
                },
            ),
        ] {
            assert_eq!(parse(written).expect_err(written).reason(), &reason, "{written}");
        }
        assert!(matches!(
            parse("<Mod4>q").expect_err("mod4").reason(),
            Reason::UnportableModifier { .. }
        ));
        assert!(matches!(
            parse("<Mod2>q").expect_err("mod2").reason(),
            Reason::UnportableModifier { .. }
        ));
        assert_eq!(
            pointer("Button1").expect_err("no modifier").reason(),
            &Reason::PointerNeedsModifier
        );
        assert_eq!(pointer("q").expect_err("not a button").reason(), &Reason::NotAButton);
        assert_eq!(
            pointer("Super").expect_err("not a button").reason(),
            &Reason::NotAButton
        );
        assert_eq!(
            parse(&format!("<Super>{}", "k".repeat(65))).expect_err("long").reason(),
            &Reason::KeyNameTooLong { length: 65 }
        );
        assert_eq!(
            parse(&"q".repeat(129)).expect_err("long").reason(),
            &Reason::TooLong { length: 129 }
        );
    }

    #[test]
    fn the_plus_form_is_the_same_chord_as_the_bracket_form() {
        for (plus, brackets) in [
            ("Super+Alt+F9", "<Alt><Super>F9"),
            ("super+shift+q", "<Shift><Super>q"),
            ("Ctrl+Alt+F9", "<Control><Alt>F9"),
            ("Primary+q", "<Control>q"),
            ("Super+0x3f", "<Super>0x3f"),
            ("Super+Return", "<Super>Return"),
        ] {
            let spelled = parse(plus).unwrap_or_else(|error| panic!("{plus}: {error}"));
            let bracketed = parse(brackets).unwrap_or_else(|error| panic!("{brackets}: {error}"));
            assert_eq!(spelled, bracketed, "{plus} and {brackets}");
            assert_eq!(spelled.to_string(), bracketed.to_string());
        }
        // The plus key is `plus`, and a lone `+` or a trailing `++` is that key (the test table has no such keysym to parse).
        assert_eq!(super::plus_form("Super++").as_deref(), Some("<Super>plus"));
        assert_eq!(super::plus_form("+").as_deref(), Some("plus"));
        assert_eq!(super::plus_form("<Super>q"), None);
        // A word that is not a modifier, a duplicate and a mask name are still refused, naming the text as written.
        for refused in [
            "Windows+Return",
            "Super+Super+q",
            "Mod4+q",
            "Return+Super",
            "Super+Alt+",
        ] {
            let error = parse(refused).expect_err(refused);
            assert!(error.message().contains(refused), "{}", error.message());
        }
    }

    #[test]
    fn the_message_shows_the_form_to_write() {
        let error = parse("ctrl-q").expect_err("dashes");
        assert_eq!(
            error.message(),
            "\"ctrl-q\" is not a chord: put each modifier in angle brackets before the key. Write <Control>q"
        );
        let error = parse("windows alt f9").expect_err("spaces");
        assert_eq!(
            error.message(),
            "\"windows alt f9\" is not a chord: put each modifier in angle brackets before the key. Write <Alt><Super>f9"
        );
        let error = parse("<Foo>q").expect_err("unknown modifier");
        assert_eq!(
            error.message(),
            "\"<Foo>q\" is not a chord: <Foo> is not a modifier; the modifiers are <Shift>, <Control>, <Alt>, <Super>, <Hyper> and <Meta>. Write modifiers in angle brackets before one key, for example <Super><Alt>F9"
        );
    }

    #[test]
    fn one_key_has_one_identity_however_it_is_written() {
        assert_eq!(parse("q").expect("q"), parse("Q").expect("Q"));
        assert_eq!(parse("AudioMute").expect("a"), parse("XF86AudioMute").expect("b"));
        assert_eq!(parse("<Alt><Super>q").expect("a"), parse("<Super><Alt>q").expect("b"));
        assert_eq!(parse("<Ctrl>q").expect("a"), parse("<Control>q").expect("b"));
        assert_eq!(parse("0x3F").expect("a"), parse("0x3f").expect("b"));
        assert_ne!(parse("q").expect("q"), parse("<Shift>q").expect("shift"));
        assert_ne!(parse("Super").expect("bare"), parse("<Super>Super_L").expect("keysym"));
    }

    #[test]
    fn exact_modifiers_and_keysym_identify_an_event() {
        let chord = parse("<Super>q").expect("q");
        assert!(chord.matches_key(Keysym::new(0x71), Modifiers::SUPER));
        assert!(!chord.matches_key(Keysym::new(0x71), Modifiers::SUPER.union(Modifiers::SHIFT)));
        assert!(!chord.matches_key(Keysym::new(0x71), Modifiers::NONE));
        assert!(!chord.matches_key(Keysym::new(0x51), Modifiers::SUPER));
        assert!(!chord.matches_button(1, Modifiers::SUPER));
        assert!(
            pointer("<Super>Button2")
                .expect("b")
                .matches_button(2, Modifiers::SUPER)
        );
        assert!(
            !pointer("<Super>Button2")
                .expect("b")
                .matches_button(1, Modifiers::SUPER)
        );
    }

    #[test]
    fn a_letter_is_one_key_whichever_case_is_written() {
        // Super+Shift+E arrives as the keysym `E` under Super and Shift, and both spellings are that chord.
        let shifted = parse("Super+Shift+e").expect("shifted");
        assert_eq!(shifted, parse("Super+Shift+E").expect("capital"));
        assert_eq!(shifted.to_string(), "<Shift><Super>e");
        assert!(shifted.matches_key(Keysym::new(0x45), Modifiers::SUPER.union(Modifiers::SHIFT)));
        assert!(!shifted.matches_key(Keysym::new(0x45), Modifiers::SUPER));
        // Without Shift the key gives the small letter, so a capital written there is that letter.
        let plain = parse("<Super>E").expect("plain");
        assert_eq!(plain, parse("<Super>e").expect("small"));
        assert_eq!(plain.to_string(), "<Super>e");
        assert!(plain.matches_key(Keysym::new(0x65), Modifiers::SUPER));
        assert!(!plain.matches_key(Keysym::new(0x45), Modifiers::SUPER));
        // A key that is not a letter keeps its symbol.
        assert_eq!(parse("<Shift>Return").expect("return").to_string(), "<Shift>Return");
    }

    #[test]
    fn a_pointer_chord_names_one_of_nine_buttons() {
        for number in 1..=9u8 {
            let written = format!("<Super>Button{number}");
            let chord = pointer(&written).expect(&written);
            // The wheel's buttons are written as the direction they scroll; the others as written.
            let canonical = match number {
                4 => "<Super>ScrollUp".to_owned(),
                5 => "<Super>ScrollDown".to_owned(),
                6 => "<Super>ScrollLeft".to_owned(),
                7 => "<Super>ScrollRight".to_owned(),
                _ => written.clone(),
            };
            assert_eq!(chord.to_string(), canonical, "the written form is canonical");
            assert!(chord.matches_button(number, Modifiers::SUPER), "{written}");
        }
        for written in ["<Super>Button0", "<Super>Button10", "<Super>Button", "<Super>button1"] {
            assert_eq!(
                pointer(written).expect_err(written).reason(),
                &Reason::NotAButton,
                "{written}"
            );
        }
    }

    #[test]
    fn a_scroll_direction_is_the_wheel_button_it_scrolls_with_and_needs_a_modifier() {
        for (written, number) in [
            ("<Super>ScrollUp", 4u8),
            ("<Super>ScrollDown", 5),
            ("<Super>ScrollLeft", 6),
            ("<Super>ScrollRight", 7),
        ] {
            let chord = pointer(written).expect(written);
            assert_eq!(chord.to_string(), written, "the written form is canonical");
            assert!(chord.matches_button(number, Modifiers::SUPER), "{written}");
            assert!(chord.is_pointer());
        }
        assert_eq!(
            pointer("Super+ScrollDown").expect("the plus form").to_string(),
            "<Super>ScrollDown"
        );
        assert_eq!(
            pointer("ScrollUp").expect_err("no modifier").reason(),
            &Reason::PointerNeedsModifier,
            "a bare scroll claim would take every notch the wheel turns"
        );
        assert_eq!(
            pointer("<Super>scrollup").expect_err("names are exact").reason(),
            &Reason::NotAButton
        );
    }

    #[test]
    fn only_the_side_buttons_are_a_chord_without_a_modifier() {
        // Buttons 1 to 7 are the ones a click, a drag or the wheel use, so a bare claim would take every click.
        for number in 1..=7u8 {
            let written = format!("Button{number}");
            assert_eq!(
                pointer(&written).expect_err(&written).reason(),
                &Reason::PointerNeedsModifier,
                "{written}"
            );
        }
        for number in [8u8, 9] {
            let written = format!("Button{number}");
            let chord = pointer(&written).expect(&written);
            assert_eq!(chord.to_string(), written);
            assert!(chord.matches_button(number, Modifiers::NONE));
            assert!(!chord.matches_button(number, Modifiers::SUPER));
        }
    }
}
