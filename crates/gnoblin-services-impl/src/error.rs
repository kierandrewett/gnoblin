//! The text of the last failure of a services call on this thread, which `gnoblin_services_last_error` reads, and the containment of a
//! table function: its panic is caught and its failure recorded, the way the core's and std's functions are.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use gnoblin_core::host::ErrorKind;
use gnoblin_core_abi as abi;
use gnoblin_object::Fail;

thread_local! {
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Records `fail` as this thread's last error: the symbol of its code, then the site it names (`Power#1.available`), then its words.
pub(crate) fn set_last(fail: &Fail) {
    set_text(format!(
        "{}: {}",
        ErrorKind::from_code(fail.code).symbol(),
        fail.full_text()
    ));
}

fn set_text(text: String) {
    LAST.with(|last| *last.borrow_mut() = text);
}

/// This thread's last-error text.
pub(crate) fn last_text() -> String {
    LAST.with(|last| last.borrow().clone())
}

/// Runs the body of the table function `name`: its code, or the code of its failure with the text recorded, or `E_PANIC` for a panic.
pub(crate) fn call(name: &'static str, body: impl FnOnce() -> Result<i32, Fail>) -> i32 {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(Ok(code)) => code,
        Ok(Err(fail)) => {
            set_last(&fail);
            fail.code
        }
        Err(_) => {
            set_text(format!("E_PANIC: a panic was caught in the services function `{name}`"));
            abi::E_PANIC
        }
    }
}
