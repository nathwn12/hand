use desktop_engine::private_desk::{
    request_paint, Membership, OwnerDeskGuard, PrivateDesk, WindowKind,
};
use std::collections::HashSet;

fn assert_membership(desk: &PrivateDesk, hwnd: i64) {
    let m: Membership = desk.membership(hwnd);
    println!(
        "MEMBERSHIP hwnd={hwnd} absent_from_EnumWindows_owner={} present_in_EnumDesktopWindows_private={}",
        m.absent_from_owner_enum_windows, m.present_in_private_enum_desktop_windows
    );
    assert_eq!(
        m,
        Membership {
            absent_from_owner_enum_windows: true,
            present_in_private_enum_desktop_windows: true,
        }
    );
}

fn report_guard(label: &str, change: &desktop_engine::private_desk::OwnerChange) {
    println!(
        "OWNER_GUARD_{label} before_fg={} after_fg={} before_cursor=({},{}) after_cursor=({},{}) unchanged={} no_steal={}",
        change.before.foreground,
        change.after.foreground,
        change.before.cursor_x,
        change.before.cursor_y,
        change.after.cursor_x,
        change.after.cursor_y,
        change.unchanged(),
        change.no_steal()
    );
    assert!(change.no_steal(), "{label}: {change:?}");
}

#[test]
fn private_desk_harness_contract() {
    let guard = OwnerDeskGuard::start();
    let focus_desk = PrivateDesk::start().expect("focus desk");
    let focus_window = focus_desk
        .fixture(WindowKind::Focus)
        .expect("focus fixture");
    assert_membership(&focus_desk, focus_window.hwnd);
    let button = focus_window.button.expect("focus button");
    let previous = focus_desk.focus(button).expect("focus");
    let current = focus_desk.focused().expect("focused hwnd");
    println!("PRIVATE_FOCUS previous={previous} current={current} target={button}");
    assert_eq!(current, button);
    let focus_proof = focus_desk.close();
    assert!(focus_proof.proven, "{focus_proof:?}");

    let paint_desk = PrivateDesk::start().expect("paint desk");
    let paint = paint_desk
        .fixture(WindowKind::Paint)
        .expect("paint fixture");
    assert_membership(&paint_desk, paint.hwnd);
    assert_eq!(
        PrivateDesk::desktop_name_of(paint.hwnd).expect("desktop name"),
        paint_desk.name()
    );
    let width = paint.client_rect.right - paint.client_rect.left;
    let height = paint.client_rect.bottom - paint.client_rect.top;
    request_paint(paint.hwnd).expect("paint request");
    paint_desk.enter().expect("enter private desktop");
    let img = unsafe { desktop_engine::cap::printwindow_grab(paint.hwnd as _, width, height, 0) }
        .expect("paint capture");
    paint_desk.leave().expect("leave private desktop");
    let distinct: HashSet<u8> = img.px.as_chunks::<3>().0.iter().map(|p| p[0]).collect();
    println!(
        "PAINT_TEXT hwnd={} client={width}x{height} distinct_red_values={}",
        paint.hwnd,
        distinct.len()
    );
    assert!(distinct.len() >= 2, "text must paint distinct pixels");
    let paint_proof = paint_desk.close();
    assert!(paint_proof.proven, "{paint_proof:?}");

    let controls_desk = PrivateDesk::start().expect("controls desk");
    let controls = controls_desk
        .fixture(WindowKind::Controls)
        .expect("controls fixture");
    assert_membership(&controls_desk, controls.hwnd);
    let native_button = controls.button.expect("button hwnd");
    let edit = controls.edit.expect("edit hwnd");
    assert_eq!(PrivateDesk::class_of(native_button), "Button");
    assert_eq!(PrivateDesk::class_of(edit), "Edit");
    println!("NATIVE_CONTROLS button={native_button} edit={edit}");
    let controls_proof = controls_desk.close();
    assert!(controls_proof.proven, "{controls_proof:?}");

    let move_desk = PrivateDesk::start().expect("move desk");
    let movable = move_desk
        .fixture(WindowKind::Resizable)
        .expect("resizable fixture");
    assert_membership(&move_desk, movable.hwnd);
    let before = PrivateDesk::window_rect(movable.hwnd);
    let after = move_desk
        .move_to(movable.hwnd, 140, 90, 420, 300)
        .expect("move_to");
    let exact = PrivateDesk::window_rect(movable.hwnd);
    println!("MOVE_RESIZE before={before:?} after={after:?} window_rect={exact:?}");
    assert_eq!(exact.left, 140);
    assert_eq!(exact.top, 90);
    assert_eq!(exact.right - exact.left, 420);
    assert_eq!(exact.bottom - exact.top, 300);
    let move_proof = move_desk.close();
    assert!(move_proof.proven, "{move_proof:?}");

    let change = guard.end();
    report_guard("CONTRACT", &change);

    let sample_guard = OwnerDeskGuard::start();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let samples = sample_guard.end();
    report_guard("SAMPLES", &samples);
}
