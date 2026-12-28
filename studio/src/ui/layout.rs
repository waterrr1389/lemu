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

/// Room that code keeps whatever the panels want.
const CODE: f32 = 340.;
const CODE_ROWS: f32 = 160.;
/// A group smaller than this shows too little to be worth its tabs.
const LEAST: f32 = 72.;
/// A column narrower than this is left out until there is room again.
const NARROW: f32 = 240.;

/// Wanted sizes in pixels. A small window gets less without forgetting them.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    side: f32,
    state: f32,
    dock: f32,
    history: f32,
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
    /// A panel that has the whole window for now.
    maximized: Option<Panel>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            side: 468.,
            state: 372.,
            dock: 208.,
            history: 232.,
            place: Panel::ALL.map(Panel::home),
            active: [Panel::Console, Panel::Registers, Panel::Value],
            collapsed: [false; 3],
            absent: [false; 9],
            floating: [false; 9],
            history_open: false,
            maximized: None,
        }
    }
}

/// What fits in a window. Zero stands for what is not shown.
#[derive(Clone, Copy, Debug, PartialEq)]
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
    }

    /// The column beside the code, shown unless both of its groups are away.
    pub fn toggle_side(&mut self) {
        let away = self.collapsed[Group::State as usize] && self.collapsed[Group::Inspect as usize];
        self.collapsed[Group::State as usize] = !away;
        self.collapsed[Group::Inspect as usize] = !away;
        self.maximized = None;
    }

    /// Gives a panel the window, or its place back.
    pub fn maximize(&mut self, panel: Panel) {
        self.maximized = match self.maximized() {
            Some(only) if only == panel => None,
            only if self.floats(panel) => only,
            _ => Some(panel),
        };
    }

    /// Gives every panel its place back.
    pub fn restore(&mut self) {
        self.maximized = None;
    }

    pub fn move_to(&mut self, panel: Panel, group: Group) {
        self.place[panel as usize] = group;
        self.floating[panel as usize] = false;
        self.show(panel);
    }

    /// `width` and `height` are what the bars leave.
    pub fn sizes(&self, width: f32, height: f32) -> Sizes {
        let open = |group| self.is_open(group);
        let mut side = match open(Group::State) || open(Group::Inspect) {
            true => self.side.min(width - CODE.min(width * 0.5)),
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
                let state = self.state.min(height - LEAST).max(LEAST.min(height * 0.5));
                (state, height - state)
            }
        };
        // Code keeps some rows; a dock that would be a sliver is left out.
        let room = height - CODE_ROWS.min(height * 0.5);
        let dock = match open(Group::Dock) {
            true => Some(self.dock.min(room)).filter(|dock| *dock >= LEAST),
            false => None,
        };
        Sizes {
            side,
            state,
            inspect,
            dock: dock.unwrap_or(0.),
        }
    }

    pub fn wanted(&self, split: Split) -> f32 {
        match split {
            Split::Side => self.side,
            Split::State => self.state,
            Split::Dock => self.dock,
            Split::History => self.history,
        }
    }

    /// Resizes what lies at `split`.
    pub fn resize(&mut self, split: Split, size: f32) {
        let (wanted, least, most) = match split {
            Split::Side => (&mut self.side, 280., 1200.),
            Split::State => (&mut self.state, LEAST, 1600.),
            Split::Dock => (&mut self.dock, LEAST, 1600.),
            Split::History => (&mut self.history, 96., 1200.),
        };
        *wanted = size.clamp(least, most);
    }

    /// As it is kept between sessions: a line for each thing, so that a file
    /// from another version loses only what that version does not know.
    pub fn to_text(&self) -> String {
        let mut text = format!(
            "side {}\nstate {}\ndock {}\nhistory {}\nhistory-open {}\n",
            self.side, self.state, self.dock, self.history, self.history_open
        );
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
            let sizes = layout.sizes(width, height);
            assert!(width - sizes.side >= CODE.min(width * 0.5), "{sizes:?}");
            assert!(
                height - sizes.dock >= CODE_ROWS.min(height * 0.5),
                "{sizes:?}"
            );
            assert_eq!(sizes.state + sizes.inspect, height);
        }
        // Too narrow for a column worth having.
        assert_eq!(layout.sizes(440., 600.).side, 0.);
    }

    #[test]
    fn a_folded_group_leaves_its_room_to_the_others() {
        let mut layout = Layout::default();
        layout.toggle(Panel::Value);
        let sizes = layout.sizes(1400., 700.);
        assert_eq!((sizes.state, sizes.inspect), (700., 0.));
        layout.toggle(Panel::Registers);
        assert_eq!(layout.sizes(1400., 700.).side, 0.);
        layout.toggle(Panel::Console);
        assert_eq!(layout.sizes(1400., 700.).dock, 0.);
        // Asking for a panel brings its group back.
        layout.show(Panel::Memory);
        assert!(layout.shows(Panel::Memory) && !layout.shows(Panel::Console));
        assert!(layout.sizes(1400., 700.).dock > 0.);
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
        assert_eq!(layout.sizes(1400., 700.).dock, 0.);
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
}
