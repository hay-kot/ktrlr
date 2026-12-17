//! Counts for `scripts/bench.py`: how often the window and terminals are drawn.
//! With KTRLR_APP_BENCH=<file>, one JSON line per second goes there.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub static WINDOW: AtomicU64 = AtomicU64::new(0);
pub static TERMINAL: AtomicU64 = AtomicU64::new(0);
pub static GRID: AtomicU64 = AtomicU64::new(0);
/// Terminal rows whose drawing was built again (the rest were kept).
pub static ROWS: AtomicU64 = AtomicU64::new(0);
/// Microseconds spent in the window's own render.
pub static WINDOW_US: AtomicU64 = AtomicU64::new(0);

/// Microseconds from the window's render to the end of its paint: the
/// main thread's work for a frame, before the GPU.
pub static FRAME_US: AtomicU64 = AtomicU64::new(0);
static FRAME_START: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

pub fn frame_start() {
    static RENDERS: AtomicU64 = AtomicU64::new(0);
    if RENDERS.fetch_add(1, Relaxed) < 40 {
        crate::launch_log::mark("window_render", "");
    }
    *FRAME_START.lock().unwrap() = Some(std::time::Instant::now());
}

/// Put last in the window: painted last, it ends the frame's clock.
pub fn frame_end() -> impl gpui::IntoElement {
    gpui::canvas(
        |_, _, _| {},
        |_, _, _, _| {
            static PAINTS: AtomicU64 = AtomicU64::new(0);
            if PAINTS.fetch_add(1, Relaxed) < 40 {
                crate::launch_log::mark("window_paint", "");
            }
            if let Some(t) = FRAME_START.lock().unwrap().take() {
                let us = t.elapsed().as_micros() as u64;
                FRAME_US.fetch_add(us, Relaxed);
                if ENABLED.load(Relaxed) {
                    FRAMES.lock().unwrap().push(us.min(u32::MAX as u64) as u32);
                }
            }
        },
    )
}

/// The mods runtime's totals so far (scripts run, native rebuilds), copied
/// in by the window.
pub static SCRIPT_RENDERS: AtomicU64 = AtomicU64::new(0);
pub static SCRIPT_US: AtomicU64 = AtomicU64::new(0);
pub static MATERIALIZE: AtomicU64 = AtomicU64::new(0);
pub static MATERIALIZE_US: AtomicU64 = AtomicU64::new(0);

pub fn note_mods(m: &ktrlr_shell::metrics::RuntimeMetrics) {
    SCRIPT_RENDERS.store(m.script_renders(), Relaxed);
    SCRIPT_US.store(m.script_render_time().as_micros() as u64, Relaxed);
    MATERIALIZE.store(m.materializations(), Relaxed);
    MATERIALIZE_US.store(m.materialize_time().as_micros() as u64, Relaxed);
}

/// Adds the time until it's dropped to a counter.
pub struct Timed(&'static AtomicU64, std::time::Instant);

pub fn timed(c: &'static AtomicU64) -> Timed {
    Timed(c, std::time::Instant::now())
}

impl Drop for Timed {
    fn drop(&mut self) {
        self.0.fetch_add(self.1.elapsed().as_micros() as u64, Relaxed);
    }
}

pub fn count(c: &AtomicU64) {
    c.fetch_add(1, Relaxed);
}

/// The Drive table's work per frame: its render (laying out what shows) and its canvas paint, while a bench runs.
pub static TABLE_FRAMES: AtomicU64 = AtomicU64::new(0);
pub static TABLE_RENDER_US: AtomicU64 = AtomicU64::new(0);
pub static TABLE_PAINT_US: AtomicU64 = AtomicU64::new(0);
pub static TABLE_CELLS: AtomicU64 = AtomicU64::new(0);
/// Each table frame's render plus paint, in microseconds, for the percentiles a bench line reports.
static TABLE_FRAME_US: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
static TABLE_PENDING_US: AtomicU64 = AtomicU64::new(0);

pub fn table_render(took: std::time::Duration) {
    let us = took.as_micros() as u64;
    TABLE_RENDER_US.fetch_add(us, Relaxed);
    TABLE_PENDING_US.store(us, Relaxed);
}

pub fn table_paint(took: std::time::Duration, cells: usize) {
    let us = took.as_micros() as u64;
    TABLE_FRAMES.fetch_add(1, Relaxed);
    TABLE_PAINT_US.fetch_add(us, Relaxed);
    TABLE_CELLS.fetch_add(cells as u64, Relaxed);
    if ENABLED.load(Relaxed) {
        let frame = us + TABLE_PENDING_US.swap(0, Relaxed);
        TABLE_FRAME_US.lock().unwrap().push(frame.min(u32::MAX as u64) as u32);
    }
}

static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Each window frame's render to paint, in microseconds.
static FRAMES: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

#[derive(Default)]
struct Part {
    renders: u64,
    us: u64,
    max_us: u64,
    /// How often the view asked to be drawn again.
    notifies: u64,
}

/// What each view cost since the last line. A view's children draw after its own render, so no time counts twice,
/// except in the parts of the window's render (`part`).
static PARTS: std::sync::Mutex<std::collections::BTreeMap<&'static str, Part>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
static WATCHED: std::sync::Mutex<std::collections::BTreeSet<gpui::EntityId>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

pub struct PartTimer(&'static str, std::time::Instant);

impl Drop for PartTimer {
    fn drop(&mut self) {
        let us = self.1.elapsed().as_micros() as u64;
        let mut parts = PARTS.lock().unwrap();
        let part = parts.entry(self.0).or_default();
        part.renders += 1;
        part.us += us;
        part.max_us = part.max_us.max(us);
    }
}

/// Times a piece of a render until the answer is dropped.
pub fn part(name: &'static str) -> Option<PartTimer> {
    ENABLED.load(Relaxed).then(|| PartTimer(name, std::time::Instant::now()))
}

/// Times a view's render, and counts from its first one how often it asks for another.
pub fn view<T: 'static>(name: &'static str, cx: &mut gpui::Context<T>) -> Option<PartTimer> {
    let timer = part(name)?;
    if WATCHED.lock().unwrap().insert(cx.entity_id()) {
        cx.observe_self(move |_, _| PARTS.lock().unwrap().entry(name).or_default().notifies += 1).detach();
    }
    Some(timer)
}

/// How late the UI thread's beat came, in microseconds: the pauses that `ui_watch` is too coarse to log.
static LATE: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

pub fn beat_late(late: std::time::Duration) {
    if ENABLED.load(Relaxed) {
        LATE.lock().unwrap().push(late.as_micros().min(u32::MAX as u128) as u32);
    }
}

/// The 50th and 99th percentile and the most of the samples since the last call, in milliseconds.
fn percentiles(samples: &std::sync::Mutex<Vec<u32>>) -> (f64, f64, f64) {
    let mut frames = std::mem::take(&mut *samples.lock().unwrap());
    if frames.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    frames.sort_unstable();
    let at = |q: f64| frames[((frames.len() - 1) as f64 * q).round() as usize] as f64 / 1000.0;
    (at(0.5), at(0.99), at(1.0))
}

pub fn start() {
    let Some(path) = std::env::var_os("KTRLR_APP_BENCH") else { return };
    ENABLED.store(true, Relaxed);
    std::thread::spawn(move || {
        use std::io::Write;
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
        let mut last = [0u64; 4];
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let now = [SCRIPT_RENDERS.load(Relaxed), SCRIPT_US.load(Relaxed), MATERIALIZE.load(Relaxed), MATERIALIZE_US.load(Relaxed)];
            let d: Vec<u64> = now.iter().zip(last).map(|(n, l)| n.saturating_sub(l)).collect();
            last = now;
            let (table_p50, table_p99, table_max) = percentiles(&TABLE_FRAME_US);
            let (frame_p50, frame_p99, frame_max) = percentiles(&FRAMES);
            let (_, _, late_max) = percentiles(&LATE);
            let parts: serde_json::Map<String, serde_json::Value> = std::mem::take(&mut *PARTS.lock().unwrap())
                .into_iter()
                .map(|(name, p)| (name.to_owned(), serde_json::json!({ "renders": p.renders, "ms": p.us as f64 / 1000.0, "max_ms": p.max_us as f64 / 1000.0, "notifies": p.notifies })))
                .collect();
            let parts = serde_json::Value::Object(parts);
            let _ = writeln!(
                f,
                r#"{{"t":{t},"scripts":{},"script_ms":{},"materialize":{},"materialize_ms":{},"window":{},"terminal":{},"grid":{},"rows":{},"window_ms":{},"frame_ms":{},"table_frames":{},"table_render_ms":{},"table_paint_ms":{},"table_cells":{},"table_p50_ms":{table_p50},"table_p99_ms":{table_p99},"table_max_ms":{table_max},"frame_p50_ms":{frame_p50},"frame_p99_ms":{frame_p99},"frame_max_ms":{frame_max},"ui_late_max_ms":{late_max},"parts":{parts}}}"#,
                d[0],
                d[1] as f64 / 1000.0,
                d[2],
                d[3] as f64 / 1000.0,
                WINDOW.swap(0, Relaxed),
                TERMINAL.swap(0, Relaxed),
                GRID.swap(0, Relaxed),
                ROWS.swap(0, Relaxed),
                WINDOW_US.swap(0, Relaxed) as f64 / 1000.0,
                FRAME_US.swap(0, Relaxed) as f64 / 1000.0,
                TABLE_FRAMES.swap(0, Relaxed),
                TABLE_RENDER_US.swap(0, Relaxed) as f64 / 1000.0,
                TABLE_PAINT_US.swap(0, Relaxed) as f64 / 1000.0,
                TABLE_CELLS.swap(0, Relaxed),
            );
        }
    });
}
