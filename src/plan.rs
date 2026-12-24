//! Turns clips and export settings into FFmpeg command lines. Nothing runs here,
//! so the window can show what an export will do before it starts.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ffmpeg::{AudioStream, Ffmpeg, MediaInfo, VideoStream, is_hardware};

/// The thumbnail's name in the temporary folder. `runner` writes it there.
pub const COVER: &str = "cover.jpg";

/// Times closer than this to the start or end of a file count as untrimmed.
const EDGE: f64 = 0.02;

#[derive(Clone, Debug)]
pub struct Clip {
    pub info: Arc<MediaInfo>,
    pub start: f64,
    pub end: f64,
}

impl Clip {
    pub fn whole(info: Arc<MediaInfo>) -> Self {
        let end = info.duration;
        Self { info, start: 0.0, end }
    }
    pub fn len(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
    pub fn is_empty(&self) -> bool {
        self.len() <= 0.0
    }
    pub fn cut_at_start(&self) -> bool {
        self.start > EDGE
    }
    pub fn cut_at_end(&self) -> bool {
        self.end < self.info.duration - EDGE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format { Mp4, Mkv, WebM, Mov, Avi, Gif, Mp3, M4a, Wav, Flac, Opus }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec { Auto, Copy, H264, H265, Av1, Vp9, ProRes }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCodec { Auto, Copy, Aac, Opus, Mp3, Flac, Pcm, Remove }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality { High, Balanced, Small }

impl Format {
    pub const VIDEO: [Format; 6] = [Self::Mp4, Self::Mkv, Self::WebM, Self::Mov, Self::Avi, Self::Gif];
    pub const AUDIO: [Format; 5] = [Self::Mp3, Self::M4a, Self::Wav, Self::Flac, Self::Opus];

    pub fn ext(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4", Self::Mkv => "mkv", Self::WebM => "webm", Self::Mov => "mov",
            Self::Avi => "avi", Self::Gif => "gif", Self::Mp3 => "mp3", Self::M4a => "m4a",
            Self::Wav => "wav", Self::Flac => "flac", Self::Opus => "opus",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4", Self::Mkv => "MKV", Self::WebM => "WebM", Self::Mov => "MOV (QuickTime)",
            Self::Avi => "AVI", Self::Gif => "Animated GIF", Self::Mp3 => "MP3", Self::M4a => "M4A (AAC)",
            Self::Wav => "WAV", Self::Flac => "FLAC", Self::Opus => "Opus",
        }
    }
    pub fn has_video(self) -> bool {
        Self::VIDEO.contains(&self)
    }
    pub fn has_audio(self) -> bool {
        self != Self::Gif
    }
    /// Codecs that can be encoded into this format; the first is the default.
    pub fn video_codecs(self) -> &'static [VideoCodec] {
        use VideoCodec::*;
        match self {
            Self::Mp4 => &[H264, H265, Av1],
            Self::Mkv => &[H264, H265, Av1, Vp9, ProRes],
            Self::WebM => &[Vp9, Av1],
            Self::Mov => &[H264, H265, ProRes],
            Self::Avi => &[H264],
            _ => &[],
        }
    }
    pub fn audio_codecs(self) -> &'static [AudioCodec] {
        use AudioCodec::*;
        match self {
            Self::Mp4 => &[Aac, Mp3, Opus],
            Self::Mkv => &[Aac, Opus, Mp3, Flac, Pcm],
            Self::WebM | Self::Opus => &[Opus],
            Self::Mov => &[Aac, Pcm],
            Self::Avi => &[Mp3, Pcm],
            Self::Mp3 => &[Mp3],
            Self::M4a => &[Aac],
            Self::Wav => &[Pcm],
            Self::Flac => &[Flac],
            Self::Gif => &[],
        }
    }
    /// Can a stream with this FFmpeg codec name go in unchanged and still play widely?
    fn takes_video(self, codec: &str) -> bool {
        match self {
            Self::Mp4 => matches!(codec, "h264" | "hevc" | "av1" | "mpeg4"),
            Self::Mkv => true,
            Self::WebM => matches!(codec, "vp8" | "vp9" | "av1"),
            Self::Mov => matches!(codec, "h264" | "hevc" | "prores" | "mpeg4" | "mjpeg" | "dnxhd"),
            Self::Avi => matches!(codec, "h264" | "mpeg4" | "mjpeg"),
            _ => false,
        }
    }
    /// Can the file carry a thumbnail? FFmpeg drops them from MOV without a word.
    pub fn takes_cover(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mkv | Self::M4a | Self::Mp3 | Self::Flac)
    }
    fn takes_audio(self, codec: &str) -> bool {
        match self {
            Self::Mp4 => matches!(codec, "aac" | "mp3" | "ac3" | "eac3" | "alac" | "opus"),
            Self::Mkv => true,
            Self::WebM => matches!(codec, "opus" | "vorbis"),
            Self::Mov => matches!(codec, "aac" | "mp3" | "ac3" | "alac" | "pcm_s16le" | "pcm_s24le"),
            Self::Avi => matches!(codec, "mp3" | "ac3" | "pcm_s16le"),
            Self::Mp3 => codec == "mp3",
            Self::M4a => matches!(codec, "aac" | "alac"),
            Self::Wav => matches!(codec, "pcm_s16le" | "pcm_s24le"),
            Self::Flac => codec == "flac",
            Self::Opus => codec == "opus",
            Self::Gif => false,
        }
    }
}

impl VideoCodec {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic", Self::Copy => "Copy (no re-encoding)", Self::H264 => "H.264",
            Self::H265 => "H.265 / HEVC", Self::Av1 => "AV1", Self::Vp9 => "VP9", Self::ProRes => "ProRes",
        }
    }
    fn encoders(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::H264 => (
                &["libx264", "libopenh264"],
                &["h264_videotoolbox", "h264_nvenc", "h264_qsv", "h264_amf", "h264_mf"],
            ),
            Self::H265 => (&["libx265"], &["hevc_videotoolbox", "hevc_nvenc", "hevc_qsv", "hevc_amf"]),
            Self::Av1 => (&["libsvtav1", "libaom-av1"], &["av1_nvenc", "av1_qsv", "av1_amf"]),
            Self::Vp9 => (&["libvpx-vp9"], &[]),
            Self::ProRes => (&["prores_ks"], &[]),
            Self::Auto | Self::Copy => (&[], &[]),
        }
    }
    /// The best encoder this FFmpeg offers for the codec, if any.
    pub fn encoder(self, ff: &Ffmpeg, hardware: bool) -> Option<&'static str> {
        let (sw, hw) = self.encoders();
        let (first, second) = if hardware { (hw, sw) } else { (sw, hw) };
        first.iter().chain(second).copied().find(|e| ff.has(e))
    }
}

impl AudioCodec {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic", Self::Copy => "Copy (no re-encoding)", Self::Aac => "AAC",
            Self::Opus => "Opus", Self::Mp3 => "MP3", Self::Flac => "FLAC (lossless)",
            Self::Pcm => "PCM (uncompressed)", Self::Remove => "Remove audio",
        }
    }
    pub fn encoder(self, ff: &Ffmpeg) -> Option<&'static str> {
        let list: &[&'static str] = match self {
            Self::Aac => &["aac"],
            Self::Opus => &["libopus", "opus"],
            Self::Mp3 => &["libmp3lame"],
            Self::Flac => &["flac"],
            Self::Pcm => &["pcm_s16le"],
            _ => &[],
        };
        list.iter().copied().find(|e| ff.has(e))
    }
}

/// A thumbnail to store in the exported file: a complete JPEG.
#[derive(Clone, PartialEq)]
pub struct Cover(pub Arc<[u8]>);

impl std::fmt::Debug for Cover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cover({} bytes)", self.0.len())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub format: Format,
    pub video: VideoCodec,
    pub audio: AudioCodec,
    pub quality: Quality,
    /// Limit on the shorter side, so 1080 means 1080p for portrait video too.
    pub max_size: Option<u32>,
    pub fps: Option<u32>,
    /// Clockwise degrees: 0, 90, 180 or 270.
    pub rotate: u32,
    pub hardware: bool,
    /// Percent.
    pub volume: u32,
    pub subtitles: bool,
    /// Belongs to the current files, so it is not remembered between launches.
    #[serde(skip)]
    pub cover: Option<Cover>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            format: Format::Mp4,
            video: VideoCodec::Auto,
            audio: AudioCodec::Auto,
            quality: Quality::Balanced,
            max_size: None,
            fps: None,
            rotate: 0,
            hardware: cfg!(target_os = "macos"),
            volume: 100,
            subtitles: true,
            cover: None,
        }
    }
}

impl Settings {
    /// Drop codec choices the current format can't hold.
    pub fn fix_codecs(&mut self) {
        use {AudioCodec as A, VideoCodec as V};
        if !matches!(self.video, V::Auto | V::Copy) && !self.format.video_codecs().contains(&self.video) {
            self.video = V::Auto;
        }
        let keep = match self.audio {
            A::Auto | A::Copy => true,
            A::Remove => self.format.has_video(),
            a => self.format.audio_codecs().contains(&a),
        };
        if !keep {
            self.audio = A::Auto;
        }
    }
    /// The thumbnail, if there is one and the format can hold it.
    pub fn usable_cover(&self) -> Option<&Cover> {
        self.cover.as_ref().filter(|_| self.format.takes_cover())
    }
    fn pick<T: Copy>(&self, high: T, balanced: T, small: T) -> T {
        match self.quality {
            Quality::High => high,
            Quality::Balanced => balanced,
            Quality::Small => small,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Step {
    pub args: Vec<OsString>,
    /// Seconds of media this step writes, for the progress bar.
    pub seconds: f64,
    /// Expected frame rate, if there is a picture. With subtitles FFmpeg reports the
    /// time of the last line written, so frames are the better measure.
    pub fps: Option<f64>,
    /// A file to write before the step runs.
    pub list: Option<(PathBuf, String)>,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// One line each on what happens to the picture and the sound.
    pub summary: Vec<String>,
    /// Things the user may not expect.
    pub notes: Vec<String>,
}

#[derive(Default)]
struct Args(Vec<OsString>);

impl Args {
    fn add(&mut self, items: &[&str]) -> &mut Self {
        self.0.extend(items.iter().map(OsString::from));
        self
    }
    fn path(&mut self, p: &Path) -> &mut Self {
        self.0.push(p.into());
        self
    }
    fn input(&mut self, c: &Clip) -> &mut Self {
        if c.cut_at_start() {
            self.add(&["-ss", &secs(c.start)]);
        }
        if c.cut_at_start() || c.cut_at_end() {
            self.add(&["-t", &secs(c.len())]);
        }
        self.add(&["-i"]).path(&c.info.path)
    }
}

fn secs(t: f64) -> String {
    format!("{t:.3}")
}

fn even(n: f64) -> u32 {
    ((n / 2.0).round() as u32 * 2).max(2)
}

/// On-screen size after the size limit. Never enlarges.
fn target_size(v: &VideoStream, max: Option<u32>) -> (u32, u32) {
    let short = v.width.min(v.height) as f64;
    let k = max.map_or(1.0, |m| (m as f64 / short).min(1.0));
    (even(v.width as f64 * k), even(v.height as f64 * k))
}

pub(crate) fn rotation_filter(deg: u32) -> Option<&'static str> {
    match deg {
        90 => Some("transpose=1"),
        180 => Some("hflip,vflip"),
        270 => Some("transpose=2"),
        _ => None,
    }
}

fn pixel_format(codec: VideoCodec, encoder: &str, ten_bit: bool) -> &'static str {
    match codec {
        VideoCodec::ProRes => "yuv422p10le",
        VideoCodec::H265 | VideoCodec::Av1 if ten_bit => {
            if is_hardware(encoder) { "p010le" } else { "yuv420p10le" }
        }
        _ => "yuv420p",
    }
}

/// Read the thumbnail as one more input. Goes after the other inputs.
fn cover_input(a: &mut Args, s: &Settings, work: &Path) {
    if s.usable_cover().is_some() && s.format != Format::Mkv {
        a.add(&["-i"]).path(&work.join(COVER));
    }
}

/// Store the thumbnail, which is input number `input`. Goes after the other streams.
fn cover_output(a: &mut Args, s: &Settings, input: usize, work: &Path, p: &mut Plan) {
    if s.cover.is_none() {
        return;
    }
    if s.usable_cover().is_none() {
        p.notes.push(format!("{} can't hold a thumbnail, so it is left out. Use {} to keep it.",
            s.format.label(), if s.format.has_video() { "MP4 or MKV" } else { "M4A, MP3 or FLAC" }));
        return;
    }
    if s.format == Format::Mkv {
        // Players look for an attachment with this name.
        a.add(&["-attach"]).path(&work.join(COVER));
        a.add(&["-metadata:s:t:0", "mimetype=image/jpeg", "-metadata:s:t:0", "filename=cover.jpg"]);
    } else {
        let n = s.format.has_video() as u8; // it follows the real video, if any
        a.add(&["-map", &format!("{input}:v:0"), &format!("-c:v:{n}"), "copy", &format!("-disposition:v:{n}"), "attached_pic"]);
    }
    p.summary.push("Thumbnail: added".into());
}

fn video_args(a: &mut Args, codec: VideoCodec, enc: &str, s: &Settings, size: (u32, u32), fps: f64) {
    a.add(&["-c:v:0", enc]);
    match enc {
        "libx264" => a.add(&["-preset", "medium", "-crf", s.pick("18", "22", "27")]),
        "libx265" => a.add(&["-preset", "medium", "-crf", s.pick("20", "25", "30")]),
        "libsvtav1" => a.add(&["-preset", "8", "-crf", s.pick("24", "32", "42")]),
        "libaom-av1" => a.add(&["-cpu-used", "6", "-row-mt", "1", "-b:v:0", "0", "-crf", s.pick("22", "30", "40")]),
        "libvpx-vp9" => {
            a.add(&["-deadline", "good", "-cpu-used", "3", "-row-mt", "1", "-b:v:0", "0", "-crf", s.pick("24", "32", "40")])
        }
        "prores_ks" => a.add(&["-profile:v:0", s.pick("3", "2", "1")]),
        _ => {
            // These have no quality setting that works everywhere, so aim for a
            // bitrate that suits the picture size.
            let bits_per_pixel = s.pick(0.16, 0.09, 0.045) * if codec == VideoCodec::H264 { 1.0 } else { 0.6 };
            let rate = size.0 as f64 * size.1 as f64 * fps.clamp(10.0, 60.0) * bits_per_pixel;
            a.add(&["-b:v:0", &format!("{}k", (rate / 1000.0).max(300.0) as u64)])
        }
    };
}

fn audio_args(a: &mut Args, codec: AudioCodec, enc: &str, s: &Settings, surround: bool) {
    a.add(&["-c:a", enc]);
    match codec {
        AudioCodec::Aac => { a.add(&["-b:a", s.pick("256k", "192k", "128k")]); }
        AudioCodec::Opus => { a.add(&["-b:a", s.pick("192k", "128k", "96k")]); }
        AudioCodec::Mp3 => { a.add(&["-b:a", s.pick("320k", "192k", "128k")]); }
        _ => {}
    }
    if enc == "opus" {
        a.add(&["-strict", "-2"]); // FFmpeg's own encoder, used when libopus is missing
    }
    if surround && matches!(codec, AudioCodec::Opus | AudioCodec::Mp3) {
        a.add(&["-ac", "2"]);
    }
}

fn container_args(a: &mut Args, s: &Settings, video: Option<&str>) {
    if matches!(s.format, Format::Mp4 | Format::Mov) {
        if video == Some("hevc") {
            a.add(&["-tag:v:0", "hvc1"]); // without this QuickTime won't play HEVC
        }
        a.add(&["-movflags", "+faststart"]);
    }
}

fn is_surround(a: &AudioStream) -> bool {
    !matches!(a.channels.as_str(), "mono" | "stereo" | "1 channels" | "2 channels" | "")
}

/// What to do with a stream: leave it alone, or encode it.
enum Do<C> {
    Copy,
    Encode(C, &'static str),
}

fn video_encoder(ff: &Ffmpeg, s: &Settings) -> Result<(VideoCodec, &'static str), String> {
    let choices: Vec<VideoCodec> = match s.video {
        VideoCodec::Auto | VideoCodec::Copy => s.format.video_codecs().to_vec(),
        v => vec![v],
    };
    choices.iter().find_map(|c| Some((*c, c.encoder(ff, s.hardware)?))).ok_or_else(|| {
        format!("This FFmpeg can't encode {}. Pick another codec, or install a fuller FFmpeg.",
            choices.first().map_or("video", |c| c.label()))
    })
}

fn audio_encoder(ff: &Ffmpeg, s: &Settings) -> Result<(AudioCodec, &'static str), String> {
    let choices: Vec<AudioCodec> = match s.audio {
        AudioCodec::Auto | AudioCodec::Copy => s.format.audio_codecs().to_vec(),
        a => vec![a],
    };
    choices.iter().find_map(|c| Some((*c, c.encoder(ff)?))).ok_or_else(|| {
        format!("This FFmpeg can't encode {}. Pick another codec, or install a fuller FFmpeg.",
            choices.first().map_or("audio", |c| c.label()))
    })
}

fn describe_encoder(label: &str, enc: &str) -> String {
    format!("{label}{}", if is_hardware(enc) { " (hardware)" } else { "" })
}

/// Plan one output file made of `clips` in order. `work` is an empty folder for
/// temporary files.
pub fn plan(ff: &Ffmpeg, clips: &[Clip], s: &Settings, out: &Path, work: &Path) -> Result<Plan, String> {
    if clips.is_empty() {
        return Err("Add a file first.".into());
    }
    if clips.iter().any(|c| c.len() < 0.05) {
        return Err("One of the clips is empty. Move its start or end.".into());
    }
    if s.format.has_video() && clips.iter().all(|c| c.info.video.is_none()) {
        return Err("There is no video here. Pick an audio format such as MP3 or M4A.".into());
    }
    if !s.format.has_video() && clips.iter().all(|c| c.info.audio.is_empty()) {
        return Err("There is no sound here to export as audio.".into());
    }
    let mut p = Plan { steps: Vec::new(), summary: Vec::new(), notes: Vec::new() };
    let hdr = clips.iter().any(|c| c.info.video.as_ref().is_some_and(|v| v.hdr));
    if s.format == Format::Gif {
        gif(clips, s, out, &mut p);
        cover_output(&mut Args::default(), s, 0, work, &mut p); // only for its note
    } else if let [clip] = clips {
        single(ff, clip, s, out, work, &mut p)?;
    } else if (s.format.has_video() && s.video == VideoCodec::Copy)
        || (!s.format.has_video() && s.audio == AudioCodec::Copy)
    {
        join_copy(ff, clips, s, out, work, &mut p)?;
    } else {
        join_encode(ff, clips, s, out, work, &mut p)?;
    }
    if hdr && p.summary.iter().any(|l| l.starts_with("Video: encode") && !l.contains("H.265") && !l.contains("AV1"))
        || hdr && s.format == Format::Gif
    {
        p.notes.push("The source is HDR. Colors may look washed out unless you use H.265 or AV1.".into());
    }
    Ok(p)
}

fn base() -> Args {
    let mut a = Args::default();
    a.add(&["-hide_banner", "-nostdin", "-y", "-loglevel", "warning", "-nostats", "-progress", "pipe:1"]);
    a
}

fn single(ff: &Ffmpeg, c: &Clip, s: &Settings, out: &Path, work: &Path, p: &mut Plan) -> Result<(), String> {
    let mut a = base();
    a.input(c);
    cover_input(&mut a, s, work);
    let video = c.info.video.as_ref().filter(|_| s.format.has_video());

    let mut video_copied = true;
    let mut out_video = None;
    if let Some(v) = video {
        let size = target_size(v, s.max_size);
        let resized = s.max_size.is_some_and(|m| m < v.width.min(v.height));
        let edited = resized || s.fps.is_some() || s.rotate != 0;
        let fits = s.format.takes_video(&v.codec);
        let action = match s.video {
            VideoCodec::Copy if edited => {
                return Err("Resizing, rotating or changing the frame rate needs re-encoding. Set the video codec to Automatic.".into());
            }
            VideoCodec::Copy if !fits => {
                return Err(format!("{} can't hold {} video. Set the video codec to Automatic.",
                    s.format.label(), v.codec.to_uppercase()));
            }
            VideoCodec::Copy => Do::Copy,
            VideoCodec::Auto if fits && !edited && !c.cut_at_start() && !c.cut_at_end() => Do::Copy,
            _ => {
                let (codec, enc) = video_encoder(ff, s)?;
                Do::Encode(codec, enc)
            }
        };
        a.add(&["-map", &format!("0:{}", v.index)]);
        match action {
            Do::Copy => {
                a.add(&["-c:v:0", "copy"]);
                p.summary.push(format!("Video: copy {} unchanged", v.codec.to_uppercase()));
                if c.cut_at_start() || c.cut_at_end() {
                    p.notes.push("Copying can only start on a keyframe, so the clip may begin a few seconds early, and may end slightly late. Use Automatic for an exact cut.".into());
                }
                out_video = Some(v.codec.clone());
            }
            Do::Encode(codec, enc) => {
                video_copied = false;
                let mut f = Vec::new();
                let shown = if v.rotation % 180 == 90 { (v.coded.1, v.coded.0) } else { v.coded };
                if size != shown {
                    f.push(format!("scale={}:{},setsar=1", size.0, size.1));
                }
                if let Some(r) = s.fps {
                    f.push(format!("fps={r}"));
                }
                f.extend(rotation_filter(s.rotate).map(String::from));
                f.push(format!("format={}", pixel_format(codec, enc, v.ten_bit())));
                a.add(&["-filter:v:0", &f.join(",")]);
                video_args(&mut a, codec, enc, s, size, s.fps.map_or(v.fps, f64::from));
                let (w, h) = if s.rotate % 180 == 90 { (size.1, size.0) } else { size };
                p.summary.push(format!("Video: encode to {}, {w}×{h}", describe_encoder(codec.label(), enc)));
                if codec == VideoCodec::H265 {
                    out_video = Some("hevc".into());
                }
            }
        }
    }

    // MKV, MP4 and MOV keep every language track; the others take the first.
    let tracks = match s.format {
        _ if s.audio == AudioCodec::Remove || !s.format.has_audio() => &[][..],
        Format::Mkv | Format::Mp4 | Format::Mov => &c.info.audio[..],
        _ => &c.info.audio[..c.info.audio.len().min(1)],
    };
    if tracks.is_empty() {
        a.add(&["-an"]);
        p.summary.push("Audio: none".into());
    } else {
        for t in tracks {
            a.add(&["-map", &format!("0:{}", t.index)]);
        }
        let misfit = tracks.iter().find(|t| !s.format.takes_audio(&t.codec));
        // Copied sound starts on the keyframe before the cut, so next to exactly cut
        // video it would run early.
        let in_step = !c.cut_at_start() || (video.is_some() && video_copied) || (video.is_none() && s.audio == AudioCodec::Copy);
        let action = match s.audio {
            AudioCodec::Copy if misfit.is_some() => {
                return Err(format!("{} can't hold {} audio. Set the audio codec to Automatic.",
                    s.format.label(), misfit.map(|t| t.codec.to_uppercase()).unwrap_or_default()));
            }
            AudioCodec::Copy if s.volume != 100 => {
                return Err("Changing the volume needs re-encoding. Set the audio codec to Automatic.".into());
            }
            AudioCodec::Copy if in_step => Do::Copy,
            AudioCodec::Auto if misfit.is_none() && s.volume == 100 && in_step => Do::Copy,
            _ => {
                let (codec, enc) = audio_encoder(ff, s)?;
                Do::Encode(codec, enc)
            }
        };
        let count = if tracks.len() > 1 { format!(", {} tracks", tracks.len()) } else { String::new() };
        match action {
            Do::Copy => {
                a.add(&["-c:a", "copy"]);
                p.summary.push(format!("Audio: copy {} unchanged{count}", tracks[0].codec.to_uppercase()));
            }
            Do::Encode(codec, enc) => {
                if s.volume != 100 {
                    a.add(&["-af", &format!("volume={:.2}", s.volume as f64 / 100.0)]);
                }
                audio_args(&mut a, codec, enc, s, tracks.iter().any(is_surround));
                p.summary.push(format!("Audio: encode to {}{count}", codec.label()));
                if s.audio == AudioCodec::Copy {
                    p.notes.push("Audio is re-encoded to stay in sync with the exact video cut.".into());
                }
            }
        }
        if tracks.len() < c.info.audio.len() {
            p.notes.push(format!("{} holds one audio track here, so only the first of {} is kept.",
                s.format.label(), c.info.audio.len()));
        }
    }

    subtitles(&mut a, c, s, p);
    if !s.format.has_video() && s.usable_cover().is_none() {
        a.add(&["-vn"]);
    }
    cover_output(&mut a, s, 1, work, p);
    container_args(&mut a, s, out_video.as_deref());
    if video_copied && c.cut_at_start() {
        a.add(&["-avoid_negative_ts", "make_zero"]);
    }
    a.path(out);
    p.steps.push(Step { args: a.0, seconds: c.len(), fps: video.map(|v| s.fps.map_or(v.fps, f64::from)), list: None });
    Ok(())
}

fn subtitles(a: &mut Args, c: &Clip, s: &Settings, p: &mut Plan) {
    let subs = &c.info.subtitles;
    if subs.is_empty() || !s.subtitles || !s.format.has_video() {
        return;
    }
    let mut kept = 0;
    for t in subs {
        let codec = match s.format {
            Format::Mkv if t.codec == "mov_text" => "srt",
            Format::Mkv => "copy",
            Format::Mp4 | Format::Mov if t.is_text() => "mov_text",
            Format::WebM if t.is_text() => "webvtt",
            _ => continue,
        };
        a.add(&["-map", &format!("0:{}", t.index), &format!("-c:s:{kept}"), codec]);
        kept += 1;
    }
    if kept > 0 {
        p.summary.push(format!("Subtitles: keep {kept}"));
    }
    if kept < subs.len() {
        p.notes.push(format!("{} can't hold {} of the subtitle tracks. MKV keeps them all.",
            s.format.label(), subs.len() - kept));
    }
}

/// Filters that give every clip the same size, rate and sound format, then join them.
/// Returns the graph; its outputs are `[v]` and `[a]`.
fn join_graph(clips: &[Clip], s: &Settings, video: Option<((u32, u32), f64, &str)>, audio: bool) -> String {
    let mut g = String::new();
    for (i, c) in clips.iter().enumerate() {
        if let Some(((w, h), fps, pix)) = video {
            match &c.info.video {
                Some(v) => {
                    // Fit inside the frame, with black bars where the shape differs.
                    let k = (w as f64 / v.width as f64).min(h as f64 / v.height as f64);
                    let (cw, ch) = (even(v.width as f64 * k).min(w), even(v.height as f64 * k).min(h));
                    g += &format!("[{i}:{}]scale={cw}:{ch},setsar=1,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,fps={fps},format={pix}[v{i}];", v.index);
                }
                None => g += &format!("color=c=black:s={w}x{h}:r={fps}:d={},setsar=1,format={pix}[v{i}];", secs(c.len())),
            }
        }
        if audio {
            let len = secs(c.len());
            match c.info.audio.first() {
                Some(t) => {
                    g += &format!("[{i}:{}]aresample=48000:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=duration={len}[a{i}];", t.index)
                }
                None => g += &format!("anullsrc=r=48000:cl=stereo,aformat=sample_fmts=fltp,atrim=duration={len}[a{i}];"),
            }
        }
    }
    for i in 0..clips.len() {
        if video.is_some() {
            g += &format!("[v{i}]");
        }
        if audio {
            g += &format!("[a{i}]");
        }
    }
    g += &format!("concat=n={}:v={}:a={}", clips.len(), video.is_some() as u8, audio as u8);
    if video.is_some() {
        g += "[vj]";
    }
    if audio {
        g += "[aj]";
    }
    if video.is_some() {
        g += &format!(";[vj]{}[v]", rotation_filter(s.rotate).unwrap_or("null"));
    }
    if audio {
        g += &format!(";[aj]volume={:.2}[a]", s.volume as f64 / 100.0);
    }
    g
}

/// The joined picture takes its shape from the first clip that has one.
fn canvas(clips: &[Clip], s: &Settings) -> Option<((u32, u32), f64, bool)> {
    let v = clips.iter().find_map(|c| c.info.video.as_ref())?;
    let ten_bit = clips.iter().filter_map(|c| c.info.video.as_ref()).all(VideoStream::ten_bit);
    Some((target_size(v, s.max_size), s.fps.map_or(v.fps, f64::from), ten_bit))
}

fn join_encode(ff: &Ffmpeg, clips: &[Clip], s: &Settings, out: &Path, work: &Path, p: &mut Plan) -> Result<(), String> {
    let has_audio = s.audio != AudioCodec::Remove && clips.iter().any(|c| !c.info.audio.is_empty());
    let video = match canvas(clips, s).filter(|_| s.format.has_video()) {
        Some((size, fps, ten_bit)) => {
            let (codec, enc) = video_encoder(ff, s)?;
            Some((size, fps, codec, enc, pixel_format(codec, enc, ten_bit)))
        }
        None => None,
    };
    let mut a = base();
    for c in clips {
        a.input(c);
    }
    cover_input(&mut a, s, work);
    let graph = join_graph(clips, s, video.map(|(size, fps, _, _, pix)| (size, fps, pix)), has_audio);
    a.add(&["-filter_complex", &graph]);
    if let Some((size, fps, codec, enc, _)) = video {
        a.add(&["-map", "[v]"]);
        video_args(&mut a, codec, enc, s, size, fps);
        let (w, h) = if s.rotate % 180 == 90 { (size.1, size.0) } else { size };
        p.summary.push(format!("Video: encode to {}, {w}×{h}", describe_encoder(codec.label(), enc)));
        let shapes = clips.iter().filter_map(|c| c.info.video.as_ref());
        if shapes.clone().any(|v| {
            let (w, h) = (size.0 as f64, size.1 as f64);
            (v.width as f64 / v.height as f64 - w / h).abs() > 0.02
        }) {
            p.notes.push("The clips have different shapes. Those that don't match the first get black bars.".into());
        }
    }
    if has_audio {
        let (codec, enc) = audio_encoder(ff, s)?;
        a.add(&["-map", "[a]"]);
        audio_args(&mut a, codec, enc, s, false);
        p.summary.push(format!("Audio: encode to {}", codec.label()));
        if s.audio == AudioCodec::Copy {
            p.notes.push("Audio is re-encoded so that it stays in sync across the joins.".into());
        }
        if clips.iter().any(|c| c.info.audio.len() > 1) {
            p.notes.push("Joining keeps only the first audio track of each clip.".into());
        }
    } else {
        p.summary.push("Audio: none".into());
    }
    dropped_subtitles(clips, s, p);
    // Chapters of the first file would point at the wrong places.
    a.add(&["-map_chapters", "-1"]);
    cover_output(&mut a, s, clips.len(), work, p);
    container_args(&mut a, s, video.filter(|v| v.2 == VideoCodec::H265).map(|_| "hevc"));
    a.path(out);
    p.steps.push(Step { args: a.0, seconds: clips.iter().map(Clip::len).sum(), fps: None, list: None });
    if s.video == VideoCodec::Auto && s.format.has_video() && mismatch(clips, s).is_none()
        && !clips.iter().any(|c| c.cut_at_start() || c.cut_at_end())
    {
        p.notes.push("These clips match, so the Copy video codec can join them faster with no quality loss.".into());
    }
    Ok(())
}

fn dropped_subtitles(clips: &[Clip], s: &Settings, p: &mut Plan) {
    if s.format.has_video() && s.subtitles && clips.iter().any(|c| !c.info.subtitles.is_empty()) {
        p.notes.push("Subtitles are left out when clips are joined.".into());
    }
}

/// Why these clips can't be joined without re-encoding, or `None` if they can.
fn mismatch(clips: &[Clip], s: &Settings) -> Option<String> {
    let first = &clips[0].info;
    if s.format.has_video() {
        if s.max_size.is_some() || s.fps.is_some() || s.rotate != 0 {
            return Some("Resizing, rotating or changing the frame rate needs re-encoding.".into());
        }
        let Some(a) = &first.video else { return Some("The first clip has no video.".into()) };
        if !s.format.takes_video(&a.codec) {
            return Some(format!("{} can't hold {} video.", s.format.label(), a.codec.to_uppercase()));
        }
        for c in clips {
            let same = c.info.video.as_ref().is_some_and(|b| {
                (&a.codec, &a.pix_fmt, a.coded, a.rotation) == (&b.codec, &b.pix_fmt, b.coded, b.rotation)
                    && (a.fps - b.fps).abs() < 0.05
            });
            if !same {
                return Some(format!("“{}” differs from the first clip in video codec, size or frame rate.", c.info.name()));
            }
        }
    }
    if s.audio != AudioCodec::Remove {
        let key = |i: &MediaInfo| i.audio.first().map(|t| (t.codec.clone(), t.rate, t.channels.clone()));
        if let Some(c) = clips.iter().find(|c| key(&c.info) != key(first)) {
            return Some(format!("“{}” differs from the first clip in audio format.", c.info.name()));
        }
    }
    None
}

/// Cut each clip to a temporary file without re-encoding, then string them together.
fn join_copy(ff: &Ffmpeg, clips: &[Clip], s: &Settings, out: &Path, work: &Path, p: &mut Plan) -> Result<(), String> {
    if let Some(why) = mismatch(clips, s) {
        return Err(format!("{why} Set the codec to Automatic to join these."));
    }
    let video = clips[0].info.video.as_ref().filter(|_| s.format.has_video());
    let audio = clips[0].info.audio.first().filter(|_| s.audio != AudioCodec::Remove);
    let mut list = String::from("ffconcat version 1.0\n");
    for (i, c) in clips.iter().enumerate() {
        let mut a = base();
        a.input(c);
        if let Some(v) = c.info.video.as_ref().filter(|_| video.is_some()) {
            a.add(&["-map", &format!("0:{}", v.index)]);
        }
        if let Some(t) = c.info.audio.first().filter(|_| audio.is_some()) {
            a.add(&["-map", &format!("0:{}", t.index)]);
        }
        let name = format!("part{i}.mkv");
        a.add(&["-c", "copy", "-map_chapters", "-1", "-avoid_negative_ts", "make_zero"]).path(&work.join(&name));
        p.steps.push(Step { args: a.0, seconds: c.len(), fps: None, list: None });
        list += &format!("file {name}\n");
    }
    let list_path = work.join("parts.txt");
    let mut a = base();
    a.add(&["-f", "concat", "-safe", "0", "-i"]).path(&list_path);
    cover_input(&mut a, s, work);
    a.add(&["-map", "0"]);
    if let Some(v) = video {
        a.add(&["-c:v:0", "copy"]);
        p.summary.push(format!("Video: copy {} unchanged", v.codec.to_uppercase()));
    }
    if let Some(t) = audio {
        let fits = s.format.takes_audio(&t.codec) && s.volume == 100;
        match s.audio {
            AudioCodec::Copy if !fits => {
                return Err("The audio can't be copied into this format or at this volume. Set the audio codec to Automatic.".into());
            }
            AudioCodec::Copy | AudioCodec::Auto if fits => {
                a.add(&["-c:a", "copy"]);
                p.summary.push(format!("Audio: copy {} unchanged", t.codec.to_uppercase()));
            }
            _ => {
                let (codec, enc) = audio_encoder(ff, s)?;
                if s.volume != 100 {
                    a.add(&["-af", &format!("volume={:.2}", s.volume as f64 / 100.0)]);
                }
                audio_args(&mut a, codec, enc, s, is_surround(t));
                p.summary.push(format!("Audio: encode to {}", codec.label()));
            }
        }
        if clips.iter().any(|c| c.info.audio.len() > 1) {
            p.notes.push("Joining keeps only the first audio track of each clip.".into());
        }
    } else {
        p.summary.push("Audio: none".into());
    }
    if video.is_some() && clips.iter().any(|c| c.cut_at_start() || c.cut_at_end()) {
        p.notes.push("Copying can only start on a keyframe, so clips may begin a few seconds early, and may end slightly late. Use Automatic for exact cuts.".into());
    }
    dropped_subtitles(clips, s, p);
    cover_output(&mut a, s, 1, work, p);
    container_args(&mut a, s, video.map(|v| v.codec.as_str()));
    a.path(out);
    p.steps.push(Step {
        args: a.0,
        seconds: clips.iter().map(Clip::len).sum(),
        fps: None,
        list: Some((list_path, list)),
    });
    Ok(())
}

fn gif(clips: &[Clip], s: &Settings, out: &Path, p: &mut Plan) {
    let Some((size, source_fps, _)) = canvas(clips, s) else { return };
    let fps = s.fps.map_or(source_fps.min(15.0), f64::from).min(50.0);
    let mut a = base();
    for c in clips {
        a.input(c);
    }
    let graph = join_graph(clips, s, Some((size, fps, "yuv444p")), false);
    // A palette made from this video looks far better than the fixed default one.
    // (stats_mode=diff would lose the colors on one side of a hard scene change.)
    a.add(&["-filter_complex", &format!(
        "{graph};[v]split[x][y];[x]palettegen=stats_mode=full[pal];[y][pal]paletteuse=dither=sierra2_4a[g]")]);
    a.add(&["-map", "[g]", "-loop", "0", "-map_chapters", "-1"]).path(out);
    let seconds: f64 = clips.iter().map(Clip::len).sum();
    p.steps.push(Step { args: a.0, seconds, fps: None, list: None });
    let (w, h) = if s.rotate % 180 == 90 { (size.1, size.0) } else { size };
    p.summary.push(format!("Animated GIF, {w}×{h}, {fps:.0} fps, no sound"));
    if seconds * size.0 as f64 * size.1 as f64 * fps > 640.0 * 360.0 * 15.0 * 20.0 {
        p.notes.push("This GIF will be large. A shorter clip or a smaller size helps a lot.".into());
    }
}

/// A command line to copy and paste into a shell.
pub fn shell(ffmpeg: &Path, args: &[OsString]) -> String {
    std::iter::once(ffmpeg.as_os_str())
        .chain(args.iter().map(|a| a.as_os_str()))
        .map(|a| {
            let a = a.to_string_lossy();
            if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=+,@%".contains(c)) {
                a.into_owned()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A path in `dir` that neither exists nor is in `taken`: "name.mp4", "name 2.mp4", …
pub fn free_path(dir: &Path, stem: &str, ext: &str, taken: &[PathBuf]) -> PathBuf {
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} {n}.{ext}") }))
        .find(|p| !p.exists() && !taken.contains(p))
        .unwrap_or_else(|| dir.join(format!("{stem}.{ext}")))
}
