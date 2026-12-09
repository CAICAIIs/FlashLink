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
    path::Path,
    sync::Arc,
};

#[path = "wallpaper_wire.rs"]
pub mod wire;

pub const MAX_POSTER: usize = 512 * 1024;
pub const MAX_MOTION: usize = 2 * 1024 * 1024;
const MAX_INPUT: u64 = 64 * 1024 * 1024;

pub struct Asset {
    pub digest: String,
    pub bytes: Vec<u8>,
}

impl Asset {
    pub fn new(bytes: Vec<u8>) -> Self {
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

/// Platform-supplied wallpaper cover source queried on authenticated `FLASHLINK_COVER/1` requests.
pub trait WallpaperProvider: Send + Sync {
    fn get(&self) -> CoverState;
}

/// Default provider used when a platform does not expose a wallpaper cover yet.
pub struct NoopWallpaperProvider;

impl WallpaperProvider for NoopWallpaperProvider {
    fn get(&self) -> CoverState {
        CoverState::Empty
    }
}

pub fn poster(image: &DynamicImage) -> Option<Asset> {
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

pub fn load_image(path: &Path) -> Option<(Asset, Option<Asset>)> {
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

pub fn video_cover(frames: Vec<RgbImage>, preview: Option<Asset>) -> Option<Cover> {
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

pub fn solid_color_cover(rgb: [u8; 3]) -> Option<Cover> {
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(RgbImage::from_pixel(1, 1, image::Rgb(rgb)))
        .write_to(&mut png, image::ImageFormat::Png)
        .ok()?;
    Some(Cover {
        poster: Asset::new(png.into_inner()),
        motion: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_color_cover_encodes_exact_rgb_png() {
        let cover = solid_color_cover([0x10, 0x40, 0x80]).unwrap();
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
