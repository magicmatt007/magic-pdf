//! How long starting takes, step by step. The last start is written to
//! `startup.log` in magic-pdf's data folder, to find what makes a start slow.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();
static STEPS: Mutex<Vec<(u128, String)>> = Mutex::new(Vec::new());
static WRITTEN: AtomicBool = AtomicBool::new(false);

/// Milliseconds since the process started.
#[allow(dead_code)] // used on Windows
pub fn elapsed_ms() -> u128 {
    START.get_or_init(Instant::now).elapsed().as_millis()
}

/// Notes a step of starting, with the time since the process started.
pub fn mark(step: &str) {
    let ms = START.get_or_init(Instant::now).elapsed().as_millis();
    log::info!("start-up: {ms} ms: {step}");
    if let Ok(mut steps) = STEPS.lock() {
        steps.push((ms, step.to_string()));
    }
}

/// The first frame is on screen: notes it and writes the log (once).
pub fn first_frame() {
    if WRITTEN.swap(true, Ordering::Relaxed) {
        return;
    }
    mark("first frame drawn");
    write("startup.log");
}

/// Writes the steps noted so far to `name` in magic-pdf's data folder.
pub fn write(name: &str) {
    let Some(dir) = directories::ProjectDirs::from("", "", "magic-pdf").map(|d| d.data_local_dir().to_path_buf())
    else {
        return;
    };
    let mut text = format!("magic-pdf {} start, {}\n", env!("CARGO_PKG_VERSION"), crate::engine::pdf_date_now());
    if let Ok(steps) = STEPS.lock() {
        for (ms, step) in steps.iter() {
            text += &format!("{ms:>6} ms  {step}\n");
        }
    }
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(name), text);
}
