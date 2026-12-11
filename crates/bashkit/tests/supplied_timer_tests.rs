//! A timer the embedder supplies with `bashkit::time::set_timer`, under an
//! executor that is not tokio. The timer is set for the whole process, so
//! these tests need their own binary.

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Once};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use bashkit::time::{Timer, set_timer};
use bashkit::{
    Bash, Builtin, BuiltinContext, Error, ExecResult, ExecutionLimits, LimitExceeded, async_trait,
};

/// A timer that sleeps a thread of its own for each sleep, then wakes the
/// task: the timer of an executor that is not tokio.
struct ThreadTimer;

#[derive(Default)]
struct Alarm {
    rung: bool,
    waker: Option<Waker>,
}

impl Timer for ThreadTimer {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let alarm = Arc::new(Mutex::new(Alarm::default()));
        let ringer = Arc::clone(&alarm);
        std::thread::spawn(move || {
            std::thread::sleep(duration);
            let mut alarm = ringer.lock().unwrap();
            alarm.rung = true;
            if let Some(waker) = alarm.waker.take() {
                waker.wake();
            }
        });
        Box::pin(std::future::poll_fn(move |cx| {
            let mut alarm = alarm.lock().unwrap();
            if alarm.rung {
                Poll::Ready(())
            } else {
                alarm.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    }
}

/// An executor with no tokio runtime: it polls the future, and parks the
/// thread until something wakes it.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
        std::thread::park();
    }
}

/// Runs `script` in a new shell on [`block_on`], with the timer set. A
/// command that is never woken would hang it, so it fails after 10 s.
fn run(limits: ExecutionLimits, script: &'static str) -> (bashkit::Result<ExecResult>, Duration) {
    static SET: Once = Once::new();
    SET.call_once(|| set_timer(ThreadTimer).expect("no timer is set before"));

    let (done, outcome) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bash = Bash::builder()
            .limits(limits)
            .builtin("hang", Box::new(Hang))
            .build();
        let start = Instant::now();
        let result = block_on(bash.exec(script));
        let _ = done.send((result, start.elapsed()));
    });
    outcome
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("`{script}` still runs after 10 s"))
}

/// `hang`: waits for something that never comes, and never wakes its task.
struct Hang;

#[async_trait]
impl Builtin for Hang {
    async fn execute(&self, _ctx: BuiltinContext<'_>) -> bashkit::Result<ExecResult> {
        std::future::pending().await
    }
}

#[test]
fn sleep_waits_on_the_supplied_timer() {
    let (result, took) = run(ExecutionLimits::new(), "sleep 0.05; echo slept");
    assert_eq!(result.unwrap().stdout, "slept\n");
    assert!(took >= Duration::from_millis(50), "{took:?}");
}

#[test]
fn timeout_command_ends_a_command_that_never_wakes() {
    let (result, took) = run(ExecutionLimits::new(), "timeout 0.05 hang; echo $?");
    assert_eq!(result.unwrap().stdout, "124\n");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn execution_timeout_ends_a_command_that_never_wakes() {
    let limits = ExecutionLimits::new().timeout(Duration::from_millis(50));
    let (result, _) = run(limits, "hang");
    assert!(
        matches!(result, Err(Error::ResourceLimit(LimitExceeded::Timeout(_)))),
        "{result:?}"
    );
}
