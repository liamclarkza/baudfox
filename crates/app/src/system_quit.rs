//! Asking the close guard when macOS ends the app: Quit in the Dock, logging out, restarting, shutting down.
//!
//! AppKit asks the app's delegate for leave with `applicationShouldTerminate:`. gpui's delegate does not answer that, and
//! AppKit takes silence for a yes. [`install`] adds the answer to gpui's class.

use std::cell::RefCell;
use std::ffi::CStr;
use std::panic::{AssertUnwindSafe, catch_unwind};

use gpui_kit::{App, AsyncApp};
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{class, ffi, msg_send, sel};

/// `NSApplicationTerminateReply`.
const CANCEL: usize = 0;
const NOW: usize = 1;

const GPUI_DELEGATE: &CStr = c"GPUIApplicationDelegate";

thread_local! {
    /// AppKit asks on the main thread, where the app lives.
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
}

/// Makes gpui's app delegate ask. Call before the app runs: AppKit looks at what its delegate can do when it gets it.
pub fn install() {
    let Some(delegate) = AnyClass::get(GPUI_DELEGATE) else {
        log::error!("There is no class {GPUI_DELEGATE:?}: macOS will end the app without asking.");
        return;
    };
    let method: extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize = should_terminate;
    // SAFETY: the function takes and returns what the type string says (an unsigned long; self, the selector and an
    // object), which is what AppKit expects of this method. Methods may be added to a class at any time.
    let added = unsafe {
        let method =
            std::mem::transmute::<extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize, Imp>(method);
        let delegate = std::ptr::from_ref(delegate).cast_mut();
        ffi::class_addMethod(delegate, sel!(applicationShouldTerminate:), method, c"Q@:@".as_ptr())
    };
    if added.is_false() {
        log::error!("gpui answers applicationShouldTerminate: itself now: the close guard may not be asked.");
    }
}

/// Sets the app whose guard is asked. Call on the main thread once it runs. Until then macOS is always let.
pub fn connect(cx: &App) {
    APP.set(Some(cx.to_async()));
}

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    // `cx.quit()` comes by here too, and whoever calls that has asked already.
    if !told_from_outside() {
        return NOW;
    }
    let Some(app) = APP.with_borrow(Clone::clone) else { return NOW };
    // gpui panics if it is in the middle of something, and a panic must not get into AppKit.
    match catch_unwind(AssertUnwindSafe(|| app.update(crate::app::may_quit))) {
        Ok(true) => NOW,
        Ok(false) | Err(_) => CANCEL,
    }
}

/// Whether the app is ending because of an Apple event, which is how the Dock, the login window and other apps ask.
fn told_from_outside() -> bool {
    const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
    const QUIT: u32 = u32::from_be_bytes(*b"quit");
    // SAFETY: these methods exist with these signatures in every macOS, and the event is used only here, while it lives.
    unsafe {
        let manager: *mut AnyObject = msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
        let event: *mut AnyObject = msg_send![manager, currentAppleEvent];
        if event.is_null() {
            return false;
        }
        let (class, id): (u32, u32) = (msg_send![event, eventClass], msg_send![event, eventID]);
        (class, id) == (CORE_EVENT, QUIT)
    }
}
