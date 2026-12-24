pub const WINDOW_CLASS: &str = "HandAnchorFixture";
pub const WINDOW_TITLE_PREFIX: &str = "hand-anchor-fixture";

pub const WIDTH: i32 = 1280;
pub const HEIGHT: i32 = 720;
pub const ORIGIN: (i32, i32) = (160, 120);

pub const CROSS: (i32, i32) = (WIDTH / 2, HEIGHT / 2);
pub const CROSS_ARM: i32 = 14;

pub const BORDER: (u8, u8, u8) = (255, 0, 255);
pub const CROSS_COLOR: (u8, u8, u8) = (0, 255, 0);
pub const BACKGROUND: (u8, u8, u8) = (250, 250, 250);

pub const EDIT: (i32, i32, i32, i32) = (24, 24, 340, 26);
pub const CHECK: (i32, i32, i32, i32) = (24, 68, 240, 24);
pub const COMBO: (i32, i32, i32, i32) = (24, 104, 240, 28);

pub const EDIT_ID: i32 = 100;
pub const CHECK_ID: i32 = 101;
pub const COMBO_ID: i32 = 102;

pub const WM_SNAP: u32 = 0x8000 + 1;

pub const EV_READY: &str = "ready";
pub const EV_SNAP: &str = "snap";
pub const EV_EDIT: &str = "edit";
pub const EV_TOGGLE: &str = "toggle";
pub const EV_SELECT: &str = "select";
pub const EV_CLOSE: &str = "close";

pub const TYPED_TEXT: &str = "anchor-ok";

pub const fn centre(r: (i32, i32, i32, i32)) -> (i32, i32) {
    (r.0 + r.2 / 2, r.1 + r.3 / 2)
}
