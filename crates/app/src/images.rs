//! Decoding images with gdk-pixbuf (any format its loaders know: PNG, JPEG, GIF's first frame,
//! SVG through glycin...) into a `gdk::Texture`, which GDK allows to cross threads. Fetching them
//! is `galley_view::images`.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
use gtk::gdk_pixbuf;
use gtk::glib;
use gtk::prelude::*;

use galley_view::image::{decode_size, premultiplied_bgra};
use galley_view::images::{Decoded, ImageError, Picture, examine};

pub(crate) type Gallery = galley_view::images::Gallery<Texture>;
pub(crate) type ImageState = galley_view::images::ImageState<Texture>;

/// An image, ready to draw.
#[derive(Debug, Clone)]
pub(crate) struct Texture(pub(crate) gdk::Texture);

impl Picture for Texture {
    fn bytes(&self) -> usize {
        usize::try_from(i64::from(self.0.width()) * i64::from(self.0.height()) * 4)
            .unwrap_or(usize::MAX)
    }
}

/// What a decoder's failure means to the reader.
fn error(error: &glib::Error) -> ImageError {
    // gdk-pixbuf's error enum is non-exhaustive: anything else is damaged data.
    match error.kind::<gdk_pixbuf::PixbufError>() {
        Some(
            gdk_pixbuf::PixbufError::UnknownType | gdk_pixbuf::PixbufError::UnsupportedOperation,
        ) => ImageError::NotAnImage,
        Some(gdk_pixbuf::PixbufError::InsufficientMemory) => ImageError::TooLarge,
        _ => ImageError::Corrupt,
    }
}

/// Decodes an image whose format and size `sniff` recognised: too many pixels, or a format it
/// does not know, and no decoder sees the bytes. The decoder is the one for that format only.
pub(crate) fn decode(bytes: &[u8]) -> Result<Decoded<Texture>, ImageError> {
    let (format, declared) = examine(bytes)?;
    let loader = gdk_pixbuf::PixbufLoader::with_type(format.loader())
        .map_err(|_no_loader| ImageError::NotAnImage)?;
    let size = Rc::new(Cell::new(declared));
    let seen = Rc::clone(&size);
    // Called once the decoder has read the size, before it allocates pixels.
    loader.connect_size_prepared(move |loader, width, height| {
        let (width, height) = (i64::from(width), i64::from(height));
        seen.set(seen.get().or(Some((width, height))));
        if let Some((width, height)) = decode_size(width, height) {
            loader.set_size(
                i32::try_from(width).unwrap_or(1),
                i32::try_from(height).unwrap_or(1),
            );
        }
    });
    loader.write(bytes).map_err(|why| error(&why))?;
    loader.close().map_err(|why| error(&why))?;
    let pixbuf = loader.pixbuf().ok_or(ImageError::NotAnImage)?;
    let texture = texture(&pixbuf);
    let natural = size
        .get()
        .unwrap_or((i64::from(texture.width()), i64::from(texture.height())));
    Ok(Decoded {
        picture: Texture(texture),
        natural,
    })
}

/// A pixbuf's pixels as a texture, in Cairo's own pixel format.
fn texture(pixbuf: &gdk_pixbuf::Pixbuf) -> gdk::Texture {
    let width = usize::try_from(pixbuf.width()).unwrap_or(0);
    let height = usize::try_from(pixbuf.height()).unwrap_or(0);
    let stride = usize::try_from(pixbuf.rowstride()).unwrap_or(0);
    let pixels = premultiplied_bgra(
        &pixbuf.read_pixel_bytes(),
        (width, height),
        stride,
        pixbuf.has_alpha(),
    );
    gdk::MemoryTexture::new(
        pixbuf.width(),
        pixbuf.height(),
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &glib::Bytes::from_owned(pixels),
        width * 4,
    )
    .upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 × 1 PNG, red then blue.
    fn png() -> Vec<u8> {
        sized_png(2, 1)
    }

    /// A PNG of `width` × `height`, red.
    fn sized_png(width: i32, height: i32) -> Vec<u8> {
        let pixbuf = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, width, height)
            .expect("a pixbuf");
        pixbuf.fill(0xFF00_00FF);
        if width > 1 {
            pixbuf.put_pixel(1, 0, 0, 0, 255, 255);
        }
        pixbuf.save_to_bufferv("png", &[]).expect("encoded")
    }

    /// A PNG whose header declares `width` × `height` (checksum fixed up).
    fn declaring(width: u32, height: u32) -> Vec<u8> {
        let mut png = png();
        // IHDR's width and height are bytes 16..24, its checksum 29..33 (over 12..29).
        png.splice(16..24, [width.to_be_bytes(), height.to_be_bytes()].concat());
        let crc = crc32(png.get(12..29).expect("IHDR"));
        png.splice(29..33, crc.to_be_bytes());
        png
    }

    /// The CRC-32 PNG chunks carry.
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0_u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn images_decode_to_their_size() {
        let decoded = decode(&png()).expect("decoded");
        assert_eq!(
            (decoded.picture.0.width(), decoded.picture.0.height()),
            (2, 1)
        );
        assert_eq!(decoded.natural, (2, 1));
    }

    #[test]
    fn rubbish_is_not_an_image() {
        assert_eq!(
            decode(b"not an image").map(|_| ()),
            Err(ImageError::NotAnImage)
        );
        assert_eq!(decode(b"").map(|_| ()), Err(ImageError::NotAnImage));
    }

    #[test]
    fn svgs_are_drawn_no_larger_than_the_cap() {
        // Needs gdk-pixbuf's SVG loader (librsvg2-common in the Dockerfile, glycin on Ubuntu
        // 26.04): an SVG declaring 100 000 × 50 000 pixels is drawn at 2048 × 1024.
        let huge =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="100000" height="50000"></svg>"#;
        let decoded = decode(huge).expect("an SVG");
        assert_eq!(
            (decoded.picture.0.width(), decoded.picture.0.height()),
            (2048, 1024)
        );
        assert_eq!(decoded.natural, (100_000, 50_000));
    }

    #[test]
    fn a_small_png_declaring_too_many_pixels_is_refused() {
        // A PNG whose header says 20 000 × 20 000 (400 megapixels), in a few bytes: refused
        // before any decoder sees it.
        let png = declaring(20_000, 20_000);
        assert_eq!(
            decode(&png).map(|_| ()),
            Err(ImageError::TooManyPixels(20_000, 20_000))
        );
    }

    #[test]
    fn a_png_declaring_no_pixels_is_damaged() {
        assert_eq!(
            decode(&declaring(0, 5)).map(|_| ()),
            Err(ImageError::Corrupt)
        );
        assert_eq!(
            decode(&declaring(5, 0)).map(|_| ()),
            Err(ImageError::Corrupt)
        );
    }

    #[test]
    fn decoder_errors_map_to_ours_by_kind() {
        let pixbuf = |kind| glib::Error::new(kind, "message text is never read");
        assert_eq!(
            error(&pixbuf(gdk_pixbuf::PixbufError::UnknownType)),
            ImageError::NotAnImage
        );
        assert_eq!(
            error(&pixbuf(gdk_pixbuf::PixbufError::UnsupportedOperation)),
            ImageError::NotAnImage
        );
        assert_eq!(
            error(&pixbuf(gdk_pixbuf::PixbufError::InsufficientMemory)),
            ImageError::TooLarge
        );
        assert_eq!(
            error(&pixbuf(gdk_pixbuf::PixbufError::CorruptImage)),
            ImageError::Corrupt
        );
    }
}
