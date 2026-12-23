//! The popup a new user sees when FFmpeg is missing. Alone in this file because it
//! changes an environment variable, which every test in a process shares.
#![cfg(unix)]

use std::path::Path;
use std::time::{Duration, Instant};

use cutdeck::app::{App, Prefs};
use cutdeck::ffmpeg;
use eframe::egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};

type Ui = Harness<'static, Option<App>>;

fn wait(h: &mut Ui, what: &str, ready: impl Fn(&Ui) -> bool) {
    let limit = Instant::now() + Duration::from_secs(15);
    while !ready(h) {
        assert!(Instant::now() < limit, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(15));
        h.step();
    }
}

#[test]
fn popup_explains_setup_and_closes_once_ffmpeg_arrives() {
    let real = ffmpeg::locate(None);
    let spot = Path::new(env!("CARGO_TARGET_TMPDIR")).join("late-ffmpeg");
    let _ = std::fs::remove_file(&spot);
    // SAFETY: the only test in this process, and no other thread has started.
    unsafe { std::env::set_var("CUTDECK_FFMPEG", &spot) };

    let mut h: Ui = Harness::builder().with_size(vec2(1180.0, 800.0)).wgpu().build_ui_state(
        |ui, app: &mut Option<App>| app.get_or_insert_with(|| App::new(ui.ctx(), Prefs::default())).show(ui),
        None,
    );
    wait(&mut h, "popup", |h| h.query_by_label_contains("One-time setup").is_some());
    if cfg!(target_os = "macos") {
        assert!(h.query_by_label_contains("Homebrew/install").is_some());
        assert!(h.query_by_label_contains("brew install ffmpeg").is_some());
    }
    h.run_steps(5);
    if let Some(dir) = std::env::var_os("CUTDECK_SHOTS") {
        h.render().unwrap().save(Path::new(&dir).join("6-missing.png")).unwrap();
    }
    let Ok(real) = real else { return eprintln!("no FFmpeg here to test its arrival with") };
    std::os::unix::fs::symlink(real.path, &spot).unwrap();
    wait(&mut h, "FFmpeg", |h| h.query_by_label_contains("Drop video or audio").is_some() && h.query_by_label_contains(&real.version).is_some());
    assert!(h.query_by_label_contains("One-time setup").is_none());
}
