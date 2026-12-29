//! Everything a person can do, in one table. The keyboard, the palette, the
//! hints on buttons and the list of keys all read it, so they always agree.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    AddNames,
    AddProgramNames,
    Welcome,
    ChooseMachine,
    ChooseSpeed,
    Run,
    Step,
    StepOver,
    StepOut,
    StepAny,
    RunToCursor,
    StepBack,
    StepAnyBack,
    OverBack,
    OutBack,
    RunBack,
    BackToNow,
    ToStart,
    GoToStep,
    JumpBack,
    JumpForward,
    LastWrite,
    NextWrite,
    Branch,
    NextRun,
    PreviousRun,
    RenameRun,
    DiscardRun,
    Compare,
    DropInputs,
    KeepInputs,
    Reset,
    Breakpoint,
    Watch,
    ClearStops,
    Change,
    SetPc,
    SendInterrupt,
    GoTo,
    ShowPc,
    NextHart,
    PreviousHart,
    ClearSelection,
    CursorUp,
    CursorDown,
    PageUp,
    PageDown,
    Copy,
    TypeToConsole,
    TypeToScreen,
    LargeScreen,
    ToggleRegisters,
    ToggleFloat,
    ToggleControl,
    ToggleMemory,
    ToggleConsole,
    ToggleValue,
    ToggleCalls,
    ToggleStops,
    ToggleScreen,
    ToggleTimeline,
    ToggleDock,
    ToggleSide,
    ZoomIn,
    ZoomOut,
    ZoomAll,
    ResetLayout,
    DarkTheme,
    LightTheme,
    Palette,
    Help,
    Quit,
}

pub struct Entry {
    pub action: Action,
    pub title: &'static str,
    pub group: &'static str,
    /// The first one is shown. `cmd` is Ctrl except on macOS.
    pub keys: &'static [&'static str],
}

macro_rules! table {
    ($($group:literal: { $($action:ident $title:literal [$($key:literal),*];)* })*) => {
        pub const ENTRIES: &[Entry] = &[$($(Entry {
            action: Action::$action,
            title: $title,
            group: $group,
            keys: &[$($key),*],
        },)*)*];
    };
}

table! {
    "Run": {
        Run "Run or pause" ["space", "f5"];
        Step "Step" ["right", "f11", "l"];
        StepOver "Step over a call" ["shift-right", "f10"];
        StepOut "Step out of the function" ["shift-down", "shift-f11"];
        StepAny "Step whichever hart is next" ["ctrl-right"];
        RunToCursor "Run to the selected line" ["r", "ctrl-f10"];
        Reset "Reset the machine" ["cmd-r"];
        ChooseSpeed "Change the speed" ["s"];
    }
    "Go back": {
        StepBack "Step back" ["left", "h"];
        OverBack "Step back over a call" ["shift-left"];
        OutBack "Back to before this function" ["shift-up"];
        StepAnyBack "Step back whichever hart it was" ["ctrl-left"];
        RunBack "Run back to a breakpoint" ["shift-space", "shift-f5"];
        LastWrite "Last write of the selected value" ["enter", "["];
        NextWrite "Next write of the selected value" ["]"];
        ToStart "To the start" ["home"];
        GoToStep "Go to a step" ["cmd-g"];
        JumpBack "Back to where this was looked at before" ["backspace"];
        JumpForward "Forward to where that came from" ["shift-backspace"];
        BackToNow "Back to now" ["n", "end"];
    }
    "Runs": {
        Branch "Branch from here" ["shift-b"];
        PreviousRun "Previous run" ["cmd-up"];
        NextRun "Next run" ["cmd-down"];
        RenameRun "Rename this run" ["f2"];
        DiscardRun "Discard this run" [];
        Compare "Compare with another run" ["d"];
        DropInputs "Drop the inputs still to come" [];
        KeepInputs "Let the dropped inputs arrive" [];
    }
    "Stop at": {
        Breakpoint "Toggle a breakpoint at the selected line" ["b", "f9"];
        Watch "Stop when the selected value is written" ["w"];
        ClearStops "Remove all breakpoints and watches" [];
    }
    "Look and change": {
        CursorUp "Select the line above" ["up", "k"];
        CursorDown "Select the line below" ["down", "j"];
        PageUp "Select a line a page above" ["pageup"];
        PageDown "Select a line a page below" ["pagedown"];
        Copy "Copy the selected line or value" ["cmd-c"];
        ShowPc "Show the next instruction" ["."];
        NextHart "Look at the next hart" ["tab"];
        PreviousHart "Look at the previous hart" ["shift-tab"];
        GoTo "Go to a symbol or address" ["g", "/"];
        Change "Change the selected value" ["e"];
        SetPc "Continue from the selected line" [];
        ClearSelection "Clear the selection" ["escape"];
    }
    "Machine": {
        TypeToConsole "Type to the console" ["c"];
        TypeToScreen "Give the keyboard to the screen" ["x"];
        SendInterrupt "Send an interrupt" ["i"];
        ChooseMachine "Choose another machine" ["m"];
    }
    "Window": {
        Open "Open a program" ["cmd-o"];
        AddNames "Add names from a kernel or firmware file" [];
        AddProgramNames "Add names from a program that the system runs" [];
        Welcome "Examples" ["cmd-e"];
        Palette "All commands" ["cmd-p", "cmd-k"];
        ToggleRegisters "Registers" ["cmd-1"];
        ToggleMemory "Memory" ["cmd-2"];
        ToggleConsole "Console" ["cmd-3"];
        ToggleValue "Value and where it came from" ["cmd-4"];
        ToggleScreen "Screen" ["cmd-5"];
        ToggleTimeline "History of all runs" ["cmd-6"];
        ToggleCalls "Calls" ["cmd-7"];
        ToggleStops "Breakpoints and watches" ["cmd-8"];
        ToggleControl "Control registers" ["cmd-9"];
        ToggleFloat "Floating point registers" [];
        ToggleDock "Panels below the code" ["cmd-j"];
        ToggleSide "Panels beside the code" ["cmd-b"];
        LargeScreen "Screen only" ["cmd-enter"];
        ZoomIn "Zoom into time" ["+", "="];
        ZoomOut "Zoom out of time" ["-"];
        ZoomAll "Show all of time" ["f"];
        ResetLayout "Default sizes" ["cmd-0"];
        DarkTheme "Dark theme" [];
        LightTheme "Light theme" [];
        Help "Keys" ["?", "f1"];
        Quit "Quit" ["cmd-q"];
    }
}

pub fn entry(action: Action) -> &'static Entry {
    ENTRIES
        .iter()
        .find(|entry| entry.action == action)
        .expect("every action is in the table")
}

/// Modifiers and the key itself, which may be a minus.
fn split(spec: &str) -> (Vec<&str>, &str) {
    match spec.rsplit_once('-') {
        Some((modifiers, key)) if !key.is_empty() => (modifiers.split('-').collect(), key),
        _ => (vec![], spec),
    }
}

/// The key to show for an action, as people write it.
pub fn shortcut(action: Action) -> String {
    entry(action)
        .keys
        .first()
        .map_or(String::new(), |key| pretty(key))
}

pub fn pretty(key: &str) -> String {
    const MAC: bool = cfg!(target_os = "macos");
    let (parts, last) = split(key);
    let mut out = String::new();
    for part in parts {
        out += match (part, MAC) {
            ("cmd", true) => "⌘",
            ("ctrl", true) => "⌃",
            ("shift", true) => "⇧",
            ("shift", false) => "Shift ",
            _ => "Ctrl ",
        };
    }
    out += &match last {
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "escape" => "Esc".into(),
        "tab" => "Tab".into(),
        "enter" => "Enter".into(),
        "space" => "Space".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "backspace" => "Backspace".into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        single => single.to_uppercase(),
    };
    out
}

/// Which action a key stands for.
pub fn action_for(keystroke: &Keystroke) -> Option<Action> {
    let mods = keystroke.modifiers;
    let matches = |spec: &str| {
        let (parts, key) = split(spec);
        let secondary = parts.contains(&"cmd");
        if key != keystroke.key && Some(key) != keystroke.key_char.as_deref() {
            return false;
        }
        // Whether a symbol such as ? needs Shift depends on the keyboard.
        let symbol = key.len() == 1 && !key.as_bytes()[0].is_ascii_alphanumeric();
        let control = parts.contains(&"ctrl") || secondary && !cfg!(target_os = "macos");
        let platform = secondary && cfg!(target_os = "macos");
        mods.control == control
            && mods.platform == platform
            && !mods.alt
            && (symbol || mods.shift == parts.contains(&"shift"))
    };
    ENTRIES
        .iter()
        .find(|entry| entry.keys.iter().any(|key| matches(key)))
        .map(|entry| entry.action)
}

#[cfg(test)]
mod tests {
    use super::{ENTRIES, pretty};
    use std::collections::HashSet;

    #[test]
    fn no_key_means_two_things() {
        let mut seen = HashSet::new();
        for entry in ENTRIES {
            for key in entry.keys {
                assert!(seen.insert(key), "{key}");
            }
        }
    }

    #[test]
    fn keys_are_written_as_people_know_them() {
        if !cfg!(target_os = "macos") {
            assert_eq!(pretty("shift-right"), "Shift →");
            assert_eq!(pretty("cmd-o"), "Ctrl O");
            assert_eq!(pretty("shift-f11"), "Shift F11");
        }
        assert_eq!(pretty("pageup"), "Page Up");
        assert_eq!(pretty("pagedown"), "Page Down");
    }
}
