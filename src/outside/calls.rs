//! Calls to the thread that works with the app, each with one time limit.
//!
//! An app that is busy may hold a call for many seconds, and is waited for up
//! to the limit. One whose window takes no messages at all for [`SILENT`]
//! hangs, and nothing more is waited for.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use winstage::Result;

use super::{NO_ANSWER, error};

/// As long as Windows itself waits until it calls a window hung.
pub const SILENT: Duration = Duration::from_secs(5);
/// A call that takes longer has the app's window asked whether it answers.
const PATIENCE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(10);

type Call<S> = Box<dyn FnOnce(&mut S) + Send>;
/// Whether the app's window takes messages now. May take a second.
type Answers = Arc<dyn Fn() -> bool + Send + Sync>;

/// Since when the window has not answered, and when it was asked last.
type Silence = Arc<Mutex<Option<(Instant, Instant)>>>;

pub struct Calls<S> {
    to: Sender<Call<S>>,
    /// How many calls were sent, and how many have returned.
    sent: usize,
    returned: Arc<AtomicUsize>,
    answers: Answers,
    silent: Silence,
    /// How long that may last.
    most: Duration,
    /// Somebody still waits for the call that runs now.
    wanted: Arc<AtomicBool>,
}

/// The other end, for the thread that does the work.
pub struct Work<S> {
    calls: Receiver<Call<S>>,
    returned: Arc<AtomicUsize>,
}

impl<S> Work<S> {
    /// Does what is asked until nobody can ask any more.
    pub fn run(self, state: &mut S) {
        for call in self.calls {
            call(state);
            self.returned.fetch_add(1, SeqCst);
        }
    }
}

/// Asks the window again and again while a call waits. Ends when dropped.
struct Watch(Arc<AtomicBool>);

impl Watch {
    fn start(answers: Answers, silent: Silence) -> Self {
        let over = Arc::new(AtomicBool::new(false));
        let stop = over.clone();
        std::thread::spawn(move || {
            while !stop.load(SeqCst) {
                let asked = Instant::now();
                let answers = answers();
                let mut silent = lock(&silent);
                let since = silent.map_or(asked, |(since, _)| since);
                *silent = (!answers).then_some((since, asked));
                drop(silent);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        Self(over)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl<S: 'static> Calls<S> {
    pub fn new(
        answers: impl Fn() -> bool + Send + Sync + 'static,
        most: Duration,
    ) -> (Self, Work<S>) {
        let (to, calls) = channel();
        let returned = Arc::new(AtomicUsize::new(0));
        let work = Work {
            calls,
            returned: returned.clone(),
        };
        let calls = Self {
            to,
            sent: 0,
            returned,
            answers: Arc::new(answers),
            silent: Arc::default(),
            most,
            wanted: Arc::default(),
        };
        (calls, work)
    }

    /// Tells work that takes long whether to go on. It stops when the caller
    /// has given up, so that the next call does not wait for it.
    pub fn wanted(&self) -> Arc<AtomicBool> {
        self.wanted.clone()
    }

    /// A call from before has not come back: the app holds it.
    pub fn stuck(&self) -> bool {
        self.returned.load(SeqCst) < self.sent
    }

    /// Has `what` done, and gives up after `limit`. A call from before that has
    /// not come back is waited for first, within the same limit.
    pub fn call<T: Send + 'static>(
        &mut self,
        limit: Duration,
        what: impl FnOnce(&mut S) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let end = Instant::now() + limit;
        // One that was silent before is asked at once.
        let patience = match *lock(&self.silent) {
            Some(_) => Duration::ZERO,
            None => PATIENCE,
        };
        let start = Instant::now();
        let mut watch = None;
        let (answers, silent, most) = (self.answers.clone(), self.silent.clone(), self.most);
        let mut goes_on = || {
            if watch.is_none() && start.elapsed() >= patience {
                watch = Some(Watch::start(answers.clone(), silent.clone()));
            }
            // What was so before this call may be over. And much can be told
            // of an app that hangs, such as its windows: that needs a moment.
            let hangs = lock(&silent)
                .is_some_and(|(since, asked)| asked >= start && since.elapsed() >= most);
            !(hangs && start.elapsed() >= PATIENCE) && Instant::now() < end
        };
        while self.stuck() {
            if !goes_on() {
                return Err(error(NO_ANSWER));
            }
            std::thread::sleep(POLL);
        }
        let (answer, answered) = channel();
        let call: Call<S> = Box::new(move |state| {
            let _ = answer.send(what(state));
        });
        self.wanted.store(true, SeqCst);
        if self.to.send(call).is_err() {
            return Err(error("the way into the app has ended"));
        }
        self.sent += 1;
        let answer = loop {
            match answered.recv_timeout(POLL) {
                Ok(answer) => break answer,
                Err(RecvTimeoutError::Timeout) if goes_on() => {}
                Err(_) => break Err(error(NO_ANSWER)),
            }
        };
        self.wanted.store(false, SeqCst);
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn start(answers: impl Fn() -> bool + Send + Sync + 'static, most: Duration) -> Calls<()> {
        let (calls, work) = Calls::new(answers, most);
        std::thread::spawn(move || work.run(&mut ()));
        calls
    }

    /// Comes back when the other end is dropped.
    fn hold(calls: &mut Calls<()>, limit: Duration) -> (Sender<()>, Result<()>) {
        let (free, held) = channel::<()>();
        let result = calls.call(limit, move |()| {
            let _ = held.recv();
            Ok(())
        });
        (free, result)
    }

    #[test]
    fn a_call_and_the_wait_for_the_one_before_share_one_limit() {
        let limit = Duration::from_millis(400);
        let mut calls = start(|| true, LONG);
        let (first, gave_up) = hold(&mut calls, limit);
        assert!(gave_up.is_err() && calls.stuck());
        // The one before goes on for half of the time, and this one for ever.
        let freed = std::thread::spawn(move || {
            std::thread::sleep(limit / 2);
            drop(first);
        });
        let begun = Instant::now();
        let (second, gave_up) = hold(&mut calls, limit);
        let took = begun.elapsed();
        assert!(gave_up.is_err());
        assert!(took >= limit && took < limit * 3 / 2, "{took:?}");
        freed.join().unwrap();
        drop(second);
        // And then it is as before.
        assert_eq!(calls.call(LONG, |()| Ok(7)).unwrap(), 7);
        assert!(!calls.stuck());
    }

    #[test]
    fn work_that_nobody_waits_for_ends() {
        let mut calls = start(|| true, LONG);
        let wanted = calls.wanted();
        let gave_up = calls.call(Duration::from_millis(100), move |()| {
            while wanted.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        });
        assert!(gave_up.is_err());
        assert_eq!(calls.call(LONG, |()| Ok(4)).unwrap(), 4);
    }

    #[test]
    fn a_busy_app_is_waited_for_and_one_that_hangs_is_not() {
        let answers = Arc::new(AtomicBool::new(true));
        let most = Duration::from_millis(300);
        let mut calls = start(
            {
                let answers = answers.clone();
                move || answers.load(SeqCst)
            },
            most,
        );
        // Far longer than an app may be silent, but it answers.
        let slow = calls.call(LONG, move |()| {
            std::thread::sleep(PATIENCE + 3 * most);
            Ok(1)
        });
        assert_eq!(slow.unwrap(), 1);

        answers.store(false, SeqCst);
        let begun = Instant::now();
        let (held, hung) = hold(&mut calls, LONG);
        assert_eq!(hung.unwrap_err().to_string(), NO_ANSWER);
        let first = begun.elapsed();
        assert!(first >= most && first < LONG / 4, "{first:?}");
        // What comes after it does not wait all over again.
        let begun = Instant::now();
        assert!(calls.call(LONG, |()| Ok(())).is_err());
        assert!(begun.elapsed() < LONG / 4);

        // What needs no word from the app is still done.
        drop(held);
        let quick = calls.call(LONG, |()| {
            std::thread::sleep(PATIENCE / 5);
            Ok(3)
        });
        assert_eq!(quick.unwrap(), 3);

        // It was not hung after all.
        answers.store(true, SeqCst);
        assert_eq!(calls.call(LONG, |()| Ok(2)).unwrap(), 2);
    }
}
