//! Fault injection for tests. Named points in persistence and mutation code call
//! [`check`]; a test arms a point with [`fail_next`] and the next check on the same
//! thread returns an error. Unarmed checks cost one thread-local lookup, and nothing
//! outside Rust code can arm a point.

use std::cell::RefCell;
use std::collections::HashMap;

/// What a test runs at a point (see [`run_at`]).
#[cfg(debug_assertions)]
type Pause = Box<dyn FnOnce()>;

thread_local! {
    static ARMED: RefCell<HashMap<&'static str, u32>> = RefCell::new(HashMap::new());
    #[cfg(debug_assertions)]
    static PAUSES: RefCell<HashMap<&'static str, Pause>> = RefCell::new(HashMap::new());
}

/// Run `f` at the next check of `point` on this thread, to order it with other threads. In debug
/// builds only: a release has no such points.
#[cfg(debug_assertions)]
pub fn run_at(point: &'static str, f: impl FnOnce() + 'static) {
    PAUSES.with(|p| {
        p.borrow_mut().insert(point, Box::new(f));
    });
}

/// Make the next `times` checks of `point` on this thread fail (default once).
pub fn fail_next(point: &'static str) {
    fail_times(point, 1);
}

pub fn fail_times(point: &'static str, times: u32) {
    ARMED.with(|a| {
        a.borrow_mut().insert(point, times);
    });
}

/// Disarm every point on this thread.
pub fn reset() {
    ARMED.with(|a| a.borrow_mut().clear());
}

pub(crate) fn check(point: &'static str) -> anyhow::Result<()> {
    #[cfg(debug_assertions)]
    if let Some(f) = PAUSES.with(|p| p.borrow_mut().remove(point)) {
        f();
    }
    let fire = ARMED.with(|a| {
        let mut a = a.borrow_mut();
        match a.get_mut(point) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        }
    });
    if fire {
        anyhow::bail!("injected fault at {point}");
    }
    Ok(())
}
