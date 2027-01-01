//! The seat's keyboard: the keymap, the repeat, the layout memory and the delivery
//! order.
//!
//! This is the "seat" half of the plan's input path. `gnoblin-input` decides *where* an
//! edge goes and `gnoblin-wayland` decides *what it means to a client*, and this module is
//! the join between them:
//!
//! ```text
//! backend key -> xkb keysym (the keymap this module installed)
//!             -> gnoblin-input's Router: grab, then binding, then client
//!             -> wl_keyboard.key for a client edge, nothing for a consumed one
//! ```
//!
//! ## The keymap
//!
//! Layouts come from the configuration document's `input-sources`
//! (`docs/guides/input-devices.md`): the entries of type `xkb` are the layouts
//! the session can switch between, and their `layout+variant` ids are split on `+` because
//! that is how the document writes them. The active source is compiled into a keymap and
//! handed to the seat, which is what a client sees in `wl_keyboard.keymap`.
//!
//! One keymap holds one source, so switching rebuilds it. Mutter instead compiles every
//! source into one keymap's groups and switches groups, which costs nothing per switch;
//! rebuilding is the smaller change and produces the same observable behaviour for a
//! client, and the cost is bounded by how often a user switches layout.
//!
//! ## Per-window layout memory
//!
//! With `per_window = true`, a window remembers the source that was active while it had
//! focus, and gets it back when it is focused again. A window focused for the first time
//! takes the source that is active at that moment, which is the rule the configuration
//! reference states. The memory is keyed by window identity, so it is dropped with the
//! window.
//!
//! ## Delivery order
//!
//! [`gnoblin_input::Router`] is the authority on where an edge goes and it owns half of
//! each pair: a press that went to a binding keeps its release whatever the priority order
//! says later. That is why a binding "never reaches the client" is true even when the
//! binding is removed, the grab changes or the layout changes while the key is held: the
//! release is looked up by hardware key code, which no layout change moves.
//!
//! # Failure modes
//!
//! 1. **A bound key's release reaches the client.** The router owns both edges of a bound
//!    press, so the client sees neither:
//!    `a_bound_key_is_consumed_and_its_release_is_not_leaked` in `tests/input.rs`.
//! 2. **A layout change under a held key delivers an orphan release.** Ownership is
//!    recorded by hardware key code, so the release follows its press even though the
//!    keymap — and therefore the keysym — changed in between:
//!    `a_keymap_change_under_a_held_key_keeps_its_target`.
//! 3. **A keymap that cannot be compiled leaves the seat with no keymap.** The previous
//!    keymap stays installed and the failure is logged, because a session with a stale
//!    layout is usable and a session with no keymap is not.
//! 4. **A window keeps a layout after it closed.** The memory is dropped with the window,
//!    so a recycled window identity cannot inherit another window's source.

use std::collections::{BTreeMap, BTreeSet};

use smithay::backend::input::{InputTime, KeyState as SmithayKeyState};
use smithay::input::keyboard::Keysym as SmithayKeysym;
use smithay::input::keyboard::{KeyboardSource, Keycode, Layout, ModifiersState, XkbConfig, xkb};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Serial;

use gnoblin_backend::{DeviceInfo, InputEvent};
use gnoblin_input::{
    Chord, ChordKind, DeviceKey, DeviceSelector, Event as RouterEvent, KeyState as RouterKeyState, Keysyms, Name,
    Router, ShortcutInhibit, Symbol, Target, Trigger,
};
use gnoblin_lock::State as LockState;
use gnoblin_render::transaction::TreeCall;
use gnoblin_types::{DeviceId, KeyCode, KeyState, Keysym, Modifiers, NodeId, WindowId};
use gnoblin_wayland_protocols::zwp_keyboard_shortcuts_inhibit_v1::ShortcutInhibitExt as _;

use crate::State;
use crate::devices::{DeviceKeys, LOCKS};
use crate::pointer_chord::PointerCapture;
use crate::session_lock::internal_locker;
use crate::tree_frame::{ChordEvent, ChordState, TreeInput};

use crate::log;

/// One key edge as the seat hands it to the router: the keyboard it came from, what that keyboard alone makes of
/// it, the `evdev` key code and whether it is a press or a release.
#[derive(Clone, Copy)]
struct SeatEdge {
    device: DeviceId,
    own: Option<DeviceKey>,
    keycode: u32,
    state: KeyState,
}

/// How an edge relates to the seat's own key state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyOrigin {
    /// The seat's state changes with it: the first press of a key across keyboards, or the last release.
    Seat,
    /// Another keyboard holds the key, so the seat's state does not change with it.
    Shared,
    /// A keyboard the plugin made binding-only: its keys are never the seat's.
    BindingOnly,
}

/// The offset between an `evdev` key code and the XKB key code of the same key.
///
/// XKB key codes are the `evdev` code plus eight, which is the number a
/// `wl_keyboard.key` event carries; the seat's keymap is an XKB one, so this is the
/// conversion at the boundary between the two.
const SEAT_KEYCODE_OFFSET: u32 = 8;

/// The `evdev` code of Escape (`KEY_ESC`), which cancels a client's drag and drop.
const KEY_ESCAPE: u32 = 1;

/// How many key codes `evdev` has (`KEY_CNT`): the input filters are told the keysym of each.
const KEY_CODES: u32 = 0x300;

/// The keysym of every key code on the first level of the seat's keymap and active layout, as the plugins' input filters are told
/// it, and what it was read from.
#[derive(Debug, Default)]
pub(crate) struct KeySymbols {
    /// The keymap generation and the layout the table was read from; `None` before the first read.
    read_from: Option<(u64, Layout)>,
    /// The keysym of each `evdev` code, indexed by the code; zero for a code the keymap has no symbol for.
    table: Vec<u32>,
}

/// One layout the session can switch between, as the configuration document writes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeySource {
    /// The XKB layout, such as `us`.
    pub(crate) layout: String,
    /// The XKB variant, such as `intl`. Empty means the layout's base variant.
    pub(crate) variant: String,
}

impl KeySource {
    /// Parses a document id: `us`, `gb`, `us+intl`.
    fn from_id(id: &str) -> Self {
        match id.split_once('+') {
            Some((layout, variant)) => Self {
                layout: layout.to_owned(),
                variant: variant.to_owned(),
            },
            None => Self {
                layout: id.to_owned(),
                variant: String::new(),
            },
        }
    }

    /// The document id again: `us`, `us+intl`.
    pub(crate) fn id(&self) -> String {
        if self.variant.is_empty() {
            self.layout.clone()
        } else {
            format!("{}+{}", self.layout, self.variant)
        }
    }
}

/// Which keymap the seat holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeymapOwner {
    /// The layout compiled from the configuration's `input-sources`.
    Layout,
    /// The keymap a virtual keyboard sent, by that keyboard's id.
    Virtual(u64),
}

/// The keyboard's bookkeeping: the sources, the memory and the router.
#[derive(Debug)]
pub(crate) struct KeyboardTables {
    /// The switchable layouts, in the document's order.
    pub(crate) sources: Vec<KeySource>,
    /// Which source is active for a window that has no memory of its own.
    pub(crate) active: usize,
    /// Whether a window remembers its own source.
    pub(crate) per_window: bool,
    /// The source each window last had.
    pub(crate) remembered: BTreeMap<WindowId, usize>,
    /// The XKB options the document asks for, joined as xkbcommon writes them.
    pub(crate) options: Option<String>,
    /// The delivery order: grabs, bindings and the clients' edges.
    pub(crate) router: Router,
    /// Which keymap the seat holds: the layout's, or a virtual keyboard's.
    pub(crate) keymap_owner: KeymapOwner,
    /// The keymap text each virtual keyboard sent, by its id, while it holds one.
    pub(crate) virtual_keymaps: BTreeMap<u64, String>,
    /// The layout the keyboards brought with them, from the backend: a nested session's host keyboard, whose key codes
    /// mean what the host's keymap says. While it is set it is the seat's layout, in place of [`Self::sources`].
    pub(crate) device_keymap: Option<String>,
    /// The id the next virtual keyboard takes.
    pub(crate) next_virtual_id: u64,
    /// The seat claims the plugin holds, by their router binding's name.
    pub(crate) claims: BTreeMap<String, Claim>,
    /// The claim whose press the plugin was told of, by the keyboard and keycode that pressed it, until the
    /// release is reported. Two keyboards holding one keycode are two presses.
    pub(crate) pressed_claims: BTreeMap<(DeviceId, u32), Claim>,
    /// The devices the plugin made binding-only, by their claim's name: their keys fire claims and reach nothing else.
    pub(crate) device_claims: BTreeMap<String, DeviceClaim>,
    /// The input devices the backend announced, in arrival order. `Seat.device` lists them.
    pub(crate) devices: Vec<DeviceInfo>,
    /// Each keyboard's own key state, which a binding scoped to that keyboard matches.
    pub(crate) device_keys: DeviceKeys,
    /// Which keymap the seat holds, counted up each time it changes, so a keyboard's own state knows
    /// when it was built from an older one.
    pub(crate) keymap_generation: u64,
    /// The keysym of each key code in the seat's keymap and layout, which the plugins' input filters are told.
    pub(crate) key_symbols: KeySymbols,
    /// The seat's name for each keyboard, which tells one keyboard's hold of a key from another's.
    pub(crate) key_sources: BTreeMap<DeviceId, KeyboardSource>,
    /// The key codes a client was told are down, so the seat's last release of one is told to it too.
    pub(crate) forwarded_keys: BTreeSet<u32>,
    /// The drags the plugin's pointer-chord claims hold, by the pointer and the button number that began each.
    pub(crate) captures: BTreeMap<(DeviceId, u8), PointerCapture>,
    /// The buttons a client was told are down although a claim matched their press (the session was locked), by
    /// pointer and button number, so their release goes to the client as the press did.
    pub(crate) forwarded_buttons: BTreeSet<(DeviceId, u8)>,
}

impl Default for KeyboardTables {
    fn default() -> Self {
        let router = Router::new();
        Self {
            sources: Vec::new(),
            active: 0,
            per_window: false,
            remembered: BTreeMap::new(),
            options: None,
            router,
            keymap_owner: KeymapOwner::Layout,
            virtual_keymaps: BTreeMap::new(),
            device_keymap: None,
            next_virtual_id: 0,
            claims: BTreeMap::new(),
            pressed_claims: BTreeMap::new(),
            device_claims: BTreeMap::new(),
            devices: Vec::new(),
            device_keys: DeviceKeys::new(),
            keymap_generation: 0,
            key_symbols: KeySymbols::default(),
            key_sources: BTreeMap::new(),
            forwarded_keys: BTreeSet::new(),
            captures: BTreeMap::new(),
            forwarded_buttons: BTreeSet::new(),
        }
    }
}

/// A chord the plugin claimed on a seat node: the claim's id and the chord as the router reports it.
#[derive(Clone, Debug)]
pub(crate) struct Claim {
    pub(crate) node: NodeId,
    pub(crate) id: i64,
    pub(crate) chord: String,
}

/// A device the plugin made binding-only on a seat node: the name of the devices whose keys fire claims and reach
/// nothing else.
#[derive(Clone, Debug)]
pub(crate) struct DeviceClaim {
    pub(crate) node: NodeId,
    pub(crate) device: DeviceSelector,
}

/// The router binding name for a claim. The name grammar allows only ASCII alphanumerics, `-` and
/// `_`, and a node's digits never contain `-`, so the name is unambiguous.
pub(crate) fn claim_name(node: NodeId, id: i64) -> String {
    format!("claim-{}-{}", node.get(), id)
}

impl KeyboardTables {
    /// The source that is active for a window.
    fn source_of(&self, window: Option<WindowId>) -> usize {
        match window {
            Some(window) if self.per_window => self.remembered.get(&window).copied().unwrap_or(self.active),
            _ => self.active,
        }
    }
}

/// The keysym table a chord is parsed against.
///
/// `gnoblin-input` decides the grammar and this supplies the one table it cannot know: the
/// name-to-keysym mapping, which belongs to xkbcommon.
struct SeatKeysyms;

impl Keysyms for SeatKeysyms {
    fn resolve(&self, name: &str) -> Option<Symbol> {
        let symbol = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS);
        if symbol == SmithayKeysym::NoSymbol {
            return None;
        }
        Some(Symbol::new(Keysym::new(symbol.raw()), name))
    }

    /// A letter's other case through the character the keysym types: a letter with a one-character capital and small form
    /// (`e` and `E`, `é` and `É`, `ж` and `Ж`) has two keysyms, and xkbcommon names the one for each character.
    fn letter_case(&self, symbol: &Symbol, upper: bool) -> Option<Symbol> {
        let letter = char::from_u32(xkb::keysym_to_utf32(SmithayKeysym::new(symbol.symbol().get())))?;
        let cased: String = if upper {
            letter.to_uppercase().collect()
        } else {
            letter.to_lowercase().collect()
        };
        let mut chars = cased.chars();
        let (Some(cased), None) = (chars.next(), chars.next()) else {
            return None;
        };
        if cased == letter {
            return None;
        }
        let other = xkb::utf32_to_keysym(u32::from(cased));
        if other == SmithayKeysym::NoSymbol {
            return None;
        }
        Some(Symbol::new(Keysym::new(other.raw()), &xkb::keysym_get_name(other)))
    }
}

/// The modifier bits the router matches against, from Smithay's own view of the state.
pub(crate) fn modifiers_of(state: &ModifiersState) -> Modifiers {
    let mut modifiers = Modifiers::NONE;
    for (flag, on) in [
        (Modifiers::SHIFT, state.shift),
        (Modifiers::LOCK, state.caps_lock),
        (Modifiers::CONTROL, state.ctrl),
        (Modifiers::MOD1, state.alt),
        (Modifiers::MOD2, state.num_lock),
        (Modifiers::MOD3, state.iso_level3_shift),
        (Modifiers::SUPER, state.logo),
    ] {
        if on {
            modifiers = modifiers.union(flag);
        }
    }
    modifiers
}

impl State {
    /// Applies the configuration document's `input-sources` section.
    ///
    /// A session with no section, or with no `xkb` source in it, keeps the keymap the seat
    /// already has: the configuration reference is explicit that a document without the
    /// section leaves the current keymap in place.
    pub(crate) fn apply_input_sources(&mut self, sources: &gnoblin_config::InputSources) {
        let layouts: Vec<KeySource> = sources
            .sources
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter(|source| source.r#type == Some(gnoblin_config::InputSourceType::Xkb))
            .filter_map(|source| source.id.as_deref())
            .filter(|id| !id.is_empty())
            .map(KeySource::from_id)
            .collect();
        if layouts.is_empty() {
            return;
        }
        self.keyboard_tables.sources = layouts;
        self.keyboard_tables.per_window = sources.per_window.unwrap_or(false);
        self.keyboard_tables.active = 0;
        self.keyboard_tables.remembered.clear();
        self.rebuild_keymap();
        self.publish_input_sources();
    }

    /// Applies the document's keyboard repeat settings and XKB options.
    pub(crate) fn apply_keyboard_settings(&mut self, keyboard: &gnoblin_config::Keyboard) {
        use gnoblin_config::Inherit;
        let milliseconds = |setting: &Option<Inherit<i64>>, default: i32| match setting {
            Some(Inherit::Value(value)) => i32::try_from(*value).unwrap_or(default),
            _ => default,
        };
        let delay = milliseconds(&keyboard.delay, crate::state::KEY_REPEAT_DELAY);
        let interval = milliseconds(&keyboard.repeat_interval, crate::state::KEY_REPEAT_INTERVAL);
        let enabled = !matches!(keyboard.repeat, Some(Inherit::Value(false)));
        let rate = if enabled && interval > 0 { 1000 / interval } else { 0 };
        self.keyboard_tables.options = match &keyboard.xkb_options {
            Some(Inherit::Value(options)) if !options.is_empty() => Some(options.join(",")),
            _ => None,
        };
        let handle = self.keyboard.clone();
        handle.change_repeat_info(rate, delay);
        self.rebuild_keymap();
    }

    /// The keymap for the active source, compiled into the seat: the keyboards' own layout when the backend gave one,
    /// otherwise the active configured source.
    fn rebuild_keymap(&mut self) {
        // A virtual keyboard's keymap is the seat's until that keyboard releases it.
        if self.keyboard_tables.keymap_owner != KeymapOwner::Layout {
            return;
        }
        if let Some(text) = self.keyboard_tables.device_keymap.clone() {
            let handle = self.keyboard.clone();
            match handle.set_keymap_from_string(self, text) {
                Ok(()) => {
                    log::debug!(area = "keyboard", "the keyboard's own keymap is the seat's");
                    self.keymap_changed();
                    return;
                }
                // A keymap xkbcommon refuses cannot be the layout: the configured one is used instead.
                Err(error) => {
                    log::warn!(
                        area = "keyboard",
                        ?error,
                        "the keyboard's own keymap was refused; the configured layout is used"
                    );
                    self.keyboard_tables.device_keymap = None;
                }
            }
        }
        let index = self.keyboard_tables.active;
        let Some(source) = self.keyboard_tables.sources.get(index).cloned() else {
            return;
        };
        let config = XkbConfig {
            rules: "",
            model: "",
            layout: &source.layout,
            variant: &source.variant,
            options: self.keyboard_tables.options.clone(),
        };
        let handle = self.keyboard.clone();
        match handle.set_xkb_config(self, config) {
            Ok(()) => log::debug!(area = "keyboard", layout = %source.layout,
                variant = %source.variant,
                "the keymap changed"
            ),
            // The previous keymap stays installed: a session with a stale layout is usable
            // and one with no keymap is not.
            Err(error) => log::warn!(area = "keyboard", ?error, layout = %source.layout, "the keymap was refused"),
        }
        self.keymap_changed();
    }

    /// Selects a source by index for the window that has focus, and rebuilds the keymap.
    ///
    /// `false` means the index names no configured source, which is what a caller gets for
    /// a document that changed under it.
    pub fn select_input_source(&mut self, index: usize) -> bool {
        if index >= self.keyboard_tables.sources.len() {
            return false;
        }
        self.keyboard_tables.active = index;
        if self.keyboard_tables.per_window
            && let Some(window) = self.focus
        {
            self.keyboard_tables.remembered.insert(window, index);
        }
        self.rebuild_keymap();
        self.publish_input_sources();
        true
    }

    /// Applies the seat's `select_input_source` call: on the main seat, from the plugin host, the layout at the index
    /// becomes the active one. Anything else is refused and logged, and the layout stays.
    fn select_input_source_for_plugin(&mut self, call: &TreeCall) {
        let refusal = if self.composer.main_seat_node() != Some(call.node) {
            Some("not the main seat")
        } else if !self.composer.holder_attached() {
            Some("no plugin host holds the tree")
        } else {
            None
        };
        if let Some(reason) = refusal {
            log::warn!(area = "keyboard", reason, "a select_input_source call is refused");
            return;
        }
        let Some(index) = call.args.first().and_then(|raw| usize::try_from(*raw).ok()) else {
            log::warn!(area = "keyboard", "a select_input_source call names no index");
            return;
        };
        if !self.select_input_source(index) {
            log::warn!(
                area = "keyboard",
                index,
                "a select_input_source call names no such input source"
            );
        }
    }

    /// Publishes the switchable layouts and the active one on the main seat, as `input_sources` and
    /// `active_input_source`.
    fn publish_input_sources(&mut self) {
        self.seat_figures.mark_stale();
        let items = self
            .keyboard_tables
            .sources
            .iter()
            .map(|source| format!("xkb:{}", source.id()))
            .collect();
        self.composer
            .publish_main_seat_input_sources(items, self.keyboard_tables.active);
    }

    /// How many switchable layouts the session has.
    #[must_use]
    pub fn input_sources(&self) -> usize {
        self.keyboard_tables.sources.len()
    }

    /// Makes a new virtual keyboard and returns its id. It holds no keymap until it sends
    /// one, so its keys are refused before then.
    pub(crate) fn new_virtual_keyboard(&mut self) -> u64 {
        let id = self.keyboard_tables.next_virtual_id;
        self.keyboard_tables.next_virtual_id += 1;
        id
    }

    /// Compiles the keymap a virtual keyboard sent into the seat, and makes it the seat's
    /// keymap. A keymap xkbcommon refuses is released instead, see
    /// [`State::release_virtual_keymap`].
    pub(crate) fn set_virtual_keymap(&mut self, id: u64, text: String) {
        let handle = self.keyboard.clone();
        match handle.set_keymap_from_string(self, text.clone()) {
            Ok(()) => {
                self.keyboard_tables.virtual_keymaps.insert(id, text);
                self.keyboard_tables.keymap_owner = KeymapOwner::Virtual(id);
                log::debug!(
                    area = "keyboard",
                    keyboard = id,
                    "a virtual keyboard's keymap is the seat's"
                );
            }
            Err(error) => {
                log::warn!(
                    area = "keyboard",
                    ?error,
                    keyboard = id,
                    "a virtual keyboard's keymap was refused"
                );
                self.release_virtual_keymap(id);
            }
        }
        self.keymap_changed();
    }

    /// Forgets a virtual keyboard's keymap. If it was the seat's, the seat gets its layout
    /// keymap back, so the keys the keyboard leaves behind are not read with its map.
    pub(crate) fn release_virtual_keymap(&mut self, id: u64) {
        self.keyboard_tables.virtual_keymaps.remove(&id);
        if self.keyboard_tables.keymap_owner != KeymapOwner::Virtual(id) {
            return;
        }
        self.keyboard_tables.keymap_owner = KeymapOwner::Layout;
        if self.keyboard_tables.sources.is_empty() && self.keyboard_tables.device_keymap.is_none() {
            let handle = self.keyboard.clone();
            if let Err(error) = handle.set_xkb_config(self, XkbConfig::default()) {
                log::warn!(area = "keyboard", ?error, "the default keymap was refused");
            }
            self.keymap_changed();
        } else {
            self.rebuild_keymap();
        }
    }

    /// Makes a virtual keyboard's keymap the seat's when another keymap holds the seat.
    /// `false` means the keyboard has no keymap, so its key is refused.
    pub(crate) fn use_virtual_keymap(&mut self, id: u64) -> bool {
        if self.keyboard_tables.keymap_owner != KeymapOwner::Virtual(id)
            && let Some(text) = self.keyboard_tables.virtual_keymaps.get(&id).cloned()
        {
            self.set_virtual_keymap(id, text);
        }
        self.keyboard_tables.keymap_owner == KeymapOwner::Virtual(id)
    }

    /// Sets the modifier state a virtual keyboard reports to the seat.
    pub(crate) fn set_modifier_state(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.seat_figures.mark_stale();
        let handle = self.keyboard.clone();
        handle.with_xkb_state(self, |mut context| {
            context.set_modifier_mask(depressed, latched, locked, group);
        });
    }

    /// The layout the keyboards' backend gave, a nested session's host keyboard's keymap: it becomes the seat's layout,
    /// in place of the configured input sources, because the key codes are the host's and mean what its keymap says. A
    /// later one (the host's layout changed) replaces it, and the session's clients are sent it.
    pub(crate) fn set_device_keymap(&mut self, text: String) {
        if self.keyboard_tables.device_keymap.as_ref() == Some(&text) {
            return;
        }
        self.keyboard_tables.device_keymap = Some(text);
        self.rebuild_keymap();
    }

    /// The modifier and layout state the keyboards' backend reports (a nested session's host: a group it switched to, a
    /// lock it set), in the masks of the keymap it gave. A virtual keyboard's keymap in the seat has other masks, so the
    /// state is applied only while the seat holds the backend's own.
    pub(crate) fn set_device_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if self.keyboard_tables.keymap_owner != KeymapOwner::Layout || self.keyboard_tables.device_keymap.is_none() {
            return;
        }
        self.set_modifier_state(depressed, latched, locked, group);
    }

    /// Drops a closed window's layout memory.
    pub(crate) fn forget_layout(&mut self, window: WindowId) {
        self.keyboard_tables.remembered.remove(&window);
    }

    /// Records the layout of the window focus is leaving.
    ///
    /// The window is read from the seat's own keyboard focus, not from the window manager's:
    /// [`State::set_keyboard_focus`] runs *after* the manager has already applied the focus
    /// change, so asking the manager at this point names the window that is arriving and a
    /// window would overwrite its own memory with the layout it is about to be given.
    pub(crate) fn remember_layout(&mut self) {
        if !self.keyboard_tables.per_window {
            return;
        }
        if let Some(window) = self.keyboard_focus_window() {
            self.keyboard_tables
                .remembered
                .insert(window, self.keyboard_tables.active);
        }
    }

    /// Restores the layout the newly focused surface's window remembers.
    pub(crate) fn restore_layout(&mut self, target: Option<&WlSurface>) {
        let window = target.and_then(|surface| self.window_of(surface));
        let wanted = self.keyboard_tables.source_of(window);
        if wanted == self.keyboard_tables.active || wanted >= self.keyboard_tables.sources.len() {
            return;
        }
        self.keyboard_tables.active = wanted;
        self.rebuild_keymap();
        self.publish_input_sources();
    }

    /// Applies the seat `claim`, `claim_gesture`, `claim_touch_gesture`, `claim_device`, `claim_pointer`, `claim_region`,
    /// `grab`, `ungrab` and `unclaim` calls the plugin's transactions made.
    /// A claim binds its chord in the router, so the router delivers it before any client; a gesture claim takes its
    /// gesture from the touchpad bindings; a touch gesture claim takes a touchscreen gesture from the clients; a device
    /// claim makes a keyboard binding-only; a region claim watches a corner or edge of the outputs; an unclaim removes any.
    pub(crate) fn apply_claims(&mut self, calls: Vec<TreeCall>) {
        let made = calls
            .iter()
            .filter(|call| {
                matches!(
                    call.method.as_str(),
                    "claim"
                        | "claim_gesture"
                        | "claim_touch_gesture"
                        | "claim_device"
                        | "claim_pointer"
                        | "claim_region"
                )
            })
            .count();
        let released = calls.iter().filter(|call| call.method == "unclaim").count();
        for call in calls {
            if call.method == "select_input_source" {
                self.select_input_source_for_plugin(&call);
                continue;
            }
            // The plugin's input goes through the EIS endpoint; a send call has no claim id.
            if matches!(
                call.method.as_str(),
                "send_key" | "send_button" | "send_motion" | "send_axis"
            ) {
                self.send_seat_input(&call);
                continue;
            }
            if call.method == "commit_text" {
                self.commit_seat_text(&call);
                continue;
            }
            let Some(&id) = call.args.first() else {
                log::warn!(area = "claim", method = %call.method, "a seat claim call has no id");
                continue;
            };
            if call.method == "claim_gesture" {
                self.claim_gesture(&call, id);
                continue;
            }
            if call.method == "claim_touch_gesture" {
                self.claim_touch_gesture(&call, id);
                continue;
            }
            if call.method == "claim_device" {
                self.claim_device(&call, id);
                continue;
            }
            if call.method == "claim_region" {
                self.claim_region(&call, id);
                continue;
            }
            if call.method == "claim_pointer" {
                self.claim_pointer(&call, id);
                continue;
            }
            if call.method == "observe" {
                self.begin_observe(&call, id);
                continue;
            }
            if call.method == "grab" {
                self.begin_seat_grab(&call, id);
                continue;
            }
            if call.method == "ungrab" {
                self.end_seat_grab_of(call.node, id);
                continue;
            }
            if call.method == "unclaim" {
                self.touchpad_gestures.claims_mut().unclaim(call.node.get(), id);
                self.hot_regions.unclaim(call.node, id);
                self.touch_gestures.unclaim(call.node, id);
                self.seat_observers.unclaim(call.node, id);
                self.end_seat_grab_of(call.node, id);
            }
            let name = claim_name(call.node, id);
            let Ok(bound) = Name::new(&name) else {
                log::warn!(area = "claim", claim = %name, "a seat claim name is not a valid binding name");
                continue;
            };
            // A claim of an id already held replaces that claim.
            self.keyboard_tables.router.bindings_mut().remove_name(&bound);
            self.keyboard_tables.claims.remove(&name);
            self.keyboard_tables.device_claims.remove(&name);
            self.release_button_claim(&name);
            self.keyboard_tables.captures.retain(|_, capture| !capture.is_of(&name));
            if call.method == "unclaim" {
                continue;
            }
            // The text is the chord, or the device a claim is scoped to, a line feed and then the chord.
            let (selector, subject) = crate::devices::split_selector(call.text.expose());
            let device = match selector.map(DeviceSelector::new).transpose() {
                Ok(device) => device,
                Err(error) => {
                    log::warn!(area = "claim", %error, "a seat claim's device selector is refused");
                    continue;
                }
            };
            // A chord that ends in a pointer button claims that button's drag, and any other is a key chord. The
            // pointer reading is tried first: no key chord ends in a `Button` name, so it takes nothing a key chord
            // means.
            let chord = match Chord::parse(subject, ChordKind::Pointer, &SeatKeysyms)
                .or_else(|_| Chord::parse(subject, ChordKind::Key, &SeatKeysyms))
            {
                Ok(chord) => chord,
                Err(_) => {
                    // The chord is not logged: call text is a generic secret-capable argument.
                    log::warn!(area = "claim", "a seat claim's chord does not parse");
                    continue;
                }
            };
            let text = chord.to_string();
            match self
                .keyboard_tables
                .router
                .bind_for(&bound, chord, Trigger::Press, false, device)
            {
                Ok(_) => {
                    log::info!(area = "claim", "a seat claim holds the chord {text}");
                    self.keyboard_tables.claims.insert(
                        name,
                        Claim {
                            node: call.node,
                            id,
                            chord: text,
                        },
                    );
                }
                Err(_) => log::warn!(area = "claim", "a seat claim's chord is already bound for that device"),
            }
        }
        // Said once the calls are in force. A plugin's reload hands its chords over in one transaction (the old generation's releases, then
        // the new one's claims), so it is one line, and a chord pressed after it is the new generation's.
        if made + released > 0 {
            log::info!(
                area = "claim",
                "the plugin's seat claims were applied: {made} made, {released} released"
            );
        }
    }

    /// Releases the claims the destroyed nodes held. A destroyed seat takes its claims with it, so
    /// its chords stop firing and reach the client again.
    pub(crate) fn release_seat_nodes(&mut self, gone: &[NodeId]) {
        self.release_claims_where(|node| gone.contains(&node));
    }

    /// Releases every claim the plugin that detached held: a claim outlives no connection, so a plugin that
    /// leaves, crashes or is restarted leaves its chords and gestures to the clients and the configured
    /// bindings again, and the plugin that replaces it claims afresh. `kept` names the seats that belong to
    /// someone else (an observer's own), whose claims stay. Every key and button the plugin's `send_*` calls
    /// hold is released with them.
    pub(crate) fn release_plugin_claims(&mut self, kept: &BTreeSet<NodeId>) {
        self.release_claims_where(|node| !kept.contains(&node));
        if self.composer.main_seat_node().is_some_and(|seat| !kept.contains(&seat)) {
            self.release_seat_input();
        }
    }

    /// Drops the chord and gesture claims made on the seats `released` names.
    fn release_claims_where(&mut self, released: impl Fn(NodeId) -> bool) {
        let dropped: Vec<String> = self
            .keyboard_tables
            .claims
            .iter()
            .filter(|(_, claim)| released(claim.node))
            .map(|(name, _)| name.clone())
            .collect();
        for name in dropped {
            if let Ok(bound) = Name::new(&name) {
                self.keyboard_tables.router.bindings_mut().remove_name(&bound);
            }
            self.keyboard_tables.claims.remove(&name);
        }
        self.touchpad_gestures
            .release_where(|holder| released(NodeId::new(holder)));
        self.hot_regions.release_where(&released);
        self.touch_gestures.release_where(&released);
        self.seat_observers.release_where(&released);
        self.keyboard_tables
            .pressed_claims
            .retain(|_, claim| !released(claim.node));
        // A drag whose claim went ends without a word to the owner, who is gone or has let go of it.
        self.keyboard_tables
            .captures
            .retain(|_, capture| !released(capture.node()));
        self.keyboard_tables
            .device_claims
            .retain(|_, claim| !released(claim.node));
        self.release_seat_input_where(&released);
    }

    /// Applies one seat `claim_device` call: the devices that report the call's text make no key reach a client
    /// or the seat from now on. A name the selector refuses is logged and the claim is not made. A key such a
    /// keyboard holds is released to the client it went to first, so that client's key is not left down.
    fn claim_device(&mut self, call: &TreeCall, id: i64) {
        let device = match DeviceSelector::new(call.text.expose()) {
            Ok(device) => device,
            Err(error) => {
                log::warn!(area = "claim", claim = id, %error, "a seat device claim's name is refused");
                return;
            }
        };
        let held: Vec<DeviceId> = self
            .keyboard_tables
            .devices
            .iter()
            .filter(|known| device.matches(&known.name))
            .map(|known| known.id)
            .collect();
        self.keyboard_tables.device_claims.insert(
            claim_name(call.node, id),
            DeviceClaim {
                node: call.node,
                device,
            },
        );
        for keyboard in held {
            self.release_keyboard(keyboard);
        }
    }

    /// Whether `device` is one the plugin made binding-only: a device that was never announced has no name to match.
    fn is_binding_only(&self, device: DeviceId) -> bool {
        let Some(name) = self.keyboard_tables.router.device_name(device) else {
            return false;
        };
        self.keyboard_tables
            .device_claims
            .values()
            .any(|claim| claim.device.matches(name))
    }

    /// The seat claim behind a router target, when the target is a claim.
    pub(crate) fn claim_of(&self, target: Target) -> Option<Claim> {
        let Target::Binding(bound) = target else {
            return None;
        };
        let name = self
            .keyboard_tables
            .router
            .bindings()
            .get(bound)?
            .name()
            .as_str()
            .to_owned();
        self.keyboard_tables.claims.get(&name).cloned()
    }

    /// Reports one edge of a claimed chord to the plugin that claimed it, and says whether the client
    /// receives the edge. `None` means the edge is not a claim, so the caller keeps its own answer.
    ///
    /// A press reported to the plugin is remembered by the keyboard and keycode that made it, so its release is
    /// reported even when the lock came down between the two edges, and another keyboard's release of the same
    /// keycode is not taken for it. A press the lock held back went to the client, so its release does too.
    fn route_claim_edge(&mut self, device: DeviceId, keycode: u32, state: KeyState, target: Target) -> Option<bool> {
        match state {
            KeyState::Pressed => {
                let claim = self.claim_of(target)?;
                if self.lock.state() != LockState::Unlocked {
                    return Some(false);
                }
                self.tree.chord(
                    claim.node,
                    ChordEvent {
                        id: claim.id,
                        chord: claim.chord.clone(),
                        state: ChordState::Press,
                    },
                );
                self.keyboard_tables.pressed_claims.insert((device, keycode), claim);
                Some(true)
            }
            KeyState::Released => {
                if let Some(claim) = self.keyboard_tables.pressed_claims.remove(&(device, keycode)) {
                    self.tree.chord(
                        claim.node,
                        ChordEvent {
                            id: claim.id,
                            chord: claim.chord,
                            state: ChordState::Release,
                        },
                    );
                    return Some(true);
                }
                self.claim_of(target).map(|_| false)
            }
        }
    }

    /// Adds a binding to the session's router.
    ///
    /// It is the seam a configuration reload and `gnoblinctl` use: the chord is parsed
    /// against xkbcommon's name table, and a chord or a name the grammar refuses is
    /// reported rather than silently dropped.
    pub fn add_binding(&mut self, name: &str, chord: &str) -> bool {
        let Ok(name) = Name::new(name) else {
            return false;
        };
        let Ok(chord) = Chord::parse(chord, ChordKind::Key, &SeatKeysyms) else {
            return false;
        };
        self.keyboard_tables
            .router
            .bind(&name, chord, Trigger::Press, false)
            .is_ok()
    }

    /// Routes one key edge, and whether the client receives it.
    ///
    /// This is the whole of the delivery rule, and the reason it is here rather than in a
    /// protocol handler: the edge is looked up in the keymap the seat installed, decided by
    /// the router, and only then handed to `wl_keyboard`. `device` is the keyboard the key is on, or
    /// [`DeviceId::VIRTUAL`] for a key no announced keyboard produced.
    ///
    /// Two states are kept apart. The seat holds one key state for every keyboard: a key is down once it is
    /// down on any keyboard and up once it is up on all of them, and only those two transitions reach the
    /// seat's modifiers and a client. The router keeps a press and its release per keyboard and key code.
    /// So every edge reaches the router, including a second keyboard's press of a key the first still holds,
    /// because a binding scoped to the second keyboard must fire on it; and a client is told of the seat's
    /// transitions only, so it never sees a press twice or a release while another keyboard holds the key.
    /// A key the client was told is down is released to it by the seat's last release, whichever keyboard's
    /// and whatever the router made of that release, so a claim on the last keyboard cannot leave it down.
    pub(crate) fn dispatch_key(
        &mut self,
        device: DeviceId,
        keycode: u32,
        state: KeyState,
        serial: Serial,
        time: InputTime,
    ) {
        let keyboard = self.keyboard.clone();
        // A key may change a modifier or the layout.
        self.seat_figures.mark_stale();
        let key_state = match state {
            KeyState::Pressed => SmithayKeyState::Pressed,
            KeyState::Released => SmithayKeyState::Released,
        };
        // Escape cancels a client's drag and drop and goes no further: the source is told `cancelled` and the surface
        // under the drag `leave`, as every desktop does, and no client or binding hears the key.
        if state == KeyState::Pressed && keycode == KEY_ESCAPE && self.cancel_client_drag() {
            log::debug!(area = "dnd", "Escape cancelled the client drag");
            return;
        }
        // A backend and the configuration both name a key by its `evdev` code, and the
        // seat's keymap is an XKB one, whose key codes are the `evdev` code plus eight.
        // Smithay subtracts the eight again when it sends `wl_keyboard.key`, so a client
        // is told the code the Wayland protocol defines; passing the raw code here would
        // deliver every key eight too low.
        let seat_code: Keycode = keycode.saturating_add(SEAT_KEYCODE_OFFSET).into();
        let edge = SeatEdge {
            device,
            own: self.device_key(device, keycode, state),
            keycode,
            state,
        };
        // A binding-only device's keys are never the seat's: the seat's key state, the client and the plugin's text
        // input hear nothing of them, and the chords claimed for the device (or for every device) are all they can
        // fire.
        if self.is_binding_only(device) {
            let modifiers = keyboard.modifier_state();
            self.route_key_edge(edge, &modifiers, 0, KeyOrigin::BindingOnly);
            return;
        }
        let source = self.key_source(device);
        let seat_edge = keyboard.input_intercept(source, self, seat_code, key_state, |data, modifiers, symbol| {
            data.route_key_edge(edge, modifiers, symbol.modified_sym().raw(), KeyOrigin::Seat)
        });
        let Some((consumed, modifiers_changed)) = seat_edge else {
            // Another keyboard holds the key, or still does: the seat's state is what it was. The router still
            // takes the edge, under the seat's modifiers and the symbol the key has in them.
            let modifiers = keyboard.modifier_state();
            // The key is held by the other keyboard, so the seat has a handle for it. One the seat does not hold
            // (a release nothing pressed) has no symbol.
            let symbol = keyboard.with_pressed_keysyms(|held| {
                held.iter()
                    .find(|handle| handle.raw_code() == seat_code)
                    .map_or(0, |handle| handle.modified_sym().raw())
            });
            self.route_key_edge(edge, &modifiers, symbol, KeyOrigin::Shared);
            return;
        };
        let forward = match state {
            KeyState::Pressed => !consumed,
            KeyState::Released => self.keyboard_tables.forwarded_keys.remove(&keycode),
        };
        if forward {
            if state == KeyState::Pressed {
                self.keyboard_tables.forwarded_keys.insert(keycode);
            }
            keyboard.input_forward(self, seat_code, key_state, serial, time, modifiers_changed);
        }
    }

    /// The seat's name for the keyboard `device`, so the seat can tell one keyboard's hold of a key from another's.
    fn key_source(&mut self, device: DeviceId) -> KeyboardSource {
        *self
            .keyboard_tables
            .key_sources
            .entry(device)
            .or_insert_with(KeyboardSource::new_auxiliary)
    }

    /// Lets go of every key a keyboard that left still held, so no other keyboard's press of one is taken for
    /// the held key and a client is told of each release the seat itself ends.
    pub(crate) fn release_keyboard(&mut self, device: DeviceId) {
        let Some(source) = self.keyboard_tables.key_sources.remove(&device) else {
            return;
        };
        let keyboard = self.keyboard.clone();
        let before = keyboard.pressed_keys();
        keyboard.release_source(self, source);
        let after = keyboard.pressed_keys();
        for code in before.difference(&after) {
            self.keyboard_tables
                .forwarded_keys
                .remove(&code.raw().saturating_sub(SEAT_KEYCODE_OFFSET));
        }
    }

    /// What the keyboard `device` alone makes of one edge of its own, from its own key state.
    ///
    /// `None` for a key no announced keyboard produced, which has no state of its own to read.
    fn device_key(&mut self, device: DeviceId, keycode: u32, state: KeyState) -> Option<DeviceKey> {
        if !self.keyboard_tables.devices.iter().any(|known| known.id == device) {
            return None;
        }
        let generation = self.keyboard_tables.keymap_generation;
        if !self.keyboard_tables.device_keys.is_current(generation) {
            let keyboard = self.keyboard.clone();
            let text = keyboard.with_xkb_state(self, |context| {
                context
                    .xkb()
                    .lock()
                    .map(|xkb| xkb.keymap_as_string())
                    .unwrap_or_default()
            });
            self.keyboard_tables.device_keys.set_keymap(&text, generation);
        }
        self.keyboard_tables
            .device_keys
            .key(device, keycode, state == KeyState::Pressed)
    }

    /// The character one key edge types for a modal that takes text, from the keyboard's own key state.
    ///
    /// Every edge is fed through the keyboard's state, a release too, so Shift held and then let go is not
    /// remembered. Only a press types, and a chord with Control, Alt or Super types nothing: it is a shortcut.
    /// A key with no printable character (arrows, function keys) and a keyboard the seat does not know types
    /// nothing either.
    pub(crate) fn modal_text(&mut self, device: DeviceId, keycode: u32, state: KeyState) -> Option<char> {
        let key = self.device_key(device, keycode, state)?;
        if state != KeyState::Pressed
            || key
                .modifiers
                .intersects(Modifiers::CONTROL.union(Modifiers::MOD1).union(Modifiers::SUPER))
        {
            return None;
        }
        let character = char::from_u32(xkb::keysym_to_utf32(SmithayKeysym::new(key.symbol.get())))?;
        (!character.is_control()).then_some(character)
    }

    /// Marks the seat's keymap as changed, so each keyboard's own state is rebuilt from the new one the next
    /// time it reads a key.
    pub(crate) fn keymap_changed(&mut self) {
        self.keyboard_tables.keymap_generation = self.keyboard_tables.keymap_generation.wrapping_add(1);
    }

    /// Runs the plugins' input filters over `event`, telling them when it was taken and the keysym of each key code in the seat's
    /// keymap and active layout now, so a filter knows a key by what the keymap makes it and not by its code. A key is also told
    /// whether the focused surface inhibits the session's shortcuts, read as the router reads it for the same edge, so a filter that
    /// reads a shortcut of its own (a tap of Super) leaves a key alone that a grabbing window takes.
    pub(crate) fn filter_input(&mut self, event: crate::plugin_hooks::HookedInput) -> crate::plugin_hooks::Filtered {
        let time_us = crate::plugin_hooks::monotonic_us();
        self.refresh_key_symbols();
        let shortcuts_inhibited = matches!(event, crate::plugin_hooks::HookedInput::Event(InputEvent::Key { .. }))
            && self.focused_shortcuts_inhibited();
        let context = crate::plugin_hooks::FilterContext {
            time_us,
            keysyms: &self.keyboard_tables.key_symbols.table,
            shortcuts_inhibited,
        };
        self.plugin_hooks.filter_input(event, &context)
    }

    /// Reads the keysym of every key code again when the seat's keymap or its active layout changed since the last read.
    fn refresh_key_symbols(&mut self) {
        let generation = self.keyboard_tables.keymap_generation;
        let read_from = self.keyboard_tables.key_symbols.read_from;
        let keyboard = self.keyboard.clone();
        let read = keyboard.with_xkb_state(self, |context| {
            let Ok(xkb) = context.xkb().lock() else {
                return None;
            };
            let layout = xkb.active_layout();
            if read_from == Some((generation, layout)) {
                return None;
            }
            let table = (0..KEY_CODES)
                .map(|code| {
                    xkb.raw_syms_for_key_in_layout(Keycode::new(code + SEAT_KEYCODE_OFFSET), layout)
                        .first()
                        .map_or(0, |symbol| symbol.raw())
                })
                .collect();
            Some(KeySymbols {
                read_from: Some((generation, layout)),
                table,
            })
        });
        if let Some(read) = read {
            self.keyboard_tables.key_symbols = read;
        }
    }

    /// Delivers one key edge from a virtual keyboard. The plugins' input filters see it first, as they see a device's key in `input`:
    /// a key they leave a virtual key is delivered here, and anything else they make of it, or inject, is routed as a device's event
    /// is. A modal that stands takes the key, as it takes a physical key in `input`; otherwise the edge goes through
    /// [`Self::dispatch_key`].
    pub(crate) fn deliver_virtual_key(&mut self, keycode: u32, state: KeyState, serial: Serial, time: InputTime) {
        let pressed = state == KeyState::Pressed;
        if !self.input_filtered {
            let event = InputEvent::Key {
                device: DeviceId::VIRTUAL,
                keycode,
                pressed,
            };
            let filtered = self.filter_input(crate::plugin_hooks::HookedInput::Event(event));
            match filtered.event {
                Some(crate::plugin_hooks::HookedInput::Event(InputEvent::Key {
                    device,
                    keycode,
                    pressed,
                })) if device == DeviceId::VIRTUAL => {
                    let state = if pressed { KeyState::Pressed } else { KeyState::Released };
                    self.input_filtered = true;
                    self.deliver_virtual_key(keycode, state, serial, time);
                    self.input_filtered = false;
                }
                other => self.route_filtered(other),
            }
            self.route_filtered(filtered.injected);
            return;
        }
        if self.active_modal().is_some()
            && self.route_to_modal(&InputEvent::Key {
                device: DeviceId::VIRTUAL,
                keycode,
                pressed,
            })
        {
            return;
        }
        self.dispatch_key(DeviceId::VIRTUAL, keycode, state, serial, time);
    }

    /// The router's half of one edge: a binding or a grab consumes it, a client edge is
    /// forwarded.
    ///
    /// `own` is what the keyboard that sent the key says about it, from its own key state: a binding
    /// scoped to that keyboard matches it, and every other binding matches the seat's `modifiers` and `symbol`.
    /// A lock another keyboard toggled still applies to a scoped binding, because a lock is the seat's state
    /// and not a key this keyboard holds.
    ///
    /// [`KeyOrigin::Shared`] is when the seat's key state does not change with this edge: another keyboard holds
    /// the key this one pressed, or still holds the key this one released. The router sees the edge all the same,
    /// so each keyboard's press keeps its own release and a binding scoped to this keyboard fires. A binding
    /// for every keyboard is the seat's, and the seat's key was already down or stays down, so such an edge
    /// runs nothing and never reaches the plugin's node.
    ///
    /// [`KeyOrigin::BindingOnly`] is a keyboard the plugin made binding-only. Its keys are its own: every binding
    /// matches the symbol and modifiers its own state gives (the seat's locks still count), the edge is always
    /// consumed, and it reaches neither a client nor the plugin's node.
    fn route_key_edge(&mut self, edge: SeatEdge, modifiers: &ModifiersState, symbol: u32, origin: KeyOrigin) -> bool {
        let shared = origin == KeyOrigin::Shared;
        let SeatEdge {
            device,
            own,
            keycode,
            state,
        } = edge;
        // An observation of keys hears every edge, wherever it goes next.
        self.observe_key(state == KeyState::Pressed, symbol);
        let inhibit = if self.focused_shortcuts_inhibited() {
            ShortcutInhibit::Inhibited
        } else {
            ShortcutInhibit::Clear
        };
        let mut seat_modifiers = modifiers_of(modifiers);
        let own = own.map(|own| DeviceKey {
            symbol: own.symbol,
            modifiers: own.modifiers.remove(LOCKS).union(seat_modifiers.intersect(LOCKS)),
        });
        let mut symbol = symbol;
        if origin == KeyOrigin::BindingOnly
            && let Some(own) = own
        {
            seat_modifiers = own.modifiers;
            symbol = own.symbol.get();
        }
        let routed = self.keyboard_tables.router.route(
            RouterEvent::Key {
                device,
                key_code: KeyCode::new(keycode),
                symbol: Keysym::new(symbol),
                modifiers: seat_modifiers,
                own,
                state: match state {
                    KeyState::Pressed => RouterKeyState::Pressed,
                    KeyState::Released => RouterKeyState::Released,
                },
                repeat: false,
            },
            inhibit,
        );
        let mut consumed = routed.target != Target::Client;
        if consumed {
            log::debug!(area = "key", keycode, target = %routed.target, fired = ?routed.fired, "consumed");
        }
        // A key the plugin's grab took is the grab's node's, as the seat's own key: a second keyboard's edge of a key
        // the seat already holds, and a keyboard the plugin made binding-only, are not the seat's and say nothing.
        if origin == KeyOrigin::Seat {
            self.route_grab_key(routed.target, state == KeyState::Pressed, symbol);
        }
        // A shared edge of a binding for every keyboard is not the seat's. A release is still reported when the
        // press it ends was, so the plugin is never left holding a chord.
        let acts = !shared || self.is_scoped_binding(routed.target);
        // A claimed chord reports both of its edges to the plugin that claimed it, while the session
        // is unlocked. A locked session's cover owns every key, so the client gets the chord instead.
        if (acts || state == KeyState::Released)
            && let Some(answer) = self.route_claim_edge(device, keycode, state, routed.target)
        {
            consumed = answer;
        }
        // A key the router leaves to the client goes to the plugin's node instead, when the plugin holds
        // the seat focus on one that takes input. A locked session's cover owns every key, so none reach the
        // plugin either, with one exception: while the compositor's own lock covers the session (a lock the
        // screensaver service or `gnoblinctl lock` took, not an `ext-session-lock-v1` client's), the keys
        // go to the plugin's focused node when the plugin's lock screen is up (`Lock.engaged`), so a password
        // typed at it reaches the screen that checks it. An external locker's session never does this.
        let plugin_target = if self.lock.state() == LockState::Unlocked {
            self.composer.plugin_key_target()
        } else if self.lock.state() == LockState::Locked && self.lock.locker() == Some(internal_locker()) {
            self.composer.plugin_lock_key_target()
        } else {
            None
        };
        if origin != KeyOrigin::BindingOnly
            && !shared
            && !consumed
            && let Some(node) = plugin_target
        {
            self.tree.input(
                node,
                TreeInput::Key {
                    pressed: state == KeyState::Pressed,
                    keysym: Keysym::new(symbol),
                },
            );
            consumed = true;
        }
        consumed || origin == KeyOrigin::BindingOnly
    }

    /// Whether a router target is a binding that names one keyboard.
    fn is_scoped_binding(&self, target: Target) -> bool {
        let Target::Binding(id) = target else {
            return false;
        };
        self.keyboard_tables
            .router
            .bindings()
            .get(id)
            .is_some_and(|binding| binding.device().is_some())
    }

    /// Whether the focused client holds a shortcut inhibitor.
    pub(crate) fn focused_shortcuts_inhibited(&mut self) -> bool {
        let seat = self.seat.clone();
        self.shortcuts_inhibited(&seat)
    }
}
