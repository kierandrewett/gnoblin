//! Bundled plugin `launcher`: Super+space opens an entry over the windows; Return starts an installed application or a command.
//!
//! What is typed is searched among the installed applications, the desktop entries of `XDG_DATA_HOME` and `XDG_DATA_DIRS`, by
//! name, generic name and keywords. The matches are listed under the entry; Up and Down move the highlight and Return starts
//! the highlighted application. A text that matches no application is a command: it is split into words the way a shell splits
//! a line (quotes and backslashes, nothing expanded) and started as a program with those arguments. A blank text runs nothing.
//! Escape closes the entry without running anything. The keyboard goes back to whatever had it when the entry opened. Pressed
//! while the entry is open, Super+space gives the entry the keyboard again.
//!
//! Gnoblin draws no UI: the plugin renders the entry and the list with iced (the tiny-skia renderer, on the CPU) into a `buffer`
//! node, whose `label` is the text typed so far.
//!
//! To learn from: a text entry that takes the keyboard and gives it back, drawn into a `buffer` node, opened by a seat binding.
//!
//! Turn it off with `launcher false` in `config.kdl`.

mod apps;
mod picture;

use std::cell::RefCell;
use std::rc::Rc;

use gnoblin::tree::{Node, NodeEvent, NodeId};
use gnoblin::{Gnoblin, Host, SpawnOptions, Subscription};
use iced_core::alignment::Vertical;
use iced_core::{Background, Border, Color, Element, Length, Padding, Theme};
use iced_renderer::Renderer;
use iced_widget::{Column, Row, container, text};

use apps::{App, DataDirs, Programs};
use picture::Painter;

/// The key that opens the launcher.
const OPEN_KEY: &str = "Super+space";

const WIDTH: f64 = 600.0;
/// The height of the entry, without its list.
const HEIGHT: f64 = 48.0;
/// The distance from the top of the screen to the entry.
const TOP: f64 = 200.0;
/// The height of one matching application's row.
const ROW: f64 = 36.0;
/// The space around the list of matches, left, right and below.
const LIST_PADDING: f64 = 8.0;
/// The most matches the list shows.
const MAX_ROWS: usize = 8;

const FILL: Color = Color::from_rgb8(0x31, 0x32, 0x44);
const TEXT: Color = Color::from_rgb8(0xcd, 0xd6, 0xf4);
const HINT: Color = Color::from_rgb8(0x6c, 0x70, 0x86);
/// The row Return starts.
const SELECTED: Color = Color::from_rgb8(0x45, 0x47, 0x5a);
/// The corner radius while `appearance.radius` sets none.
const RADIUS: f64 = 12.0;

/// The `appearance` object's accent (none while it sets none: the entry has no ring) and corner radius (else [`RADIUS`]).
#[derive(Clone, Copy)]
struct Look {
    accent: Option<Color>,
    radius: f64,
}

impl Look {
    fn of(g: &Gnoblin) -> Look {
        let appearance = g.appearance().ok();
        let accent = appearance
            .as_ref()
            .and_then(|appearance| appearance.accent_colour().ok())
            .and_then(|colour| hex(&colour));
        let radius = appearance
            .and_then(|appearance| appearance.corner_radius().ok())
            .filter(|radius| *radius >= 0.0)
            .unwrap_or(RADIUS);
        Look { accent, radius }
    }
}

/// The colour `#rrggbb` spells, as `accent_colour` writes it.
fn hex(text: &str) -> Option<Color> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
    Some(Color::from_rgb8(red, green, blue))
}

/// What is typed, the installed applications it is matched against, the ones that match and the one Return starts.
struct Query {
    typed: String,
    apps: Vec<App>,
    /// The best matches of `typed`, at most [`MAX_ROWS`].
    matches: Vec<App>,
    /// The index in `matches` of the highlighted one.
    selected: usize,
}

impl Query {
    fn new(apps: Vec<App>) -> Query {
        Query {
            typed: String::new(),
            apps,
            matches: Vec::new(),
            selected: 0,
        }
    }

    /// Changes the typed text, searches it again and highlights the best match.
    fn edit(&mut self, change: impl FnOnce(&mut String)) {
        change(&mut self.typed);
        self.matches = apps::search(&self.apps, &self.typed)
            .into_iter()
            .take(MAX_ROWS)
            .cloned()
            .collect();
        self.selected = 0;
    }

    /// Highlights the next match (`down`) or the one before; at an end it stays.
    fn step(&mut self, down: bool) {
        self.selected = if down {
            (self.selected + 1).min(self.matches.len().saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
    }

    /// The highlighted match, none while nothing matches.
    fn chosen(&self) -> Option<&App> {
        self.matches.get(self.selected)
    }
}

/// The open command entry.
struct CommandEntry {
    node: Node,
    query: Query,
    before: Option<Node>,
    listening: Option<Subscription>,
}

/// What the plugin keeps.
struct Launcher {
    g: Gnoblin,
    painter: Painter,
    open: Option<CommandEntry>,
}

type Shared = Rc<RefCell<Launcher>>;

#[gnoblin::main]
fn main(g: &Gnoblin) -> gnoblin::Result<()> {
    let shared: Shared = Rc::new(RefCell::new(Launcher {
        g: g.clone(),
        painter: Painter::new(),
        open: None,
    }));
    g.input()?.primary()?.bind_with(
        OPEN_KEY,
        Some(move |g: &Gnoblin, _event| {
            open(&shared, g.host())?;
            Ok(true)
        }),
        None,
    )?;
    Ok(())
}

/// The tree's seat.
fn seat(host: &Host) -> Option<Node> {
    host.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|node| node.class_name().is_ok_and(|class| class == "seat"))
}

/// Opens the entry in the middle of the first output's width and gives it the keyboard; an open one gets the keyboard again.
fn open(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let open = shared.borrow().open.as_ref().map(|entry| entry.node.clone());
    if let Some(node) = open {
        if let Some(seat) = seat(host) {
            seat.set("focus", node.id())?;
        }
        return Ok(());
    }
    let (sx, sy, sw) = host
        .outputs()?
        .into_iter()
        .next()
        .and_then(|output| {
            Some((
                output.get_f64("x").ok()?,
                output.get_f64("y").ok()?,
                output.get_f64("width").ok()?,
            ))
        })
        .unwrap_or((0.0, 0.0, 1200.0));
    let node = host.create_node("buffer")?;
    node.set("name", "launcher")?;
    node.set("label", "")?;
    node.set("x", sx + (sw / 2.0).floor() - WIDTH / 2.0)?;
    node.set("y", sy + TOP)?;
    node.set("width", WIDTH)?;
    node.set("height", HEIGHT)?;
    host.insert_on_top(&node)?;
    let listening = {
        let shared = Rc::clone(shared);
        host.on_node_event(&node, move |host, event| on_key(&shared, host, event))?
    };
    let before = seat(host).and_then(|seat| seat.get_node("focus").ok().flatten());
    shared.borrow_mut().open = Some(CommandEntry {
        node: node.clone(),
        query: Query::new(apps::installed(&DataDirs::from_env(), &Programs::from_env())),
        before,
        listening: Some(listening),
    });
    draw(shared)?;
    if let Some(seat) = seat(host) {
        seat.set("focus", node.id())?;
    }
    Ok(())
}

/// Draws the entry with what was typed, the caret and the applications it matches, and sizes the node to them.
fn draw(shared: &Shared) -> gnoblin::Result<()> {
    let mut launcher = shared.borrow_mut();
    let launcher = &mut *launcher;
    let Some(entry) = launcher.open.as_ref() else {
        return Ok(());
    };
    let scale = entry.node.get_f64("buffer_scale").unwrap_or(1.0).max(1.0);
    let look = Look::of(&launcher.g);
    let height = HEIGHT + list_height(entry.query.matches.len());
    entry.node.set("label", entry.query.typed.as_str())?;
    entry.node.set("corner_radius", look.radius)?;
    entry.node.set("height", height)?;
    launcher
        .painter
        .paint(&entry.node, view(&entry.query, look), WIDTH, height, scale)
}

/// The height of the list of `rows` matches: none while there are none.
fn list_height(rows: usize) -> f64 {
    if rows == 0 {
        0.0
    } else {
        rows as f64 * ROW + LIST_PADDING
    }
}

/// The entry: the typed text with a caret, or a hint while it is empty, and under it a row for each application it matches, the one
/// Return starts highlighted; with an accent, a ring of it around all of it.
fn view(query: &Query, look: Look) -> Element<'static, (), Theme, Renderer> {
    let typed = &query.typed;
    let shown = if typed.is_empty() {
        text("Search applications or run a command\u{2026}")
            .size(18)
            .color(HINT)
    } else {
        text(format!("{typed}\u{258f}")).size(18).color(TEXT)
    };
    let entry = container(shown)
        .padding([0, 16])
        .width(Length::Fill)
        .height(Length::Fixed(HEIGHT as f32))
        .align_y(Vertical::Center);
    let mut rows = Column::new().padding(Padding {
        top: 0.0,
        right: LIST_PADDING as f32,
        bottom: LIST_PADDING as f32,
        left: LIST_PADDING as f32,
    });
    for (at, app) in query.matches.iter().enumerate() {
        rows = rows.push(match_row(app, at == query.selected));
    }
    container(Column::new().push(entry).push(rows))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(FILL)),
            border: Border {
                color: look.accent.unwrap_or(Color::TRANSPARENT),
                width: if look.accent.is_some() { 2.0 } else { 0.0 },
                radius: (look.radius as f32).into(),
            },
            ..container::Style::default()
        })
        .into()
}

/// The row of one match: its name, and its generic name (what kind of program it is) beside it.
fn match_row(app: &App, selected: bool) -> Element<'static, (), Theme, Renderer> {
    let mut label = Row::new()
        .spacing(10)
        .align_y(Vertical::Center)
        .push(text(app.name.clone()).size(16).color(TEXT));
    if let Some(generic) = &app.generic_name {
        label = label.push(text(generic.clone()).size(14).color(HINT));
    }
    container(label)
        .padding([0, 12])
        .width(Length::Fill)
        .height(Length::Fixed(ROW as f32))
        .align_y(Vertical::Center)
        .style(move |_| container::Style {
            background: selected.then_some(Background::Color(SELECTED)),
            border: Border {
                radius: 8.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// A key while the entry has the keyboard.
fn on_key(shared: &Shared, host: &Host, event: &NodeEvent) -> gnoblin::Result<()> {
    if event.kind != "key" || !event.pressed {
        return Ok(());
    }
    match event.key.as_str() {
        "Escape" => {
            close(shared, host);
            Ok(())
        }
        "Return" | "KP_Enter" => submit(shared, host),
        "BackSpace" => {
            if let Some(entry) = shared.borrow_mut().open.as_mut() {
                entry.query.edit(|typed| {
                    typed.pop();
                });
            }
            draw(shared)
        }
        "Down" | "Up" => {
            if let Some(entry) = shared.borrow_mut().open.as_mut() {
                entry.query.step(event.key == "Down");
            }
            draw(shared)
        }
        _ => {
            let typed: String = event.text.chars().filter(|c| !c.is_control()).collect();
            if typed.is_empty() {
                return Ok(());
            }
            if let Some(entry) = shared.borrow_mut().open.as_mut() {
                entry.query.edit(|text| text.push_str(&typed));
            }
            draw(shared)
        }
    }
}

/// What Return starts.
enum Start {
    /// The highlighted application.
    App(App),
    /// The typed text, in words.
    Command(Vec<String>),
}

/// The words of a typed command, split the way a shell splits a line: single and double quotes group words, and a backslash
/// escapes the next character. No shell runs, and nothing expands: `$HOME`, `~` and `*` stay as typed. A word that starts with `#`
/// ends the command, as in a shell. None where a quote is never closed or a backslash ends the text.
fn words(typed: &str) -> Option<Vec<String>> {
    shlex::split(typed)
}

/// Return: the highlighted application starts; with no match, the typed text is started as a program with its arguments. A blank
/// text starts nothing. The entry closes, except on a text whose quote is never closed, which stays to be fixed. A program that
/// cannot be started is logged.
fn submit(shared: &Shared, host: &Host) -> gnoblin::Result<()> {
    let (g, typed, chosen) = {
        let launcher = shared.borrow();
        let Some(entry) = launcher.open.as_ref() else {
            return Ok(());
        };
        (
            launcher.g.clone(),
            entry.query.typed.clone(),
            entry.query.chosen().cloned(),
        )
    };
    let start = match chosen {
        Some(app) => Some(Start::App(app)),
        None => match words(&typed) {
            Some(argv) if !argv.is_empty() => Some(Start::Command(argv)),
            Some(_) => None,
            None => {
                g.log(&format!(
                    "launcher: {typed} is not a command: a quote or a backslash is left open"
                ));
                return Ok(());
            }
        },
    };
    let started = match &start {
        Some(Start::App(app)) => g
            .spawn_with(
                app.argv(),
                &SpawnOptions {
                    cwd: app.working_dir().map(str::to_owned),
                    ..SpawnOptions::default()
                },
            )
            .map(drop),
        Some(Start::Command(argv)) => g.spawn(argv).map(drop),
        None => Ok(()),
    };
    if let Err(error) = started {
        let what = match &start {
            Some(Start::App(app)) => app.name.clone(),
            _ => typed,
        };
        g.log(&format!("launcher: {what} could not be started: {error}"));
    }
    close(shared, host);
    Ok(())
}

/// Closes the entry and gives the keyboard back to what had it, unless something else took it meanwhile.
fn close(shared: &Shared, host: &Host) {
    let Some(entry) = shared.borrow_mut().open.take() else {
        return;
    };
    if let Some(listening) = entry.listening {
        let _ = listening.unsubscribe();
    }
    let seat = seat(host);
    let had_keyboard = seat
        .as_ref()
        .and_then(|seat| seat.get_node("focus").ok().flatten())
        .is_some_and(|focus| focus.id() == entry.node.id());
    let _ = entry.node.destroy();
    if had_keyboard && let Some(seat) = seat {
        // The node that had the keyboard gets it back; one that went leaves it with nobody (the nil node).
        let back = entry.before.filter(Node::is_alive).map_or(NodeId(0), |node| node.id());
        let _ = seat.set("focus", back);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words_of(typed: &str) -> Vec<String> {
        words(typed).expect("a text whose quotes close")
    }

    #[test]
    fn a_command_with_flags_is_split_at_its_spaces() {
        assert_eq!(words_of("firefox --new-window"), ["firefox", "--new-window"]);
        assert_eq!(words_of("  foot   -e  htop "), ["foot", "-e", "htop"]);
        assert_eq!(
            words_of("firefox https://example.org/#top"),
            ["firefox", "https://example.org/#top"]
        );
        assert!(words_of("   ").is_empty());
    }

    #[test]
    fn quotes_and_backslashes_group_words_and_nothing_expands() {
        assert_eq!(
            words_of(r#"notify-send "two words" 'single $HOME' plain\ space"#),
            ["notify-send", "two words", "single $HOME", "plain space"]
        );
        assert_eq!(words_of(r#"echo "say \"hi\"" a\\b"#), ["echo", r#"say "hi""#, r"a\b"]);
        assert_eq!(words_of("ls ~ *.txt $HOME"), ["ls", "~", "*.txt", "$HOME"]);
        assert_eq!(words_of(r#"run "" end"#), ["run", "", "end"]);
        assert_eq!(words_of("pre\"fix ed\"post"), ["prefix edpost"]);
    }

    #[test]
    fn a_quote_that_is_never_closed_is_no_command() {
        assert_eq!(words("firefox \"unclosed"), None);
        assert_eq!(words("firefox 'unclosed"), None);
        assert_eq!(words("firefox trailing\\"), None);
    }

    fn app(name: &str) -> App {
        apps::test_app(name)
    }

    fn query(names: &[&str]) -> Query {
        Query::new(names.iter().map(|name| app(name)).collect())
    }

    #[test]
    fn typing_lists_the_matches_with_the_best_one_highlighted_and_up_and_down_move_the_highlight() {
        let mut query = query(&["Terminal", "Text Editor", "Files", "Texture Paint"]);
        assert!(query.chosen().is_none(), "nothing is typed");
        query.edit(|typed| typed.push_str("te"));
        let names: Vec<_> = query.matches.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Terminal", "Text Editor", "Texture Paint"]);
        assert_eq!(query.chosen().map(|app| app.name.as_str()), Some("Terminal"));
        query.step(true);
        query.step(true);
        query.step(true);
        assert_eq!(
            query.chosen().map(|app| app.name.as_str()),
            Some("Texture Paint"),
            "stays at the end"
        );
        query.step(false);
        assert_eq!(query.chosen().map(|app| app.name.as_str()), Some("Text Editor"));
        // A new letter searches again and highlights the best match.
        query.edit(|typed| typed.push('x'));
        assert_eq!(query.chosen().map(|app| app.name.as_str()), Some("Text Editor"));
        query.edit(|typed| typed.push('q'));
        assert!(query.chosen().is_none(), "no match leaves the text to run as a command");
        query.step(true);
        query.step(false);
        assert!(query.chosen().is_none());
    }

    #[test]
    fn the_list_holds_at_most_max_rows_matches() {
        let names: Vec<String> = (0..MAX_ROWS + 5).map(|n| format!("App {n:02}")).collect();
        let mut query = Query::new(names.iter().map(|name| app(name)).collect());
        query.edit(|typed| typed.push_str("app"));
        assert_eq!(query.matches.len(), MAX_ROWS);
    }

    #[test]
    fn the_list_adds_its_rows_and_padding_to_the_entry_and_nothing_when_empty() {
        assert_eq!(list_height(0), 0.0);
        assert_eq!(list_height(3), 3.0 * ROW + LIST_PADDING);
    }
}
