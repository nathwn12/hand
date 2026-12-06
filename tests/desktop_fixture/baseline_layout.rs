// Control layout for the baseline locator fixture. Included by baseline_app.rs
// only; layout.rs is deliberately never included here.
//
// Only BUTTON, EDIT and STATIC controls are used. Win32 ComboBox and ListBox
// proxies expose extra raw children, which would break the 20-entry raw UIA
// count. Checkboxes and the radio are BUTTON classes with their own styles.

pub const WINDOW_CLASS: &str = "HandBaselineFixture";
pub const WINDOW_TITLE_PREFIX: &str = "hand-baseline-fixture";
pub const ORIGIN: (i32, i32) = (180, 140);
pub const WIDTH: i32 = 900;
pub const HEIGHT: i32 = 600;

pub const BS_CHECKBOX: u32 = 0x0002;
pub const BS_AUTORADIOBUTTON: u32 = 0x0009;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const SS_LEFT: u32 = 0x0000;

pub struct Control {
    pub id: i32,
    pub class: &'static str,
    pub name: &'static str,
    pub style: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

const fn ctrl(
    id: i32,
    class: &'static str,
    name: &'static str,
    style: u32,
    slot: usize,
) -> Control {
    Control {
        id,
        class,
        name,
        style,
        x: 12 + (slot % 5) as i32 * 176,
        y: 12 + (slot / 5) as i32 * 116,
        w: 156,
        h: 104,
    }
}

/// Twenty distinct controls. Six push buttons carry OK-A..OK-F; no two
/// controls share a fingerprint, so every snapshot key is unique. The raw UIA
/// walk of this window has exactly 20 accepted entries.
pub static MAIN: [Control; 20] = [
    ctrl(1, "BUTTON", "OK-A", 0, 0),
    ctrl(2, "BUTTON", "OK-B", 0, 1),
    ctrl(3, "BUTTON", "OK-C", 0, 2),
    ctrl(4, "BUTTON", "OK-D", 0, 3),
    ctrl(5, "BUTTON", "OK-E", 0, 4),
    ctrl(6, "BUTTON", "OK-F", 0, 5),
    ctrl(7, "EDIT", "Edit-7", ES_AUTOHSCROLL, 6),
    ctrl(8, "EDIT", "Edit-8", ES_AUTOHSCROLL, 7),
    ctrl(9, "EDIT", "Edit-9", ES_AUTOHSCROLL, 8),
    ctrl(10, "EDIT", "Edit-10", ES_AUTOHSCROLL, 9),
    ctrl(11, "BUTTON", "Check-11", BS_CHECKBOX, 10),
    ctrl(12, "BUTTON", "Check-12", BS_CHECKBOX, 11),
    ctrl(13, "BUTTON", "Check-13", BS_CHECKBOX, 12),
    ctrl(14, "BUTTON", "Check-14", BS_CHECKBOX, 13),
    ctrl(15, "STATIC", "Static-15", SS_LEFT, 14),
    ctrl(16, "STATIC", "Static-16", SS_LEFT, 15),
    ctrl(17, "STATIC", "Static-17", SS_LEFT, 16),
    ctrl(18, "STATIC", "Static-18", SS_LEFT, 17),
    ctrl(19, "BUTTON", "Radio-19", BS_AUTORADIOBUTTON, 18),
    ctrl(20, "STATIC", "Static-20", SS_LEFT, 19),
];

/// Twenty-one controls: nineteen distinct ids 1..19 and one duplicate pair
/// of identical OK buttons with control id 0. Used only for the ambiguity gate.
pub static AMBIGUOUS: [Control; 21] = [
    ctrl(1, "BUTTON", "OK-A", 0, 0),
    ctrl(2, "BUTTON", "OK-B", 0, 1),
    ctrl(3, "BUTTON", "OK-C", 0, 2),
    ctrl(4, "BUTTON", "OK-D", 0, 3),
    ctrl(5, "BUTTON", "OK-E", 0, 4),
    ctrl(6, "EDIT", "Edit-6", ES_AUTOHSCROLL, 5),
    ctrl(7, "EDIT", "Edit-7", ES_AUTOHSCROLL, 6),
    ctrl(8, "EDIT", "Edit-8", ES_AUTOHSCROLL, 7),
    ctrl(9, "EDIT", "Edit-9", ES_AUTOHSCROLL, 8),
    ctrl(10, "BUTTON", "Check-10", BS_CHECKBOX, 9),
    ctrl(11, "BUTTON", "Check-11", BS_CHECKBOX, 10),
    ctrl(12, "BUTTON", "Check-12", BS_CHECKBOX, 11),
    ctrl(13, "BUTTON", "Check-13", BS_CHECKBOX, 12),
    ctrl(14, "STATIC", "Static-14", SS_LEFT, 13),
    ctrl(15, "STATIC", "Static-15", SS_LEFT, 14),
    ctrl(16, "STATIC", "Static-16", SS_LEFT, 15),
    ctrl(17, "STATIC", "Static-17", SS_LEFT, 16),
    ctrl(18, "BUTTON", "Radio-18", BS_AUTORADIOBUTTON, 17),
    ctrl(19, "STATIC", "Static-19", SS_LEFT, 18),
    ctrl(0, "BUTTON", "OK", 0, 19),
    ctrl(0, "BUTTON", "OK", 0, 20),
];
