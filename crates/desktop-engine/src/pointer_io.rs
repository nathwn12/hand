//! The single pointer-writing seam. Raw Win32 pointer writers are private to
//! this module; every real move goes through a wrapper that stamps the
//! process-wide delivery epoch before the OS call. A restore move does not
//! stamp: it puts the pointer back where it already was.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT};
use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerMoveKind {
    /// A delivery of ours: stamp before the OS call.
    Delivery,
    /// Put the entry pointer back: a move, but not a delivery.
    Restore,
}

/// Stamp, then run the OS write. The stamp happens before the closure runs so
/// another call sampling during this write already sees the delivery.
fn stamped<T>(kind: PointerMoveKind, write: impl FnOnce() -> T) -> T {
    if kind == PointerMoveKind::Delivery {
        crate::no_steal::stamp_delivery();
    }
    write()
}

/// The only `SetCursorPos` call site in the crate.
pub fn set_cursor_pos(x: i32, y: i32, kind: PointerMoveKind) -> bool {
    stamped(kind, || unsafe { SetCursorPos(x, y) != 0 })
}

/// The only `SendInput` call site in the crate. Both pointer and keyboard
/// batches stamp: the process-wide epoch intentionally errs toward ambiguity.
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

    /// A post-call stamp fails this test: the closure reads the epoch at the
    /// instant the OS call would run. Restore must leave the epoch untouched.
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
