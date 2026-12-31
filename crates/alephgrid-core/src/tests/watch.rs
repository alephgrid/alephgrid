//! A test case with a time limit that tells what it was doing when it did not end in time.
use std::io::Write;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a case that passed its limit may go on, to tell a slow one from one that never ends.
const LATE: Duration = Duration::from_secs(300);
/// Names a file that gets a line with the time of every case, to measure them in a loop.
const TIMES: &str = "ALEPHGRID_TEST_TIMES";
/// Seconds that take the place of every limit, to catch a case that only takes unusually long.
const LIMIT: &str = "ALEPHGRID_TEST_LIMIT";

struct Steps {
    since: Instant,
    lines: Mutex<Vec<String>>,
}

thread_local! {
    static STEPS: std::cell::RefCell<Option<Arc<Steps>>> = const { std::cell::RefCell::new(None) };
}

/// Note what the case on this thread does next. Shown only when the case fails or takes too long.
pub(super) fn step(what: impl std::fmt::Display) {
    STEPS.with_borrow(|steps| {
        if let Some(s) = steps {
            s.lines.lock().unwrap().push(format!("{:>9.3} s  {what}", s.since.elapsed().as_secs_f64()));
        }
    });
}

/// Past what the test runner holds back until a test has ended: it may never end.
fn to_the_screen(text: &str) {
    let _ = std::io::stderr().write_all(format!("{text}\n").as_bytes());
}

/// What every thread of this process is doing, as a file in the `tmp` folder of the target.
fn sample() -> String {
    if !cfg!(target_os = "macos") {
        return "no sample: only taken on macOS".into();
    }
    // The program is in `<target>/debug/deps`.
    let Some(folder) = std::env::current_exe().ok().and_then(|p| Some(p.ancestors().nth(3)?.join("tmp"))) else { return "no sample: the target folder was not found".into() };
    let _ = std::fs::create_dir_all(&folder);
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let file = folder.join(format!("did-not-end-{}-{at}.txt", std::process::id()));
    match std::process::Command::new("/usr/bin/sample").arg(std::process::id().to_string()).args(["5", "-file"]).arg(&file).output() {
        Ok(out) if out.status.success() => format!("sample: {}", file.display()),
        Ok(out) => format!("no sample: {}", String::from_utf8_lossy(&out.stderr)),
        Err(e) => format!("no sample: {e}"),
    }
}

/// Run `check` on a thread of its own, which may panic or never end. What went wrong, if anything.
pub(super) fn within<T: std::fmt::Debug + Copy + Send + 'static>(limit: Duration, case: T, check: fn(T)) -> Result<(), String> {
    let limit = std::env::var(LIMIT).ok().and_then(|s| s.parse().ok()).map_or(limit, Duration::from_secs);
    within_or(limit, LATE, case, check, |text| to_the_screen(&text()))
}

fn within_or<T: std::fmt::Debug + Copy + Send + 'static>(limit: Duration, late: Duration, case: T, check: fn(T), say: fn(&dyn Fn() -> String)) -> Result<(), String> {
    let steps = Arc::new(Steps { since: Instant::now(), lines: Mutex::default() });
    let (done, ended) = channel();
    let noted = steps.clone();
    std::thread::spawn(move || {
        STEPS.set(Some(noted));
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(case)));
        let _ = done.send(out.map_err(|e| e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()));
    });
    let so_far = || format!("steps of {case:?}:\n{}", steps.lines.lock().unwrap().join("\n"));
    let out = match ended.recv_timeout(limit) {
        Ok(out) => out.map_err(|why| if steps.lines.lock().unwrap().is_empty() { why } else { format!("{why}\n{}", so_far()) }),
        Err(_) => {
            say(&|| format!("{case:?} did not end within {} s, {}", limit.as_secs_f64(), so_far()));
            say(&sample);
            let end = match ended.recv_timeout(late) {
                Ok(out) => format!("ended late, after {:.1} s: {out:?}", steps.since.elapsed().as_secs_f64()),
                Err(_) => format!("did not end within {:.1} s", steps.since.elapsed().as_secs_f64()),
            };
            let end = format!("{case:?} {end}\n{}", so_far());
            say(&|| end.clone());
            Err(end)
        }
    };
    if let Some(file) = std::env::var_os(TIMES) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
            let test = std::thread::current().name().unwrap_or_default().to_string();
            let _ = f.write_all(format!("{:.3}\t{test}\t{case:?}\t{}\n", steps.since.elapsed().as_secs_f64(), out.is_ok()).as_bytes());
        }
    }
    out
}

#[test]
fn a_case_that_takes_too_long_says_where_it_was() {
    let ms = Duration::from_millis;
    let slow = |case: &'static str| {
        step("the first step");
        if case == "slow" {
            std::thread::sleep(Duration::from_millis(300));
        }
        step("the last step");
        assert!(case != "wrong", "it is wrong");
    };
    // Says nothing here, and so takes no sample.
    assert_eq!(within_or(ms(60_000), ms(1), "quick", slow, |_| ()), Ok(()));
    let wrong = within_or(ms(60_000), ms(1), "wrong", slow, |_| ()).unwrap_err();
    assert!(wrong.starts_with("it is wrong") && wrong.contains("the last step"), "{wrong}");
    let late = within_or(ms(50), ms(60_000), "slow", slow, |_| ()).unwrap_err();
    assert!(late.contains("ended late") && late.contains("the first step") && late.contains("the last step"), "{late}");
}
