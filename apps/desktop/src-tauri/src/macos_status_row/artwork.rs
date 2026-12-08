//! Composite template artwork for the system-owned menu-bar button.

use block2::RcBlock;
use objc2::{rc::Retained, runtime::Bool, AnyThread};
use objc2_app_kit::NSImage;
use objc2_foundation::{ns_string, NSData, NSPoint, NSRect, NSSize, NSString};

use super::{CONTROL_COUNT, CONTROL_WIDTH, STATUS_ROW_WIDTH};

const GLYPH_SIZE: f64 = 16.0;
const HORIZONTAL_INSET: f64 = f64::midpoint(CONTROL_WIDTH - GLYPH_SIZE, 0.0);
const ARTWORK_WIDTH: f64 = STATUS_ROW_WIDTH - 2.0 * HORIZONTAL_INSET;
const BRAND_ICON: &[u8] = include_bytes!("../../icons/icon.icns");

pub(super) struct StatusArtwork {
    play: Retained<NSImage>,
    pause: Retained<NSImage>,
}

impl StatusArtwork {
    pub(super) fn new() -> Result<Self, String> {
        let previous = symbol(ns_string!("backward.fill"))?;
        let play = symbol(ns_string!("play.fill"))?;
        let pause = symbol(ns_string!("pause.fill"))?;
        let next = symbol(ns_string!("forward.fill"))?;
        let brand = match bundled_brand() {
            Some(image) => image,
            None => symbol(ns_string!("music.note"))?,
        };
        Ok(Self {
            play: template([previous.clone(), play, next.clone(), brand.clone()]),
            pause: template([previous, pause, next, brand]),
        })
    }

    pub(super) fn image(&self, playing: bool) -> &NSImage {
        if playing {
            &self.pause
        } else {
            &self.play
        }
    }
}

fn bundled_brand() -> Option<Retained<NSImage>> {
    // SAFETY: the bytes come from the bundled immutable ICNS and NSData
    // copies exactly their length.
    let data =
        unsafe { NSData::dataWithBytes_length(BRAND_ICON.as_ptr().cast(), BRAND_ICON.len()) };
    NSImage::initWithData(NSImage::alloc(), &data)
}

fn symbol(name: &NSString) -> Result<Retained<NSImage>, String> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(name, None)
        .ok_or_else(|| format!("macOS status row symbol is unavailable: {name}"))
}

fn glyph_rect(index: usize) -> NSRect {
    let x = [0.0, CONTROL_WIDTH, 2.0 * CONTROL_WIDTH, 3.0 * CONTROL_WIDTH][index];
    NSRect::new(NSPoint::new(x, 0.0), NSSize::new(GLYPH_SIZE, GLYPH_SIZE))
}

fn template(glyphs: [Retained<NSImage>; CONTROL_COUNT]) -> Retained<NSImage> {
    // AppKit copies the block and retains the glyphs for scale-appropriate
    // drawing. Only the composite's mask is installed on NSStatusBarButton;
    // neither the images nor the overlay specify the menu bar's tint/opacity.
    let draw = RcBlock::new(move |_: NSRect| {
        for (index, glyph) in glyphs.iter().enumerate() {
            glyph.drawInRect(glyph_rect(index));
        }
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(ARTWORK_WIDTH, GLYPH_SIZE),
        false,
        &draw,
    );
    image.setTemplate(true);
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_brand_resource_is_a_decodable_native_icon() {
        assert!(bundled_brand().is_some());
    }

    #[test]
    fn both_playback_images_are_native_templates() -> Result<(), String> {
        let artwork = StatusArtwork::new()?;
        let play = artwork.image(false);
        let pause = artwork.image(true);
        for image in [play, pause] {
            assert!(image.isTemplate());
            assert_eq!(image.size(), NSSize::new(94.0, 16.0));
        }
        assert!(!std::ptr::eq(play, pause));
        Ok(())
    }

    #[test]
    fn native_templates_draw_four_glyphs_and_only_the_playback_mask_changes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        fn raster(image: &NSImage) -> Result<image::RgbaImage, Box<dyn std::error::Error>> {
            let tiff = image
                .TIFFRepresentation()
                .ok_or("no AppKit image representation")?;
            Ok(
                image::load_from_memory_with_format(&tiff.to_vec(), image::ImageFormat::Tiff)?
                    .into_rgba8(),
            )
        }

        let artwork = StatusArtwork::new()?;
        let play = raster(artwork.image(false))?;
        let pause = raster(artwork.image(true))?;
        assert_eq!(play.dimensions(), pause.dimensions());
        let (width, _) = play.dimensions();
        let mut occupied = [false; CONTROL_COUNT];
        let mut changed = [false; CONTROL_COUNT];
        for (x, y, pixel) in play.enumerate_pixels() {
            // Map the 1x or Retina image back to its 104-pt hit-test width.
            let slot = (5 * width + 94 * x) / (26 * width);
            let slot = usize::try_from(slot)?;
            let alpha = pixel.0[3];
            occupied[slot] |= alpha > 0;
            changed[slot] |= alpha != pause.get_pixel(x, y).0[3];
        }
        assert_eq!(occupied, [true; CONTROL_COUNT]);
        assert_eq!(changed, [false, true, false, false]);
        Ok(())
    }

    #[test]
    fn artwork_glyph_centers_match_the_four_click_regions() {
        for (index, expected) in super::super::VISUAL_ORDER.iter().enumerate() {
            let rect = glyph_rect(index);
            let center = HORIZONTAL_INSET + rect.origin.x + GLYPH_SIZE / 2.0;
            assert_eq!(super::super::action_at_x(center), Some(*expected));
            approx_center(center, index);
        }
    }

    fn approx_center(center: f64, index: usize) {
        let expected = [13.0, 39.0, 65.0, 91.0][index];
        assert!((center - expected).abs() < f64::EPSILON);
    }
}
