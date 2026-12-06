//! How the dialogs look: iced widgets, rendered with its tiny-skia renderer on the CPU into the frame the compositor shows.
//!
//! Every row of a dialog has a fixed height, so where each button lands is known without asking the layout: [`Iced::target`]
//! hit-tests the rectangles the last picture put the buttons at. The renderer is kept per thread: the dialogs are drawn on the
//! plugin's own thread only, and iced's renderer is not shared between threads.
//!
//! `dialogs.style` ([`DialogStyle`], already clamped by the compositor) is honoured here, and where it sets no accent or radius
//! the `appearance` object's are used ([`Fallback`]):
//!
//! - `radius` rounds the card, the buttons, the entry and the account rows;
//! - `accent` fills the primary button and outlines the entry, moved toward white or black until it stands out from the card
//!   ([`correct_accent`]), with black or white text on it;
//! - `font.size` sets every line's size (the heading keeps its proportion) and grows the rows and buttons with it;
//!   `font.family` `monospace` draws every line in the monospace face ([`MONOSPACE`], Hack, embedded), any other family in the
//!   proportional one ([`PROPORTIONAL`], Fira Sans, embedded by iced), so no face depends on what fonts are installed;
//! - `button-layout` places the two decision buttons ([`place`]); the first (Deny or Cancel) is first in every layout and both
//!   take the width of the wider label, never less than [`BUTTON_MIN_WIDTH`];
//! - `scale` sizes the whole picture, lowered only as far as the output needs for the dialog to fit on it.

use std::borrow::Cow;
use std::cell::RefCell;
use std::sync::{Arc, Mutex, Once};

use gnoblin_dialog_api::frame::DialogFrame;
use gnoblin_dialog_api::queue::{DialogLook, DialogView, Painter};
use gnoblin_dialog_api::screens::{ConsentScreen, DialogControl, DialogScreen, PassphraseScreen};
use gnoblin_dialog_api::style::{
    BUTTON_MIN_WIDTH, ButtonLayout, DialogScheme, DialogStyle, RADIUS_MAX, correct_accent,
};
use gnoblin_portal_core::model::{ConsentTarget, PassphraseKind, PassphraseState};
use iced_core::alignment::{Horizontal, Vertical};
use iced_core::renderer::{Headless as _, Style};
use iced_core::{Background, Border, Color, Element, Font, Length, Size, Theme, mouse};
use iced_renderer::Renderer;
use iced_runtime::user_interface::{Cache, UserInterface};
use iced_widget::{Column, column, container, row, text};

/// The dialog's narrowest width, in logical pixels.
const WIDTH: f32 = 440.0;
/// The space around the content.
const PAD: f32 = 20.0;
/// The space between the two buttons.
const GAP: f32 = 12.0;
/// The stock height of a button; a larger font makes it taller.
const BUTTON: f32 = 36.0;
/// The space either side of a button's label.
const LABEL_PAD: f32 = 16.0;
/// The stock height of a row that shows one account.
const ACCOUNT: f32 = 26.0;
/// The stock size of body text, in points.
const BODY: f32 = 14.0;
/// The most characters of any text the dialog shows; the rest is cut with an ellipsis.
const TEXT_LIMIT: usize = 160;
/// The proportional face: Fira Sans, which iced's `fira-sans` feature embeds.
const PROPORTIONAL: Font = Font::with_name("Fira Sans");
/// The monospace face: Hack, embedded from `epaint_default_fonts` and loaded at the first picture ([`load_fonts`]).
const MONOSPACE: Font = Font::with_name("Hack");

type Widget<'a> = Element<'a, (), Theme, Renderer>;

thread_local! {
    /// The renderer of the thread the dialogs are drawn on, made at the first picture.
    static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
}

/// Adds the monospace face to iced's font set, once per process.
fn load_fonts() {
    static LOADED: Once = Once::new();
    LOADED.call_once(|| {
        if let Ok(mut fonts) = iced_graphics::text::font_system().write() {
            fonts.load_font(Cow::Borrowed(epaint_default_fonts::HACK_REGULAR));
        }
    });
}

/// The colours of one scheme, with the accent the style asked for.
#[derive(Clone, Copy)]
struct Palette {
    card: Color,
    line: Color,
    text: Color,
    quiet: Color,
    button: Color,
    hover: Color,
    off: Color,
    accent: Color,
    on_accent: Color,
    error: Color,
    entry: Color,
}

/// The stock accent, used when neither the style nor the `appearance` object sets one.
const STOCK_ACCENT: [u8; 3] = [0x35, 0x84, 0xe4];

/// What the `appearance` object says, for what `dialogs.style` leaves unset: its accent (`accent_colour`) and corner radius
/// (`corner_radius`, at most the dialog's [`RADIUS_MAX`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Fallback {
    pub(crate) accent: Option<[u8; 3]>,
    pub(crate) radius: Option<f32>,
}

impl Fallback {
    /// The fallback of an `accent_colour` (`#rrggbb`, or empty for none) and a `corner_radius` (below 0 for none).
    pub(crate) fn of(accent_colour: &str, corner_radius: f64) -> Fallback {
        let accent = accent_colour
            .strip_prefix('#')
            .filter(|hex| hex.len() == 6)
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(|value| {
                let [_, red, green, blue] = value.to_be_bytes();
                [red, green, blue]
            });
        let radius = (corner_radius >= 0.0).then(|| (corner_radius as f32).min(f32::from(RADIUS_MAX)));
        Fallback { accent, radius }
    }
}

fn rgb([red, green, blue]: [u8; 3]) -> Color {
    Color::from_rgb8(red, green, blue)
}

impl Palette {
    fn of(look: &DialogLook, fallback: Fallback) -> Palette {
        let card = match look.scheme {
            DialogScheme::Dark => [0x24, 0x24, 0x24],
            DialogScheme::Light => [0xfa, 0xfa, 0xfa],
        };
        // Moved toward white or black until it stands out from the card; the label on it is black or white.
        let accent = correct_accent(look.style.accent().or(fallback.accent).unwrap_or(STOCK_ACCENT), card);
        match look.scheme {
            DialogScheme::Dark => Palette {
                card: rgb(card),
                line: Color::from_rgb8(0x40, 0x40, 0x40),
                text: Color::from_rgb8(0xf2, 0xf2, 0xf2),
                quiet: Color::from_rgb8(0xa8, 0xa8, 0xa8),
                button: Color::from_rgb8(0x3a, 0x3a, 0x3a),
                hover: Color::from_rgb8(0x4a, 0x4a, 0x4a),
                off: Color::from_rgb8(0x70, 0x70, 0x70),
                accent: rgb(accent.fill),
                on_accent: rgb(accent.text),
                error: Color::from_rgb8(0xff, 0x7b, 0x63),
                entry: Color::from_rgb8(0x1a, 0x1a, 0x1a),
            },
            DialogScheme::Light => Palette {
                card: rgb(card),
                line: Color::from_rgb8(0xd0, 0xd0, 0xd0),
                text: Color::from_rgb8(0x1e, 0x1e, 0x1e),
                quiet: Color::from_rgb8(0x5c, 0x5c, 0x5c),
                button: Color::from_rgb8(0xe4, 0xe4, 0xe4),
                hover: Color::from_rgb8(0xd6, 0xd6, 0xd6),
                off: Color::from_rgb8(0x9a, 0x9a, 0x9a),
                accent: rgb(accent.fill),
                on_accent: rgb(accent.text),
                error: Color::from_rgb8(0xc0, 0x1c, 0x28),
                entry: Color::from_rgb8(0xff, 0xff, 0xff),
            },
        }
    }
}

/// The sizes and face one picture is drawn with: the stock ones, or what `dialogs.style` asked for.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    /// The body text size, in points, when the style sets one.
    font_size: Option<f32>,
    font: Font,
    radius: Option<f32>,
    layout: ButtonLayout,
}

impl Metrics {
    fn of(style: &DialogStyle, fallback: Fallback) -> Metrics {
        Metrics {
            font_size: style.font_size().map(f32::from),
            font: if style.monospace() { MONOSPACE } else { PROPORTIONAL },
            radius: style.radius().map(f32::from).or(fallback.radius),
            layout: style.button_layout(),
        }
    }

    /// The size of a line whose stock size is `stock`. A set font size is every line's size, so no line reads smaller than
    /// the body; the heading keeps its proportion to the body.
    fn text(&self, stock: f32, heading: bool) -> f32 {
        match (self.font_size, heading) {
            (Some(size), true) => stock * size / BODY,
            (Some(size), false) => size,
            (None, _) => stock,
        }
    }

    /// How much taller than stock the rows are drawn: they grow with the font and never shrink.
    fn grow(&self) -> f32 {
        self.font_size.map_or(1.0, |size| (size / BODY).max(1.0))
    }

    /// The height of a row whose stock height is `stock`.
    fn row(&self, stock: f32) -> f32 {
        (stock * self.grow()).ceil()
    }

    /// The corner radius of something whose stock radius is `stock`.
    fn radius(&self, stock: f32) -> f32 {
        self.radius.unwrap_or(stock)
    }

    /// The size of a button: as wide as the wider of `labels` and never narrower than [`BUTTON_MIN_WIDTH`], and taller with
    /// the font. The label's width is estimated from its characters, generously, so a label is never cut.
    fn button(&self, labels: [&str; 2]) -> (f32, f32) {
        let size = self.text(BODY, false);
        let advance = if self.font == MONOSPACE { 0.62 } else { 0.58 };
        let widest = labels
            .iter()
            .map(|label| label.chars().count() as f32 * size * advance)
            .fold(0.0_f32, f32::max);
        let width = (widest + 2.0 * LABEL_PAD).ceil().max(BUTTON_MIN_WIDTH);
        let height = BUTTON.max((size * 2.4).ceil());
        (width, height)
    }
}

/// Where the two decision buttons sit, relative to the content's top left: `(x, y, width, height)` of the first (Deny or
/// Cancel) and the second, and the height the two take.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ButtonPlacement {
    first: (f32, f32, f32, f32),
    second: (f32, f32, f32, f32),
    height: f32,
}

/// The content width the buttons need beside or above each other.
fn needs(layout: ButtonLayout, (width, _): (f32, f32)) -> f32 {
    match layout {
        ButtonLayout::Stacked => width,
        ButtonLayout::Start | ButtonLayout::End | ButtonLayout::Stretch => 2.0 * width + GAP,
    }
}

/// Places two buttons of `size` in a content `room` wide, as `layout` says. The first is always first: left of the second, or
/// above it. `room` is at least [`needs`].
fn place(layout: ButtonLayout, room: f32, (width, height): (f32, f32)) -> ButtonPlacement {
    match layout {
        ButtonLayout::Start => ButtonPlacement {
            first: (0.0, 0.0, width, height),
            second: (width + GAP, 0.0, width, height),
            height,
        },
        ButtonLayout::End => ButtonPlacement {
            first: (room - 2.0 * width - GAP, 0.0, width, height),
            second: (room - width, 0.0, width, height),
            height,
        },
        ButtonLayout::Stretch => {
            let each = (room - GAP) / 2.0;
            ButtonPlacement {
                first: (0.0, 0.0, each, height),
                second: (each + GAP, 0.0, each, height),
                height,
            }
        }
        ButtonLayout::Stacked => ButtonPlacement {
            first: (0.0, 0.0, room, height),
            second: (0.0, height + GAP, room, height),
            height: 2.0 * height + GAP,
        },
    }
}

/// The two decision buttons as `placement` puts them.
fn decisions<'a>(layout: ButtonLayout, first: Widget<'a>, second: Widget<'a>) -> Widget<'a> {
    match layout {
        ButtonLayout::Start | ButtonLayout::Stretch => row![first, second].spacing(GAP).into(),
        ButtonLayout::End => container(row![first, second].spacing(GAP))
            .width(Length::Fill)
            .align_x(Horizontal::Right)
            .into(),
        ButtonLayout::Stacked => column![first, second].spacing(GAP).into(),
    }
}

/// One thing a pointer can press, where the last picture put it, in frame pixels.
#[derive(Clone, Copy, Debug)]
struct Spot {
    target: DialogControl,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Spot {
    fn at(target: DialogControl, (x, y, width, height): (f32, f32, f32, f32), top: f32) -> Spot {
        Spot {
            target,
            x: PAD + x,
            y: top + y,
            width,
            height,
        }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// The painter. See the module documentation.
#[derive(Debug, Default)]
pub(crate) struct Iced {
    spots: Vec<Spot>,
    /// What the `appearance` object says now, written by the plugin when it changes.
    fallback: Arc<Mutex<Fallback>>,
}

impl Iced {
    /// A painter that reads the `appearance` object's accent and radius from `fallback`.
    pub(crate) fn following(fallback: Arc<Mutex<Fallback>>) -> Iced {
        Iced {
            spots: Vec::new(),
            fallback,
        }
    }
}

/// Text the dialog shows, on one line and no longer than [`TEXT_LIMIT`]: what an app or PAM wrote cannot stretch the dialog or
/// draw a fake second line.
fn clean(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect();
    let mut chars = flat.chars();
    let mut cut: String = chars.by_ref().take(TEXT_LIMIT).collect();
    if chars.next().is_some() {
        cut.push('…');
    }
    cut
}

/// A row of fixed height holding one line of text.
fn line<'a>(content: String, size: f32, color: Color, height: f32, metrics: &Metrics) -> Widget<'a> {
    container(text(content).size(size).color(color).font(metrics.font))
        .width(Length::Fill)
        .height(Length::Fixed(height))
        .align_y(Vertical::Center)
        .clip(true)
        .into()
}

/// A button: its fill, its label colour, whether the keyboard is on it, and where [`place`] put it.
fn button<'a>(
    label: &'a str,
    fill: Color,
    color: Color,
    focus: Option<Color>,
    (_, _, width, height): (f32, f32, f32, f32),
    metrics: &Metrics,
) -> Widget<'a> {
    let radius = metrics.radius(8.0);
    container(
        text(label)
            .size(metrics.text(BODY, false))
            .color(color)
            .font(metrics.font),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .style(move |_| container::Style {
        background: Some(Background::Color(fill)),
        border: Border {
            color: focus.unwrap_or(Color::TRANSPARENT),
            width: if focus.is_some() { 2.0 } else { 0.0 },
            radius: radius.into(),
        },
        ..container::Style::default()
    })
    .into()
}

/// The card around the content.
fn card<'a>(content: Column<'a, (), Theme, Renderer>, palette: Palette, metrics: &Metrics) -> Widget<'a> {
    let radius = metrics.radius(0.0);
    container(content.spacing(0).padding(PAD as u16))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.card)),
            border: Border {
                color: palette.line,
                width: 1.0,
                radius: radius.into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// The fill of a plain button: lighter under the pointer, and the accent while it is held down.
fn plain_fill(palette: Palette, target: DialogControl, view: &DialogView<'_>, pressed: Option<DialogControl>) -> Color {
    if pressed == Some(target) {
        palette.accent
    } else if view.hover == Some(target) {
        palette.hover
    } else {
        palette.button
    }
}

/// The dialog's width: [`WIDTH`], or wider when the buttons need it.
fn width_for(metrics: &Metrics, size: (f32, f32)) -> f32 {
    WIDTH.max(needs(metrics.layout, size) + 2.0 * PAD)
}

/// A picture before it is rendered: the widgets and the logical size they are laid out in.
struct DrawnDialog<'a> {
    element: Widget<'a>,
    width: f32,
    height: f32,
}

impl Iced {
    /// The consent dialog: who asks, what for, and Deny then Allow. Allow is dimmed and takes nothing until it is armed.
    fn consent<'a>(
        &mut self,
        screen: &'a ConsentScreen,
        view: &DialogView<'_>,
        palette: Palette,
        metrics: &Metrics,
    ) -> DrawnDialog<'a> {
        let armed = screen.armed(view.now);
        let focus = screen.focus();
        let pressed = screen.pressed();
        let size = metrics.button(["Deny", "Allow"]);
        let width = width_for(metrics, size);
        let placement = place(metrics.layout, width - 2.0 * PAD, size);
        let deny = button(
            "Deny",
            plain_fill(palette, DialogControl::Deny, view, pressed),
            palette.text,
            (focus == ConsentTarget::Deny).then_some(palette.accent),
            placement.first,
            metrics,
        );
        let (allow_fill, allow_text) = if armed {
            let fill = if pressed == Some(DialogControl::Allow) || view.hover == Some(DialogControl::Allow) {
                palette.hover
            } else {
                palette.accent
            };
            (
                fill,
                if fill == palette.accent {
                    palette.on_accent
                } else {
                    palette.text
                },
            )
        } else {
            (palette.button, palette.off)
        };
        let allow = button(
            "Allow",
            allow_fill,
            allow_text,
            (focus == ConsentTarget::Allow).then_some(palette.text),
            placement.second,
            metrics,
        );
        let rows = [metrics.row(28.0), metrics.row(22.0), metrics.row(56.0)];
        let content = column![
            line(
                "Allow access?".to_owned(),
                metrics.text(18.0, true),
                palette.text,
                rows[0],
                metrics
            ),
            line(
                clean(screen.requester()),
                metrics.text(13.0, false),
                palette.quiet,
                rows[1],
                metrics
            ),
            line(
                clean(screen.prompt()),
                metrics.text(BODY, false),
                palette.text,
                rows[2],
                metrics
            ),
            decisions(metrics.layout, deny, allow),
        ];
        let top = PAD + rows.iter().sum::<f32>();
        self.spots = vec![
            Spot::at(DialogControl::Deny, placement.first, top),
            Spot::at(DialogControl::Allow, placement.second, top),
        ];
        DrawnDialog {
            element: card(content, palette, metrics),
            width,
            height: top + placement.height + PAD,
        }
    }

    /// The passphrase dialog: the heading, who asks and why, the accounts to choose from, PAM's question with the entry, what
    /// the check said last, and Cancel then the button that sends.
    fn passphrase<'a>(
        &mut self,
        screen: &'a PassphraseScreen,
        view: &DialogView<'_>,
        palette: Palette,
        metrics: &Metrics,
    ) -> DrawnDialog<'a> {
        let passphrase = screen.passphrase();
        let pressed = screen.pressed();
        let failed = matches!(passphrase.state, PassphraseState::Failed(_));
        let submit_label = match (failed, passphrase.kind) {
            (true, _) => "Close",
            (false, PassphraseKind::Keyring) => "Unlock",
            (false, PassphraseKind::Authentication) => "Authenticate",
        };
        let size = metrics.button(["Cancel", submit_label]);
        let width = width_for(metrics, size);
        let room = width - 2.0 * PAD;
        let placement = place(metrics.layout, room, size);
        let heading = match (passphrase.title.as_str(), passphrase.kind) {
            ("", PassphraseKind::Keyring) => "Unlock keyring".to_owned(),
            ("", PassphraseKind::Authentication) => "Authentication required".to_owned(),
            (title, _) => clean(title),
        };
        let heading_row = metrics.row(28.0);
        let mut content = column![line(
            heading,
            metrics.text(18.0, true),
            palette.text,
            heading_row,
            metrics
        )];
        let mut top = PAD + heading_row;
        if !passphrase.message.is_empty() {
            let height = metrics.row(40.0);
            content = content.push(line(
                clean(&passphrase.message),
                metrics.text(BODY, false),
                palette.text,
                height,
                metrics,
            ));
            top += height;
        }
        let who = match (passphrase.requester.as_str(), passphrase.action.as_str()) {
            ("", "") => None,
            (requester, "") => Some(clean(requester)),
            ("", action) => Some(clean(action)),
            (requester, action) => Some(clean(&format!("{requester} ({action})"))),
        };
        if let Some(who) = who {
            let height = metrics.row(20.0);
            content = content.push(line(who, metrics.text(12.0, false), palette.quiet, height, metrics));
            top += height;
        }
        let mut spots = Vec::new();
        if passphrase.accounts.len() > 1 {
            let height = metrics.row(ACCOUNT);
            let radius = metrics.radius(6.0);
            for (index, account) in passphrase.accounts.iter().enumerate() {
                let chosen = index == passphrase.account;
                let fill = if chosen {
                    palette.button
                } else if view.hover == Some(DialogControl::Account(index)) {
                    palette.hover
                } else {
                    palette.card
                };
                let mark = if chosen { "●" } else { "○" };
                content = content.push(
                    container(
                        text(format!("{mark}  {}", clean(account)))
                            .size(metrics.text(BODY, false))
                            .color(palette.text)
                            .font(metrics.font),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(height))
                    .align_y(Vertical::Center)
                    .padding([0, 8])
                    .clip(true)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(fill)),
                        border: Border {
                            radius: radius.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    }),
                );
                spots.push(Spot::at(DialogControl::Account(index), (0.0, 0.0, room, height), top));
                top += height;
            }
        }
        let (question, shown, entry_color) = match &passphrase.state {
            PassphraseState::Asking { prompt, .. } => {
                let shown = screen
                    .echoed()
                    .map_or_else(|| "●".repeat(screen.typed_len().min(64)), clean);
                let question = if prompt.trim().is_empty() {
                    "Passphrase".to_owned()
                } else {
                    clean(prompt.trim())
                };
                (question, shown, palette.text)
            }
            PassphraseState::Waiting => ("Checking…".to_owned(), String::new(), palette.quiet),
            PassphraseState::Failed(_) => (String::new(), String::new(), palette.quiet),
        };
        if !failed {
            let (question_row, entry_row) = (metrics.row(24.0), metrics.row(34.0));
            let radius = metrics.radius(6.0);
            content = content.push(line(
                question,
                metrics.text(13.0, false),
                palette.quiet,
                question_row,
                metrics,
            ));
            content = content.push(
                container(
                    text(shown)
                        .size(metrics.text(15.0, false))
                        .color(entry_color)
                        .font(metrics.font),
                )
                .width(Length::Fill)
                .height(Length::Fixed(entry_row))
                .align_y(Vertical::Center)
                .padding([0, 10])
                .clip(true)
                .style(move |_| container::Style {
                    background: Some(Background::Color(palette.entry)),
                    border: Border {
                        color: palette.accent,
                        width: 1.0,
                        radius: radius.into(),
                    },
                    ..container::Style::default()
                }),
            );
            top += question_row + entry_row;
        }
        let (notice, notice_color) = match (&passphrase.state, &passphrase.notice) {
            (PassphraseState::Failed(reason), _) => (clean(reason), palette.error),
            (_, Some(notice)) => (
                clean(&notice.text),
                if notice.error { palette.error } else { palette.quiet },
            ),
            (_, None) => (String::new(), palette.quiet),
        };
        let notice_row = metrics.row(30.0);
        content = content.push(line(
            notice,
            metrics.text(13.0, false),
            notice_color,
            notice_row,
            metrics,
        ));
        top += notice_row;
        let can_send = failed || (passphrase.asking() && screen.typed_len() > 0);
        let (submit_fill, submit_text) = if can_send {
            (palette.accent, palette.on_accent)
        } else {
            (palette.button, palette.off)
        };
        let cancel = button(
            "Cancel",
            plain_fill(palette, DialogControl::Cancel, view, pressed),
            palette.text,
            None,
            placement.first,
            metrics,
        );
        let submit = button(submit_label, submit_fill, submit_text, None, placement.second, metrics);
        content = content.push(decisions(metrics.layout, cancel, submit));
        spots.push(Spot::at(DialogControl::Cancel, placement.first, top));
        spots.push(Spot::at(DialogControl::Submit, placement.second, top));
        self.spots = spots;
        DrawnDialog {
            element: card(content, palette, metrics),
            width,
            height: top + placement.height + PAD,
        }
    }
}

/// The scale a dialog of `width` by `height` points is drawn at: the style's, lowered only as far as `bounds` needs for the
/// whole dialog to fit, so no button is ever cut off.
fn fitted_scale(style: f32, (width, height): (f32, f32), bounds: (usize, usize)) -> f32 {
    let room = |bound: usize, logical: f32| bound.max(1) as f32 / logical;
    style.min(room(bounds.0, width)).min(room(bounds.1, height))
}

impl Painter for Iced {
    fn paint(&mut self, view: &DialogView<'_>, look: &DialogLook) -> DialogFrame {
        let fallback = self
            .fallback
            .lock()
            .map_or_else(|poisoned| *poisoned.into_inner(), |held| *held);
        let palette = Palette::of(look, fallback);
        let metrics = Metrics::of(&look.style, fallback);
        let drawn = match view.screen {
            DialogScreen::Consent(screen) => self.consent(screen, view, palette, &metrics),
            DialogScreen::Passphrase(screen) => self.passphrase(screen, view, palette, &metrics),
        };
        let (width, height) = (drawn.width, drawn.height);
        let scale = fitted_scale(look.style.scale(), (width, height), look.bounds);
        let fit = |logical: f32, bound: usize| ((logical * scale).floor() as usize).clamp(1, bound.max(1));
        let (pixel_width, pixel_height) = (fit(width, look.bounds.0), fit(height, look.bounds.1));
        let rows = RENDERER.with(|cell| {
            let mut slot = cell.borrow_mut();
            let renderer = slot.get_or_insert_with(|| {
                load_fonts();
                Renderer::new(PROPORTIONAL, iced_core::Pixels(BODY))
            });
            let mut ui = UserInterface::build(drawn.element, Size::new(width, height), Cache::default(), renderer);
            ui.draw(
                renderer,
                &Theme::Dark,
                &Style {
                    text_color: palette.text,
                },
                mouse::Cursor::Unavailable,
            );
            // The widget state owns the laid-out text and the renderer holds it only weakly, so it must outlive the screenshot:
            // dropped before it, every line of text would be left out of the picture.
            let cache = ui.into_cache();
            let rows = renderer.screenshot(Size::new(pixel_width as u32, pixel_height as u32), scale, palette.card);
            drop(cache);
            rows
        });
        // The buttons' places, in the frame's pixels.
        for spot in &mut self.spots {
            spot.x *= scale;
            spot.y *= scale;
            spot.width *= scale;
            spot.height *= scale;
        }
        DialogFrame::from_rgba(pixel_width, pixel_height, rows)
            .unwrap_or_else(|| DialogFrame::filled(pixel_width, pixel_height, [0x24, 0x24, 0x24, 0xff]))
    }

    fn target(&self, x: f32, y: f32) -> Option<DialogControl> {
        self.spots
            .iter()
            .find(|spot| spot.contains(x, y))
            .map(|spot| spot.target)
    }
}

#[cfg(test)]
mod tests {
    use gnoblin_dialog_api::queue::{DialogLook, DialogView, Painter};
    use gnoblin_dialog_api::screens::{DialogControl, DialogScreen};
    use gnoblin_dialog_api::style::{
        BUTTON_MIN_HEIGHT, BUTTON_MIN_WIDTH, ButtonLayout, DialogScheme, DialogStyle, MIN_CONTROL_CONTRAST,
        MIN_TEXT_CONTRAST, StyleRequest, contrast_ratio,
    };
    use gnoblin_portal_core::model::{ARM_DELAY_MS, Consent, Dialog, Passphrase, PassphraseKind, PassphraseState};
    use gnoblin_types::Tick;

    use super::{Fallback, Iced, Metrics, PAD, Palette, Spot, WIDTH};

    fn look() -> DialogLook {
        DialogLook {
            bounds: (1280, 800),
            ..DialogLook::default()
        }
    }

    fn styled(style: DialogStyle) -> DialogLook {
        DialogLook { style, ..look() }
    }

    fn consent() -> DialogScreen {
        DialogScreen::new(Dialog::Consent(Consent::open(
            "org.example.App",
            "Share the screen?",
            Tick::ZERO,
        )))
        .expect("a screen")
    }

    fn view(screen: &DialogScreen) -> DialogView<'_> {
        DialogView {
            screen,
            now: Tick::ZERO,
            hover: None,
        }
    }

    fn spot(painter: &Iced, target: DialogControl) -> Spot {
        *painter
            .spots
            .iter()
            .find(|spot| spot.target == target)
            .expect("the button is drawn")
    }

    fn rgb(color: iced_core::Color) -> [u8; 3] {
        let [red, green, blue, _] = color.into_rgba8();
        [red, green, blue]
    }

    #[test]
    fn a_consent_dialog_is_drawn_and_its_buttons_are_where_a_pointer_finds_them() {
        let screen = consent();
        let mut painter = Iced::default();
        let frame = painter.paint(&view(&screen), &look());
        assert_eq!(frame.width(), WIDTH as usize);
        let deny = spot(&painter, DialogControl::Deny);
        let allow = spot(&painter, DialogControl::Allow);
        let middle = deny.y + deny.height / 2.0;
        assert_eq!(painter.target(deny.x + 4.0, middle), Some(DialogControl::Deny));
        assert_eq!(
            painter.target(allow.x + allow.width - 4.0, middle),
            Some(DialogControl::Allow)
        );
        assert_eq!(painter.target(2.0, 2.0), None);
        assert!(
            frame
                .bytes()
                .chunks(4)
                .any(|pixel| pixel != frame.bytes().get(..4).unwrap_or_default()),
            "something is drawn"
        );
    }

    /// `dialogs.style.button-layout` places Deny and Allow as `docs/guides/dialogs.md` says: `start` side by side at the start
    /// of the row, `end` at its end, `stretch` each taking half the row, `stacked` one above the other. In every layout Deny
    /// is first, is never smaller than Allow and keeps the size floor, and a click finds each button where it is drawn.
    #[test]
    fn the_button_layout_places_deny_and_allow() {
        let screen = consent();
        for layout in [
            ButtonLayout::Start,
            ButtonLayout::End,
            ButtonLayout::Stretch,
            ButtonLayout::Stacked,
        ] {
            for (font_size, scale) in [(None, None), (Some(12), Some(1.0)), (Some(30), Some(2.0))] {
                let style = StyleRequest {
                    font_size,
                    scale,
                    button_layout: Some(layout),
                    ..StyleRequest::default()
                }
                .clamp();
                let mut painter = Iced::default();
                // An output large enough that the scale is drawn as asked.
                let frame = painter.paint(
                    &view(&screen),
                    &DialogLook {
                        bounds: (4000, 4000),
                        ..styled(style)
                    },
                );
                let scale = style.scale();
                let what = format!("{layout:?} {font_size:?} {scale}");
                let (deny, allow) = (
                    spot(&painter, DialogControl::Deny),
                    spot(&painter, DialogControl::Allow),
                );
                assert!(deny.width + 0.5 >= BUTTON_MIN_WIDTH * scale, "{what}: Deny is {deny:?}");
                assert!(
                    deny.height + 0.5 >= BUTTON_MIN_HEIGHT * scale,
                    "{what}: Deny is {deny:?}"
                );
                assert!(deny.width + 0.5 >= allow.width, "{what}: Deny narrower than Allow");
                assert!(deny.height + 0.5 >= allow.height, "{what}: Deny shorter than Allow");
                let (left, right) = (PAD * scale, frame.width() as f32 - PAD * scale);
                match layout {
                    ButtonLayout::Start => {
                        assert!((deny.x - left).abs() < 1.0, "{what}: Deny starts the row");
                        assert!(deny.x + deny.width <= allow.x, "{what}: Deny is before Allow");
                        assert!(allow.x + allow.width < right - 1.0, "{what}: the row ends empty");
                    }
                    ButtonLayout::End => {
                        assert!(deny.x > left + 1.0, "{what}: the row starts empty");
                        assert!(deny.x + deny.width <= allow.x, "{what}: Deny is before Allow");
                        assert!(
                            (allow.x + allow.width - right).abs() < 1.0,
                            "{what}: Allow ends the row"
                        );
                    }
                    ButtonLayout::Stretch => {
                        assert!((deny.x - left).abs() < 1.0, "{what}: Deny starts the row");
                        assert!(
                            (allow.x + allow.width - right).abs() < 1.0,
                            "{what}: Allow ends the row"
                        );
                        assert!((deny.width - allow.width).abs() < 0.5, "{what}: each takes half");
                    }
                    ButtonLayout::Stacked => {
                        assert!(deny.y + deny.height <= allow.y, "{what}: Deny is above Allow");
                        assert!((deny.x - left).abs() < 1.0 && (allow.x - left).abs() < 1.0, "{what}");
                        assert!((deny.x + deny.width - right).abs() < 1.0, "{what}: the full row");
                    }
                }
                for (button, target) in [(deny, DialogControl::Deny), (allow, DialogControl::Allow)] {
                    let (x, y) = (button.x + button.width / 2.0, button.y + button.height / 2.0);
                    assert_eq!(painter.target(x, y), Some(target), "{what}");
                    assert!(y < frame.height() as f32, "{what}: {target:?} is inside the picture");
                }
            }
        }
    }

    #[test]
    fn the_passphrase_buttons_follow_the_layout_too() {
        let screen = DialogScreen::new(Dialog::Passphrase(Passphrase::keyring(
            "Unlock",
            "The login keyring",
            "org.example.App",
        )))
        .expect("a screen");
        let style = StyleRequest {
            button_layout: Some(ButtonLayout::Stacked),
            ..StyleRequest::default()
        }
        .clamp();
        let mut painter = Iced::default();
        painter.paint(&view(&screen), &styled(style));
        let (cancel, submit) = (
            spot(&painter, DialogControl::Cancel),
            spot(&painter, DialogControl::Submit),
        );
        assert!(cancel.y + cancel.height <= submit.y, "Cancel is above Unlock");
        assert!((cancel.width - submit.width).abs() < 0.5);
    }

    #[test]
    fn the_text_is_drawn_in_the_face_the_style_asks_for() {
        let short = DialogScreen::new(Dialog::Consent(Consent::open("a", "a", Tick::ZERO))).expect("a screen");
        let long = DialogScreen::new(Dialog::Consent(Consent::open(
            "a",
            "Share the whole screen?",
            Tick::ZERO,
        )))
        .expect("a screen");
        let drawn = Iced::default().paint(&view(&long), &look());
        assert_ne!(
            Iced::default().paint(&view(&short), &look()).bytes(),
            drawn.bytes(),
            "the prompt is in the picture"
        );
        let monospace = StyleRequest {
            font_family: Some("monospace".to_owned()),
            ..StyleRequest::default()
        }
        .clamp();
        assert_ne!(
            Iced::default().paint(&view(&long), &styled(monospace)).bytes(),
            drawn.bytes(),
            "the monospace face draws other glyphs"
        );
    }

    #[test]
    fn a_larger_font_makes_taller_buttons() {
        let screen = consent();
        let height_at = |size: i64| {
            let style = StyleRequest {
                font_size: Some(size),
                ..StyleRequest::default()
            }
            .clamp();
            let mut painter = Iced::default();
            painter.paint(&view(&screen), &styled(style));
            spot(&painter, DialogControl::Deny).height
        };
        assert!(height_at(32) > height_at(12));
        assert!(
            height_at(1) + 0.5 >= BUTTON_MIN_HEIGHT,
            "a font below the floor is raised to it"
        );
    }

    #[test]
    fn radius_font_and_accent_reach_the_picture() {
        let screen = consent();
        let stock = Iced::default().paint(&view(&screen), &look());
        for request in [
            StyleRequest {
                radius: Some(20),
                ..StyleRequest::default()
            },
            StyleRequest {
                font_family: Some("monospace".to_owned()),
                ..StyleRequest::default()
            },
            StyleRequest {
                font_size: Some(20),
                ..StyleRequest::default()
            },
        ] {
            let frame = Iced::default().paint(&view(&screen), &styled(request.clamp()));
            assert_ne!(frame.bytes(), stock.bytes(), "{request:?} changes nothing");
        }
        // The accent: Deny holds the focus, outlined in the accent.
        let green = StyleRequest {
            accent: Some([0x26, 0xa2, 0x69]),
            ..StyleRequest::default()
        };
        let palette = Palette::of(&styled(green.clamp()), Fallback::default());
        assert_eq!(
            rgb(palette.accent),
            [0x26, 0xa2, 0x69],
            "an accent that stands out is drawn as asked"
        );
        // Allow, armed, is filled with the accent.
        let armed = DialogView {
            now: Tick::new(ARM_DELAY_MS),
            ..view(&screen)
        };
        let frame = Iced::default().paint(&armed, &styled(green.clamp()));
        assert!(
            frame.bytes().chunks(4).any(|pixel| pixel[..3] == [0x26, 0xa2, 0x69]),
            "the accent is drawn"
        );
    }

    #[test]
    fn the_palettes_keep_text_legible_and_correct_a_low_contrast_accent() {
        for scheme in [DialogScheme::Dark, DialogScheme::Light] {
            for accent in [
                None,
                Some([0x24, 0x24, 0x24]),
                Some([0xfa, 0xfa, 0xfa]),
                Some([0xff, 0xff, 0x00]),
            ] {
                let style = StyleRequest {
                    accent,
                    ..StyleRequest::default()
                }
                .clamp();
                let palette = Palette::of(
                    &DialogLook {
                        scheme,
                        style,
                        bounds: (1, 1),
                    },
                    Fallback::default(),
                );
                let card = rgb(palette.card);
                for text in [palette.text, palette.quiet, palette.error] {
                    assert!(contrast_ratio(rgb(text), card) >= MIN_TEXT_CONTRAST, "{scheme:?}");
                }
                assert!(contrast_ratio(rgb(palette.text), rgb(palette.button)) >= MIN_TEXT_CONTRAST);
                assert!(contrast_ratio(rgb(palette.text), rgb(palette.hover)) >= MIN_TEXT_CONTRAST);
                assert!(
                    contrast_ratio(rgb(palette.accent), card) >= MIN_CONTROL_CONTRAST,
                    "{scheme:?} {accent:?}"
                );
                assert!(contrast_ratio(rgb(palette.on_accent), rgb(palette.accent)) >= MIN_TEXT_CONTRAST);
            }
        }
    }

    #[test]
    fn a_passphrase_dialog_offers_its_accounts_and_never_draws_the_password() {
        let passphrase = Passphrase {
            kind: PassphraseKind::Authentication,
            title: String::new(),
            message: "Install updates?".to_owned(),
            requester: "pkexec".to_owned(),
            action: "org.example.install".to_owned(),
            accounts: vec!["alice".to_owned(), "root".to_owned()],
            account: 0,
            state: PassphraseState::Asking {
                prompt: "Password:".to_owned(),
                echo: false,
            },
            notice: None,
        };
        let screen = DialogScreen::new(Dialog::Passphrase(passphrase)).expect("a screen");
        let mut painter = Iced::default();
        let frame = painter.paint(&view(&screen), &look());
        let found: Vec<DialogControl> = (0..frame.height())
            .filter_map(|y| painter.target(PAD + 4.0, y as f32))
            .collect();
        assert!(found.contains(&DialogControl::Account(0)) && found.contains(&DialogControl::Account(1)));
        assert!(found.contains(&DialogControl::Cancel));
        let submit = spot(&painter, DialogControl::Submit);
        assert_eq!(
            painter.target(submit.x + submit.width - 4.0, submit.y + submit.height / 2.0),
            Some(DialogControl::Submit)
        );
    }

    #[test]
    fn a_scale_the_output_cannot_hold_is_lowered_until_the_whole_dialog_fits() {
        let screen = consent();
        let style = StyleRequest {
            scale: Some(3.0),
            ..StyleRequest::default()
        }
        .clamp();
        let mut painter = Iced::default();
        let frame = painter.paint(
            &view(&screen),
            &DialogLook {
                bounds: (480, 120),
                ..styled(style)
            },
        );
        assert!(frame.width() <= 480 && frame.height() <= 120);
        let allow = spot(&painter, DialogControl::Allow);
        assert!(
            allow.x + allow.width <= frame.width() as f32 + 0.5
                && allow.y + allow.height <= frame.height() as f32 + 0.5,
            "Allow is not cut off: {allow:?} in {}x{}",
            frame.width(),
            frame.height()
        );
    }

    #[test]
    fn the_appearance_fills_what_the_dialog_style_leaves_unset() {
        let fallback = Fallback::of("#26a269", 40.0);
        assert_eq!(
            fallback,
            Fallback {
                accent: Some([0x26, 0xa2, 0x69]),
                radius: Some(24.0)
            },
            "the radius is at most the dialog's"
        );
        assert_eq!(Fallback::of("", -1.0), Fallback::default());
        let palette = Palette::of(&look(), fallback);
        assert_eq!(
            rgb(palette.accent),
            [0x26, 0xa2, 0x69],
            "an unset style takes the appearance's accent"
        );
        assert_eq!(Metrics::of(&look().style, fallback).radius(8.0), 24.0);
        assert_eq!(Metrics::of(&look().style, Fallback::default()).radius(8.0), 8.0);
        let styled_look = styled(
            StyleRequest {
                accent: Some([0xf6, 0xd3, 0x2d]),
                radius: Some(4),
                ..StyleRequest::default()
            }
            .clamp(),
        );
        let palette = Palette::of(&styled_look, fallback);
        assert_eq!(rgb(palette.accent), [0xf6, 0xd3, 0x2d], "the dialog style wins");
        assert_eq!(Metrics::of(&styled_look.style, fallback).radius(8.0), 4.0);
        let screen = consent();
        let stock = Iced::default().paint(&view(&screen), &look());
        let followed =
            Iced::following(std::sync::Arc::new(std::sync::Mutex::new(fallback))).paint(&view(&screen), &look());
        assert_ne!(stock.bytes(), followed.bytes(), "the painter follows the appearance");
    }
}
