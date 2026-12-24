//! Drives the real window without a screen. Set CUTDECK_SHOTS to a folder to keep pictures.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cutdeck::app::{App, Prefs};
use cutdeck::{ffmpeg, plan::Format, preview::CoverSource};
use eframe::egui::{self, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};

type Ui = Harness<'static, Option<App>>;

fn window(prefs: Prefs, dark: bool) -> Ui {
    let mut made = Some(prefs);
    Harness::builder().with_size(vec2(1180.0, 800.0)).wgpu().build_ui_state(
        move |ui, app: &mut Option<App>| {
            if let Some(p) = made.take() {
                ui.ctx().set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
                *app = Some(App::new(ui.ctx(), p));
            }
            if let Some(a) = app { a.show(ui) }
        },
        None,
    )
}

fn wait(h: &mut Ui, what: &str, ready: impl Fn(&Ui) -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !ready(h) {
        assert!(Instant::now() < limit, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(15));
        h.step();
    }
    // Let the preview frame arrive.
    for _ in 0..25 {
        std::thread::sleep(Duration::from_millis(15));
        h.step();
    }
}

fn shot(h: &mut Ui, name: &str) {
    if let Some(dir) = std::env::var_os("CUTDECK_SHOTS") {
        h.render().unwrap().save(Path::new(&dir).join(format!("{name}.png"))).unwrap();
    }
}

fn click(h: &mut Ui, label: &str) {
    h.get_by_label(label).click();
    h.step();
    h.step();
}

fn sample(dir: &Path, ff: &Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join("holiday.mkv");
    let ok = ffmpeg::command(ff)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=10", "-f", "lavfi", "-i", "sine=440:d=10"])
        .args(["-c:v", "mpeg4", "-q:v", "4", "-c:a", "aac"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(ok.success());
    file
}

#[test]
fn cut_out_the_middle_and_export() {
    let Ok(ff) = ffmpeg::locate(None) else { return eprintln!("SKIPPED: no FFmpeg found") };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui");
    let file = sample(&dir, &ff.path);
    let mut h = window(Prefs::default(), true);
    wait(&mut h, "FFmpeg", |h| h.query_by_label_contains("Drop video or audio").is_some());
    shot(&mut h, "1-empty");

    h.state_mut().as_mut().unwrap().add_files(vec![file]);
    wait(&mut h, "file", |h| h.query_by_label("1 clip").is_some());
    shot(&mut h, "2-loaded");

    // Forward 3 s, split, forward 4 s, split: three clips. Then drop the middle one.
    for n in [3, 4] {
        for _ in 0..n {
            h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
            h.step();
        }
        h.key_press(Key::S);
        h.step();
    }
    wait(&mut h, "splits", |h| h.query_by_label("3 clips").is_some());
    shot(&mut h, "3-split");
    click(&mut h, "2. holiday.mkv");
    h.key_press(Key::Delete);
    wait(&mut h, "removal", |h| h.query_by_label("2 clips").is_some());
    click(&mut h, "Join 2 clips and export");
    wait(&mut h, "export", |h| h.query_by_label_contains("Done,").is_some());
    shot(&mut h, "4-done");

    let made = ffmpeg::probe(&ff.path, &dir.join("holiday.mp4")).unwrap();
    assert!((made.duration - 6.0).abs() < 0.1, "{}", made.duration);

    // Undo brings the middle back.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h, "undo", |h| h.query_by_label("3 clips").is_some());
    click(&mut h, "Separate files");
    click(&mut h, "Export 3 files");
    wait(&mut h, "three exports", |h| h.query_all_by_label_contains("Done,").count() == 4);
    for n in ["holiday 2.mp4", "holiday 3.mp4", "holiday 4.mp4"] {
        assert!(dir.join(n).exists(), "{n}");
    }
}

#[test]
fn problems_are_explained() {
    let Ok(ff) = ffmpeg::locate(None) else { return eprintln!("SKIPPED: no FFmpeg found") };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-problems");
    let file = sample(&dir, &ff.path);
    std::fs::write(dir.join("notes.mkv"), "not a video").unwrap();
    let mut prefs = Prefs::default();
    prefs.settings.format = Format::WebM;
    prefs.settings.video = cutdeck::plan::VideoCodec::Copy;
    let mut h = window(prefs, false);
    h.step();
    h.state_mut().as_mut().unwrap().add_files(vec![dir.join("notes.mkv"), file]);
    wait(&mut h, "file", |h| h.query_by_label("1 clip").is_some());
    assert!(h.query_by_label_contains("notes.mkv").is_some());
    assert!(h.query_by_label_contains("WebM can't hold MPEG4 video").is_some());
    shot(&mut h, "5-problems-light");
}

#[test]
fn thumbnail_from_a_frame_and_from_an_image() {
    let Ok(ff) = ffmpeg::locate(None) else { return eprintln!("SKIPPED: no FFmpeg found") };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-thumbnail");
    let file = sample(&dir, &ff.path);
    let mut h = window(Prefs::default(), true);
    h.step();
    h.state_mut().as_mut().unwrap().add_files(vec![file]);
    wait(&mut h, "file", |h| h.query_by_label("1 clip").is_some());
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    h.step();
    click(&mut h, "Use current frame");
    wait(&mut h, "thumbnail", |h| h.query_by_label("Thumbnail picture").is_some());
    assert!(h.query_by_label("holiday.mkv at 00:00:01.000").is_some());
    assert!(h.query_by_label("Thumbnail: added").is_some());
    shot(&mut h, "6-thumbnail");
    // Turning the video turns the thumbnail.
    let bytes = |h: &Ui| h.state().as_ref().unwrap().prefs.settings.cover.clone();
    let upright = bytes(&h);
    click(&mut h, "90°");
    wait(&mut h, "turned thumbnail", |h| bytes(h).is_some_and(|c| Some(c) != upright));
    shot(&mut h, "7-thumbnail-turned");
    click(&mut h, "0°");
    wait(&mut h, "upright thumbnail", |h| bytes(h) == upright);

    click(&mut h, "Export");
    wait(&mut h, "export", |h| h.query_by_label_contains("Done,").is_some());
    let banner = ffmpeg::command(&ff.path).arg("-i").arg(dir.join("holiday.mp4")).output().unwrap();
    assert!(String::from_utf8_lossy(&banner.stderr).contains("(attached pic)"));

    click(&mut h, "Remove thumbnail");
    assert!(h.query_by_label("Thumbnail picture").is_none() && bytes(&h).is_none());

    // A bad picture is reported and changes nothing.
    std::fs::write(dir.join("bad.png"), "not a picture").unwrap();
    let bad = CoverSource::Image(dir.join("bad.png"));
    h.state_mut().as_mut().unwrap().set_cover(bad);
    wait(&mut h, "message", |h| h.query_by_label_contains("bad.png: can't be used").is_some());
    assert!(bytes(&h).is_none());
}
