// This integration build keeps subprocess work outside the PipeWire callback.
// Only the worker owns target.object writes. Closing its stdin requests cleanup.
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

// Set before closing worker stdin so a normal shutdown never looks like a crash.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WORKER: Mutex<Option<Child>> = Mutex::new(None);
static ROUTE_BYPASS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(crate) fn route_bypass() -> bool {
    ROUTE_BYPASS.load(std::sync::atomic::Ordering::Relaxed)
}

fn requires_bypass(line: &str) -> bool {
    line.split(';').nth(4) == Some("bypass")
}

static ACTIVE: Mutex<Option<Report>> = Mutex::new(None);

pub fn instance() -> String {
    format!("ov-{}", std::process::id())
}

// The worker emits a status every tick even without audio. A bounded
// notification channel never accumulates a backlog of old heartbeats.
fn watch_reports(rx: std::sync::mpsc::Receiver<()>, timeout: Duration) -> bool {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        match rx.recv_timeout(timeout) {
            Ok(()) => continue,
            Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => return true,
        }
    }
}

// Arm after the timer has fired. A short confirmation interval lets
// a resumed process drain a delayed timer before declaring a stall.
fn loop_expired(rx: std::sync::mpsc::Receiver<()>, limit: Duration, grace: Duration) -> bool {
    use std::sync::mpsc::RecvTimeoutError::{Disconnected,Timeout};
    if rx.recv().is_err() { return false; }
    loop {
        match rx.recv_timeout(limit) {
            Ok(()) => continue,
            Err(Disconnected) => return false,
            Err(Timeout) => match rx.recv_timeout(grace) {
                Ok(()) => continue,
                Err(Disconnected) => return false,
                Err(Timeout) => return true,
            },
        }
    }
}

pub(crate) fn main_loop_watch() -> std::sync::mpsc::SyncSender<()> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        if loop_expired(rx,Duration::from_secs(5),Duration::from_millis(750))
            && STOPPING.compare_exchange(false,true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire).is_ok()
        {
            // Never wait for the stalled thread to release a lock.
            if let Ok(mut guard) = WORKER.try_lock() {
                if let Some(child) = guard.as_mut() { let _ = child.kill(); }
            }
            std::process::exit(73);
        }
    });
    tx
}

pub fn start() -> std::io::Result<()> {
    let mut child = Command::new("python3")
        .args(["-I", "-u", "-c", include_str!("selective.py"), &instance()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let (pulse, reports) = std::sync::mpsc::sync_channel(1);
    *WORKER.lock().unwrap() = Some(child);
    std::thread::spawn(move || {
        if watch_reports(reports, Duration::from_secs(30))
            && STOPPING.compare_exchange(false, true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire).is_ok()
        {
            // Only signal the child we still own. Killing it also releases
            // stdout so a launcher waiting on the child can finish.
            if let Some(child) = WORKER.lock().unwrap().as_mut() {
                let _ = child.kill();
            }
            std::process::exit(72);
        }
    });
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let report = parse(&line);
            ROUTE_BYPASS.store(report.is_none() || requires_bypass(&line),
                std::sync::atomic::Ordering::Relaxed);
            if report.is_some() {
                let _ = pulse.try_send(());
            }
            *ACTIVE.lock().unwrap() = report;
        }
        if !STOPPING.load(std::sync::atomic::Ordering::Acquire) {
            // Keep the last bridge intact until disconnect. Removing just the
            // speaker links would leave a live sink with nowhere to send audio.
            eprintln!("OV-ROUTE worker lost, disconnecting OneVolume for fallback");
            std::process::exit(70);
        }
        *ACTIVE.lock().unwrap() = None;
        eprintln!("OV-ROUTE worker stopped");
    });
    enable(true);
    Ok(())
}

pub fn enable(value: bool) {
    if let Some(input) = WORKER.lock().unwrap().as_mut().and_then(|c| c.stdin.as_mut()) {
        if let Err(err) = input.write_all(if value { b"1" } else { b"0" }) {
            eprintln!("OV-ROUTE worker unavailable: {err}");
        }
    }
}

pub fn state() -> Report {
    ACTIVE.lock().unwrap().clone().unwrap_or_default()
}

pub fn shutdown() {
    STOPPING.store(true, std::sync::atomic::Ordering::Release);
    let Some(mut child) = WORKER.lock().unwrap().take() else { return };
    drop(child.stdin.take());
    let limit = Instant::now() + Duration::from_secs(4);
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= limit {
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[derive(Default, Clone)]
pub struct Report {
    pub ready: bool,
    pub count: usize,
    pub detected: Option<String>,
    pub online: bool,
    observed: Option<Instant>,
    plan: Option<(bool, [u32; 6])>,
}

fn parse(line: &str) -> Option<Report> {
    let mut fields = line.split(';');
    let ready = fields.next()? == "1";
    let count = fields.next()?.parse().ok()?;
    let names = fields.next()?;
    let plan = fields.next()?.split_once(':').and_then(|(verb, ids)| {
        let values = ids.split(',').map(str::parse::<u32>).collect::<Result<Vec<_>, _>>().ok()?;
        Some((verb == "make", <[u32; 6]>::try_from(values).ok()?))
    });
    Some(Report { ready, count, detected: (!names.is_empty()).then(|| names.to_owned()),
        online: true, observed: Some(Instant::now()), plan })
}

#[derive(Default)]
pub struct Output {
    pair: Option<[u32; 6]>,
    attempts: u8,
    last_missing: Option<Instant>,
    links: Vec<pipewire::link::Link>,
    missing: u8,
}

impl Output {
    fn request(&mut self, state: &Report) -> Option<[u32; 6]> {
        if self.pair != state.plan.map(|(_, ids)| ids) {
            self.links.clear();
            self.pair = state.plan.map(|(_, ids)| ids);
            self.attempts = 0;
            self.last_missing = None;
            self.missing = 0;
        }
        let (make, ids) = state.plan?;
        if !make {
            self.missing = 0;
            self.last_missing = None;
            if state.ready { self.attempts = 0; }
            return None;
        }
        // The timer may see the same snapshot repeatedly during a worker stall.
        if self.last_missing == state.observed || self.attempts >= 3 {
            return None;
        }
        self.last_missing = state.observed;
        self.missing += 1;
        if self.missing < (2 << self.attempts) { return None; }
        self.missing = 0;
        self.attempts += 1;
        Some(ids)
    }

    pub fn update(&mut self, core: &pipewire::core::CoreRc, state: &Report) {
        let Some([src, sink, left, right, fl, fr]) = self.request(state) else { return };
        // Only discard our stale handles after repeated empty snapshots.
        self.links.clear();
        for (out, input) in [(left, fl), (right, fr)] {
            let props = pipewire::properties::properties! {
                "link.output.node" => src.to_string(),
                "link.output.port" => out.to_string(),
                "link.input.node" => sink.to_string(),
                "link.input.port" => input.to_string(),
                "object.linger" => "false",
            };
            match core.create_object::<pipewire::link::Link>("link-factory", &props) {
                Ok(link) => self.links.push(link),
                Err(err) => {
                    self.links.clear();
                    eprintln!("OV-ROUTE output link error {err}");
                    return;
                }
            }
        }
        eprintln!("OV-ROUTE requested output {src} -> {sink} FL/FR");
    }
}

#[test]
fn detection_is_independent_from_processing() {
    let r = parse("0;0;Brave, VLC;make:84,51,68,61,20,21").unwrap();
    assert_eq!(r.detected.as_deref(), Some("Brave, VLC"));
    assert_eq!(r.count, 0);
    assert!(!r.ready);
    assert_eq!(r.plan, Some((true,[84,51,68,61,20,21])));
    let r = parse("1;1;VLC;keep:84,51,68,61,20,21").unwrap();
    assert!(r.ready);
    assert_eq!(r.count, 1);
}

#[cfg(test)]
mod routing_watch_tests {
    use super::*;
    #[test]
    fn silence_with_sender_alive_times_out() {
        let (_tx, rx) = std::sync::mpsc::sync_channel(1);
        assert!(watch_reports(rx, Duration::from_millis(10)));
    }
    #[test]
    fn worker_disconnect_is_distinct_from_freeze() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.try_send(()).unwrap();
        assert!(tx.try_send(()).is_err());
        drop(tx);
        assert!(!watch_reports(rx, Duration::from_millis(10)));
    }
    #[test]
    fn idle_router_report_counts() {
        assert!(parse("0;0;;").is_some());
        assert!(parse("1;0;;").is_some());
        assert!(parse("invalid").is_none());
    }
}

#[test]
fn external_audio_bypasses_without_losing_links() {
    let line = "1;0;VLC;keep:84,51,68,61,20,21;bypass";
    assert!(requires_bypass(line));
    assert!(!requires_bypass("1;1;VLC;keep:84,51,68,61,20,21"));
    assert!(parse(line).unwrap().plan.is_some());
}

#[cfg(test)]
mod loop_watch_tests {
    use super::*;
    #[test]
    fn timer_silence_expires_after_first_pulse() {
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        tx.try_send(()).unwrap();
        assert!(loop_expired(rx,Duration::from_millis(5),Duration::from_millis(5)));
    }
    #[test]
    fn shutdown_is_not_a_stall() {
        for started in [false,true] {
            let (tx,rx)=std::sync::mpsc::sync_channel(1);
            if started { tx.try_send(()).unwrap(); }
            drop(tx);
            assert!(!loop_expired(rx,Duration::ZERO,Duration::ZERO));
        }
    }
}

#[test]
fn missing_output_retries_only_on_fresh_reports_and_stops() {
    let mut output = Output::default();
    let mut report = parse("0;0;;make:84,51,68,61,20,21").unwrap();
    let start = Instant::now();
    for tick in 1..=40 {
        report.observed = Some(start + Duration::from_millis(tick * 500));
        assert_eq!(output.request(&report).is_some(), matches!(tick, 2 | 6 | 14));
        assert!(output.request(&report).is_none());
    }
    let ready = parse("1;0;;keep:84,51,68,61,20,21").unwrap();
    assert!(output.request(&ready).is_none());
    assert!(output.request(&report).is_none());
    report.observed = Some(start + Duration::from_secs(21));
    assert!(output.request(&report).is_some());
}

#[test]
fn changed_or_external_wiring_cancels_pending_output_requests() {
    let mut output = Output::default();
    let a = parse("0;0;;make:84,51,68,61,20,21").unwrap();
    let b = parse("0;0;;make:84,52,68,61,22,23").unwrap();
    let external = parse("0;0;;keep:84,52,68,61,22,23").unwrap();
    for report in [&a, &b, &external, &b, &Report::default(), &b] {
        assert!(output.request(report).is_none());
    }
}
