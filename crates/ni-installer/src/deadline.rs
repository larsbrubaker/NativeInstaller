//! A time limit on a Windows call that can hang, used by [`crate::logon_task::Scheduler`].
//!
//! When the Task Scheduler service hangs (event 7011 in the System log), a call into it blocks
//! in RPC for good. The call cannot be cancelled, so it runs on a thread of its own: on a
//! timeout the caller moves on, and the thread is left to finish or to end with the process.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// `work`'s result, or `None` when it has not finished within `limit`. A panic in `work` is
/// re-raised here, as if it had run on this thread.
pub fn run<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (send, receive) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        // The receiver is gone only after a timeout; the result is unwanted then.
        let _ = send.send(work());
    });
    match receive.recv_timeout(limit) {
        Ok(value) => Some(value),
        Err(RecvTimeoutError::Timeout) => None,
        // The sender dropped without sending: `work` panicked.
        Err(RecvTimeoutError::Disconnected) => match worker.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::run;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_quick_call_answers() {
        assert_eq!(run(Duration::from_secs(5), || 42), Some(42));
    }

    #[test]
    fn a_hung_call_is_abandoned_at_the_limit() {
        // The call blocks until the test releases it, after the limit has passed.
        let (release, hung) = mpsc::channel::<()>();
        let answer = run(Duration::from_millis(20), move || {
            let _ = hung.recv();
            1
        });
        assert_eq!(answer, None);
        drop(release);
    }

    #[test]
    #[should_panic(expected = "the call blew up")]
    fn a_panic_is_raised_in_the_caller() {
        run(Duration::from_secs(5), || panic!("the call blew up"));
    }
}
