use super::{load_image, Cover, FileStamp, Source};
use image::RgbImage;
use std::{
    ffi::{c_void, OsString},
    fs,
    io::Read,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::AsRawHandle,
        process::CommandExt,
    },
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

extern "C" {
    fn fl_primary_wallpaper(path: *mut u16, capacity: u32, color: *mut u32) -> i32;
    fn fl_wallpaper_provider(path: *mut u16, capacity: u32) -> i32;
    fn fl_wallpaper_video(
        path: *const u16,
        frame: extern "C" fn(*mut c_void, *const u8, u32, u32),
        context: *mut c_void,
    );
}

fn native_path(call: impl FnOnce(*mut u16, u32) -> i32) -> (i32, PathBuf) {
    let mut buf = vec![0u16; 32768];
    let kind = call(buf.as_mut_ptr(), buf.len() as u32);
    let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
    (kind, PathBuf::from(OsString::from_wide(&buf[..len])))
}

fn local(path: &Path) -> bool {
    use std::path::Prefix;
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && path.has_root()
}

pub(super) fn current() -> Option<Source> {
    let (provider, path) = native_path(|buf, cap| unsafe { fl_wallpaper_provider(buf, cap) });
    if local(&path) {
        match provider {
            1 => {
                if let Some(file) = run(
                    &mut Command::new(&path).args(["-control", "getWallpaper"]),
                    true,
                )
                .and_then(|v| cli_path(&v))
                .and_then(|path| engine_project(&path))
                {
                    return Some(file);
                }
            }
            2 => {
                return Some(Source::Lively {
                    generation: lively_generation(&path),
                    exe: path,
                })
            }
            _ => {}
        }
    }
    let mut color = 0;
    let (kind, file) =
        native_path(|buf, cap| unsafe { fl_primary_wallpaper(buf, cap, &mut color) });
    match kind {
        1 if local(&file) => Some(Source::Media {
            still: Some(FileStamp::read(&file)?),
            video: None,
        }),
        2 => Some(Source::Color(color)),
        _ => None,
    }
}

fn lively_generation(exe: &Path) -> u64 {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let package = r"Packages\12030rocksdanister.LivelyWallpaper_97hta09mmv6hy\LocalCache\Local";
    let store = exe
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"));
    let layout = local
        .map(|base| if store { base.join(package) } else { base })
        .map(|base| base.join(r"Lively Wallpaper\WallpaperLayout.json"));
    if let Some(time) = layout
        .and_then(|p| fs::metadata(p).ok()?.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    {
        return time.as_millis() as u64;
    }
    // Older/portable Lively versions may not expose a layout-change timestamp.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 300
}

fn cli_path(bytes: &[u8]) -> Option<PathBuf> {
    let value = if bytes.starts_with(&[0xff, 0xfe]) || bytes.get(1) == Some(&0) {
        let utf16: Vec<_> = bytes
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        String::from_utf16(&utf16).ok()?
    } else {
        std::str::from_utf8(bytes).ok()?.to_owned()
    };
    let value =
        value.trim_matches(|c: char| c == '\u{feff}' || c == '"' || c == '\0' || c.is_whitespace());
    let path = PathBuf::from(value);
    local(&path).then_some(path)
}

fn run(cmd: &mut Command, output: bool) -> Option<Vec<u8>> {
    cmd.creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(if output {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = cmd.spawn().ok()?;
    let mut bytes = Vec::new();
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let status = child.try_wait();
        // Read only available bytes. A child process inheriting stdout cannot
        // hold the wallpaper worker open, and long paths cannot fill the pipe.
        if let Some(stdout) = &mut child.stdout {
            let mut available = 0;
            unsafe {
                windows_sys::Win32::System::Pipes::PeekNamedPipe(
                    stdout.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut available,
                    std::ptr::null_mut(),
                );
            }
            if available > 0 {
                if bytes.len() + available as usize > 65536
                    || stdout
                        .take(u64::from(available))
                        .read_to_end(&mut bytes)
                        .is_err()
                {
                    break;
                }
            }
        }
        match status {
            Ok(Some(status)) => return status.success().then_some(bytes),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(30)),
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn project_file(root: &Path, relative: &str) -> Option<PathBuf> {
    let field = Path::new(relative);
    if field
        .components()
        .any(|p| !matches!(p, Component::Normal(_)))
    {
        return None;
    }
    let path = root.join(field).canonicalize().ok()?;
    path.starts_with(root.canonicalize().ok()?).then_some(path)
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

fn engine_project(path: &Path) -> Option<Source> {
    if !local(path) {
        return None;
    }
    let dir = path.parent()?;
    let dir = if path.is_dir() { path } else { dir };
    let record = project_file(dir, "project.json")
        .and_then(|project| FileStamp::read(&project))
        .filter(|f| f.len <= 1024 * 1024)
        .and_then(|p| serde_json::from_slice::<serde_json::Value>(&fs::read(p.path).ok()?).ok());
    let field = |key: &str| project_file(dir, record.as_ref()?.get(key)?.as_str()?);
    let ext = extension(path);
    let video_path = if matches!(ext.as_str(), "mp4" | "wmv" | "webm" | "avi" | "m4v" | "mov") {
        project_file(dir, path.file_name()?.to_str()?)
    } else if record
        .as_ref()
        .and_then(|r| r.get("type")?.as_str())
        .is_some_and(|t| t.eq_ignore_ascii_case("video"))
    {
        field("file")
    } else {
        None
    };
    let video = video_path
        .filter(|p| {
            matches!(
                extension(p).as_str(),
                "mp4" | "wmv" | "webm" | "avi" | "m4v" | "mov"
            )
        })
        .and_then(|p| FileStamp::read(&p));
    let still = field("preview")
        .and_then(|p| FileStamp::read(&p))
        .or_else(|| {
            ["preview.gif", "preview.jpg", "preview.png"]
                .iter()
                .find_map(|f| FileStamp::read(&project_file(dir, f)?))
        });
    (still.is_some() || video.is_some()).then_some(Source::Media { still, video })
}

pub(super) fn lively_cover(exe: &Path, dir: &Path) -> Option<Cover> {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).ok()?;
    let output = dir.join(format!("wallpaper-{:016x}.jpg", u64::from_le_bytes(nonce)));
    let result = (|| {
        run(
            Command::new(exe)
                .args(["screenshot", "--file"])
                .arg(&output),
            false,
        )?;
        // The CLI may have forwarded to the running instance before it flushes the JPEG.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some((poster, _)) = load_image(&output) {
                return Some(Cover {
                    poster,
                    motion: None,
                });
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    })();
    let _ = fs::remove_file(output);
    result
}

pub(super) fn video_frames(file: &Path) -> Vec<RgbImage> {
    extern "C" fn collect(context: *mut c_void, pixels: *const u8, w: u32, h: u32) {
        if w == 0 || h == 0 || w > 256 || h > 256 || pixels.is_null() {
            return;
        }
        let frames = unsafe { &mut *context.cast::<Vec<RgbImage>>() };
        if frames.len() == 20 {
            return;
        }
        let data = unsafe { std::slice::from_raw_parts(pixels, (w * h * 3) as usize) };
        if let Some(img) = RgbImage::from_raw(w, h, data.to_vec()) {
            frames.push(img);
        }
    }
    let file: Vec<_> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut frames = Vec::new();
    unsafe {
        fl_wallpaper_video(
            file.as_ptr(),
            collect,
            (&mut frames as *mut Vec<RgbImage>).cast(),
        )
    };
    frames
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallpaper::{render, video_cover};
    use image::Rgb;

    #[test]
    fn project_preview_tracks_changes_and_excludes_external_assets() {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir =
            std::env::temp_dir().join(format!("flashlink-we-test-{:x}", u64::from_le_bytes(nonce)));
        std::fs::create_dir(&dir).unwrap();
        let project = dir.join("project.json");
        let preview = dir.join("preview.gif");
        fs::write(
            &project,
            br#"{"type":"scene","file":"scene.pkg","preview":"preview.gif"}"#,
        )
        .unwrap();
        let frames = vec![
            RgbImage::from_pixel(4, 4, Rgb([240, 20, 8])),
            RgbImage::from_pixel(4, 4, Rgb([1, 180, 8])),
        ];
        let art = video_cover(frames, None).unwrap();
        fs::write(&preview, art.motion.unwrap().bytes).unwrap();
        let first = engine_project(&project).unwrap();
        let cover = render(&first, &dir).unwrap();
        assert!(cover.motion.is_some());
        fs::write(&preview, art.poster.bytes).unwrap();
        let next = engine_project(&project).unwrap();
        assert!(first != next);
        assert!(render(&next, &dir).unwrap().motion.is_none());
        assert!(project_file(&dir, "../another-user.png").is_none());
        std::fs::remove_file(preview).unwrap();
        std::fs::remove_file(project).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[ignore = "supply FLASHLINK_TEST_WALLPAPER_VIDEO pointing to a moving local MP4 on Windows with Media Foundation"]
    fn samples_real_video_without_a_streaming_session() {
        use image::AnimationDecoder;
        use std::io::Cursor;
        let path = std::env::var_os("FLASHLINK_TEST_WALLPAPER_VIDEO").expect("test clip path");
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "flashlink-we-video-{:x}",
            u64::from_le_bytes(nonce)
        ));
        fs::create_dir(&dir).unwrap();
        let input = dir.join("rain.mp4");
        fs::copy(path, &input).unwrap();
        let project = dir.join("project.json");
        fs::write(&project, br#"{"type":"video","file":"rain.mp4"}"#).unwrap();
        let source = engine_project(&project).unwrap();
        let cover = render(&source, &dir).unwrap();
        let gif =
            image::codecs::gif::GifDecoder::new(Cursor::new(cover.motion.unwrap().bytes)).unwrap();
        let frames = gif.into_frames().collect_frames().unwrap();
        assert!(
            frames.len() >= 2 && frames.len() <= 20,
            "decoded {} frames",
            frames.len()
        );
        assert!(frames
            .windows(2)
            .any(|pair| pair[0].buffer() != pair[1].buffer()));
        fs::remove_file(input).unwrap();
        fs::remove_file(project).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
