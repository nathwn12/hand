pub const WINDOW_CLASS: &str = "HandDesktopFixture";

pub const WINDOW_TITLE_PREFIX: &str = "hand-desktop-fixture";

pub const ORIGIN: (i32, i32) = (300, 300);
pub const WIDTH: i32 = 420;
pub const HEIGHT: i32 = 320;

pub const EDIT: (i32, i32, i32, i32) = (10, 10, 260, 24);
pub const STATUS: (i32, i32, i32, i32) = (10, 44, 260, 24);
pub const BUTTON: (i32, i32, i32, i32) = (10, 80, 96, 28);

pub const EDIT_ID: i32 = 100;
pub const STATUS_ID: i32 = 102;
pub const BUTTON_ID: i32 = 101;

pub const STATUS_IDLE: &str = "status=idle";
pub const STATUS_ON: &str = "status=on";
pub const STATUS_OFF: &str = "status=off";

pub const EV_READY: &str = "ready";
pub const EV_EDIT: &str = "edit";
pub const EV_CLICK: &str = "click";
pub const EV_TOGGLE: &str = "toggle";
pub const EV_CLOSE: &str = "close";

pub const TOGGLE_ON: &str = "on";

pub const TYPED_TEXT: &str = "hand-ok";

pub const fn centre(r: (i32, i32, i32, i32)) -> (i32, i32) {
    (r.0 + r.2 / 2, r.1 + r.3 / 2)
}

pub const fn button_screen_centre() -> (i32, i32) {
    let (cx, cy) = centre(BUTTON);
    (ORIGIN.0 + cx, ORIGIN.1 + cy)
}

pub const fn contains(r: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
}
