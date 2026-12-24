# CutDeck

A desktop front end for FFmpeg. Drop in MKV, WebM, MP4, MOV or almost anything else, then convert it, trim it,
cut pieces out, or join files together. It is one Rust program (egui) for macOS, Windows and Linux.

## Download

**macOS:** get the DMG from the [latest release](https://github.com/infosecmonkey/cutdeck/releases/latest), open it
and drag CutDeck to Applications. It runs on Apple Silicon and Intel, and is notarized by Apple.

**Windows and Linux:** build it from source (below). The code compiles for both but hasn't been tested on them yet.

## Needs FFmpeg

| | |
|---|---|
| macOS | `brew install ffmpeg` |
| Windows | `winget install Gyan.FFmpeg` |
| Linux | `sudo apt install ffmpeg` |

CutDeck looks next to itself, on `PATH` and in the usual install folders. The **FFmpeg…** button picks another one.
If the `CUTDECK_FFMPEG` environment variable is set, only that program is used. `ffprobe` is not needed.

## Build

```bash
./scripts/make-app.sh     # macOS: dist/CutDeck.app, for Apple Silicon and Intel
```

```bash
cargo build --release     # Windows and Linux: target/release/cutdeck
```

That app is signed ad hoc, for use on the Mac that built it. To share it, build a DMG that Apple has approved:

```bash
./scripts/make-dmg.sh --notarize     # dist/CutDeck-<version>.dmg
```

This needs a Developer ID certificate and saved notary credentials; the top of the script explains both. On a Mac
without FFmpeg the app opens with a popup that gives the Homebrew and FFmpeg commands to run.

## Use

* **Convert:** add a file, pick a format, press Export.
* **Trim:** drag the blue handles, or move the playhead and press Set start or Set end.
* **Cut a piece out:** split before it and after it, remove the middle clip, then export the rest joined.
* **Join:** add several files, order them with Up and Down, choose *Join into one file*.
* **Batch:** add several files and choose *Separate files*.
* **Thumbnail:** press *Use current frame*, or choose or drop a picture. It is stored in the file, so Finder and many
  players show it. Works with MP4, MKV, M4A, MP3 and FLAC.

| Key | |
|---|---|
| Left / Right | one frame (with Shift: one second) |
| I / O | set start / end |
| S | split |
| Delete | remove the clip |
| Cmd/Ctrl+Z | undo |
| Cmd/Ctrl+O | add files |

**Automatic** codecs copy a stream untouched when the new format can hold it, so MKV to MP4 often takes seconds and
loses nothing. Otherwise the stream is re-encoded. Trimmed video is always re-encoded so the cut is exact.
**Copy** never re-encodes video, but can only cut at keyframes. *What will happen* shows the decision before you export.

Existing files are never overwritten. Exports are written under a temporary name and renamed when complete.

## Limits

* The preview shows still frames. There is no playback with sound.
* Joining keeps the first audio track of each clip and drops subtitles.
* MOV, WebM, AVI, GIF, WAV and Opus exports can't hold a thumbnail. A thumbnail already in a source file isn't carried over.
* HDR is not tone-mapped. Use H.265 or AV1 to keep it.

## Code

`ffmpeg.rs` finds FFmpeg and reads files, `plan.rs` turns clips and settings into commands, `runner.rs` runs them,
`preview.rs` decodes frames and `app.rs` is the window. `cargo test` makes its own media, runs real exports and
drives the window without a screen. The media tests are skipped if there is no FFmpeg.

## License

[MIT](LICENSE). FFmpeg is a separate program with its own license, and is not included.
