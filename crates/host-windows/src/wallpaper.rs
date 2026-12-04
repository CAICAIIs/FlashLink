use image::{
    codecs::{
        gif::{GifEncoder, Repeat},
        jpeg::JpegEncoder,
    },
    Delay, DynamicImage, Frame, ImageReader, RgbImage,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufReader, Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant, SystemTime},
};

#[cfg(windows)]
mod sources;

pub const MAX_POSTER: usize = 512 * 1024;
pub const MAX_MOTION: usize = 2 * 1024 * 1024;
const MAX_INPUT: u64 = 64 * 1024 * 1024;

pub struct Asset {
    pub digest: String,
    pub bytes: Vec<u8>,
}

impl Asset {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            digest: format!("{:x}", Sha256::digest(&bytes)),
            bytes,
        }
    }
}

pub struct Cover {
    pub poster: Asset,
    pub motion: Option<Asset>,
}

pub enum CoverState {
    Pending,
    Empty,
    Ready(Arc<Cover>),
}

#[derive(PartialEq, Eq, Clone)]
struct FileStamp {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        Some(Self {
            path: path.to_owned(),
            len: meta.len(),
            modified: meta.modified().ok()?,
        })
    }
}

#[derive(PartialEq, Eq, Clone)]
enum Source {
    Color(u32),
    Media {
        still: Option<FileStamp>,
        video: Option<FileStamp>,
    },
    #[cfg(windows)]
    Lively {
        exe: PathBuf,
        generation: u64,
    },
}

#[derive(Default)]
struct State {
    busy: bool,
    checked: Option<Instant>,
    source: Option<Source>,
    cover: Option<Arc<Cover>>,
    resolved: bool,
}

#[derive(Clone)]
pub struct WallpaperCache {
    state: Arc<(Mutex<State>, Condvar)>,
    dir: PathBuf,
}

impl WallpaperCache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            state: Arc::default(),
        }
    }

    pub fn get(&self) -> CoverState {
        let (lock, ready) = &*self.state;
        let Ok(mut state) = lock.lock() else {
            return CoverState::Pending;
        };
        if !state.busy
            && state
                .checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(3))
        {
            state.busy = true;
            let previous = state.source.clone();
            let this = self.clone();
            if std::thread::Builder::new()
                .name("FlashLink wallpaper".into())
                .spawn(move || {
                    let update = this.refresh(previous.as_ref());
                    if let Ok(mut state) = this.state.0.lock() {
                        if let Some((source, cover)) = update {
                            state.source = source;
                            state.cover = cover.map(Arc::new);
                            state.resolved = true;
                        }
                        state.checked = Some(Instant::now());
                        state.busy = false;
                        this.state.1.notify_all();
                    }
                })
                .is_err()
            {
                state.busy = false;
            }
        }
        let Ok((state, _)) =
            ready.wait_timeout_while(state, Duration::from_millis(600), |s| s.busy)
        else {
            return CoverState::Pending;
        };
        match &state.cover {
            Some(cover) => CoverState::Ready(cover.clone()),
            None if state.resolved => CoverState::Empty,
            None => CoverState::Pending,
        }
    }

    #[cfg(windows)]
    fn refresh(&self, previous: Option<&Source>) -> Option<(Option<Source>, Option<Cover>)> {
        let physical = || {
            matches!(
                self.dir.join(crate::privacy::MARKER).try_exists(),
                Ok(false)
            ) && crate::privacy_display::Topology::active().is_ok_and(|t| t.primary_is_physical())
        };
        if !physical() {
            return None;
        } // Retain the last physical cover in privacy mode.
        let source = sources::current();
        if source.is_some() && source.as_ref() == previous {
            return None;
        }
        let cover = source.as_ref().and_then(|s| render(s, &self.dir));
        if !physical() {
            return None;
        }
        // Never memoize a temporary codec or provider failure as a successful read.
        if cover.is_none() {
            return Some((None, None));
        }
        Some((source, cover))
    }

    #[cfg(not(windows))]
    fn refresh(&self, _: Option<&Source>) -> Option<(Option<Source>, Option<Cover>)> {
        None
    }
}

fn poster(image: &DynamicImage) -> Option<Asset> {
    let mut resized = image.thumbnail(960, 960).to_rgb8();
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 80)
        .encode_image(&resized)
        .ok()?;
    if bytes.len() > MAX_POSTER {
        resized = image::imageops::thumbnail(&resized, 640, 640);
        bytes.clear();
        JpegEncoder::new_with_quality(&mut bytes, 65)
            .encode_image(&resized)
            .ok()?;
    }
    (bytes.len() <= MAX_POSTER).then(|| Asset::new(bytes))
}

fn load_image(path: &Path) -> Option<(Asset, Option<Asset>)> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_INPUT {
        return None;
    }
    let mut reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(160 * 1024 * 1024);
    reader.limits(limits);
    let kind = reader.format();
    let image = reader.decode().ok()?;
    let poster = poster(&image)?;
    let motion = (image.width() <= 960
        && image.height() <= 960
        && matches!(
            kind,
            Some(image::ImageFormat::Gif | image::ImageFormat::WebP)
        ))
    .then(|| {
        use image::AnimationDecoder;
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_MOTION as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > MAX_MOTION {
            return None;
        }
        // Static previews need only one download. Check that a second frame exists.
        let animated = match kind {
            Some(image::ImageFormat::Gif) => {
                image::codecs::gif::GifDecoder::new(Cursor::new(&bytes))
                    .ok()?
                    .into_frames()
                    .nth(1)?
                    .is_ok()
            }
            Some(image::ImageFormat::WebP) => {
                image::codecs::webp::WebPDecoder::new(Cursor::new(&bytes))
                    .ok()?
                    .has_animation()
            }
            _ => false,
        };
        animated.then(|| Asset::new(bytes))
    })
    .flatten();
    Some((poster, motion))
}

fn video_cover(frames: Vec<RgbImage>, preview: Option<Asset>) -> Option<Cover> {
    let first = frames.first()?;
    let poster = preview.or_else(|| poster(&DynamicImage::ImageRgb8(first.clone())))?;
    let motion = if frames.len() > 1 {
        let mut animation = Vec::new();
        {
            let mut encoder = GifEncoder::new_with_speed(&mut animation, 20);
            encoder.set_repeat(Repeat::Infinite).ok()?;
            for rgb in frames {
                let frame = Frame::from_parts(
                    DynamicImage::ImageRgb8(rgb).into_rgba8(),
                    0,
                    0,
                    Delay::from_numer_denom_ms(125, 1),
                );
                encoder.encode_frame(frame).ok()?;
            }
        }
        (animation.len() <= MAX_MOTION).then(|| Asset::new(animation))
    } else {
        None
    };
    Some(Cover { poster, motion })
}

fn render(source: &Source, _dir: &Path) -> Option<Cover> {
    match source {
        Source::Color(color) => {
            let rgb = image::Rgb([*color as u8, (*color >> 8) as u8, (*color >> 16) as u8]);
            // PNG represents a COLORREF exactly, including saturated one-pixel backgrounds.
            let mut png = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, rgb))
                .write_to(&mut png, image::ImageFormat::Png)
                .ok()?;
            Some(Cover {
                poster: Asset::new(png.into_inner()),
                motion: None,
            })
        }
        Source::Media { still, video } => {
            let art = still.as_ref().and_then(|s| load_image(&s.path));
            let (poster, motion) = art.map_or((None, None), |(p, m)| (Some(p), m));
            #[cfg(windows)]
            if motion.is_none() {
                if let Some(video) = video {
                    let frames = sources::video_frames(&video.path);
                    if !frames.is_empty() {
                        return video_cover(frames, poster);
                    }
                }
            }
            #[cfg(not(windows))]
            let _ = video;
            Some(Cover {
                poster: poster?,
                motion,
            })
        }
        #[cfg(windows)]
        Source::Lively { exe, .. } => sources::lively_cover(exe, _dir),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn an_active_privacy_marker_keeps_the_previous_physical_cover() {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "flashlink-wall-test-{:x}",
            u64::from_le_bytes(nonce)
        ));
        fs::create_dir(&dir).unwrap();
        let marker = dir.join(crate::privacy::MARKER);
        fs::write(&marker, "").unwrap();
        let cache = WallpaperCache::new(dir.clone());
        let source = Source::Color(0x805500);
        let poster = render(&source, &dir).unwrap().poster.digest;
        {
            let mut state = cache.state.0.lock().unwrap();
            state.cover = Some(Arc::new(render(&source, &dir).unwrap()));
            state.source = Some(source);
            state.resolved = true;
        }
        assert!(matches!(cache.get(), CoverState::Ready(_)));
        let deadline = Instant::now() + Duration::from_secs(3);
        while cache.state.0.lock().unwrap().busy {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(cache.get(), CoverState::Ready(cover) if cover.poster.digest == poster));
        fs::remove_file(marker).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires an interactive physical Windows primary display"]
    fn reads_the_current_user_wallpaper() {
        let cache = WallpaperCache::new(std::env::temp_dir());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match cache.get() {
                CoverState::Ready(cover) => {
                    assert!(
                        !cover.poster.bytes.is_empty() && cover.poster.bytes.len() <= MAX_POSTER
                    );
                    break;
                }
                CoverState::Empty => panic!("the physical primary has no readable wallpaper"),
                _ => {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    #[test]
    fn solid_color_preserves_windows_channel_order() {
        let cover = render(&Source::Color(0x804010), Path::new(".")).unwrap();
        let img = image::load_from_memory(&cover.poster.bytes)
            .unwrap()
            .into_rgb8();
        assert_eq!(img.get_pixel(0, 0).0, [0x10, 0x40, 0x80]);
        assert!(cover.motion.is_none());
    }

    #[test]
    fn generated_preview_has_a_standalone_poster_and_loop() {
        use image::AnimationDecoder;
        let frames = vec![
            RgbImage::from_pixel(8, 4, image::Rgb([1, 100, 0])),
            RgbImage::from_pixel(8, 4, image::Rgb([200, 0, 10])),
        ];
        let cover = video_cover(frames, None).unwrap();
        assert_eq!(
            image::guess_format(&cover.poster.bytes).unwrap(),
            image::ImageFormat::Jpeg
        );
        let clip = cover.motion.unwrap();
        assert_eq!(clip.digest.len(), 64);
        let gif = image::codecs::gif::GifDecoder::new(Cursor::new(clip.bytes)).unwrap();
        assert_eq!(gif.into_frames().count(), 2);
    }
}
