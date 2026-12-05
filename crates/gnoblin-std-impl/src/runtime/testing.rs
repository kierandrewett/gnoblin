//! What a test of the library may read and change: the notices it reported, and whether the stock focus policy runs.

use std::cell::RefCell;

thread_local! {
    static NOTES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Keeps a line the library reported, for [`take_diagnostics`].
pub(crate) fn note(line: &str) {
    NOTES.with(|notes| notes.borrow_mut().push(line.to_owned()));
}

/// The lines the library reported (a handler that threw, a refusal) since the last call, in order.
pub fn take_diagnostics() -> Vec<String> {
    NOTES.with(|notes| std::mem::take(&mut *notes.borrow_mut()))
}

/// Stops the stock focus policy of every runtime of this thread: the test's plugin has a focus policy of its own, as the recorded
/// TypeScript library does.
pub fn stop_stock_focus() {
    for rt in super::all() {
        crate::policy::stop_focus(&rt);
    }
}
