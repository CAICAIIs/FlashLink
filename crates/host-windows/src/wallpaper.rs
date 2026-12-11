pub use flashlink_host_core::wallpaper::{
    load_image, solid_color_cover, Cover, CoverState, WallpaperProvider,
};
#[cfg(windows)]
pub use flashlink_host_core::wallpaper::{video_cover, MAX_POSTER};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant, SystemTime},
};

#[cfg(windows)]
mod sources;

#[derive(PartialEq, Eq, Clone)]
pub(crate) struct FileStamp {
    pub(crate) path: PathBuf,
    pub(crate) len: u64,
    pub(crate) modified: SystemTime,
}

impl FileStamp {
    pub(crate) fn read(path: &Path) -> Option<Self> {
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
pub(crate) enum Source {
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

impl WallpaperProvider for WallpaperCache {
    fn get(&self) -> CoverState {
        WallpaperCache::get(self)
    }
}

pub(crate) fn render(source: &Source, _dir: &Path) -> Option<Cover> {
    match source {
        Source::Color(color) => {
            solid_color_cover([*color as u8, (*color >> 8) as u8, (*color >> 16) as u8])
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
}
