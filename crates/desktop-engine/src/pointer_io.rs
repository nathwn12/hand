use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};
use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerMoveKind {
    Delivery,
    Restore,
}

fn stamped<T>(kind: PointerMoveKind, write: impl FnOnce() -> T) -> T {
    if kind == PointerMoveKind::Delivery {
        crate::no_steal::stamp_delivery();
    }
    write()
}

pub fn set_cursor_pos(x: i32, y: i32, kind: PointerMoveKind) -> bool {
    stamped(kind, || unsafe { SetCursorPos(x, y) != 0 })
}

pub fn send_input(inputs: &[INPUT]) -> usize {
    stamped(PointerMoveKind::Delivery, || {
        (unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        }) as usize
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_stamp_precedes_the_os_call_and_restore_does_not_stamp() {
        let before = crate::no_steal::delivery_epoch();
        let seen = stamped(PointerMoveKind::Delivery, || {
            crate::no_steal::delivery_epoch()
        });
        assert_eq!(seen, before + 1, "the stamp must precede the OS call");

        let before = crate::no_steal::delivery_epoch();
        let seen = stamped(PointerMoveKind::Restore, || {
            crate::no_steal::delivery_epoch()
        });
        assert_eq!(seen, before, "a restore move must not stamp");
    }
}
