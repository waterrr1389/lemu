//! Sizes of the panels, and which of them are shown.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Registers,
    Memory,
    Console,
    Details,
    Screen,
    Timeline,
}

/// A border that can be dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    /// Left edge of the registers and memory.
    State,
    /// Left edge of the details.
    Details,
    /// Between registers and memory.
    Registers,
    /// Top of the console.
    Console,
    /// Bottom of the screen.
    Screen,
    /// Bottom of the calls on the timeline.
    Calls,
}

/// Room that code keeps whatever the other panels want.
const CODE: f32 = 340.;
const ROWS: f32 = 120.;

/// Wanted sizes in pixels. A small window gets less without forgetting them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    state: f32,
    details: f32,
    registers: f32,
    console: f32,
    screen: f32,
    calls: f32,
    hidden: [bool; 6],
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            state: 492.,
            details: 300.,
            registers: 357.,
            console: 190.,
            screen: 380.,
            calls: 56.,
            hidden: [false; 6],
        }
    }
}

/// What fits in a window. Zero stands for a hidden panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sizes {
    pub state: f32,
    pub details: f32,
    pub registers: f32,
    pub console: f32,
    pub screen: f32,
}

impl Layout {
    pub fn shows(&self, panel: Panel) -> bool {
        !self.hidden[panel as usize]
    }

    pub fn toggle(&mut self, panel: Panel) {
        self.hidden[panel as usize] ^= true;
    }

    pub fn show(&mut self, panel: Panel) {
        self.hidden[panel as usize] = false;
    }

    /// `height` is what remains between the bars. `screen` says whether the
    /// machine has one.
    pub fn sizes(&self, width: f32, height: f32, screen: bool) -> Sizes {
        let shown = |panel, size: f32| if self.shows(panel) { size } else { 0. };
        let both = self.shows(Panel::Registers) || self.shows(Panel::Memory);
        let mut state = if both { self.state } else { 0. };
        let mut details = shown(Panel::Details, self.details);
        // Details go first when it gets narrow, then the state shrinks.
        if width - state - details < CODE {
            details = 0.;
            state = state.min((width - CODE).max(width * 0.5));
        }
        let console =
            shown(Panel::Console, self.console).min((height - 2. * ROWS).max(height * 0.3));
        let above = height - console;
        let screen = if screen {
            shown(Panel::Screen, self.screen).min((above - ROWS).max(0.))
        } else {
            0.
        };
        let registers = match (self.shows(Panel::Registers), self.shows(Panel::Memory)) {
            (false, _) => 0.,
            (true, false) => above,
            (true, true) => self.registers.min((above - ROWS).max(ROWS)),
        };
        Sizes {
            state,
            details,
            registers,
            console,
            screen,
        }
    }

    pub fn wanted(&self, split: Split) -> f32 {
        match split {
            Split::State => self.state,
            Split::Details => self.details,
            Split::Registers => self.registers,
            Split::Console => self.console,
            Split::Screen => self.screen,
            Split::Calls => self.calls,
        }
    }

    /// Resizes the panel at `split`.
    pub fn resize(&mut self, split: Split, size: f32) {
        let (wanted, least, most) = match split {
            Split::State => (&mut self.state, 260., 900.),
            Split::Details => (&mut self.details, 200., 700.),
            Split::Registers => (&mut self.registers, 60., 1200.),
            Split::Console => (&mut self.console, 60., 1200.),
            Split::Screen => (&mut self.screen, 120., 1600.),
            Split::Calls => (&mut self.calls, 0., 420.),
        };
        *wanted = size.clamp(least, most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_keeps_its_room_in_every_window() {
        let layout = Layout::default();
        for width in [820., 1000., 1200., 1400., 2500.] {
            let sizes = layout.sizes(width, 700., true);
            let code = width - sizes.state - sizes.details;
            assert!(code >= CODE.min(width * 0.5), "{width}: {sizes:?}");
        }
        assert_eq!(layout.sizes(900., 700., false).details, 0.);
        assert_eq!(layout.sizes(1400., 700., false).screen, 0.);
    }

    #[test]
    fn a_hidden_panel_leaves_its_room_to_the_others() {
        let mut layout = Layout::default();
        layout.toggle(Panel::Memory);
        let sizes = layout.sizes(1400., 700., false);
        assert_eq!(sizes.registers, 700. - sizes.console);
        layout.toggle(Panel::Registers);
        assert_eq!(layout.sizes(1400., 700., false).state, 0.);
    }
}
