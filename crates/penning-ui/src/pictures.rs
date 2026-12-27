use std::sync::Arc;

use gpui_kit::RenderImage;
use image::imageops::FilterType;
use image::{DynamicImage, Frame, GenericImageView, ImageFormat, ImageReader, RgbaImage};
use penning_core::art::{self, Picture};
use penning_core::config::Art;
use penning_core::icon;
use penning_core::paths::Paths;

use crate::theme::Colors;

/// At least twice the size they're drawn at, so they're sharp on HiDPI
/// displays.
const COVER_SIZE: (u32, u32) = (440, 660);
const BANNER_SIZE: (u32, u32) = (3840, 2160);
const LOGO_SIZE: (u32, u32) = (800, 260);
const ICON_SIZE: (u32, u32) = (256, 256);
const THUMBNAIL_SIZE: (u32, u32) = (608, 342);

#[derive(Clone)]
pub struct Drawn {
    pub image: Arc<RenderImage>,
    pub aspect_ratio: f32,
}

#[derive(Clone, Default)]
pub struct Pictures {
    /// The artwork and the program's path these were loaded from.
    pub source: (Art, String),
    pub cover: Option<Drawn>,
    pub banner: Option<Drawn>,
    pub logo: Option<Drawn>,
    pub icon: Option<Drawn>,
    pub colors: Colors,
}

impl Pictures {
    /// Slow. Pictures that can't be read are left out.
    pub fn load(paths: &Paths, chamber: &str, source: (Art, String)) -> Self {
        let (art, path) = &source;
        let open = |picture| {
            let file = art::file(paths, chamber, art.get(picture)?).ok()?;
            let reader = ImageReader::open(file).ok()?.with_guessed_format().ok()?;
            reader.decode().ok()
        };
        let cover = open(Picture::Cover);
        let banner = open(Picture::Banner);
        let logo = open(Picture::Logo).map(|logo| trim(&logo));
        let icon = (cover.is_none())
            .then(|| icon::of(paths, chamber, path))
            .flatten()
            .and_then(|icon| image::load_from_memory_with_format(&icon, ImageFormat::Ico).ok())
            .map(|icon| trim(&icon));
        let best = banner.as_ref().or(cover.as_ref()).or(icon.as_ref());
        let colors = best.map(Colors::of);
        Self {
            cover: cover.map(|picture| draw(picture, COVER_SIZE)),
            banner: banner.map(|picture| draw(picture, BANNER_SIZE)),
            logo: logo.map(|picture| draw(picture, LOGO_SIZE)),
            icon: icon.map(|picture| draw(picture, ICON_SIZE)),
            colors: colors.unwrap_or_default(),
            source,
        }
    }
}

pub fn thumbnail(bytes: &[u8]) -> Option<Drawn> {
    let picture = image::load_from_memory(bytes).ok()?;
    Some(draw(picture, THUMBNAIL_SIZE))
}

fn draw(picture: DynamicImage, (width, height): (u32, u32)) -> Drawn {
    let picture = if picture.width() > width || picture.height() > height {
        picture.resize(width, height, FilterType::Lanczos3)
    } else {
        picture
    };
    let aspect_ratio = picture.width() as f32 / picture.height().max(1) as f32;
    let mut pixels = picture.into_rgba8();
    // GPUI expects this order.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Drawn {
        image: Arc::new(RenderImage::new([Frame::new(pixels)])),
        aspect_ratio,
    }
}

/// Many logos have wide transparent edges.
fn trim(picture: &DynamicImage) -> DynamicImage {
    let pixels: RgbaImage = picture.to_rgba8();
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, pixel) in pixels.enumerate_pixels() {
        if pixel[3] > 8 {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
    }
    if left > right {
        return picture.clone();
    }
    picture
        .view(left, top, right - left + 1, bottom - top + 1)
        .to_image()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logos_lose_their_empty_edges() {
        let mut logo = RgbaImage::new(20, 10);
        assert_eq!(trim(&logo.clone().into()).dimensions(), (20, 10));
        logo.put_pixel(5, 4, image::Rgba([1, 2, 3, 255]));
        logo.put_pixel(9, 5, image::Rgba([1, 2, 3, 255]));
        assert_eq!(trim(&logo.into()).dimensions(), (5, 2));
    }
}
