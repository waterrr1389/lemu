//! Where the panels are, how large, and which of them are shown.
//!
//! Code has the middle. Everything else is a tab in one of three groups: the
//! dock below the code, and an upper and a lower group in the column beside
//! it. A panel can be moved to another group, but there is no free docking.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Console,
    Memory,
    Screen,
    Registers,
    Float,
    Control,
    Value,
    Calls,
    Stops,
}

impl Panel {
    /// In the order of their tabs.
    pub const ALL: [Panel; 9] = [
        Panel::Console,
        Panel::Memory,
        Panel::Screen,
        Panel::Registers,
        Panel::Float,
        Panel::Control,
        Panel::Value,
        Panel::Calls,
        Panel::Stops,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Panel::Registers => "Registers",
            Panel::Float => "Float",
            Panel::Control => "Control",
            Panel::Memory => "Memory",
            Panel::Console => "Console",
            Panel::Screen => "Screen",
            Panel::Value => "Value",
            Panel::Calls => "Calls",
            Panel::Stops => "Stops",
        }
    }

    /// The group it is in until somebody moves it.
    fn home(self) -> Group {
        match self {
            Panel::Console | Panel::Memory | Panel::Screen => Group::Dock,
            Panel::Registers | Panel::Float | Panel::Control => Group::State,
            Panel::Value | Panel::Calls | Panel::Stops => Group::Inspect,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Panel::Registers => "registers",
            Panel::Float => "float",
            Panel::Control => "control",
            Panel::Memory => "memory",
            Panel::Console => "console",
            Panel::Screen => "screen",
            Panel::Value => "value",
            Panel::Calls => "calls",
            Panel::Stops => "stops",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Below the code.
    Dock,
    /// The upper part of the column beside the code.
    State,
    /// The lower part of that column.
    Inspect,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Dock, Group::State, Group::Inspect];

    /// As a place to move a panel to.
    pub fn title(self) -> &'static str {
        match self {
            Group::Dock => "below the code",
            Group::State => "the upper side",
            Group::Inspect => "the lower side",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Group::Dock => "dock",
            Group::State => "state",
            Group::Inspect => "inspect",
        }
    }
}

/// A border that can be dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    /// Left edge of the column beside the code.
    Side,
    /// Between the two groups of that column.
    State,
    /// Top of the dock.
    Dock,
    /// Top of the history, when it is open.
    History,
}

/// Room that code keeps whatever the panels want. A row of memory below it
/// is this wide.
const CODE: f32 = 400.;
const CODE_ROWS: f32 = 160.;
/// A group smaller than this shows too little to be worth its tabs.
const LEAST: f32 = 72.;
/// A column narrower than this is left out until there is room again.
const NARROW: f32 = 240.;

/// What the lower group beside the code needs to show a value whole.
const VALUE: f32 = 136.;

/// Wanted sizes in pixels. A small window gets less without forgetting them.
/// Where nobody has chosen a size, it follows the window.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    side: Option<f32>,
    state: Option<f32>,
    dock: Option<f32>,
    /// Without a chosen height, the history is as high as what it shows.
    history: Option<f32>,
    place: [Group; 9],
    /// The tab chosen in each group.
    active: [Panel; 3],
    collapsed: [bool; 3],
    /// Panels that the machine at hand has nothing to show in. They keep their
    /// place for a machine that has.
    absent: [bool; 9],
    /// Panels that have a window of their own.
    floating: [bool; 9],
    /// Whether the bar of time shows every run and the calls.
    pub history_open: bool,
    /// Whether the history has a window of its own.
    history_floats: bool,
    /// Whether the history has the main window to itself for now.
    history_large: bool,
    /// A panel that has the whole window for now.
    maximized: Option<Panel>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            side: None,
            state: None,
            dock: None,
            history: None,
            place: Panel::ALL.map(Panel::home),
            active: [Panel::Console, Panel::Registers, Panel::Value],
            collapsed: [false; 3],
            absent: [false; 9],
            floating: [false; 9],
            history_open: false,
            history_floats: false,
            history_large: false,
            maximized: None,
        }
    }
}

/// What fits in a window. Zero stands for what is not shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sizes {
    /// Width of the column beside the code.
    pub side: f32,
    /// Height of its upper group, which is all of it without a lower one.
    pub state: f32,
    pub inspect: f32,
    pub dock: f32,
}

impl Layout {
    pub fn group_of(&self, panel: Panel) -> Group {
        self.place[panel as usize]
    }

    /// Says whether the machine at hand has anything to show in a panel.
    pub fn have(&mut self, panel: Panel, present: bool) {
        self.absent[panel as usize] = !present;
    }

    pub fn has(&self, panel: Panel) -> bool {
        !self.absent[panel as usize]
    }

    /// Takes a panel out of its group, or puts it back there.
    pub fn float(&mut self, panel: Panel, floating: bool) {
        self.floating[panel as usize] = floating;
        if floating && self.maximized == Some(panel) {
            self.maximized = None;
        }
    }

    pub fn floats(&self, panel: Panel) -> bool {
        self.floating[panel as usize]
    }

    /// The tabs of a group.
    pub fn tabs(&self, group: Group) -> impl Iterator<Item = Panel> + '_ {
        let there = move |panel: &Panel| {
            self.group_of(*panel) == group && self.has(*panel) && !self.floats(*panel)
        };
        Panel::ALL.into_iter().filter(there)
    }

    /// The tab that a group shows.
    pub fn active(&self, group: Group) -> Option<Panel> {
        let chosen = self.active[group as usize];
        let mut tabs = self.tabs(group);
        let first = tabs.next()?;
        Some(if first == chosen || tabs.any(|tab| tab == chosen) {
            chosen
        } else {
            first
        })
    }

    pub fn is_open(&self, group: Group) -> bool {
        !self.collapsed[group as usize] && self.active(group).is_some()
    }

    /// Whether a panel is where somebody can see it.
    pub fn shows(&self, panel: Panel) -> bool {
        let group = self.group_of(panel);
        if self.floats(panel) {
            return self.has(panel);
        }
        if self.history_large() {
            return false;
        }
        match self.maximized() {
            Some(only) => only == panel,
            None => self.is_open(group) && self.active(group) == Some(panel),
        }
    }

    /// The panel that has the window to itself.
    pub fn maximized(&self) -> Option<Panel> {
        self.maximized.filter(|only| self.has(*only))
    }

    pub fn show(&mut self, panel: Panel) {
        if self.floats(panel) {
            return;
        }
        let group = self.group_of(panel);
        self.active[group as usize] = panel;
        self.collapsed[group as usize] = false;
        if self.maximized.is_some_and(|only| only != panel) {
            self.maximized = None;
        }
        self.history_large = false;
    }

    /// Shows a panel, or folds its group away if the panel is in sight.
    pub fn toggle(&mut self, panel: Panel) {
        if self.floats(panel) {
            return;
        }
        if self.shows(panel) && self.maximized().is_none() {
            self.collapsed[self.group_of(panel) as usize] = true;
        } else {
            self.show(panel);
        }
    }

    pub fn toggle_group(&mut self, group: Group) {
        self.collapsed[group as usize] ^= true;
        self.maximized = None;
        self.history_large = false;
    }

    /// The column beside the code, shown unless both of its groups are away.
    pub fn toggle_side(&mut self) {
        let away = self.collapsed[Group::State as usize] && self.collapsed[Group::Inspect as usize];
        self.collapsed[Group::State as usize] = !away;
        self.collapsed[Group::Inspect as usize] = !away;
        self.maximized = None;
        self.history_large = false;
    }

    /// Gives a panel the window, or its place back.
    pub fn maximize(&mut self, panel: Panel) {
        self.maximized = match self.maximized() {
            Some(only) if only == panel => None,
            only if self.floats(panel) => only,
            _ => Some(panel),
        };
        if self.maximized.is_some() {
            self.history_large = false;
        }
    }

    /// Gives every panel its place back.
    pub fn restore(&mut self) {
        self.maximized = None;
        self.history_large = false;
    }

    /// Opens the history below the code, or folds it into one line.
    pub fn toggle_history(&mut self) {
        self.history_open ^= true;
        self.history_large = false;
    }

    /// Takes the history out of the main window, or puts it back there.
    pub fn float_history(&mut self, floating: bool) {
        self.history_floats = floating;
        self.history_large = false;
    }

    pub fn history_floats(&self) -> bool {
        self.history_floats
    }

    /// Gives the history the main window, or the panels their place back.
    pub fn maximize_history(&mut self) {
        self.history_large = !self.history_large();
        if self.history_large {
            self.history_open = true;
            self.maximized = None;
        }
    }

    /// Whether the history is open below the code with all the room of it.
    pub fn history_large(&self) -> bool {
        self.history_large && self.history_open && !self.history_floats
    }

    pub fn move_to(&mut self, panel: Panel, group: Group) {
        self.place[panel as usize] = group;
        self.floating[panel as usize] = false;
        self.show(panel);
    }

    /// `width` and `height` are what the bars leave, `time` what the line of
    /// time or the history takes of the height.
    pub fn sizes(&self, width: f32, height: f32, time: f32) -> Sizes {
        let open = |group| self.is_open(group);
        // A large window gives the registers room for names, and a screen
        // room to be shown as large as it is.
        let wanted = self.side.unwrap_or((width * 0.3).clamp(468., 720.));
        let mut side = match open(Group::State) || open(Group::Inspect) {
            true => wanted.min(width - CODE.min(width * 0.5)),
            false => 0.,
        };
        if side < NARROW {
            side = 0.;
        }
        let (state, inspect) = match (side > 0., open(Group::State), open(Group::Inspect)) {
            (false, ..) | (true, false, false) => (0., 0.),
            (true, true, false) => (height, 0.),
            (true, false, true) => (0., height),
            (true, true, true) => {
                // All registers, unless that leaves no room for a value.
                let wanted = self.state.unwrap_or(372_f32.min(height - VALUE));
                let state = wanted.min(height - LEAST).max(LEAST.min(height * 0.5));
                (state, height - state)
            }
        };
        // Code keeps some rows; a dock that would be a sliver is left out.
        let room = height - CODE_ROWS.min(height * 0.5);
        let dock = match open(Group::Dock) {
            true => {
                // The history takes its height from the code, not from here.
                let wanted = self
                    .dock
                    .unwrap_or(((height + time) * 0.35).clamp(208., 420.));
                Some(wanted.min(room)).filter(|dock| *dock >= LEAST)
            }
            false => None,
        };
        Sizes {
            side,
            state,
            inspect,
            dock: dock.unwrap_or(0.),
        }
    }

    /// How high the history is wanted when it is open, if somebody chose it.
    pub fn history(&self) -> Option<f32> {
        self.history
    }

    /// Resizes what lies at `split`, which keeps that size in every window.
    pub fn resize(&mut self, split: Split, size: f32) {
        match split {
            Split::Side => self.side = Some(size.clamp(280., 1200.)),
            Split::State => self.state = Some(size.clamp(LEAST, 1600.)),
            Split::Dock => self.dock = Some(size.clamp(LEAST, 1600.)),
            Split::History => self.history = Some(size.clamp(96., 1600.)),
        }
    }

    /// Forgets the size that was chosen at `split`.
    pub fn reset(&mut self, split: Split) {
        match split {
            Split::Side => self.side = None,
            Split::State => self.state = None,
            Split::Dock => self.dock = None,
            Split::History => self.history = None,
        }
    }

    /// As it is kept between sessions: a line for each thing, so that a file
    /// from another version loses only what that version does not know. A
    /// size is written only where somebody chose one.
    pub fn to_text(&self) -> String {
        let mut text = format!("history-open {}\n", self.history_open);
        let chosen = [
            ("side", self.side),
            ("state", self.state),
            ("dock", self.dock),
            ("history", self.history),
        ];
        for (name, size) in chosen {
            if let Some(size) = size {
                text += &format!("{name} {size}\n");
            }
        }
        for group in Group::ALL {
            let active = self.active[group as usize].name();
            let collapsed = self.collapsed[group as usize];
            text += &format!("group {} {active} {collapsed}\n", group.name());
        }
        for panel in Panel::ALL {
            text += &format!("panel {} {}\n", panel.name(), self.group_of(panel).name());
        }
        text
    }

    pub fn from_text(text: &str) -> Self {
        let mut layout = Self::default();
        let group = |name: &str| Group::ALL.into_iter().find(|g| g.name() == name);
        let panel = |name: &str| Panel::ALL.into_iter().find(|p| p.name() == name);
        for line in text.lines() {
            let words: Vec<_> = line.split_whitespace().collect();
            let size = |split, layout: &mut Self| {
                if let Some(size) = words.get(1).and_then(|size| size.parse().ok()) {
                    layout.resize(split, size);
                }
            };
            match words[..] {
                ["side", _] => size(Split::Side, &mut layout),
                ["state", _] => size(Split::State, &mut layout),
                ["dock", _] => size(Split::Dock, &mut layout),
                // Earlier versions wrote this height where nobody had chosen one.
                ["history", "232"] => {}
                ["history", _] => size(Split::History, &mut layout),
                ["history-open", open] => layout.history_open = open == "true",
                ["group", name, active, collapsed] => {
                    if let (Some(group), Some(active)) = (group(name), panel(active)) {
                        layout.active[group as usize] = active;
                        layout.collapsed[group as usize] = collapsed == "true";
                    }
                }
                ["panel", name, place] => {
                    if let (Some(panel), Some(group)) = (panel(name), group(place)) {
                        layout.place[panel as usize] = group;
                    }
                }
                _ => {}
            }
        }
        layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_keeps_its_room_in_every_window() {
        let layout = Layout::default();
        for (width, height) in [(800., 470.), (1000., 600.), (1260., 614.), (2540., 1350.)] {
            let sizes = layout.sizes(width, height, 0.);
            assert!(width - sizes.side >= CODE.min(width * 0.5), "{sizes:?}");
            assert!(
                height - sizes.dock >= CODE_ROWS.min(height * 0.5),
                "{sizes:?}"
            );
            assert_eq!(sizes.state + sizes.inspect, height);
        }
        // Too narrow for a column worth having.
        assert_eq!(layout.sizes(440., 600., 0.).side, 0.);
    }

    #[test]
    fn a_folded_group_leaves_its_room_to_the_others() {
        let mut layout = Layout::default();
        layout.toggle(Panel::Value);
        let sizes = layout.sizes(1400., 700., 0.);
        assert_eq!((sizes.state, sizes.inspect), (700., 0.));
        layout.toggle(Panel::Registers);
        assert_eq!(layout.sizes(1400., 700., 0.).side, 0.);
        layout.toggle(Panel::Console);
        assert_eq!(layout.sizes(1400., 700., 0.).dock, 0.);
        // Asking for a panel brings its group back.
        layout.show(Panel::Memory);
        assert!(layout.shows(Panel::Memory) && !layout.shows(Panel::Console));
        assert!(layout.sizes(1400., 700., 0.).dock > 0.);
    }

    #[test]
    fn a_machine_without_a_screen_has_no_tab_for_one() {
        let mut layout = Layout::default();
        layout.show(Panel::Screen);
        layout.maximize(Panel::Screen);
        assert_eq!(layout.maximized(), Some(Panel::Screen));
        layout.have(Panel::Screen, false);
        assert_eq!(layout.active(Group::Dock), Some(Panel::Console));
        assert!(!layout.shows(Panel::Screen) && layout.shows(Panel::Console));
        assert_eq!(layout.maximized(), None);
        // The next machine may have one again.
        layout.have(Panel::Screen, true);
        assert!(layout.shows(Panel::Screen));
    }

    #[test]
    fn a_panel_moves_to_another_group() {
        let mut layout = Layout::default();
        layout.move_to(Panel::Screen, Group::Inspect);
        assert!(layout.shows(Panel::Screen) && layout.shows(Panel::Console));
        let tabs: Vec<_> = layout.tabs(Group::Inspect).collect();
        let expected = [Panel::Screen, Panel::Value, Panel::Calls, Panel::Stops];
        assert_eq!(tabs, expected);
        // A group that everything left takes no room.
        for panel in [Panel::Console, Panel::Memory] {
            layout.move_to(panel, Group::State);
        }
        assert_eq!(layout.sizes(1400., 700., 0.).dock, 0.);
    }

    #[test]
    fn a_panel_with_a_window_of_its_own_leaves_its_group() {
        let mut layout = Layout::default();
        layout.show(Panel::Memory);
        layout.float(Panel::Memory, true);
        assert!(layout.shows(Panel::Memory) && layout.shows(Panel::Console));
        assert!(layout.tabs(Group::Dock).all(|tab| tab != Panel::Memory));
        // Nothing in the main window changes it while it is away.
        layout.toggle(Panel::Memory);
        layout.maximize(Panel::Memory);
        assert_eq!(layout.maximized(), None);
        layout.float(Panel::Memory, false);
        layout.show(Panel::Memory);
        assert_eq!(layout.active(Group::Dock), Some(Panel::Memory));
        // Where it floats is not kept: the next session has it in its group.
        layout.float(Panel::Console, true);
        assert!(!Layout::from_text(&layout.to_text()).floats(Panel::Console));
    }

    #[test]
    fn a_layout_survives_being_written_down() {
        let mut layout = Layout::default();
        layout.resize(Split::Side, 512.);
        layout.resize(Split::History, 300.);
        layout.move_to(Panel::Memory, Group::Inspect);
        layout.toggle(Panel::Console);
        layout.history_open = true;
        assert_eq!(Layout::from_text(&layout.to_text()), layout);
        // What nobody understands changes nothing.
        let odd = "side wide\npanel memory attic\nfuture 3\n";
        assert_eq!(Layout::from_text(odd), Layout::default());
    }

    #[test]
    fn the_history_keeps_a_chosen_height_and_gives_the_window_back() {
        let mut layout = Layout::default();
        assert_eq!(layout.history(), None);
        assert!(!layout.to_text().contains("history "));
        layout.resize(Split::History, 520.);
        assert_eq!(Layout::from_text(&layout.to_text()).history(), Some(520.));
        layout.reset(Split::History);
        assert_eq!(layout.history(), None);
        // Large opens it, and anything else asked for ends that.
        layout.maximize_history();
        assert!(layout.history_open && layout.history_large());
        layout.maximize(Panel::Memory);
        assert!(!layout.history_large());
        layout.maximize_history();
        assert_eq!(layout.maximized(), None);
        layout.show(Panel::Console);
        assert!(!layout.history_large());
        layout.maximize_history();
        layout.toggle_history();
        assert!(!layout.history_open);
        layout.toggle_history();
        assert!(!layout.history_large());
        // In a window of its own it is not large, and the next session has it
        // below the code again.
        layout.maximize_history();
        layout.float_history(true);
        assert!(layout.history_floats() && !layout.history_large());
        assert!(!Layout::from_text(&layout.to_text()).history_floats());
        // While the history has the window, no panel is in sight, and asking for
        // one gives the panels their place back.
        let mut layout = Layout::default();
        layout.show(Panel::Memory);
        layout.maximize_history();
        assert!(!layout.shows(Panel::Memory));
        layout.toggle(Panel::Memory);
        assert!(layout.shows(Panel::Memory) && !layout.history_large());
        // Earlier versions wrote this height although nobody had chosen it.
        assert_eq!(Layout::from_text("history 232\n").history(), None);
    }

    #[test]
    fn sizes_follow_the_window_until_somebody_chooses_one() {
        let mut layout = Layout::default();
        let (small, large) = (
            layout.sizes(1280., 634., 0.),
            layout.sizes(2560., 1354., 0.),
        );
        assert!(large.side > small.side && large.dock > small.dock);
        // A screen of 400 by 300 is shown whole at 1920 by 1080, with the tabs
        // above it and the room around it, whether or not the history is open.
        let (folded, open) = (
            layout.sizes(1920., 994., 28.),
            layout.sizes(1920., 790., 232.),
        );
        assert!(folded.dock >= 344.);
        assert_eq!(folded.dock, open.dock);
        // With little height, the registers leave room for a value.
        assert!(layout.sizes(1280., 430., 0.).inspect >= VALUE);
        layout.resize(Split::Side, 500.);
        layout.resize(Split::Dock, 150.);
        assert_eq!(layout.sizes(2560., 1354., 0.).side, 500.);
        assert_eq!(layout.sizes(2560., 1354., 0.).dock, 150.);
        assert_eq!(Layout::from_text(&layout.to_text()), layout);
        layout.reset(Split::Side);
        assert_eq!(layout.sizes(2560., 1354., 0.).side, large.side);
    }
}
