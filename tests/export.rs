//! Real exports through a real FFmpeg. Set CUTDECK_FFMPEG to choose which one.
//! Without FFmpeg these tests are skipped, and say so.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use cutdeck::ffmpeg::{self, Ffmpeg, MediaInfo, probe};
use cutdeck::plan::*;
use cutdeck::preview::CoverSource;
use cutdeck::{preview, runner};

struct Fixtures {
    ff: Ffmpeg,
    dir: PathBuf,
}

static FIX: LazyLock<Option<Fixtures>> = LazyLock::new(|| {
    let ff = ffmpeg::locate(None).ok()?;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("media");
    let _ = std::fs::remove_dir_all(&dir); // left by the previous run
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.srt"), "1\n00:00:01,000 --> 00:00:03,000\nHello\n").unwrap();
    let h264 = VideoCodec::H264.encoder(&ff, false).expect("an H.264 encoder");
    let run = |args: &str| {
        let ok = ffmpeg::command(&ff.path)
            .current_dir(&dir)
            .args(["-v", "error", "-y"])
            .args(args.split_whitespace())
            .status()
            .unwrap();
        assert!(ok.success(), "{args}");
    };
    // The first 5 s are red with a low tone, the rest blue with a high one.
    run(&format!("-f lavfi -i color=red:s=640x360:r=30:d=5 -f lavfi -i color=blue:s=640x360:r=30:d=5 \
        -f lavfi -i sine=440:r=48000:d=10 -f lavfi -i sine=880:r=48000:d=10 -i s.srt -filter_complex [0][1]concat[v] \
        -map [v] -map 2 -map 3 -map 4 -c:v {h264} -b:v 1M -g 60 -pix_fmt yuv420p -c:a aac -c:s srt a.mkv"));
    run(&format!("-f lavfi -i color=lime:s=360x480:r=24:d=3 -c:v {h264} -b:v 1M -pix_fmt yuv420p silent.mp4"));
    run("-display_rotation 90 -i silent.mp4 -c copy rot.mp4");
    run("-f lavfi -i sine=300:d=4 -c:a flac it's_a_tone.flac");
    Some(Fixtures { ff, dir })
});

macro_rules! fixtures {
    () => {
        match FIX.as_ref() {
            Some(f) => f,
            None => return eprintln!("SKIPPED: no FFmpeg found"),
        }
    };
}

impl Fixtures {
    fn info(&self, name: &str) -> Arc<MediaInfo> {
        Arc::new(probe(&self.ff.path, &self.dir.join(name)).unwrap())
    }
    fn clip(&self, name: &str, start: f64, end: f64) -> Clip {
        Clip { info: self.info(name), start, end }
    }
    fn export(&self, name: &str, clips: &[Clip], s: &Settings) -> MediaInfo {
        let out = self.dir.join(name);
        let mut last = 0.0;
        let made = runner::export(&self.ff, clips, s, &out, &AtomicBool::new(false), |p| last = p.done)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(last > 0.5, "{name}: progress stopped at {last}");
        probe(&self.ff.path, &made).unwrap()
    }
    /// The colour in the middle of the picture.
    fn color(&self, i: &MediaInfo, t: f64) -> char {
        let f = preview::frame(&self.ff.path, i, t, (64, 64)).unwrap();
        let p = (f.size[1] / 2 * f.size[0] + f.size[0] / 2) * 4;
        let c = &f.rgba[p..p + 3];
        match (c[0] > 120, c[1] > 120, c[2] > 120) {
            (true, false, false) => 'r',
            (false, true, false) => 'g',
            (false, false, true) => 'b',
            (false, false, false) => 'k',
            _ => '?',
        }
    }
}

fn settings(format: Format) -> Settings {
    Settings { format, ..Default::default() }
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} is not within {tol} of {b}");
}

#[test]
fn mkv_to_mp4_is_copied_with_every_track() {
    let f = fixtures!();
    let o = f.export("copy.mp4", &[Clip::whole(f.info("a.mkv"))], &settings(Format::Mp4));
    near(o.duration, 10.0, 0.1);
    assert_eq!((o.audio.len(), o.subtitles.len()), (2, 1));
    let p = plan(&f.ff, &[Clip::whole(f.info("a.mkv"))], &settings(Format::Mp4), Path::new("o"), Path::new("w")).unwrap();
    assert!(p.summary[0].contains("copy H264"), "{:?}", p.summary);
}

#[test]
fn trim_is_exact() {
    let f = fixtures!();
    let o = f.export("trim-end.mp4", &[f.clip("a.mkv", 0.0, 1.5)], &settings(Format::Mp4));
    near(o.duration, 1.5, 0.05);
    let o = f.export("trim.mp4", &[f.clip("a.mkv", 4.5, 6.5)], &settings(Format::Mp4));
    near(o.duration, 2.0, 0.1);
    assert_eq!((f.color(&o, 0.3), f.color(&o, 0.7)), ('r', 'b'));
}

#[test]
fn cutting_out_the_middle_joins_the_rest() {
    let f = fixtures!();
    let clips = [f.clip("a.mkv", 0.0, 2.0), f.clip("a.mkv", 7.0, 10.0)];
    let o = f.export("middle.mov", &clips, &settings(Format::Mov));
    near(o.duration, 5.0, 0.1);
    assert_eq!((f.color(&o, 1.8), f.color(&o, 2.2)), ('r', 'b'));
}

#[test]
fn joins_mixed_shapes_missing_sound_and_missing_picture() {
    let f = fixtures!();
    let clips = [f.clip("a.mkv", 0.0, 1.0), f.clip("silent.mp4", 0.0, 1.5), f.clip("it's_a_tone.flac", 0.0, 1.0), f.clip("a.mkv", 8.0, 9.0)];
    let o = f.export("mixed.mkv", &clips, &settings(Format::Mkv));
    near(o.duration, 4.5, 0.1);
    let got: String = [0.5, 1.7, 3.0, 4.0].iter().map(|t| f.color(&o, *t)).collect();
    assert_eq!(got, "rgkb");
    assert_eq!(o.audio.len(), 1);
}

#[test]
fn lossless_join_of_matching_clips() {
    let f = fixtures!();
    let s = Settings { video: VideoCodec::Copy, ..settings(Format::Mp4) };
    // There is a keyframe at 5 s, where the color changes, and copying has to start there.
    let clips = [f.clip("a.mkv", 0.0, 2.0), f.clip("a.mkv", 6.0, 10.0)];
    let o = f.export("lossless.mp4", &clips, &s);
    near(o.duration, 7.0, 0.35); // B-frames let the first part run slightly long
    assert_eq!((f.color(&o, 1.5), f.color(&o, 2.8)), ('r', 'b'));
    let bad = [f.clip("a.mkv", 0.0, 2.0), f.clip("silent.mp4", 0.0, 1.0)];
    assert!(plan(&f.ff, &bad, &s, Path::new("o"), Path::new("w")).unwrap_err().contains("differs"));
}

#[test]
fn rotation_survives_every_route() {
    let f = fixtures!();
    let i = f.info("rot.mp4");
    let size = |i: &MediaInfo| i.video.as_ref().map(|v| (v.width, v.height)).unwrap();
    assert_eq!(size(&i), (480, 360));
    let whole = Clip::whole(i.clone());
    let one = std::slice::from_ref(&whole);
    assert_eq!(size(&f.export("rot1.mp4", one, &settings(Format::Mp4))), (480, 360));
    let turned = Settings { rotate: 90, ..settings(Format::Mp4) };
    assert_eq!(size(&f.export("rot2.mp4", one, &turned)), (360, 480));
    let two = [whole.clone(), whole.clone()];
    let copy = Settings { video: VideoCodec::Copy, ..settings(Format::Mp4) };
    let joined = f.export("rot3.mp4", &two, &copy);
    assert_eq!(size(&joined), (480, 360));
    near(joined.duration, 6.0, 0.2);
}

#[test]
fn resize_rate_and_gif() {
    let f = fixtures!();
    let s = Settings { max_size: Some(240), fps: Some(10), ..settings(Format::Gif) };
    let o = f.export("small.gif", &[f.clip("a.mkv", 4.0, 6.0)], &s);
    let v = o.video.as_ref().unwrap();
    assert_eq!((v.width, v.height, v.fps), (426, 240, 10.0));
    near(o.duration, 2.0, 0.15);
    assert_eq!((f.color(&o, 0.5), f.color(&o, 1.5)), ('r', 'b'));
}

#[test]
fn audio_formats() {
    let f = fixtures!();
    std::thread::scope(|t| {
        for (format, codec) in [(Format::Mp3, "mp3"), (Format::M4a, "aac"), (Format::Wav, "pcm_s16le"), (Format::Flac, "flac"), (Format::Opus, "opus")] {
            t.spawn(move || {
                let o = f.export(&format!("sound.{}", format.ext()), &[f.clip("a.mkv", 1.0, 4.0)], &settings(format));
                near(o.duration, 3.0, 0.1);
                assert!(o.video.is_none());
                assert_eq!(o.audio[0].codec, codec);
            });
        }
    });
    let joined = f.export("joined.mp3", &[f.clip("a.mkv", 1.0, 2.0), f.clip("it's_a_tone.flac", 0.0, 2.0)], &settings(Format::Mp3));
    near(joined.duration, 3.0, 0.1);
}

#[test]
fn every_video_codec_this_ffmpeg_has() {
    let f = fixtures!();
    std::thread::scope(|t| {
        for format in Format::VIDEO {
            for &video in format.video_codecs() {
                for hardware in [false, true] {
                    if video.encoder(&f.ff, hardware).is_none() {
                        eprintln!("not in this FFmpeg: {}", video.label());
                        continue;
                    }
                    t.spawn(move || {
                        let s = Settings { video, hardware, ..settings(format) };
                        let o = f.export(&format!("c-{video:?}-{hardware}.{}", format.ext()), &[f.clip("a.mkv", 4.0, 5.5)], &s);
                        near(o.duration, 1.5, 0.12);
                        assert_eq!(f.color(&o, 0.5), 'r', "{format:?} {video:?}");
                    });
                }
            }
        }
    });
}

#[test]
fn existing_files_are_kept_and_cancel_cleans_up() {
    let f = fixtures!();
    let out = f.dir.join("keep.wav");
    std::fs::write(&out, "precious").unwrap();
    let made = runner::export(&f.ff, &[f.clip("a.mkv", 0.0, 1.0)], &settings(Format::Wav), &out, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(made, f.dir.join("keep 2.wav"));
    assert_eq!(std::fs::read(&out).unwrap(), b"precious");

    let own = f.dir.join("cancel");
    std::fs::create_dir_all(&own).unwrap();
    let cancel = AtomicBool::new(false);
    let s = Settings { rotate: 180, ..settings(Format::Mp4) };
    let clips = vec![Clip::whole(f.info("a.mkv")); 12];
    let r = runner::export(&f.ff, &clips, &s, &own.join("x.mp4"), &cancel, |_| cancel.store(true, Ordering::Relaxed));
    assert_eq!(r, Err(runner::Failure::Cancelled));
    assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0);
}

#[test]
fn previews() {
    let f = fixtures!();
    let v = f.info("a.mkv");
    // Dragging to the very end still shows a picture.
    assert_eq!((f.color(&v, 0.0), f.color(&v, v.duration)), ('r', 'b'));
    let wave = preview::frame(&f.ff.path, &f.info("it's_a_tone.flac"), 1.0, (400, 300)).unwrap();
    assert_eq!(wave.size, [400, 100]);
}

/// The colour stored as the file's thumbnail, which must be marked as one.
fn stored_cover(f: &Fixtures, file: &Path) -> Option<char> {
    let out = ffmpeg::command(&f.ff.path)
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-map", "0:v", "-map", "-0:V", "-frames:v", "1", "-vf", "scale=1:1", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
        .output()
        .unwrap();
    match out.stdout.as_slice() {
        [] => None,
        [r, g, b] => Some(match (*r > 120, *g > 120, *b > 120) {
            (true, false, false) => 'r',
            (false, true, false) => 'g',
            (false, false, true) => 'b',
            _ => '?',
        }),
        other => panic!("{} thumbnail bytes", other.len()),
    }
}

#[test]
fn thumbnails_on_every_route() {
    let f = fixtures!();
    // Lime, so it can't be mistaken for the red and blue video.
    let source = CoverSource::Frame { info: f.info("silent.mp4"), time: 1.0, rotate: 0 };
    let cover = Some(preview::cover(&f.ff.path, &source).unwrap().0);
    let whole = vec![Clip::whole(f.info("a.mkv"))];
    let trimmed = vec![f.clip("a.mkv", 4.0, 6.0)];
    let joined = vec![f.clip("a.mkv", 0.0, 1.0), f.clip("it's_a_tone.flac", 0.0, 1.0), f.clip("a.mkv", 8.0, 9.0)];
    let same = vec![Clip::whole(f.info("a.mkv")); 2];
    // Only two of these use the hardware encoder, which refuses too many exports at once.
    let base = |format| Settings { cover: cover.clone(), hardware: false, ..settings(format) };
    let copy = |format| Settings { video: VideoCodec::Copy, ..base(format) };
    let hevc = |hardware| Settings { video: VideoCodec::H265, hardware, ..base(Format::Mp4) };
    let mut cases = vec![
        ("copy", &whole, base(Format::Mp4)),
        ("copy", &whole, base(Format::Mkv)),
        ("trim", &trimmed, base(Format::Mp4)),
        ("trim", &trimmed, base(Format::Mkv)),
        ("trim-hw", &trimmed, Settings { hardware: true, ..base(Format::Mp4) }),
        ("join", &joined, base(Format::Mp4)),
        ("join", &joined, base(Format::Mkv)),
        ("join-copy", &same, copy(Format::Mp4)),
        ("join-copy", &same, copy(Format::Mkv)),
    ];
    if VideoCodec::H265.encoder(&f.ff, false).is_some() {
        cases.push(("hevc-sw", &trimmed, hevc(false)));
        cases.push(("hevc-hw", &trimmed, hevc(true)));
    }
    for format in [Format::M4a, Format::Mp3, Format::Flac] {
        cases.push(("sound", &trimmed, base(format)));
        cases.push(("sound-join", &joined, base(format)));
    }
    std::thread::scope(|t| {
        for (name, clips, s) in cases {
            t.spawn(move || {
                let o = f.export(&format!("cover-{name}.{}", s.format.ext()), clips, &s);
                let label = format!("{name} {:?}", s.format);
                assert_eq!(stored_cover(f, &o.path), Some('g'), "{label}");
                near(o.duration, clips.iter().map(Clip::len).sum(), 0.2);
                // The thumbnail neither replaces the video nor counts as one.
                assert_eq!(o.video.is_some(), s.format.has_video(), "{label}");
                if s.format.has_video() {
                    assert_eq!(f.color(&o, 0.5), 'r', "{label}");
                }
                if name == "copy" {
                    assert_eq!((o.audio.len(), o.subtitles.len()), (2, 1), "{label}");
                }
            });
        }
    });
}

#[test]
fn formats_without_thumbnails_say_so() {
    let f = fixtures!();
    let source = CoverSource::Frame { info: f.info("silent.mp4"), time: 0.0, rotate: 0 };
    let cover = Some(preview::cover(&f.ff.path, &source).unwrap().0);
    for format in [Format::Mov, Format::WebM, Format::Avi, Format::Gif, Format::Wav, Format::Opus] {
        let s = Settings { cover: cover.clone(), max_size: Some(240), hardware: false, ..settings(format) };
        let clips = [f.clip("a.mkv", 0.0, 1.0)];
        let p = plan(&f.ff, &clips, &s, Path::new("o"), Path::new("w")).unwrap();
        assert!(p.notes.iter().any(|n| n.contains("can't hold a thumbnail")), "{format:?}: {:?}", p.notes);
        let o = f.export(&format!("no-cover.{}", format.ext()), &clips, &s);
        assert_eq!(stored_cover(f, &o.path), None, "{format:?}");
    }
}

#[test]
fn thumbnail_sources() {
    let f = fixtures!();
    let make = |args: &str, name: &str| {
        let path = f.dir.join(name);
        let ok = ffmpeg::command(&f.ff.path).args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(&path).status().unwrap();
        assert!(ok.success(), "{name}");
        path
    };
    let size = |c: &Cover| {
        let file = f.dir.join(format!("size-{}.jpg", c.0.len()));
        std::fs::write(&file, &c.0).unwrap();
        let out = ffmpeg::command(&f.ff.path).args(["-hide_banner", "-i"]).arg(&file).output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        let at = text.split([',', ' ']).find_map(|w| {
            let (w, h) = w.split_once('x')?;
            Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
        });
        at.unwrap()
    };
    let get = |s: CoverSource| preview::cover(&f.ff.path, &s);
    // Large pictures shrink, keeping their shape; a % in the name is not a pattern.
    let big = make("-f lavfi -i color=red:s=4000x3000 -frames:v 1 -update 1", "big.png");
    let odd = make("-f lavfi -i color=blue@0.5:s=301x201,format=rgba -frames:v 1 -update 1", "odd.png");
    let percent = f.dir.join("100%d off.png");
    std::fs::copy(&odd, &percent).unwrap();
    let (c, view) = get(CoverSource::Image(big)).unwrap();
    assert_eq!((size(&c), view.size), ((1280, 960), [320, 180]));
    assert_eq!(size(&get(CoverSource::Image(odd)).unwrap().0), (300, 200));
    assert_eq!(size(&get(CoverSource::Image(percent)).unwrap().0), (300, 200));
    // Frames are the right way up, turned like the export, and exist at the very end.
    let info = f.info("rot.mp4");
    let frame = |time, rotate| get(CoverSource::Frame { info: info.clone(), time, rotate }).unwrap().0;
    assert_eq!(size(&frame(0.0, 0)), (480, 360));
    assert_eq!(size(&frame(info.duration, 90)), (360, 480));
    // Apple's HEIC encoder stores large pictures as tiles, like an iPhone does.
    #[cfg(target_os = "macos")]
    {
        let photo = f.dir.join("photo.heic");
        let ok = std::process::Command::new("sips").args(["-s", "format", "heic"]).arg(f.dir.join("big.png"))
            .arg("--out").arg(&photo).output().unwrap();
        assert!(ok.status.success());
        assert_eq!(size(&get(CoverSource::Image(photo)).unwrap().0), (1280, 960));
    }
    let e = get(CoverSource::Image(f.dir.join("s.srt"))).err().unwrap();
    assert!(e.contains("s.srt: can't be used as a thumbnail"), "{e}");
}
