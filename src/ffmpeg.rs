//! Finding FFmpeg, learning what it can encode, and reading media files.
//!
//! Only the `ffmpeg` program is needed. Files are described by parsing the
//! banner of `ffmpeg -i`, so builds that ship without `ffprobe` work too.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Encoders we know how to drive, hardware ones included.
const KNOWN_ENCODERS: &[&str] = &[
    "libx264", "h264_videotoolbox", "h264_nvenc", "h264_qsv", "h264_amf", "h264_mf", "libopenh264",
    "libx265", "hevc_videotoolbox", "hevc_nvenc", "hevc_qsv", "hevc_amf",
    "libsvtav1", "libaom-av1", "av1_nvenc", "av1_qsv", "av1_amf",
    "libvpx-vp9", "prores_ks", "gif",
    "aac", "libmp3lame", "libopus", "opus", "libvorbis", "flac", "pcm_s16le",
];

pub fn is_hardware(encoder: &str) -> bool {
    ["_videotoolbox", "_nvenc", "_qsv", "_amf", "_mf"].iter().any(|s| encoder.ends_with(s))
}

/// A `Command` that never opens a console window on Windows.
pub fn command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// A usable FFmpeg and the encoders that really work on this machine.
#[derive(Clone, Debug)]
pub struct Ffmpeg {
    pub path: PathBuf,
    pub version: String,
    pub encoders: Vec<String>,
}

impl Ffmpeg {
    pub fn open(path: &Path) -> Result<Self, String> {
        let run = |args: &[&str]| -> Result<String, String> {
            let out = command(path)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("cannot run {}: {e}", path.display()))?;
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let version = run(&["-version"])?
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("ffmpeg version "))
            .and_then(|l| l.split_whitespace().next())
            .ok_or_else(|| format!("{} is not FFmpeg", path.display()))?
            .to_string();
        let listing = run(&["-hide_banner", "-encoders"])?;
        let listed: Vec<&str> =
            listing.lines().filter_map(|l| l.split_whitespace().nth(1)).collect();
        // A build can list a hardware encoder this machine has no hardware for, so
        // those are tried on a few blank frames first.
        let encoders = std::thread::scope(|s| {
            let checks: Vec<_> = KNOWN_ENCODERS
                .iter()
                .filter(|e| listed.contains(e))
                .map(|e| (e, is_hardware(e).then(|| s.spawn(move || encoder_works(path, e)))))
                .collect();
            checks
                .into_iter()
                .filter_map(|(e, check)| match check {
                    Some(c) => c.join().unwrap_or(false).then_some(e),
                    None => Some(e),
                })
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
        });
        Ok(Self { path: path.to_path_buf(), version, encoders })
    }

    pub fn has(&self, encoder: &str) -> bool {
        self.encoders.iter().any(|e| e == encoder)
    }
}

fn encoder_works(ffmpeg: &Path, encoder: &str) -> bool {
    command(ffmpeg)
        .args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", "color=black:s=640x360:r=30"])
        .args(["-frames:v", "5", "-pix_fmt", "yuv420p", "-c:v", encoder, "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Where FFmpeg may be. Apps opened from Finder don't get the shell's PATH, so the
/// usual package-manager folders are checked as well.
pub fn candidates(chosen: Option<&Path>) -> Vec<PathBuf> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    // Set, this is the only place to look.
    if let Some(only) = std::env::var_os("CUTDECK_FFMPEG") {
        return Some(PathBuf::from(only)).filter(|p| p.is_file()).into_iter().collect();
    }
    let mut v: Vec<PathBuf> = Vec::new();
    v.extend(chosen.map(Path::to_path_buf));
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        v.push(dir.join(exe));
    }
    if let Some(path) = std::env::var_os("PATH") {
        v.extend(std::env::split_paths(&path).map(|d| d.join(exe)));
    }
    let common: &[&str] = if cfg!(target_os = "macos") {
        &["/opt/homebrew/bin", "/usr/local/bin", "/opt/homebrew/opt/ffmpeg-full/bin", "/opt/local/bin"]
    } else if cfg!(windows) {
        &[r"C:\ffmpeg\bin", r"C:\Program Files\ffmpeg\bin", r"C:\ProgramData\chocolatey\bin"]
    } else {
        &["/usr/bin", "/usr/local/bin", "/snap/bin"]
    };
    v.extend(common.iter().map(|d| Path::new(d).join(exe)));
    v.retain(|p| p.is_file());
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

pub fn locate(chosen: Option<&Path>) -> Result<Ffmpeg, String> {
    let mut last = "FFmpeg was not found on this computer.".to_string();
    for c in candidates(chosen) {
        match Ffmpeg::open(&c) {
            Ok(f) => return Ok(f),
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoStream {
    pub index: usize,
    pub codec: String,
    pub pix_fmt: String,
    /// Size as shown on screen: pixel shape and rotation are already applied.
    pub width: u32,
    pub height: u32,
    /// Stored size, which has to match for a lossless join.
    pub coded: (u32, u32),
    pub rotation: i32,
    pub fps: f64,
    pub hdr: bool,
}

impl VideoStream {
    pub fn ten_bit(&self) -> bool {
        self.pix_fmt.contains("10") || self.pix_fmt.contains("12")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioStream {
    pub index: usize,
    pub codec: String,
    pub rate: u32,
    pub channels: String,
    pub language: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleStream {
    pub index: usize,
    pub codec: String,
}

impl SubtitleStream {
    pub fn is_text(&self) -> bool {
        matches!(self.codec.as_str(), "subrip" | "srt" | "ass" | "ssa" | "mov_text" | "webvtt" | "text")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub duration: f64,
    pub video: Option<VideoStream>,
    pub audio: Vec<AudioStream>,
    pub subtitles: Vec<SubtitleStream>,
}

impl MediaInfo {
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(v) = &self.video {
            parts.push(format!("{}×{}", v.width, v.height));
            parts.push(format!("{} fps", (v.fps * 100.0).round() / 100.0));
            parts.push(v.codec.to_uppercase());
            if v.hdr {
                parts.push("HDR".into());
            }
        }
        match self.audio.as_slice() {
            [] => parts.push("no audio".into()),
            [a] => parts.push(a.codec.to_uppercase()),
            [a, ..] => parts.push(format!("{} ×{}", a.codec.to_uppercase(), self.audio.len())),
        }
        if !self.subtitles.is_empty() {
            parts.push(format!("{} subtitle{}", self.subtitles.len(), if self.subtitles.len() == 1 { "" } else { "s" }));
        }
        parts.join(" · ")
    }
}

pub fn probe(ffmpeg: &Path, file: &Path) -> Result<MediaInfo, String> {
    let out = command(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-i"])
        .arg(file)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run FFmpeg: {e}"))?;
    let text = String::from_utf8_lossy(&out.stderr);
    let mut info = parse_banner(&text, file).ok_or_else(|| {
        let why = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown format");
        format!("{}: {}", file.display(), why.trim())
    })?;
    if info.duration <= 0.0 {
        // Browser-recorded WebM has no duration in its header; read through it once.
        info.duration = measure_duration(ffmpeg, file).unwrap_or(0.0);
    }
    if info.duration <= 0.0 {
        return Err(format!("{}: cannot tell how long this file is", info.name()));
    }
    Ok(info)
}

fn measure_duration(ffmpeg: &Path, file: &Path) -> Option<f64> {
    let out = command(ffmpeg)
        .args(["-v", "error", "-nostdin", "-progress", "pipe:1", "-i"])
        .arg(file)
        .args(["-map", "0:V?", "-map", "0:a?", "-c", "copy", "-f", "null", "-"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix("out_time_us=")?.trim().parse::<f64>().ok())
        .map(|us| us / 1e6)
}

/// "00:01:02.50" → 62.5
fn parse_clock(s: &str) -> Option<f64> {
    s.trim().split(':').try_fold(0.0, |t, p| Some(t * 60.0 + p.parse::<f64>().ok()?))
}

/// Split on commas that are not inside brackets: "yuv420p(tv, bt709), 640x480" is two fields.
fn fields(s: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

fn first_word(s: &str) -> String {
    s.split([' ', '(', ',']).next().unwrap_or("").to_string()
}

fn parse_banner(text: &str, path: &Path) -> Option<MediaInfo> {
    let mut info = MediaInfo {
        path: path.to_path_buf(),
        duration: 0.0,
        video: None,
        audio: Vec::new(),
        subtitles: Vec::new(),
    };
    let mut found = false;
    let mut in_video = false;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Duration: ") {
            info.duration = rest.split(',').next().and_then(parse_clock).unwrap_or(0.0);
        } else if let Some(rest) = t.strip_prefix("Stream #0:") {
            in_video = false;
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let Ok(index) = digits.parse::<usize>() else { continue };
            // "0[0x1](eng): Video: h264 …": the kind follows the first ": ".
            let Some((head, body)) = rest.split_once(": ") else { continue };
            let language = head
                .split_once('(')
                .map(|(_, l)| l.trim_end_matches(')').to_string())
                .filter(|l| l != "und");
            if let Some(v) = body.strip_prefix("Video: ") {
                if v.contains("(attached pic)") || info.video.is_some() {
                    continue; // cover art, or a second angle
                }
                info.video = parse_video(index, v);
                in_video = info.video.is_some();
                found |= in_video;
            } else if let Some(a) = body.strip_prefix("Audio: ") {
                let f = fields(a);
                let rate = f.iter().find_map(|x| x.strip_suffix(" Hz")?.parse().ok()).unwrap_or(0);
                let channels = f
                    .iter()
                    .position(|x| x.ends_with(" Hz"))
                    .and_then(|i| f.get(i + 1))
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                info.audio.push(AudioStream { index, codec: first_word(a), rate, channels, language });
                found = true;
            } else if let Some(s) = body.strip_prefix("Subtitle: ") {
                info.subtitles.push(SubtitleStream { index, codec: first_word(s) });
            }
        } else if in_video
            // "displaymatrix: rotation of" up to FFmpeg 8, "Display Matrix: rotation of" from 9.
            && let Some((_, r)) = t.split_once("rotation of ")
            && t.to_ascii_lowercase().starts_with("display")
        {
            let deg = r.split_whitespace().next().and_then(|d| d.parse::<f64>().ok()).unwrap_or(0.0);
            if let Some(v) = &mut info.video {
                v.rotation = (deg.round() as i32).rem_euclid(360);
                if v.rotation % 180 == 90 {
                    std::mem::swap(&mut v.width, &mut v.height);
                }
            }
            in_video = false;
        }
    }
    found.then_some(info)
}

fn parse_video(index: usize, s: &str) -> Option<VideoStream> {
    let f = fields(s);
    let (at, (w, h)) = f.iter().enumerate().find_map(|(i, x)| {
        let (w, h) = x.split_whitespace().next()?.split_once('x')?;
        Some((i, (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
    })?;
    if w == 0 || h == 0 {
        return None;
    }
    // "SAR 8:9" describes non-square pixels (DVD, some camcorders).
    let sar = s
        .split_once("SAR ")
        .and_then(|(_, r)| r.split_whitespace().next()?.split_once(':'))
        .and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?))
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(1.0);
    let number = |unit: &str| {
        f.iter().find_map(|x| {
            let n = x.strip_suffix(unit)?.trim();
            match n.strip_suffix('k') {
                Some(k) => k.parse::<f64>().ok().map(|v| v * 1000.0),
                None => n.parse::<f64>().ok(),
            }
        })
    };
    let fps = number(" fps").or_else(|| number(" tbr")).filter(|r| (1.0..=480.0).contains(r));
    Some(VideoStream {
        index,
        codec: first_word(s),
        pix_fmt: if at > 0 { first_word(f[at - 1]) } else { String::new() },
        width: (w as f64 * sar).round() as u32,
        height: h,
        coded: (w, h),
        rotation: 0,
        fps: fps.unwrap_or(30.0),
        hdr: s.contains("smpte2084") || s.contains("arib-std-b67"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mkv_with_hdr_anamorphic_and_cover() {
        let b = "Input #0, matroska,webm, from 'x':
  Duration: 01:02:03.50, start: 0.000000, bitrate: 1 kb/s
  Stream #0:0(eng): Video: hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 720x480 [SAR 8:9 DAR 4:3], 23.98 fps, 23.98 tbr, 1k tbn (default)
  Stream #0:1(jpn): Audio: dts (DTS-HD MA), 48000 Hz, 5.1(side), s32p (24 bit) (default)
  Stream #0:2(eng): Subtitle: hdmv_pgs_subtitle (pgssub), 1920x1080
  Stream #0:3: Video: mjpeg (Baseline), yuvj420p(pc), 600x600, 90k tbr, 90k tbn (attached pic)";
        let i = parse_banner(b, Path::new("x")).unwrap();
        assert_eq!(i.duration, 3723.5);
        let v = i.video.unwrap();
        assert_eq!((v.index, v.width, v.height, v.coded), (0, 640, 480, (720, 480)));
        assert!(v.hdr && v.ten_bit());
        assert_eq!(v.fps, 23.98);
        assert_eq!(i.audio[0].codec, "dts");
        assert_eq!(i.audio[0].channels, "5.1(side)");
        assert_eq!(i.audio[0].language.as_deref(), Some("jpn"));
        assert!(!i.subtitles[0].is_text());
    }

    #[test]
    fn rotated_phone_video_and_unknown_duration() {
        let b = "  Duration: N/A, start: 0.000000, bitrate: N/A
  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(progressive), 1920x1080, 1047 kb/s, SAR 1:1 DAR 16:9, 25 fps, 25 tbr, 12800 tbn (default)
    Side data:
      displaymatrix: rotation of -90.00 degrees";
        let i = parse_banner(b, Path::new("x")).unwrap();
        assert_eq!(i.duration, 0.0);
        let v = i.video.unwrap();
        assert_eq!((v.width, v.height, v.rotation), (1080, 1920, 270));
        let newer = b.replace("displaymatrix:", "Display Matrix:");
        assert_eq!(parse_banner(&newer, Path::new("x")).unwrap().video.unwrap(), v);
    }

    #[test]
    fn cover_art_alone_is_not_video() {
        let b = "  Duration: 00:00:05.00, start: 0.02, bitrate: 64 kb/s
  Stream #0:0: Audio: mp3 (mp3float), 44100 Hz, mono, fltp, 64 kb/s
  Stream #0:1: Video: png, rgb24(pc), 500x500, 90k tbr, 90k tbn (attached pic)";
        let i = parse_banner(b, Path::new("x")).unwrap();
        assert!(i.video.is_none());
        assert_eq!(i.audio.len(), 1);
        assert!(parse_banner("Invalid data found", Path::new("x")).is_none());
    }
}
