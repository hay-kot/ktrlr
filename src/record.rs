//! `ktrlr record <seconds> [file.mp4] [--fps n]`: a short video of the window,
//! made of `shot` frames and encoded with ffmpeg. Like `shot`, it reads the
//! app's own rendering back, so it needs no screen-recording permission.

use crate::control::{self, fail};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DEFAULT_FPS: u32 = 10;
const MAX_FPS: u32 = 30;
const MAX_SECONDS: f64 = 120.0;

#[derive(Debug, PartialEq)]
struct Options {
    seconds: f64,
    out: PathBuf,
    fps: u32,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let usage = "usage: ktrlr record <seconds> [file.mp4] [--fps n]";
    let mut positional = Vec::new();
    let mut fps = DEFAULT_FPS;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--fps" {
            let value = it.next().ok_or("--fps needs a value")?;
            fps = value
                .parse()
                .ok()
                .filter(|f| (1..=MAX_FPS).contains(f))
                .ok_or(format!("--fps must be 1 to {MAX_FPS}"))?;
        } else {
            positional.push(arg);
        }
    }
    let (seconds, out) = match positional.as_slice() {
        [seconds] => (seconds, "ktrlr-record.mp4"),
        [seconds, out] => (seconds, out.as_str()),
        _ => return Err(usage.into()),
    };
    let seconds: f64 = seconds
        .parse()
        .ok()
        .filter(|s: &f64| *s > 0.0 && *s <= MAX_SECONDS)
        .ok_or(format!(
            "seconds must be a number above 0 and at most {MAX_SECONDS}"
        ))?;
    let out = PathBuf::from(out);
    if out
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("mp4"))
    {
        return Err("video path must end in .mp4".into());
    }
    let out = std::path::absolute(out).map_err(|e| format!("cannot resolve video path: {e}"))?;
    Ok(Options { seconds, out, fps })
}

/// ffmpeg on PATH, then where Homebrew puts it: an app started from the Dock
/// or launchd gets a PATH without Homebrew.
fn find_ffmpeg(dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn ffmpeg_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs
}

/// For each slot of a constant-rate video, the latest frame taken by then,
/// so a slow capture lowers the real frame rate instead of the video's length.
fn frames_for_slots(taken_at: &[Duration], fps: u32, total: Duration) -> Vec<usize> {
    let slots = (total.as_secs_f64() * f64::from(fps)).round().max(1.0) as usize;
    (0..slots)
        .map(|slot| {
            let at = Duration::from_secs_f64(slot as f64 / f64::from(fps));
            taken_at.iter().rposition(|taken| *taken <= at).unwrap_or(0)
        })
        .collect()
}

fn ffmpeg_args(pattern: &Path, fps: u32, out: &Path) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-framerate"]
        .map(String::from)
        .into();
    args.extend([fps.to_string(), "-i".into(), pattern.display().to_string()]);
    args.extend(
        [
            // libx264 with yuv420p needs even dimensions.
            "-vf",
            "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "20",
            "-movflags",
            "+faststart",
        ]
        .map(String::from),
    );
    args.push(out.display().to_string());
    args
}

fn ffmpeg_run(ffmpeg: &Path, args: &[String]) -> Result<(), String> {
    let output = std::process::Command::new(ffmpeg)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {}: {e}", ffmpeg.display()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn shot(path: &Path) -> Result<(), String> {
    let reply = control::request(&json!({ "shot": path })).map_err(|e| e.to_string())?;
    match reply.get("error") {
        Some(error) => Err(error.as_str().unwrap_or("screenshot failed").to_owned()),
        None => Ok(()),
    }
}

fn capture(opts: &Options, dir: &Path) -> Result<Vec<(PathBuf, Duration)>, String> {
    let total = Duration::from_secs_f64(opts.seconds);
    let interval = Duration::from_secs_f64(1.0 / f64::from(opts.fps));
    let start = Instant::now();
    let mut frames = Vec::new();
    let mut next = Duration::ZERO;
    while next < total {
        let wait = next.saturating_sub(start.elapsed());
        std::thread::sleep(wait);
        let at = start.elapsed();
        let path = dir.join(format!("frame-{:05}.png", frames.len()));
        shot(&path)?;
        frames.push((path, at));
        // Behind schedule: take the next frame now, don't burst to catch up.
        next = (next + interval).max(start.elapsed());
    }
    Ok(frames)
}

fn record(opts: &Options, ffmpeg: &Path) -> Result<(), String> {
    let parent = opts.out.parent().unwrap_or(Path::new("."));
    let dir = parent.join(format!(".ktrlr-record-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let result = (|| {
        let frames = capture(opts, &dir)?;
        let taken_at: Vec<Duration> = frames.iter().map(|(_, at)| *at).collect();
        for (slot, frame) in
            frames_for_slots(&taken_at, opts.fps, Duration::from_secs_f64(opts.seconds))
                .into_iter()
                .enumerate()
        {
            let link = dir.join(format!("slot-{slot:05}.png"));
            std::fs::hard_link(&frames[frame].0, &link)
                .or_else(|_| std::fs::copy(&frames[frame].0, &link).map(drop))
                .map_err(|e| format!("cannot write {}: {e}", link.display()))?;
        }
        // ffmpeg reads `%` in the folder as part of the sequence pattern.
        let pattern =
            PathBuf::from(dir.display().to_string().replace('%', "%%")).join("slot-%05d.png");
        ffmpeg_run(ffmpeg, &ffmpeg_args(&pattern, opts.fps, &opts.out))?;
        let poster = opts.out.with_extension("png");
        std::fs::copy(&frames[0].0, &poster)
            .map_err(|e| format!("cannot write {}: {e}", poster.display()))?;
        println!("{}", opts.out.display());
        println!("{}", poster.display());
        eprintln!("{} frames over {:.1}s", frames.len(), opts.seconds);
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Returns the process exit code.
pub fn main(args: &[String]) -> i32 {
    let opts = match parse(args) {
        Ok(opts) => opts,
        Err(e) => return fail(&e),
    };
    let Some(ffmpeg) = find_ffmpeg(ffmpeg_dirs()) else {
        return fail(
            "record needs ffmpeg, which is not on PATH, /opt/homebrew/bin or /usr/local/bin (macOS: brew install ffmpeg)",
        );
    };
    match record(&opts, &ffmpeg) {
        Ok(()) => 0,
        Err(e) => fail(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_seconds_output_and_fps() {
        let out = std::env::temp_dir().join("demo.mp4");
        let opts = parse(&args(&["3.5", out.to_str().unwrap(), "--fps", "15"])).unwrap();
        assert_eq!(
            opts,
            Options {
                seconds: 3.5,
                out,
                fps: 15
            }
        );
        let opts = parse(&args(&["2"])).unwrap();
        assert_eq!(
            (opts.fps, opts.out.file_name().unwrap().to_str().unwrap()),
            (DEFAULT_FPS, "ktrlr-record.mp4")
        );
    }

    #[test]
    fn rejects_bad_arguments() {
        for bad in [
            &[][..],
            &["0"],
            &["abc"],
            &["500"],
            &["3", "out.gif"],
            &["3", "--fps", "0"],
            &["3", "--fps"],
            &["3", "a.mp4", "b.mp4"],
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn finds_ffmpeg_only_where_it_is() {
        let dir = std::env::temp_dir().join(format!("ktrlr-record-ffmpeg-{}", std::process::id()));
        let empty = dir.join("empty");
        let full = dir.join("full");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        std::fs::write(full.join(name), "").unwrap();
        assert_eq!(find_ffmpeg([empty.clone()]), None);
        assert_eq!(find_ffmpeg([empty, full.clone()]), Some(full.join(name)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_slot_shows_the_latest_frame_taken_by_then() {
        let ms = Duration::from_millis;
        // A slow second shot: slots before it repeat the first frame.
        let taken = [ms(0), ms(350), ms(400)];
        assert_eq!(frames_for_slots(&taken, 10, ms(600)), [0, 0, 0, 0, 2, 2]);
        assert_eq!(frames_for_slots(&taken, 10, ms(10)), [0]);
    }

    #[test]
    fn encodes_the_slot_sequence_at_the_requested_rate() {
        let args = ffmpeg_args(Path::new("/t/slot-%05d.png"), 12, Path::new("/v/out.mp4"));
        assert!(
            args.windows(4)
                .any(|w| w == ["-framerate", "12", "-i", "/t/slot-%05d.png"])
        );
        assert_eq!(args.last().unwrap(), "/v/out.mp4");
    }
}
