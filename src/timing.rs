//! MOBIUS_CPU_TIMINGS=1: how long each part of the editor's frame takes on the CPU, printed
//! about once a second. `mark("name")` ends the part called name (the time since the last mark).
use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

struct Timings {
    last: Instant,
    printed: Instant,
    frames: u32,
    totals: Vec<(&'static str, f64)>,
}

thread_local! {
    static T: RefCell<Timings> = RefCell::new(Timings { last: Instant::now(), printed: Instant::now(), frames: 0, totals: Vec::new() });
}

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MOBIUS_CPU_TIMINGS").is_some())
}

/// The start of a frame (what came before it isn't counted).
pub fn begin() {
    if !on() {
        return;
    }
    T.with(|t| {
        let mut t = t.borrow_mut();
        t.frames += 1;
        t.last = Instant::now();
        if t.printed.elapsed().as_secs_f32() >= 1.0 {
            let n = t.frames.max(1) as f64;
            let parts: Vec<String> = t.totals.iter().map(|(name, ms)| format!("{name} {:.2}", ms / n)).collect();
            println!("[cpu] {:.2} ms | {}", t.totals.iter().map(|(_, ms)| ms).sum::<f64>() / n, parts.join(" | "));
            t.totals.clear();
            t.frames = 0;
            t.printed = Instant::now();
        }
    });
}

pub fn mark(name: &'static str) {
    if !on() {
        return;
    }
    T.with(|t| {
        let mut t = t.borrow_mut();
        let ms = t.last.elapsed().as_secs_f64() * 1000.0;
        t.last = Instant::now();
        match t.totals.iter_mut().find(|(n, _)| *n == name) {
            Some((_, total)) => *total += ms,
            None => t.totals.push((name, ms)),
        }
    });
}
