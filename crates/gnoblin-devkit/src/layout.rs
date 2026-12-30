//! The stats overlay's layout: which panels are shown and in which of the six slots, kept in the devkit's state file.
//!
//! - A [`Slot`] is one of six places over an output's picture: the four corners and the middle of the left and right
//!   edges. Panels stack inside a slot: a top slot grows down, a bottom slot grows up and a middle slot is centred
//!   vertically (the overlay's painter does that; this module only says which panels a slot holds, in order).
//! - A [`Panel`] is one block of the overlay. Panels sit in a slot in the order [`Panel::ALL`] lists them, so a
//!   panel moved into a slot takes its fixed place among the panels there.
//! - A [`Layout`] is each panel's [`Placement`]: on or off, and its slot. [`Layout::default`] is the overlay as it was
//!   before it could be arranged: the session, the output, the configuration and the plugins at the top left; the
//!   system, CPU and memory, frame path and grab at the top right; the frame chart at the bottom left and the CPU
//!   chart at the bottom right. The panels added since are off, each with the slot it takes when switched on.
//!
//! The state file keeps one line a panel, `panel NAME on|off SLOT`; a panel or slot it does not know, or a panel it
//! does not mention (a file from before the panel existed), has its default.

/// One of the six places of the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    TopLeft,
    TopRight,
    LeftMiddle,
    RightMiddle,
    BottomLeft,
    BottomRight,
}

/// Which end of its edge a slot starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// Panels stack downward from the top of the picture.
    Top,
    /// Panels stack upward from the bottom of the picture.
    Bottom,
    /// Panels stack downward from where the stack's middle is the picture's middle.
    Middle,
}

impl Slot {
    /// Every slot, in the order the menu lists them.
    pub const ALL: [Self; 6] = [
        Self::TopLeft,
        Self::TopRight,
        Self::LeftMiddle,
        Self::RightMiddle,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    /// How the menu words it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "Top left",
            Self::TopRight => "Top right",
            Self::LeftMiddle => "Left middle",
            Self::RightMiddle => "Right middle",
            Self::BottomLeft => "Bottom left",
            Self::BottomRight => "Bottom right",
        }
    }

    /// How the state file words it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::LeftMiddle => "left-middle",
            Self::RightMiddle => "right-middle",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    /// The slot the state file's `name` means.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.name() == name)
    }

    /// Whether the slot is on the right edge, where its lines are right-aligned.
    #[must_use]
    pub const fn is_right(self) -> bool {
        matches!(self, Self::TopRight | Self::RightMiddle | Self::BottomRight)
    }

    /// Where along its edge the slot's stack starts.
    #[must_use]
    pub const fn edge(self) -> Edge {
        match self {
            Self::TopLeft | Self::TopRight => Edge::Top,
            Self::BottomLeft | Self::BottomRight => Edge::Bottom,
            Self::LeftMiddle | Self::RightMiddle => Edge::Middle,
        }
    }
}

/// One block of the overlay. The panels are declared in the order they stack inside a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Panel {
    /// The devkit's version, the frame rate and frame times, and the missed frames.
    Session,
    /// The output's two lines.
    Output,
    /// The session's configuration file, revision and problems.
    Config,
    /// Every plugin with its state.
    Plugins,
    /// The plugins' counts and those that are off, failed or degraded.
    PluginsCompact,
    /// The renderer, the GPU and the driver the session reports.
    System,
    /// The CPU and memory of the compositor and the devkit.
    CpuMemory,
    /// How frames reach the window.
    FramePath,
    /// Whether the desktop's shortcuts go to the session.
    Grab,
    /// The focused window.
    FocusedWindow,
    /// How many windows, clients, layer surfaces and popups the session has.
    SessionCounts,
    /// The plugin thread's longest turn and the plugins' budget strikes.
    PluginThread,
    /// The pointer and the keyboard.
    Input,
    /// The compositor's GPU memory on the output, against its budget.
    GpuMemory,
    /// The host's GPU: busy share, video memory and temperature.
    HostGpu,
    /// The compositor's memory over ten minutes, its open files and threads, and the retired plugin libraries.
    LeakWatch,
    /// The last warnings and errors of the session's log.
    LogTail,
    /// The window's frame times, a bar a frame.
    FrameChart,
    /// The compositor's draw time per frame, a bar a reading.
    DrawChart,
    /// The compositor's CPU over the last minute.
    CpuChart,
}

impl Panel {
    /// How many panels there are.
    pub const COUNT: usize = 20;

    /// Every panel, in the order they stack inside a slot.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Session,
        Self::Output,
        Self::Config,
        Self::Plugins,
        Self::PluginsCompact,
        Self::System,
        Self::CpuMemory,
        Self::FramePath,
        Self::Grab,
        Self::FocusedWindow,
        Self::SessionCounts,
        Self::PluginThread,
        Self::Input,
        Self::GpuMemory,
        Self::HostGpu,
        Self::LeakWatch,
        Self::LogTail,
        Self::FrameChart,
        Self::DrawChart,
        Self::CpuChart,
    ];

    /// How the menu words it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Output => "Output",
            Self::Config => "Configuration",
            Self::Plugins => "Plugins",
            Self::System => "Renderer and GPU",
            Self::CpuMemory => "CPU and memory",
            Self::FramePath => "Frame path",
            Self::Grab => "Input grab",
            Self::FrameChart => "Frame chart",
            Self::CpuChart => "CPU chart",
            Self::GpuMemory => "GPU memory",
            Self::PluginThread => "Plugin thread",
            Self::FocusedWindow => "Focused window",
            Self::Input => "Pointer and keyboard",
            Self::HostGpu => "Host GPU",
            Self::LeakWatch => "Leak watch",
            Self::LogTail => "Warnings and errors",
            Self::SessionCounts => "Session counts",
            Self::DrawChart => "Draw-time chart",
            Self::PluginsCompact => "Compact plugins",
        }
    }

    /// How the state file words it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Output => "output",
            Self::Config => "config",
            Self::Plugins => "plugins",
            Self::System => "system",
            Self::CpuMemory => "cpu-memory",
            Self::FramePath => "frame-path",
            Self::Grab => "grab",
            Self::FrameChart => "frame-chart",
            Self::CpuChart => "cpu-chart",
            Self::GpuMemory => "gpu-memory",
            Self::PluginThread => "plugin-thread",
            Self::FocusedWindow => "focused-window",
            Self::Input => "input",
            Self::HostGpu => "host-gpu",
            Self::LeakWatch => "leak-watch",
            Self::LogTail => "log-tail",
            Self::SessionCounts => "session-counts",
            Self::DrawChart => "draw-chart",
            Self::PluginsCompact => "plugins-compact",
        }
    }

    /// The panel the state file's `name` means.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|panel| panel.name() == name)
    }

    /// The panel's place in [`Panel::ALL`].
    const fn index(self) -> usize {
        self as usize
    }

    /// Where the panel is and whether it is shown before anyone arranged anything: the overlay's four corners as they
    /// were, and the panels since added off, each in the slot that suits what it shows.
    #[must_use]
    pub const fn default_placement(self) -> Placement {
        let (on, slot) = match self {
            Self::Session | Self::Output | Self::Config | Self::Plugins => (true, Slot::TopLeft),
            Self::System | Self::CpuMemory | Self::FramePath | Self::Grab => (true, Slot::TopRight),
            Self::FrameChart => (true, Slot::BottomLeft),
            Self::CpuChart => (true, Slot::BottomRight),
            Self::PluginsCompact => (false, Slot::TopLeft),
            Self::FocusedWindow | Self::SessionCounts | Self::PluginThread | Self::Input | Self::LogTail => {
                (false, Slot::LeftMiddle)
            }
            Self::GpuMemory | Self::HostGpu | Self::LeakWatch => (false, Slot::RightMiddle),
            Self::DrawChart => (false, Slot::BottomLeft),
        };
        Placement { on, slot }
    }
}

/// Whether a panel is shown and in which slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub on: bool,
    pub slot: Slot,
}

/// Each panel's placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    placements: [Placement; Panel::COUNT],
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            placements: Panel::ALL.map(Panel::default_placement),
        }
    }
}

impl Layout {
    #[must_use]
    pub fn placement(&self, panel: Panel) -> Placement {
        self.placements[panel.index()]
    }

    #[must_use]
    pub fn is_on(&self, panel: Panel) -> bool {
        self.placement(panel).on
    }

    #[must_use]
    pub fn slot(&self, panel: Panel) -> Slot {
        self.placement(panel).slot
    }

    pub fn set_on(&mut self, panel: Panel, on: bool) {
        self.placements[panel.index()].on = on;
    }

    pub fn set_slot(&mut self, panel: Panel, slot: Slot) {
        self.placements[panel.index()].slot = slot;
    }

    /// The panels shown in `slot`, in the order they stack: the first is nearest the slot's corner (or the top of a
    /// middle slot's stack).
    #[must_use]
    pub fn stack(&self, slot: Slot) -> Vec<Panel> {
        Panel::ALL
            .into_iter()
            .filter(|panel| {
                let placement = self.placement(*panel);
                placement.on && placement.slot == slot
            })
            .collect()
    }

    /// How many panels are shown.
    #[must_use]
    pub fn shown(&self) -> usize {
        self.placements.iter().filter(|placement| placement.on).count()
    }

    /// The layout in `text` (`panel NAME on|off SLOT` lines); a panel the text does not set, or sets in words this
    /// version does not know, has its default.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut layout = Self::default();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if words.next() != Some("panel") {
                continue;
            }
            let (Some(panel), Some(on), Some(slot)) = (
                words.next().and_then(Panel::from_name),
                words.next().and_then(|word| match word {
                    "on" => Some(true),
                    "off" => Some(false),
                    _ => None,
                }),
                words.next().and_then(Slot::from_name),
            ) else {
                continue;
            };
            layout.placements[panel.index()] = Placement { on, slot };
        }
        layout
    }

    /// The layout as [`Self::parse`] reads it: a line a panel.
    #[must_use]
    pub fn format(&self) -> String {
        Panel::ALL
            .into_iter()
            .map(|panel| {
                let placement = self.placement(panel);
                format!(
                    "panel {} {} {}\n",
                    panel.name(),
                    if placement.on { "on" } else { "off" },
                    placement.slot.name()
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_layout_is_the_overlay_as_it_was_and_the_new_panels_are_off() {
        let layout = Layout::default();
        assert_eq!(
            layout.stack(Slot::TopLeft),
            [Panel::Session, Panel::Output, Panel::Config, Panel::Plugins]
        );
        assert_eq!(
            layout.stack(Slot::TopRight),
            [Panel::System, Panel::CpuMemory, Panel::FramePath, Panel::Grab]
        );
        assert_eq!(layout.stack(Slot::BottomLeft), [Panel::FrameChart]);
        assert_eq!(layout.stack(Slot::BottomRight), [Panel::CpuChart]);
        assert!(layout.stack(Slot::LeftMiddle).is_empty());
        assert!(layout.stack(Slot::RightMiddle).is_empty());
        assert_eq!(layout.shown(), 10);
        for panel in [
            Panel::GpuMemory,
            Panel::PluginThread,
            Panel::FocusedWindow,
            Panel::Input,
            Panel::HostGpu,
            Panel::LeakWatch,
            Panel::LogTail,
            Panel::SessionCounts,
            Panel::DrawChart,
            Panel::PluginsCompact,
        ] {
            assert!(!layout.is_on(panel), "{panel:?} is off until it is switched on");
        }
    }

    #[test]
    fn every_panel_and_slot_has_one_name_that_reads_back() {
        for panel in Panel::ALL {
            assert_eq!(Panel::from_name(panel.name()), Some(panel));
        }
        for slot in Slot::ALL {
            assert_eq!(Slot::from_name(slot.name()), Some(slot));
        }
        let mut names: Vec<&str> = Panel::ALL.iter().map(|panel| panel.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Panel::COUNT, "no two panels share a name");
        assert_eq!(Panel::from_name("nothing"), None);
        assert_eq!(Slot::from_name("middle"), None);
    }

    #[test]
    fn a_layout_is_kept_as_it_was_set() {
        let mut layout = Layout::default();
        layout.set_on(Panel::Plugins, false);
        layout.set_slot(Panel::Output, Slot::RightMiddle);
        layout.set_on(Panel::LogTail, true);
        layout.set_slot(Panel::LogTail, Slot::BottomRight);
        let text = layout.format();
        assert!(text.contains("panel plugins off top-left\n"), "{text}");
        assert!(text.contains("panel output on right-middle\n"), "{text}");
        assert!(text.contains("panel log-tail on bottom-right\n"), "{text}");
        assert_eq!(Layout::parse(&text), layout);
        assert_eq!(text.lines().count(), Panel::COUNT, "a line a panel");
    }

    #[test]
    fn a_state_file_from_before_the_layout_reads_as_the_default() {
        assert_eq!(Layout::parse("open true\ngrab false\n"), Layout::default());
        assert_eq!(Layout::parse(""), Layout::default());
    }

    #[test]
    fn what_the_file_does_not_say_or_says_wrongly_keeps_its_default() {
        let layout = Layout::parse(
            "panel session off bottom-right\n\
             panel output on nowhere\n\
             panel flying-saucer on top-left\n\
             panel config maybe top-left\n\
             panel grab on\n\
             panel plugins off\n",
        );
        let mut expected = Layout::default();
        expected.set_on(Panel::Session, false);
        expected.set_slot(Panel::Session, Slot::BottomRight);
        assert_eq!(layout, expected, "only the first line was whole and known");
    }

    #[test]
    fn panels_stack_in_a_fixed_order_wherever_they_were_moved_to() {
        let mut layout = Layout::default();
        // Moved in the reverse of the stacking order, into one slot.
        for panel in [Panel::CpuChart, Panel::LogTail, Panel::Grab, Panel::Session] {
            layout.set_on(panel, true);
            layout.set_slot(panel, Slot::LeftMiddle);
        }
        assert_eq!(
            layout.stack(Slot::LeftMiddle),
            [Panel::Session, Panel::Grab, Panel::LogTail, Panel::CpuChart]
        );
        assert_eq!(
            layout.stack(Slot::TopLeft),
            [Panel::Output, Panel::Config, Panel::Plugins]
        );
        layout.set_on(Panel::Grab, false);
        assert_eq!(
            layout.stack(Slot::LeftMiddle),
            [Panel::Session, Panel::LogTail, Panel::CpuChart],
            "a panel that is off holds no place"
        );
    }

    #[test]
    fn slots_know_their_side_and_where_their_stack_starts() {
        assert_eq!(Slot::TopRight.edge(), Edge::Top);
        assert_eq!(Slot::BottomLeft.edge(), Edge::Bottom);
        assert_eq!(Slot::RightMiddle.edge(), Edge::Middle);
        let right: Vec<Slot> = Slot::ALL.into_iter().filter(|slot| slot.is_right()).collect();
        assert_eq!(right, [Slot::TopRight, Slot::RightMiddle, Slot::BottomRight]);
    }
}
