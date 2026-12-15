//! A timer given to an instance with `BashBuilder::timer`, under an executor
//! that is not tokio.

use std::future::{Future, IntoFuture};
use std::pin::{Pin, pin};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use bashkit::time::Timer;
use bashkit::{
    Bash, Builtin, BuiltinContext, Error, ExecResult, ExecutionLimits, LimitExceeded, async_trait,
};

/// A timer that sleeps a thread of its own for each sleep, then wakes the
/// task: the timer of an executor that is not tokio. It records how long each
/// sleep was asked to wait.
#[derive(Clone, Default)]
struct ThreadTimer {
    asked: Arc<Mutex<Vec<Duration>>>,
}

impl ThreadTimer {
    fn was_asked_for(&self, seconds: f64) -> bool {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .any(|asked| (asked.as_secs_f64() - seconds).abs() < 1e-6)
    }
}

#[derive(Default)]
struct Alarm {
    rung: bool,
    waker: Option<Waker>,
}

impl Timer for ThreadTimer {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        self.asked.lock().unwrap().push(duration);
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

/// Runs `work` on a thread of its own. A command that is never woken would
/// hang it, so it fails after 10 s.
fn within_10s<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, outcome) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(work());
    });
    outcome
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("`{what}` still runs after 10 s"))
}

/// A shell that waits on `timer`, with the `hang` builtin.
fn shell(limits: ExecutionLimits, timer: ThreadTimer) -> Bash {
    Bash::builder()
        .limits(limits)
        .timer(timer)
        .builtin("hang", Box::new(Hang))
        .build()
}

/// Runs `script` in a new shell on [`block_on`], with a timer of its own.
fn run(limits: ExecutionLimits, script: &'static str) -> (bashkit::Result<ExecResult>, Duration) {
    within_10s(script, move || {
        let mut bash = shell(limits, ThreadTimer::default());
        let start = Instant::now();
        let result = block_on(bash.exec(script));
        (result, start.elapsed())
    })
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
fn sleep_waits_on_the_instance_timer() {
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

#[test]
fn each_instance_waits_on_its_own_timer() {
    let (first, second) = (ThreadTimer::default(), ThreadTimer::default());
    let timers = (first.clone(), second.clone());
    within_10s("two shells", move || {
        let mut first = shell(ExecutionLimits::new(), timers.0);
        let mut second = shell(ExecutionLimits::new(), timers.1);
        block_on(first.exec("sleep 0.05")).unwrap();
        block_on(second.exec("sleep 0.02")).unwrap();
    });
    assert!(first.was_asked_for(0.05) && !first.was_asked_for(0.02));
    assert!(second.was_asked_for(0.02) && !second.was_asked_for(0.05));
}

#[cfg(feature = "bash_tool")]
#[test]
fn tool_request_timeout_waits_on_the_instance_timer() {
    use bashkit::{BashTool, Tool, ToolRequest};

    let response = within_10s("hang", || {
        let tool = BashTool::builder()
            .configure(|builder| {
                builder
                    .timer(ThreadTimer::default())
                    .builtin("hang", Box::new(Hang))
            })
            .build();
        let request = ToolRequest {
            commands: "hang".to_string(),
            timeout_ms: Some(50),
        };
        block_on(tool.execute(request))
    });
    assert_eq!(response.exit_code, 124, "{response:?}");
    assert_eq!(response.error.as_deref(), Some("timeout"));
}

// No timer given and no tokio runtime: native falls back to the no-timer path
// (blocking sleep, poll-checked timeout) instead of panicking ("there is no
// reactor running").
#[test]
fn native_without_runtime_or_timer_sleeps_without_panicking() {
    let (result, took) = within_10s("sleep 0.05; echo slept", || {
        let mut bash = Bash::new();
        let start = Instant::now();
        let result = block_on(bash.exec("sleep 0.05; echo slept"));
        (result, start.elapsed())
    });
    assert_eq!(result.unwrap().stdout, "slept\n");
    assert!(took >= Duration::from_millis(50), "{took:?}");
}

// TM-DOS-057 on the no-timer path: the blocking sleep stops at the execution
// deadline, and the command after it does not run.
#[test]
fn native_without_runtime_or_timer_keeps_the_execution_timeout() {
    let (result, took) = within_10s("sleep 5; echo after", || {
        let mut bash = Bash::builder()
            .limits(ExecutionLimits::new().timeout(Duration::from_millis(200)))
            .build();
        let start = Instant::now();
        let result = block_on(bash.exec("sleep 5; echo after"));
        (result, start.elapsed())
    });
    assert!(
        matches!(result, Err(Error::ResourceLimit(LimitExceeded::Timeout(_)))),
        "{result:?}"
    );
    assert!(took < Duration::from_secs(2), "{took:?}");
}

// With no timer, a sleep blocks the thread. A cancel set from another thread
// must still end the execution soon, not when the sleep ends.
#[test]
fn cancel_from_another_thread_stops_a_blocking_sleep() {
    let token = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let setter = Arc::clone(&token);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        setter.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let (result, took) = within_10s("sleep 5 (cancelled)", move || {
        let mut bash = Bash::new();
        let start = Instant::now();
        let result = block_on(
            bash.execute("sleep 5; echo after")
                .capture(1024)
                .cancel_with(token)
                .into_future(),
        );
        (result.map(|r| r.stdout.to_string()), start.elapsed())
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
}
