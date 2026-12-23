//! Single frames for the preview, decoded by FFmpeg.

use std::path::Path;
use std::process::Stdio;

use crate::ffmpeg::{MediaInfo, command};

pub struct Frame {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// The picture at `time`, scaled to fit `max`. Sound-only files give their waveform.
pub fn frame(ffmpeg: &Path, info: &MediaInfo, time: f64, max: (u32, u32)) -> Result<Frame, String> {
    // The sound can outlast the picture, so near the end step back to the last frame.
    let mut result = decode(ffmpeg, info, time, max);
    for back in [0.1, 0.5, 2.0, 10.0] {
        if result.is_ok() || info.video.is_none() || time < info.duration - 10.0 {
            break;
        }
        result = decode(ffmpeg, info, time - back, max);
    }
    result
}

fn decode(ffmpeg: &Path, info: &MediaInfo, time: f64, max: (u32, u32)) -> Result<Frame, String> {
    let mut c = command(ffmpeg);
    c.args(["-v", "error", "-nostdin"]);
    let (w, h) = match &info.video {
        Some(v) => {
            let k = (max.0 as f64 / v.width as f64).min(max.1 as f64 / v.height as f64).min(1.0);
            let w = ((v.width as f64 * k) as u32).max(1);
            let h = ((v.height as f64 * k) as u32).max(1);
            // The very end has no frame to show, so stay one frame short of it.
            let last = (info.duration - 1.5 / v.fps).max(0.0);
            c.args(["-ss", &format!("{:.3}", time.clamp(0.0, last))]).arg("-i").arg(&info.path);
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
