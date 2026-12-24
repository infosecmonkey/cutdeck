//! Single frames for the preview, and thumbnails, decoded by FFmpeg.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use crate::ffmpeg::{MediaInfo, command};
use crate::plan::{Cover, rotation_filter};

/// Longest side of a thumbnail.
const COVER_MAX: u32 = 1280;
/// Size of the picture that shows a thumbnail in the window.
pub const COVER_VIEW: (u32, u32) = (320, 180);

pub struct Frame {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// The picture at `time`, scaled to fit `max`. Sound-only files give their waveform.
pub fn frame(ffmpeg: &Path, info: &MediaInfo, time: f64, max: (u32, u32)) -> Result<Frame, String> {
    near_end(info, time, |t| decode(ffmpeg, info, t, max))
}

/// The sound can outlast the picture, so near the end step back to the last frame.
fn near_end<T>(info: &MediaInfo, time: f64, get: impl Fn(f64) -> Result<T, String>) -> Result<T, String> {
    let mut result = get(time);
    for back in [0.1, 0.5, 2.0, 10.0] {
        if result.is_ok() || info.video.is_none() || time < info.duration - 10.0 {
            break;
        }
        result = get(time - back);
    }
    result
}

/// The very end has no frame to show, so stay one frame short of it.
fn seek(info: &MediaInfo, fps: f64, time: f64) -> String {
    format!("{:.3}", time.clamp(0.0, (info.duration - 1.5 / fps).max(0.0)))
}

/// Where a thumbnail comes from.
#[derive(Clone, Debug)]
pub enum CoverSource {
    Image(PathBuf),
    Frame { info: Arc<MediaInfo>, time: f64, rotate: u32 },
}

/// Make a thumbnail, and a picture of it to show, `COVER_VIEW` in size.
pub fn cover(ffmpeg: &Path, source: &CoverSource) -> Result<(Cover, Frame), String> {
    let fit = format!("scale='min({COVER_MAX},iw)':'min({COVER_MAX},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1,format=yuvj420p");
    let jpeg = |c: &mut std::process::Command, filter: &str, name: &str| {
        let out = c
            .args(["-frames:v", "1", "-vf", filter, "-c:v", "mjpeg", "-q:v", "3", "-f", "image2pipe", "pipe:1"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run FFmpeg: {e}"))?;
        if out.status.success() && !out.stdout.is_empty() {
            return Ok(out.stdout);
        }
        let log = String::from_utf8_lossy(&out.stderr);
        let why = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no picture found").trim();
        Err(format!("{name}: can't be used as a thumbnail: {why}"))
    };
    let start = || {
        let mut c = command(ffmpeg);
        c.args(["-v", "error", "-nostdin"]);
        c
    };
    let bytes = match source {
        CoverSource::Image(path) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            jpeg(start().arg("-i").arg(path), &fit, &name).or_else(|e| {
                // iPhone photos are stored as tiles. FFmpeg joins them, but not together
                // with a filter, so join first and scale the result.
                let mut c = start();
                c.arg("-i").arg(path).args(["-frames:v", "1", "-c:v", "ppm", "-f", "image2pipe", "pipe:1"]);
                let joined = c.stdin(Stdio::null()).output().map(|o| o.stdout).unwrap_or_default();
                let mut c = start();
                c.args(["-f", "ppm_pipe", "-i", "pipe:0", "-frames:v", "1", "-vf", &fit]);
                c.args(["-c:v", "mjpeg", "-q:v", "3", "-f", "image2pipe", "pipe:1"]);
                pipe(&mut c, &joined).ok().filter(|b| !joined.is_empty() && !b.is_empty()).ok_or(e)
            })?
        }
        CoverSource::Frame { info, time, rotate } => {
            let v = info.video.as_ref().ok_or("This file has no picture to use as a thumbnail.")?;
            let turn = rotation_filter(*rotate).map(|r| format!(",{r}")).unwrap_or_default();
            // The first scale squares up the pixels of DVD and camcorder video.
            let filter = format!("scale={}:{},setsar=1{turn},{fit}", v.width, v.height);
            near_end(info, *time, |t| {
                let mut c = start();
                c.args(["-ss", &seek(info, v.fps, t)]).arg("-i").arg(&info.path);
                jpeg(c.args(["-map", &format!("0:{}", v.index)]), &filter, &info.name())
            })?
        }
    };
    let view = cover_view(ffmpeg, &bytes)?;
    Ok((Cover(bytes.into()), view))
}

fn cover_view(ffmpeg: &Path, jpeg: &[u8]) -> Result<Frame, String> {
    let (w, h) = COVER_VIEW;
    let mut c = command(ffmpeg);
    c.args(["-v", "error", "-f", "jpeg_pipe", "-i", "pipe:0", "-frames:v", "1", "-vf"]);
    c.arg(format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"));
    c.args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
    let rgba = pipe(&mut c, jpeg).map_err(|e| format!("cannot run FFmpeg: {e}"))?;
    let size = [w as usize, h as usize];
    if rgba.len() != size[0] * size[1] * 4 {
        return Err("The thumbnail can't be shown.".into());
    }
    Ok(Frame { size, rgba })
}

/// Run a command with `input` on its stdin and return what it writes.
fn pipe(c: &mut std::process::Command, input: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let stdin = child.stdin.take();
    // Write from another thread, so neither side waits for the other with a full pipe.
    std::thread::scope(|t| {
        t.spawn(move || stdin.map(|mut i| i.write_all(input)));
        child.wait_with_output()
    }).map(|o| o.stdout)
}

fn decode(ffmpeg: &Path, info: &MediaInfo, time: f64, max: (u32, u32)) -> Result<Frame, String> {
    let mut c = command(ffmpeg);
    c.args(["-v", "error", "-nostdin"]);
    let (w, h) = match &info.video {
        Some(v) => {
            let k = (max.0 as f64 / v.width as f64).min(max.1 as f64 / v.height as f64).min(1.0);
            let w = ((v.width as f64 * k) as u32).max(1);
            let h = ((v.height as f64 * k) as u32).max(1);
            c.args(["-ss", &seek(info, v.fps, time)]).arg("-i").arg(&info.path);
            c.args(["-map", &format!("0:{}", v.index), "-frames:v", "1"]);
            c.args(["-vf", &format!("scale={w}:{h}")]);
            (w, h)
        }
        None => {
            let (w, h) = (max.0, (max.0 / 4).min(max.1));
            c.arg("-i").arg(&info.path);
            c.args(["-filter_complex", &format!("[0:a:0]aformat=channel_layouts=mono,showwavespic=s={w}x{h}:colors=#4aa3ff")]);
            c.args(["-frames:v", "1"]);
            (w, h)
        }
    };
    let out = c
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run FFmpeg: {e}"))?;
    let (w, h) = (w as usize, h as usize);
    if out.stdout.len() != w * h * 4 {
        return Err("No picture at this point".into());
    }
    Ok(Frame { size: [w, h], rgba: out.stdout })
}

impl Frame {
    /// Turned clockwise by 0, 90, 180 or 270 degrees, as the export will be.
    pub fn rotated(self, degrees: u32) -> Self {
        let [w, h] = self.size;
        let size = match degrees {
            90 | 270 => [h, w],
            180 => [w, h],
            _ => return self,
        };
        let mut rgba = Vec::with_capacity(self.rgba.len());
        for y in 0..size[1] {
            for x in 0..size[0] {
                let (sx, sy) = match degrees {
                    90 => (y, h - 1 - x),
                    180 => (w - 1 - x, h - 1 - y),
                    _ => (w - 1 - y, x),
                };
                let at = (sy * w + sx) * 4;
                rgba.extend_from_slice(&self.rgba[at..at + 4]);
            }
        }
        Self { size, rgba }
    }
}

#[cfg(test)]
mod tests {
    use super::Frame;

    #[test]
    fn rotation() {
        // Two pixels side by side: 1 2
        let f = || Frame { size: [2, 1], rgba: vec![1, 1, 1, 1, 2, 2, 2, 2] };
        let first = |f: Frame| (f.size, f.rgba[0]);
        assert_eq!(first(f().rotated(0)), ([2, 1], 1));
        assert_eq!(first(f().rotated(90)), ([1, 2], 1));
        assert_eq!(first(f().rotated(180)), ([2, 1], 2));
        assert_eq!(first(f().rotated(270)), ([1, 2], 2));
    }
}
