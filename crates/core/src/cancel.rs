//! Cooperative cancellation of long computations.
//!
//! A caller that runs engine work on a worker thread wraps it in [`run`]
//! with a flag it can set from another thread. The long loops of the core
//! (per-face evaluation, fill, bridging, the through-iso walk, the mesh
//! tools) call [`check`]; once the flag is set, `check` unwinds out of the
//! computation with a [`Cancelled`] payload, which [`run`] turns into
//! `Err(Cancelled)`. Unwinding (instead of threading a result through every
//! function) keeps the engine's signatures as they are; the caller works on
//! a copy of the scene ([`crate::scene::Scene::fork`]) and throws it away
//! after a cancel, so nothing half-done is ever kept.
//!
//! The unwind uses [`std::panic::resume_unwind`], which does not run the
//! panic hook: a cancel is not reported as a crash. Code that catches
//! panics must pass a cancel on ([`is_cancel`], [`resume_if_cancel`]).
//!
//! Without [`run`] on the thread, `check` does nothing, so the CLI and
//! tests run as before.

use std::any::Any;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The unwind payload of a cancelled computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

thread_local! {
    static FLAG: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Run `f` so that [`check`] inside it stops it once `flag` is set. A
/// panic that is not a cancel unwinds on.
pub fn run<R>(flag: Arc<AtomicBool>, f: impl FnOnce() -> R) -> Result<R, Cancelled> {
    let prev = FLAG.with(|c| c.borrow_mut().replace(flag));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    FLAG.with(|c| *c.borrow_mut() = prev);
    match r {
        Ok(v) => Ok(v),
        Err(e) if is_cancel(&*e) => Err(Cancelled),
        Err(e) => std::panic::resume_unwind(e),
    }
}

/// True once the computation running on this thread was asked to stop.
pub fn requested() -> bool {
    FLAG.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
    })
}

/// Stop here if the computation was cancelled (unwinds to [`run`]).
#[inline]
pub fn check() {
    if requested() {
        std::panic::resume_unwind(Box::new(Cancelled));
    }
}

/// Whether a caught panic payload is a cancel.
pub fn is_cancel(payload: &(dyn Any + Send)) -> bool {
    payload.is::<Cancelled>()
}

/// Pass a cancel on through code that catches panics.
pub fn resume_if_cancel(payload: Box<dyn Any + Send>) -> Box<dyn Any + Send> {
    if is_cancel(&*payload) {
        std::panic::resume_unwind(payload);
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_without_run_does_nothing() {
        check();
        assert!(!requested());
    }

    #[test]
    fn a_set_flag_stops_the_work() {
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        let mut steps = 0;
        let r = run(flag, || {
            loop {
                steps += 1;
                if steps == 10 {
                    f2.store(true, Ordering::Relaxed);
                }
                check();
            }
        });
        assert_eq!(r, Err::<(), _>(Cancelled));
        assert_eq!(steps, 10);
        // The flag is gone with `run`.
        check();
    }

    #[test]
    fn work_that_finishes_returns_its_value() {
        let r = run(Arc::new(AtomicBool::new(false)), || 7);
        assert_eq!(r, Ok(7));
    }

    #[test]
    fn other_panics_unwind_on() {
        let r = std::panic::catch_unwind(|| {
            let _ = run(Arc::new(AtomicBool::new(false)), || panic!("real failure"));
        });
        let e = r.unwrap_err();
        assert!(!is_cancel(&*e));
    }

    #[test]
    fn nested_runs_restore_the_outer_flag() {
        let outer = Arc::new(AtomicBool::new(true));
        let r = run(outer, || {
            let inner = run(Arc::new(AtomicBool::new(false)), || 1);
            assert_eq!(inner, Ok(1));
            check();
            2
        });
        assert_eq!(r, Err(Cancelled), "the outer flag applies again");
    }
}
