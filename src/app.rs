//! The window. It holds the clip list and settings; planning and running FFmpeg
//! happen in `plan` and `runner`, always off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Key, Layout, Modifiers, RichText, Sense, Stroke, vec2};
use serde::{Deserialize, Serialize};

use crate::ffmpeg::{self, Ffmpeg, MediaInfo};
use crate::plan::{AudioCodec, Clip, Cover, Format, Plan, Quality, Settings, VideoCodec, free_path, plan, shell};
use crate::preview::{self, CoverSource};
use crate::runner::{self, Failure, Progress};

const ACCENT: Color32 = Color32::from_rgb(74, 163, 255);
const PREVIEW_MAX: (u32, u32) = (1280, 720);
const MIN_CLIP: f64 = 0.05;
const MEDIA_EXTS: &[&str] = &[
    "mkv", "webm", "mp4", "m4v", "mov", "avi", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "ogv", "vob",
    "gif", "mp3", "m4a", "aac", "wav", "flac", "ogg", "opus", "aiff", "wma",
];

const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "heic", "avif", "bmp", "tif", "tiff"];

fn is_image(p: &Path) -> bool {
    p.extension().is_some_and(|e| IMAGE_EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// What is remembered between launches.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub settings: Settings,
    pub ffmpeg: Option<PathBuf>,
    /// `None` saves next to the source file.
    pub folder: Option<PathBuf>,
    pub separate: bool,
}

#[derive(Clone)]
struct Item {
    id: u64,
    clip: Clip,
}

#[derive(Clone, Debug)]
pub enum JobState {
    Waiting,
    Running(Progress),
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

struct Job {
    out: PathBuf,
    state: Arc<Mutex<JobState>>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn state(&self) -> JobState {
        self.state.lock().map(|s| s.clone()).unwrap_or(JobState::Cancelled)
    }
    fn active(&self) -> bool {
        matches!(self.state(), JobState::Waiting | JobState::Running(_))
    }
}

type Work = Box<dyn FnOnce() + Send>;

enum Engine {
    Searching,
    Ready(Ffmpeg),
    Missing(String),
}

enum Msg {
    Engine(Result<Ffmpeg, String>),
    File(Result<MediaInfo, String>),
    FilesDone,
    Frame(FrameKey, Result<preview::Frame, String>),
    Cover(CoverSource, Result<(Cover, preview::Frame), String>),
}

#[derive(Clone, PartialEq, Debug)]
struct FrameKey {
    path: PathBuf,
    /// Milliseconds.
    time: u64,
    rotate: u32,
}

pub struct App {
    pub prefs: Prefs,
    ctx: egui::Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    engine: Engine,
    /// The programs tried at the last search, and when we last looked for new ones.
    tried: Vec<PathBuf>,
    last_look: Instant,
    /// Files waiting for FFmpeg to be found.
    pending: Vec<PathBuf>,
    loading: usize,
    items: Vec<Item>,
    undo: Vec<Vec<Item>>,
    next_id: u64,
    selected: Option<u64>,
    /// Seconds into the selected clip's source file.
    playhead: f64,
    name: String,
    errors: Vec<String>,
    jobs: Vec<Job>,
    queue: Sender<Work>,
    frame_busy: bool,
    frame: Option<(FrameKey, Result<egui::TextureHandle, String>)>,
    /// A thumbnail is being made. The finished one is in `prefs.settings.cover`.
    cover_busy: bool,
    cover: Option<(CoverSource, egui::TextureHandle)>,
    confirm_quit: bool,
    quitting: bool,
}

fn clock(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

fn parse_clock(s: &str) -> Option<f64> {
    s.trim().split(':').try_fold(0.0, |t, p| Some(t * 60.0 + p.trim().parse::<f64>().ok()?))
}

fn short_time(d: f64) -> String {
    let s = d.round() as u64;
    match s {
        0..60 => format!("{:.1} s", d),
        60..3600 => format!("{}:{:02}", s / 60, s % 60),
        _ => format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
    }
}

/// Show a file in Finder, Explorer or the file manager.
fn reveal(path: &Path) {
    let mut c = if cfg!(target_os = "macos") {
        let mut c = ffmpeg::command(Path::new("/usr/bin/open"));
        c.arg("-R").arg(path);
        c
    } else if cfg!(windows) {
        let mut c = ffmpeg::command(Path::new("explorer"));
        let mut a = std::ffi::OsString::from("/select,");
        a.push(path);
        c.arg(a);
        c
    } else {
        let mut c = ffmpeg::command(Path::new("xdg-open"));
        c.arg(path.parent().unwrap_or(path));
        c
    };
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

const REVEAL: &str = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" };

/// What a new user has to run, in order: (what it does, command).
/// Homebrew's full path is used because its installer doesn't add `brew` to PATH.
const SETUP: &[(&str, &str)] = if cfg!(target_os = "macos") {
    &[
        ("Install Homebrew (skip this if you have it)", HOMEBREW),
        (
            "Install FFmpeg",
            if cfg!(target_arch = "aarch64") {
                "/opt/homebrew/bin/brew install ffmpeg"
            } else {
                "/usr/local/bin/brew install ffmpeg"
            },
        ),
    ]
} else if cfg!(windows) {
    &[("Install FFmpeg", "winget install Gyan.FFmpeg")]
} else {
    &[("Install FFmpeg", "sudo apt install ffmpeg")]
};
const HOMEBREW: &str = r#"/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)""#;

fn weak_error(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(255, 120, 110) } else { Color32::from_rgb(185, 30, 30) }
}
fn note_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(240, 180, 80) } else { Color32::from_rgb(150, 90, 0) }
}

fn time_field(ui: &mut egui::Ui, label: egui::Id, value: &mut f64, range: std::ops::RangeInclusive<f64>) -> egui::Response {
    ui.add(
        egui::DragValue::new(value)
            .speed(0.04)
            .range(range)
            .custom_formatter(|v, _| clock(v))
            .custom_parser(parse_clock),
    )
    .labelled_by(label)
}

impl App {
    pub fn new(ctx: &egui::Context, mut prefs: Prefs) -> Self {
        prefs.settings.fix_codecs();
        let (tx, rx) = channel();
        let (queue, work) = channel::<Work>();
        // Exports run one at a time: FFmpeg already uses every core.
        std::thread::spawn(move || work.into_iter().for_each(|w| w()));
        let mut app = Self {
            prefs,
            ctx: ctx.clone(),
            tx,
            rx,
            engine: Engine::Searching,
            tried: Vec::new(),
            last_look: Instant::now(),
            pending: Vec::new(),
            loading: 0,
            items: Vec::new(),
            undo: Vec::new(),
            next_id: 0,
            selected: None,
            playhead: 0.0,
            name: String::new(),
            errors: Vec::new(),
            jobs: Vec::new(),
            queue,
            frame_busy: false,
            frame: None,
            cover_busy: false,
            cover: None,
            confirm_quit: false,
            quitting: false,
        };
        app.find_ffmpeg();
        app
    }

    fn background(&self, f: impl FnOnce(&Sender<Msg>) + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            f(&tx);
            ctx.request_repaint();
        });
    }

    fn find_ffmpeg(&mut self) {
        self.engine = Engine::Searching;
        let chosen = self.prefs.ffmpeg.clone();
        self.tried = ffmpeg::candidates(chosen.as_deref());
        self.last_look = Instant::now();
        self.background(move |tx| {
            let _ = tx.send(Msg::Engine(ffmpeg::locate(chosen.as_deref())));
        });
    }

    pub fn add_files(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let Engine::Ready(ff) = &self.engine else {
            self.pending.extend(files);
            return;
        };
        let (path, ctx) = (ff.path.clone(), self.ctx.clone());
        self.loading += 1;
        self.background(move |tx| {
            for f in files {
                let _ = tx.send(Msg::File(ffmpeg::probe(&path, &f)));
                ctx.request_repaint();
            }
            let _ = tx.send(Msg::FilesDone);
        });
    }

    fn receive(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Engine(Ok(ff)) => {
                    self.engine = Engine::Ready(ff);
                    let files = std::mem::take(&mut self.pending);
                    self.add_files(files);
                }
                Msg::Engine(Err(e)) => self.engine = Engine::Missing(e),
                Msg::File(Ok(info)) => {
                    self.remember();
                    let id = self.insert(self.items.len(), Clip::whole(Arc::new(info)));
                    if self.selected.is_none() {
                        self.select(id);
                    }
                }
                Msg::File(Err(e)) => self.errors.push(e),
                Msg::FilesDone => self.loading -= 1,
                Msg::Frame(key, result) => {
                    self.frame_busy = false;
                    let result = result.map(|f| {
                        let image = egui::ColorImage::from_rgba_unmultiplied(f.size, &f.rgba);
                        self.ctx.load_texture("preview", image, egui::TextureOptions::LINEAR)
                    });
                    self.frame = Some((key, result));
                }
                Msg::Cover(source, result) => {
                    self.cover_busy = false;
                    match result {
                        Ok((cover, f)) => {
                            let image = egui::ColorImage::from_rgba_unmultiplied(f.size, &f.rgba);
                            let tex = self.ctx.load_texture("cover", image, egui::TextureOptions::LINEAR);
                            self.cover = Some((source, tex));
                            self.prefs.settings.cover = Some(cover);
                        }
                        Err(e) => self.errors.push(e),
                    }
                }
            }
        }
    }

    // ---- editing ----

    fn insert(&mut self, at: usize, clip: Clip) -> u64 {
        self.next_id += 1;
        self.items.insert(at, Item { id: self.next_id, clip });
        self.next_id
    }

    /// Save the clip list for Undo. Call before changing it.
    fn remember(&mut self) {
        self.undo.push(self.items.clone());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
    }

    fn undo(&mut self) {
        if let Some(items) = self.undo.pop() {
            self.items = items;
            if self.index().is_none() {
                self.selected = None;
                if let Some(first) = self.items.first().map(|i| i.id) {
                    self.select(first);
                }
            }
        }
    }

    fn index(&self) -> Option<usize> {
        self.items.iter().position(|i| Some(i.id) == self.selected)
    }

    fn select(&mut self, id: u64) {
        let old = self.index().map(|i| self.items[i].clip.info.path.clone());
        self.selected = Some(id);
        if let Some(i) = self.index() {
            let c = &self.items[i].clip;
            // Keep the playhead when it already sits inside the newly chosen piece.
            if old.as_ref() != Some(&c.info.path) || !(c.start..=c.end).contains(&self.playhead) {
                self.playhead = c.start;
            }
        }
    }

    fn can_split(&self) -> bool {
        self.index().is_some_and(|i| {
            let c = &self.items[i].clip;
            self.playhead > c.start + MIN_CLIP && self.playhead < c.end - MIN_CLIP
        })
    }

    fn split(&mut self) {
        let Some(i) = self.index().filter(|_| self.can_split()) else { return };
        self.remember();
        let mut right = self.items[i].clip.clone();
        right.start = self.playhead;
        self.items[i].clip.end = self.playhead;
        let id = self.insert(i + 1, right);
        self.selected = Some(id);
    }

    fn set_start(&mut self) {
        if let Some(i) = self.index().filter(|&i| self.playhead < self.items[i].clip.end - MIN_CLIP) {
            self.remember();
            self.items[i].clip.start = self.playhead;
        }
    }

    fn set_end(&mut self) {
        if let Some(i) = self.index().filter(|&i| self.playhead > self.items[i].clip.start + MIN_CLIP) {
            self.remember();
            self.items[i].clip.end = self.playhead;
        }
    }

    fn remove(&mut self, i: usize) {
        self.remember();
        let gone = self.items.remove(i).id;
        if self.selected == Some(gone) {
            self.selected = None;
            if let Some(id) = self.items.get(i).or(self.items.last()).map(|n| n.id) {
                self.select(id);
            }
        }
    }

    fn step(&mut self, seconds: f64) {
        if let Some(i) = self.index() {
            self.playhead = (self.playhead + seconds).clamp(0.0, self.items[i].clip.info.duration);
        }
    }

    fn frame_length(&self) -> f64 {
        self.index()
            .and_then(|i| self.items[i].clip.info.video.as_ref())
            .map_or(0.1, |v| 1.0 / v.fps)
    }

    fn shortcuts(&mut self, ui: &egui::Ui) {
        if ui.ctx().memory(|m| m.focused().is_some()) || self.confirm_quit {
            return; // typing, or moving through controls with the keyboard
        }
        let hit = |m: Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
        let frame = self.frame_length();
        if hit(Modifiers::COMMAND, Key::Z) { self.undo() }
        if hit(Modifiers::COMMAND, Key::O) { self.pick_files() }
        if hit(Modifiers::SHIFT, Key::ArrowLeft) { self.step(-1.0) }
        if hit(Modifiers::SHIFT, Key::ArrowRight) { self.step(1.0) }
        if hit(Modifiers::NONE, Key::ArrowLeft) { self.step(-frame) }
        if hit(Modifiers::NONE, Key::ArrowRight) { self.step(frame) }
        if hit(Modifiers::NONE, Key::I) { self.set_start() }
        if hit(Modifiers::NONE, Key::O) { self.set_end() }
        if hit(Modifiers::NONE, Key::S) { self.split() }
        if (hit(Modifiers::NONE, Key::Delete) || hit(Modifiers::NONE, Key::Backspace))
            && let Some(i) = self.index()
        {
            self.remove(i);
        }
    }

    fn pick_files(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Add video or audio files")
            .add_filter("Video and audio", MEDIA_EXTS)
            .add_filter("All files", &["*"])
            .pick_files();
        self.add_files(picked.unwrap_or_default());
    }

    // ---- thumbnail ----

    pub fn set_cover(&mut self, source: CoverSource) {
        let Engine::Ready(ff) = &self.engine else { return };
        if self.cover_busy {
            return;
        }
        self.cover_busy = true;
        let ff = ff.path.clone();
        self.background(move |tx| {
            let made = preview::cover(&ff, &source);
            let _ = tx.send(Msg::Cover(source, made));
        });
    }

    fn remove_cover(&mut self) {
        self.cover = None;
        self.prefs.settings.cover = None;
    }

    /// A thumbnail taken from the video turns with it.
    fn turn_cover(&mut self) {
        let now = self.prefs.settings.rotate;
        if !self.cover_busy
            && let Some((CoverSource::Frame { info, time, rotate }, _)) = &self.cover
            && *rotate != now
        {
            let source = CoverSource::Frame { info: info.clone(), time: *time, rotate: now };
            self.remove_cover();
            self.set_cover(source);
        }
    }

    fn cover_ui(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Thumbnail");
        let mut remove = false;
        if let Some((source, tex)) = &self.cover {
            let name = match source {
                CoverSource::Image(p) => p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                CoverSource::Frame { info, time, .. } => format!("{} at {}", info.name(), clock(*time)),
            };
            ui.add(egui::Image::new((tex.id(), vec2(160.0, 90.0))).corner_radius(4.0).alt_text("Thumbnail picture"));
            ui.horizontal(|ui| {
                remove = ui.add_enabled(!self.cover_busy, egui::Button::new("Remove thumbnail").small()).clicked();
                ui.add(egui::Label::new(&name).truncate()).on_hover_text(&name);
            });
        }
        if remove {
            self.remove_cover();
        }
        let clip = self.index().map(|i| self.items[i].clip.info.clone()).filter(|c| c.video.is_some());
        let ready = !self.cover_busy && matches!(self.engine, Engine::Ready(_));
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, egui::Button::new("Choose image…")).on_hover_text("Or drop a picture on the window").clicked()
                && let Some(p) = rfd::FileDialog::new().set_title("Choose a thumbnail").add_filter("Pictures", IMAGE_EXTS).pick_file()
            {
                self.set_cover(CoverSource::Image(p));
            }
            if ui.add_enabled(ready && clip.is_some(), egui::Button::new("Use current frame")).on_hover_text("The picture shown in the preview").clicked()
                && let Some(info) = clip
            {
                self.set_cover(CoverSource::Frame { info, time: self.playhead, rotate: self.prefs.settings.rotate });
            }
            if self.cover_busy {
                ui.spinner();
            }
        });
        if self.prefs.separate && self.items.len() > 1 && self.prefs.settings.usable_cover().is_some() {
            ui.weak("Every exported file gets this thumbnail.");
        }
    }

    // ---- exporting ----

    fn clips(&self) -> Vec<Clip> {
        self.items.iter().map(|i| i.clip.clone()).collect()
    }

    /// The clips of each file that an export would make.
    fn outputs(&self) -> Vec<Vec<Clip>> {
        let clips = self.clips();
        if self.prefs.separate { clips.into_iter().map(|c| vec![c]).collect() } else { vec![clips] }
    }

    fn preview_plan(&self) -> Result<Plan, String> {
        let Engine::Ready(ff) = &self.engine else { return Err("FFmpeg is not ready.".into()) };
        let clips = match self.index().filter(|_| self.prefs.separate) {
            Some(i) => vec![self.items[i].clip.clone()],
            None => self.clips(),
        };
        let out = PathBuf::from(format!("output.{}", self.prefs.settings.format.ext()));
        plan(ff, &clips, &self.prefs.settings, &out, Path::new("."))
    }

    fn start_export(&mut self) {
        let Engine::Ready(ff) = &self.engine else { return };
        let outputs = self.outputs();
        // Check them all first, so that a problem with one doesn't leave half a batch.
        for clips in &outputs {
            if let Err(e) = plan(ff, clips, &self.prefs.settings, Path::new("out"), Path::new(".")) {
                let who = clips.first().filter(|_| outputs.len() > 1).map(|c| format!("{}: ", c.info.name()));
                self.errors.push(format!("{}{e}", who.unwrap_or_default()));
                return;
            }
        }
        let custom: String =
            self.name.trim().chars().map(|c| if r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).collect();
        for clips in outputs {
            let source = &clips[0].info.path;
            let folder = self.prefs.folder.clone().or_else(|| source.parent().map(Path::to_path_buf)).unwrap_or_default();
            let stem = if custom.is_empty() {
                source.file_stem().unwrap_or_default().to_string_lossy().into_owned()
            } else {
                custom.clone()
            };
            let taken: Vec<PathBuf> = self.jobs.iter().filter(|j| j.active()).map(|j| j.out.clone()).collect();
            let out = free_path(&folder, &stem, self.prefs.settings.format.ext(), &taken);
            let state = Arc::new(Mutex::new(JobState::Waiting));
            let cancel = Arc::new(AtomicBool::new(false));
            self.jobs.push(Job { out: out.clone(), state: state.clone(), cancel: cancel.clone() });

            let (ff, settings, ctx) = (ff.clone(), self.prefs.settings.clone(), self.ctx.clone());
            let set = move |s: JobState| {
                if let Ok(mut now) = state.lock() {
                    *now = s;
                }
                ctx.request_repaint();
            };
            let _ = self.queue.send(Box::new(move || {
                if cancel.load(Ordering::Relaxed) {
                    return set(JobState::Cancelled);
                }
                set(JobState::Running(Progress::default()));
                let result = runner::export(&ff, &clips, &settings, &out, &cancel, |p| set(JobState::Running(p)));
                set(match result {
                    Ok(path) => JobState::Done(path),
                    Err(Failure::Cancelled) => JobState::Cancelled,
                    Err(Failure::Error(e)) => JobState::Failed(e),
                });
            }));
        }
    }

    /// Stop running exports and give them a moment to remove unfinished files.
    pub fn shut_down(&mut self) {
        for j in &self.jobs {
            j.cancel.store(true, Ordering::Relaxed);
        }
        let limit = Instant::now() + Duration::from_secs(3);
        while self.jobs.iter().any(Job::active) && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // ---- window ----

    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.receive();
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| p.is_file()).collect()
        });
        let (pictures, media): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|p| is_image(p));
        self.add_files(media);
        if let Some(p) = pictures.into_iter().next() {
            self.set_cover(CoverSource::Image(p));
        }
        self.turn_cover();
        self.shortcuts(ui);
        self.quit_ui(ui);

        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        if let Engine::Missing(why) = &self.engine {
            let why = why.clone();
            self.missing_ui(ui, &why);
        }
        if !self.jobs.is_empty() {
            egui::Panel::bottom("exports").resizable(true).default_size(130.0).min_size(70.0).show(ui, |ui| self.jobs_ui(ui));
        }
        egui::Panel::right("settings").resizable(false).exact_size(330.0).show(ui, |ui| self.settings_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            if self.items.is_empty() { self.empty_ui(ui) } else { self.editor_ui(ui) }
        });
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            let r = ui.ctx().content_rect();
            let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            p.rect_filled(r, 0.0, Color32::from_black_alpha(150));
            p.text(r.center(), egui::Align2::CENTER_CENTER, "Drop to add", egui::FontId::proportional(28.0), Color32::WHITE);
        }
    }

    fn quit_ui(&mut self, ui: &mut egui::Ui) {
        if ui.input(|i| i.viewport().close_requested()) && !self.quitting && self.jobs.iter().any(Job::active) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
        if self.confirm_quit {
            egui::Modal::new(egui::Id::unique("quit")).show(ui.ctx(), |ui| {
                ui.heading("An export is still running");
                ui.label("Quitting now stops it. The unfinished file will be removed.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Keep exporting").clicked() {
                        self.confirm_quit = false;
                    }
                    if ui.button("Stop and quit").clicked() {
                        self.quitting = true;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            if ui.button("Add files…").clicked() {
                self.pick_files();
            }
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).clicked() {
                self.undo();
            }
            if ui.add_enabled(!self.items.is_empty(), egui::Button::new("Clear")).on_hover_text("Remove every clip").clicked() {
                self.remember();
                self.items.clear();
                self.selected = None;
            }
            if self.loading > 0 {
                ui.spinner();
                ui.weak("Reading files…");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("FFmpeg…").on_hover_text("Use a different FFmpeg").clicked() {
                    self.choose_ffmpeg();
                }
                match &self.engine {
                    Engine::Searching => { ui.weak("Looking for FFmpeg…"); }
                    Engine::Ready(f) => { ui.weak(format!("FFmpeg {}", f.version)).on_hover_text(f.path.display().to_string()); }
                    Engine::Missing(_) => {}
                }
            });
        });
        ui.add_space(3.0);
        let mut dismissed = None;
        for (i, e) in self.errors.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Dismiss").clicked() {
                    dismissed = Some(i);
                }
                ui.colored_label(weak_error(ui), e);
            });
        }
        if let Some(i) = dismissed {
            self.errors.remove(i);
        }
    }

    fn choose_ffmpeg(&mut self) {
        if let Some(p) = rfd::FileDialog::new().set_title("Choose the ffmpeg program").pick_file() {
            match Ffmpeg::open(&p) {
                Ok(_) => {
                    self.prefs.ffmpeg = Some(p);
                    self.find_ffmpeg();
                }
                Err(e) => self.errors.push(e),
            }
        }
    }

    /// The setup popup. It closes by itself once FFmpeg appears.
    fn missing_ui(&mut self, ui: &mut egui::Ui, why: &str) {
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        if self.last_look.elapsed() > Duration::from_secs(2) {
            self.last_look = Instant::now();
            let now = ffmpeg::candidates(self.prefs.ffmpeg.as_deref());
            if now != self.tried {
                self.find_ffmpeg();
                return;
            }
        }
        egui::Modal::new(egui::Id::unique("setup")).show(ui.ctx(), |ui| {
            ui.set_width(560.0);
            ui.heading("One-time setup: install FFmpeg");
            ui.add_space(4.0);
            ui.label("CutDeck uses the free FFmpeg program to read and convert media.");
            ui.weak(why);
            ui.add_space(8.0);
            ui.label("Open Terminal, then paste each command and press Return:");
            for (i, (what, command)) in SETUP.iter().enumerate() {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.strong(format!("{}. {what}", i + 1));
                    if ui.small_button(format!("Copy command {}", i + 1)).clicked() {
                        ui.ctx().copy_text(command.to_string());
                    }
                });
                ui.code(*command);
            }
            ui.add_space(12.0);
            if cfg!(target_os = "macos") {
                ui.weak("Homebrew asks for your Mac password. Typing it shows nothing on screen, which is normal.");
            }
            ui.weak("This message closes by itself when FFmpeg is ready.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if cfg!(target_os = "macos") && ui.button("Open Terminal").clicked() {
                    let _ = ffmpeg::command(Path::new("/usr/bin/open")).args(["-a", "Terminal"]).status();
                }
                if ui.button("Look again").clicked() {
                    self.find_ffmpeg();
                }
                if ui.button("Choose the ffmpeg program…").clicked() {
                    self.choose_ffmpeg();
                }
            });
        });
    }

    fn empty_ui(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.35);
            ui.heading("Drop video or audio files here");
            ui.add_space(4.0);
            ui.weak("MKV, WebM, MP4, MOV, AVI, MP3 and anything else FFmpeg can read");
            ui.add_space(12.0);
            if ui.add(egui::Button::new("Choose files…").min_size(vec2(140.0, 30.0))).clicked() {
                self.pick_files();
            }
        });
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.index() else { return };
        let list_height = (self.items.len() as f32 * 30.0 + 34.0).clamp(64.0, 190.0);
        let picture = (ui.available_height() - list_height - 124.0).max(120.0);
        self.preview_ui(ui, i, picture);
        ui.add_space(6.0);
        self.timeline_ui(ui, i);
        ui.add_space(4.0);
        self.transport_ui(ui, i);
        ui.separator();
        self.clips_ui(ui);
    }

    fn preview_ui(&mut self, ui: &mut egui::Ui, i: usize, height: f32) {
        let info = self.items[i].clip.info.clone();
        let is_video = info.video.is_some();
        let want = FrameKey {
            path: info.path.clone(),
            time: if is_video { (self.playhead * 1000.0) as u64 } else { 0 },
            rotate: if is_video { self.prefs.settings.rotate } else { 0 },
        };
        // One frame at a time: while dragging, the newest position is decoded next.
        if !self.frame_busy
            && self.frame.as_ref().is_none_or(|(k, _)| *k != want)
            && let Engine::Ready(ff) = &self.engine
        {
            self.frame_busy = true;
            let (path, key, info) = (ff.path.clone(), want.clone(), info.clone());
            self.background(move |tx| {
                let f = preview::frame(&path, &info, key.time as f64 / 1000.0, PREVIEW_MAX).map(|f| f.rotated(key.rotate));
                let _ = tx.send(Msg::Frame(key, f));
            });
        }
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 6.0, Color32::from_rgb(14, 16, 22));
        let message = |text: &str| {
            p.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(14.0), Color32::GRAY);
        };
        match &self.frame {
            Some((k, Ok(tex))) if k.path == want.path => {
                let size = tex.size_vec2();
                let k = (rect.width() / size.x).min(rect.height() / size.y);
                let at = egui::Rect::from_center_size(rect.center(), size * k);
                let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                p.image(tex.id(), at, whole, Color32::WHITE);
                if !is_video {
                    let x = at.left() + at.width() * (self.playhead / info.duration) as f32;
                    p.vline(x, at.y_range(), Stroke::new(2.0, Color32::WHITE));
                }
            }
            Some((k, Err(e))) if k.path == want.path => message(e),
            _ => message("Loading…"),
        }
    }

    /// The whole source file, with the kept part lit and handles at its ends.
    fn timeline_ui(&mut self, ui: &mut egui::Ui, i: usize) {
        let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
        let bar = outer.shrink2(vec2(8.0, 5.0));
        let clip = self.items[i].clip.clone();
        let total = clip.info.duration;
        let x_of = |t: f64| bar.left() + bar.width() * (t / total) as f32;
        let t_of = |x: f32| (((x - bar.left()) / bar.width()) as f64).clamp(0.0, 1.0) * total;
        let handle = |x: f32| egui::Rect::from_center_size(egui::pos2(x, bar.center().y), vec2(12.0, outer.height()));

        let id = ui.scope_id().with("timeline");
        let back = ui.interact(bar, id, Sense::click_and_drag());
        if (back.dragged() || back.clicked() || back.is_pointer_button_down_on())
            && let Some(p) = back.interact_pointer_pos()
        {
            self.playhead = t_of(p.x);
        }
        for (end, x) in [(false, x_of(clip.start)), (true, x_of(clip.end))] {
            let r = ui
                .interact(handle(x), id.with(end), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if r.drag_started() {
                self.remember();
            }
            if r.dragged() && let Some(p) = r.interact_pointer_pos() {
                let t = t_of(p.x);
                let c = &mut self.items[i].clip;
                if end {
                    c.end = t.clamp((c.start + MIN_CLIP).min(total), total);
                    self.playhead = c.end;
                } else {
                    c.start = t.clamp(0.0, (c.end - MIN_CLIP).max(0.0));
                    self.playhead = c.start;
                }
            }
        }

        let clip = &self.items[i].clip;
        let p = ui.painter();
        let track = ui.visuals().widgets.inactive.bg_fill;
        p.rect_filled(bar, 4.0, track);
        let kept = egui::Rect::from_x_y_ranges(x_of(clip.start)..=x_of(clip.end), bar.y_range());
        p.rect_filled(kept, 4.0, ACCENT.gamma_multiply(0.45));
        for x in [kept.left(), kept.right()] {
            p.rect_filled(egui::Rect::from_center_size(egui::pos2(x, bar.center().y), vec2(6.0, bar.height() + 4.0)), 3.0, ACCENT);
        }
        let x = x_of(self.playhead);
        let line = if ui.visuals().dark_mode { Color32::WHITE } else { Color32::BLACK };
        p.vline(x, outer.y_range(), Stroke::new(2.0, line));
        p.circle_filled(egui::pos2(x, outer.top() + 3.0), 4.0, line);
    }

    fn transport_ui(&mut self, ui: &mut egui::Ui, i: usize) {
        let (start, end, total) = {
            let c = &self.items[i].clip;
            (c.start, c.end, c.info.duration)
        };
        let frame = self.frame_length();
        ui.horizontal(|ui| {
            for (label, hint, by) in [
                ("−10 s", "Back 10 seconds", -10.0),
                ("−1 s", "Back 1 second (Shift+Left)", -1.0),
                ("−1 f", "Back one frame (Left)", -frame),
            ] {
                if ui.button(label).on_hover_text(hint).clicked() {
                    self.step(by);
                }
            }
            let label = ui.label("At").id;
            time_field(ui, label, &mut self.playhead, 0.0..=total).on_hover_text("Position. Click to type a time, or drag.");
            for (label, hint, by) in [
                ("+1 f", "Forward one frame (Right)", frame),
                ("+1 s", "Forward 1 second (Shift+Right)", 1.0),
                ("+10 s", "Forward 10 seconds", 10.0),
            ] {
                if ui.button(label).on_hover_text(hint).clicked() {
                    self.step(by);
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Set start").on_hover_text("Start the clip here (I)").clicked() {
                self.set_start();
            }
            if ui.button("Set end").on_hover_text("End the clip here (O)").clicked() {
                self.set_end();
            }
            if ui.add_enabled(self.can_split(), egui::Button::new("Split here")).on_hover_text("Cut the clip in two (S)").clicked() {
                self.split();
            }
            ui.separator();
            let (mut s, mut e) = (start, end);
            let label = ui.label("From").id;
            let a = time_field(ui, label, &mut s, 0.0..=(end - MIN_CLIP).max(0.0));
            let label = ui.label("to").id;
            let b = time_field(ui, label, &mut e, (start + MIN_CLIP).min(total)..=total);
            if a.drag_started() || b.drag_started() || ((a.changed() || b.changed()) && !a.dragged() && !b.dragged()) {
                self.remember();
            }
            // The list can't have changed since the start of this frame.
            if a.changed() || b.changed() {
                if a.changed() {
                    self.playhead = s;
                } else {
                    self.playhead = e;
                }
                (self.items[i].clip.start, self.items[i].clip.end) = (s, e);
            }
        });
    }

    fn clips_ui(&mut self, ui: &mut egui::Ui) {
        enum Act { Select(u64), Up(usize), Down(usize), Copy(usize), Remove(usize) }
        let mut act = None;
        let total: f64 = self.items.iter().map(|i| i.clip.len()).sum();
        ui.horizontal(|ui| {
            ui.strong(format!("{} clip{}", self.items.len(), if self.items.len() == 1 { "" } else { "s" }));
            ui.weak(format!("{} in total", short_time(total)));
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let n = self.items.len();
            for (i, item) in self.items.iter().enumerate() {
                let c = &item.clip;
                ui.push_id(item.id, |ui| {
                    ui.horizontal(|ui| {
                        if ui.add_enabled(i > 0, egui::Button::new("Up").small()).clicked() {
                            act = Some(Act::Up(i));
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("Down").small()).clicked() {
                            act = Some(Act::Down(i));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Remove").on_hover_text("Remove this clip (Delete)").clicked() {
                                act = Some(Act::Remove(i));
                            }
                            if ui.small_button("Duplicate").clicked() {
                                act = Some(Act::Copy(i));
                            }
                            ui.monospace(format!("{} – {}", clock(c.start), clock(c.end)));
                            let row = format!("{}. {}", i + 1, c.info.name());
                            let picked = self.selected == Some(item.id);
                            let hover = format!("{}\n{}", c.info.path.display(), c.info.summary());
                            ui.with_layout(Layout::left_to_right(Align::Center).with_main_justify(true).with_main_align(Align::Min), |ui| {
                                if ui.add(egui::Button::selectable(picked, row).truncate()).on_hover_text(hover).clicked() {
                                    act = Some(Act::Select(item.id));
                                }
                            });
                        });
                    });
                });
            }
        });
        match act {
            Some(Act::Select(id)) => self.select(id),
            Some(Act::Up(i)) => { self.remember(); self.items.swap(i, i - 1) }
            Some(Act::Down(i)) => { self.remember(); self.items.swap(i, i + 1) }
            Some(Act::Copy(i)) => {
                self.remember();
                self.insert(i + 1, self.items[i].clip.clone());
            }
            Some(Act::Remove(i)) => self.remove(i),
            None => {}
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        // The Export button stays in view however long the settings get.
        egui::Panel::bottom("go").resizable(false).show_separator_line(false).show(ui, |ui| self.go_ui(ui));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let ff = match &self.engine {
                Engine::Ready(f) => Some(f),
                _ => None,
            };
            let source = self.items.first().and_then(|i| i.clip.info.video.as_ref());
            let s = &mut self.prefs.settings;
            let label = heading(ui, "Format");
            egui::ComboBox::from_id_salt("format").width(200.0).selected_text(s.format.label()).height(400.0).show_ui(ui, |ui| {
                ui.weak("Video");
                for f in Format::VIDEO {
                    ui.selectable_value(&mut s.format, f, f.label());
                }
                ui.separator();
                ui.weak("Audio only");
                for f in Format::AUDIO {
                    ui.selectable_value(&mut s.format, f, f.label());
                }
            }).response.labelled_by(label);
            s.fix_codecs();
            let format = s.format;

            if !matches!(format, Format::Gif | Format::Wav | Format::Flac) {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Quality");
                    for (q, l) in [(Quality::High, "High"), (Quality::Balanced, "Balanced"), (Quality::Small, "Small file")] {
                        ui.selectable_value(&mut s.quality, q, l);
                    }
                });
            }
            if format.has_video() {
                heading(ui, "Picture");
                grid(ui, "picture", |ui| {
                    if format != Format::Gif {
                        let label = ui.label("Codec").id;
                        egui::ComboBox::from_id_salt("vcodec").width(200.0).selected_text(s.video.label()).show_ui(ui, |ui| {
                            for c in [VideoCodec::Auto, VideoCodec::Copy].into_iter().chain(format.video_codecs().iter().copied()) {
                                let ok = matches!(c, VideoCodec::Auto | VideoCodec::Copy) || ff.is_some_and(|f| c.encoder(f, false).is_some());
                                codec_choice(ui, &mut s.video, c, c.label(), ok);
                            }
                        }).response.labelled_by(label).on_hover_text("Automatic copies the video untouched when it can, and re-encodes it when it must.");
                        ui.end_row();
                    }
                    let label = ui.label("Size").id;
                    let size_name = |m: Option<u32>| match m {
                        None => source.map_or("Original".to_string(), |v| format!("Original ({}×{})", v.width, v.height)),
                        Some(m) => format!("Up to {m}p"),
                    };
                    egui::ComboBox::from_id_salt("size").width(200.0).selected_text(size_name(s.max_size)).show_ui(ui, |ui| {
                        for m in [None, Some(2160), Some(1440), Some(1080), Some(720), Some(480), Some(360), Some(240)] {
                            ui.selectable_value(&mut s.max_size, m, size_name(m));
                        }
                    }).response.labelled_by(label);
                    ui.end_row();
                    let label = ui.label("Frame rate").id;
                    let rate_name = |r: Option<u32>| r.map_or(if format == Format::Gif { "Up to 15 fps" } else { "Original" }.to_string(), |r| format!("{r} fps"));
                    egui::ComboBox::from_id_salt("fps").width(200.0).selected_text(rate_name(s.fps)).show_ui(ui, |ui| {
                        for r in [None, Some(60), Some(50), Some(30), Some(25), Some(24), Some(15), Some(10)] {
                            ui.selectable_value(&mut s.fps, r, rate_name(r));
                        }
                    }).response.labelled_by(label);
                    ui.end_row();
                    ui.label("Rotate");
                    ui.horizontal(|ui| {
                        for d in [0, 90, 180, 270] {
                            ui.selectable_value(&mut s.rotate, d, format!("{d}°"));
                        }
                    });
                    ui.end_row();
                });
                if format != Format::Gif {
                    ui.checkbox(&mut s.hardware, "Use the hardware encoder")
                        .on_hover_text("Much faster. Files are a little larger for the same quality.");
                    ui.checkbox(&mut s.subtitles, "Keep subtitles");
                }
            }
            if format.has_audio() {
                heading(ui, "Sound");
                grid(ui, "sound", |ui| {
                    let label = ui.label("Codec").id;
                    egui::ComboBox::from_id_salt("acodec").width(200.0).selected_text(s.audio.label()).show_ui(ui, |ui| {
                        let last = format.has_video().then_some(AudioCodec::Remove);
                        for c in [AudioCodec::Auto, AudioCodec::Copy].into_iter().chain(format.audio_codecs().iter().copied()).chain(last) {
                            let ok = matches!(c, AudioCodec::Auto | AudioCodec::Copy | AudioCodec::Remove) || ff.is_some_and(|f| c.encoder(f).is_some());
                            codec_choice(ui, &mut s.audio, c, c.label(), ok);
                        }
                    }).response.labelled_by(label);
                    ui.end_row();
                    let label = ui.label("Volume").id;
                    ui.add_enabled_ui(s.audio != AudioCodec::Remove, |ui| {
                        ui.add(egui::Slider::new(&mut s.volume, 0..=300).show_value(false)).labelled_by(label);
                        ui.add(egui::DragValue::new(&mut s.volume).range(0..=300).suffix("%")).labelled_by(label);
                    });
                    ui.end_row();
                });
            }

            self.cover_ui(ui);

            heading(ui, "Save to");
            let folder = self.prefs.folder.as_ref().map_or("Same folder as the source".to_string(), |f| f.display().to_string());
            ui.add(egui::Label::new(&folder).truncate()).on_hover_text(&folder);
            ui.horizontal(|ui| {
                if ui.button("Choose folder…").clicked()
                    && let Some(f) = rfd::FileDialog::new().set_title("Save exports to").pick_folder()
                {
                    self.prefs.folder = Some(f);
                }
                if self.prefs.folder.is_some() && ui.button("Same as source").clicked() {
                    self.prefs.folder = None;
                }
            });
            ui.add_space(4.0);
            let hint = self.items.first().and_then(|i| i.clip.info.path.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_default();
            ui.horizontal(|ui| {
                let label = ui.label("Name").id;
                ui.add(egui::TextEdit::singleline(&mut self.name).hint_text(hint).desired_width(220.0))
                    .labelled_by(label)
                    .on_hover_text("Existing files are never replaced: a number is added instead.");
            });

            if !self.items.is_empty() {
                heading(ui, "What will happen");
                match self.preview_plan() {
                    Ok(p) => {
                        for l in &p.summary {
                            ui.label(l);
                        }
                        for n in &p.notes {
                            ui.add_space(3.0);
                            ui.label(RichText::new(n).color(note_color(ui)));
                        }
                        // With a thumbnail the command needs a file that only exists during an export.
                        if let ([step], Engine::Ready(ff), None) = (p.steps.as_slice(), &self.engine, self.prefs.settings.usable_cover()) {
                            ui.add_space(6.0);
                            if ui.small_button("Copy FFmpeg command").on_hover_text("To run or adjust it in a terminal").clicked() {
                                ui.ctx().copy_text(shell(&ff.path, &step.args));
                            }
                        }
                    }
                    Err(e) => { ui.colored_label(weak_error(ui), e); }
                }
            }
            ui.add_space(8.0);
        });
    }

    fn go_ui(&mut self, ui: &mut egui::Ui) {
        let n = self.items.len();
        ui.add_space(4.0);
        if n > 1 {
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.prefs.separate, false, "Join into one file");
                ui.radio_value(&mut self.prefs.separate, true, "Separate files");
            });
            ui.add_space(4.0);
        }
        let label = match n {
            0 | 1 => "Export".to_string(),
            _ if self.prefs.separate => format!("Export {n} files"),
            _ => format!("Join {n} clips and export"),
        };
        let ready = n > 0 && !self.cover_busy && matches!(self.engine, Engine::Ready(_));
        let button = egui::Button::new(RichText::new(label).size(16.0).strong().color(Color32::WHITE))
            .fill(Color32::from_rgb(24, 104, 196))
            .min_size(vec2(ui.available_width(), 38.0));
        let clicked = ui.with_layout(Layout::top_down_justified(Align::Center), |ui| ui.add_enabled(ready, button).clicked()).inner;
        if clicked {
            self.start_export();
        }
        ui.add_space(6.0);
    }

    fn jobs_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong("Exports");
            let finished = self.jobs.iter().any(|j| !j.active());
            if ui.add_enabled(finished, egui::Button::new("Clear finished").small()).clicked() {
                self.jobs.retain(Job::active);
            }
        });
        egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            for (i, j) in self.jobs.iter().enumerate() {
                let state = j.state();
                let path = if let JobState::Done(p) = &state { p } else { &j.out };
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                ui.push_id(i, |ui| {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(vec2(240.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(240.0);
                            ui.add(egui::Label::new(&*name).truncate()).on_hover_text(path.display().to_string());
                        });
                        match &state {
                            JobState::Waiting => { ui.weak("Waiting"); }
                            JobState::Running(p) => {
                                let mut text = format!("{:.0}%", p.done * 100.0);
                                if let Some(l) = p.left {
                                    text += &format!(", {} left", short_time(l.as_secs_f64()));
                                }
                                ui.add(egui::ProgressBar::new(p.done).desired_width(260.0).fill(Color32::from_rgb(24, 104, 196)).text(text));
                                if let Some(x) = p.speed {
                                    ui.weak(format!("{x:.1}× speed"));
                                }
                            }
                            JobState::Done(p) => {
                                let size = std::fs::metadata(p).map_or(0, |m| m.len()) as f64 / 1e6;
                                ui.label(format!("Done, {size:.1} MB"));
                                if ui.small_button(REVEAL).clicked() {
                                    reveal(p);
                                }
                            }
                            JobState::Cancelled => { ui.weak("Cancelled"); }
                            JobState::Failed(_) => { ui.colored_label(weak_error(ui), "Failed"); }
                        }
                        if j.active() && ui.small_button("Cancel").clicked() {
                            j.cancel.store(true, Ordering::Relaxed);
                        }
                    });
                    if let JobState::Failed(e) = &state {
                        ui.colored_label(weak_error(ui), e.lines().last().unwrap_or_default());
                        ui.collapsing("Details", |ui| ui.monospace(e));
                    }
                });
            }
        });
    }
}

fn heading(ui: &mut egui::Ui, text: &str) -> egui::Id {
    ui.add_space(12.0);
    let id = ui.label(RichText::new(text).size(15.0).strong()).id;
    ui.add_space(2.0);
    id
}

fn grid(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id).num_columns(2).spacing([12.0, 7.0]).show(ui, add);
}

fn codec_choice<T: PartialEq>(ui: &mut egui::Ui, now: &mut T, value: T, label: &str, available: bool) {
    ui.add_enabled_ui(available, |ui| {
        if available {
            ui.selectable_value(now, value, label);
        } else {
            ui.selectable_value(now, value, format!("{label} (not in this FFmpeg)"));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(clock(3723.5), "01:02:03.500");
        assert_eq!(parse_clock("1:02:03.5"), Some(3723.5));
        assert_eq!(parse_clock("90"), Some(90.0));
        assert_eq!(parse_clock("abc"), None);
    }
}
