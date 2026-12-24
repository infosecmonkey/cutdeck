//! Runs planned exports: progress, cancelling, and never touching existing files.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::ffmpeg::{Ffmpeg, command};
use crate::plan::{COVER, Clip, Plan, Settings, free_path, plan};

#[derive(Clone, Debug, Default)]
pub struct Progress {
    /// 0 to 1.
    pub done: f32,
    /// Times real time, e.g. 4.2.
    pub speed: Option<f32>,
    pub left: Option<Duration>,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Cancelled,
    Error(String),
}

/// A private folder that goes away with its contents.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new() -> std::io::Result<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
        let name = format!("cutdeck-{}-{}-{nanos}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Export `clips` to `out`. The file is written under a temporary name next to it and
/// renamed once complete, so a failed export leaves nothing behind. Returns the final
/// path, which gets a number if `out` has appeared in the meantime.
pub fn export(
    ff: &Ffmpeg,
    clips: &[Clip],
    settings: &Settings,
    out: &Path,
    cancel: &AtomicBool,
    mut report: impl FnMut(Progress),
) -> Result<PathBuf, Failure> {
    let err = |what: &str, e: std::io::Error| Failure::Error(format!("{what}: {e}"));
    let dir = out.parent().unwrap_or(Path::new("."));
    let stem = out.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = settings.format.ext();
    let work = WorkDir::new().map_err(|e| err("Cannot create a temporary folder", e))?;
    let partial = free_path(dir, &format!(".{stem}.partial-{}", std::process::id()), ext, &[]);
    let Plan { steps, .. } = plan(ff, clips, settings, &partial, &work.0).map_err(Failure::Error)?;

    if let Some(cover) = settings.usable_cover() {
        std::fs::write(work.0.join(COVER), &cover.0).map_err(|e| err("Cannot write a temporary file", e))?;
    }

    let total: f64 = steps.iter().map(|s| s.seconds).sum::<f64>().max(0.001);
    let started = Instant::now();
    let mut before = 0.0;
    let mut result = Ok(());
    for step in &steps {
        if let Some((path, text)) = &step.list
            && let Err(e) = std::fs::write(path, text)
        {
            result = Err(err("Cannot write a temporary file", e));
            break;
        }
        result = run_step(&ff.path, &step.args, step.fps, cancel, |at, speed| {
            let done = ((before + at.min(step.seconds)) / total).clamp(0.0, 1.0);
            let elapsed = started.elapsed().as_secs_f64();
            let left = (done > 0.02 && elapsed > 1.0)
                .then(|| Duration::from_secs_f64(elapsed / done * (1.0 - done)));
            report(Progress { done: done as f32, speed, left });
        });
        if result.is_err() {
            break;
        }
        before += step.seconds;
    }
    let result = result.and_then(|()| {
        let target = free_path(dir, &stem, ext, &[]);
        std::fs::rename(&partial, &target).map_err(|e| err("Cannot save the finished file", e))?;
        Ok(target)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    result
}

fn run_step(
    ffmpeg: &Path,
    args: &[std::ffi::OsString],
    fps: Option<f64>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(f64, Option<f32>),
) -> Result<(), Failure> {
    let mut child = command(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Failure::Error(format!("Cannot start FFmpeg: {e}")))?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Failure::Error("Cannot read FFmpeg's output".into()));
    };
    let errors = std::thread::spawn(move || {
        let mut last: VecDeque<String> = VecDeque::new();
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            if last.len() == 40 {
                last.pop_front();
            }
            last.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
            line.clear();
        }
        Vec::from(last).join("\n")
    });
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let (mut speed, mut at) = (None, 0.0f64);
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Cancelled);
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => match line.split_once('=') {
                Some(("speed", v)) => speed = v.trim().trim_end_matches('x').parse().ok(),
                Some(("out_time_us", v)) => {
                    if let Ok(us) = v.trim().parse::<f64>() {
                        at = at.max(us / 1e6);
                    }
                }
                Some(("frame", v)) => {
                    if let (Some(fps), Ok(n)) = (fps, v.trim().parse::<f64>()) {
                        at = at.max(n / fps);
                    }
                }
                Some(("progress", _)) => progress(at, speed), // ends each report
                _ => {}
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait().map_err(|e| Failure::Error(format!("FFmpeg stopped: {e}")))?;
    let log = errors.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else if log.trim().is_empty() {
        Err(Failure::Error(format!("FFmpeg stopped with {status}")))
    } else {
        Err(Failure::Error(log))
    }
}
