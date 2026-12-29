//! Pictures: decoding image files with the toolkit's readers, and making them the size they are
//! drawn at. The toolkit draws a picture pixel for pixel, so one shown at another size than its
//! own is made in that size, on a thread.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use galley_core::units::ImageId;
use galley_view::image::MAX_SIDE;
use galley_view::images::{self, Decoded, ImageError, examine};
use galley_view::threads::{self, contained};
use paranoid_ui::{DrawingFonts, Image, ImageFile, ImageFormat, NoFonts, Size};

use crate::news::{News, Tell};
use crate::typeset::px;

/// Most pixels a picture is made in: more is left a box (its page asks for a giant one).
const MAX_DRAWN: i64 = 16_000_000;

/// A decoded image at its own size (or `MAX_SIDE`), and for a drawing its file, from which it is
/// drawn anew at any size.
#[derive(Debug, Clone)]
pub(crate) struct Picture {
    image: Arc<Image>,
    drawing: Option<Arc<Drawing>>,
}

#[derive(Debug)]
struct Drawing {
    file: Vec<u8>,
    fonts: Arc<DrawingFonts>,
}

impl images::Picture for Picture {
    fn bytes(&self) -> usize {
        let file = self.drawing.as_ref().map_or(0, |of| of.file.len());
        self.image.pixels().len() * 4 + file
    }
}

fn error(why: &paranoid_ui::ImageError) -> ImageError {
    use paranoid_ui::ImageError as Of;
    match why {
        Of::Unknown => ImageError::NotAnImage,
        Of::Png(_)
        | Of::Jpeg(_)
        | Of::Gif(_)
        | Of::Webp(_)
        | Of::Svg(_)
        | Of::Empty
        | Of::Samples => ImageError::Corrupt,
    }
}

/// Decodes an image file. BMP is not read by the toolkit. A file that the decoder panics at is
/// a corrupt one: it was made by a stranger, and must not end the program.
pub(crate) fn decode(
    bytes: &[u8],
    fonts: &Arc<DrawingFonts>,
) -> Result<Decoded<Picture>, ImageError> {
    contained(|| read(bytes, fonts)).unwrap_or(Err(ImageError::Corrupt))
}

fn read(bytes: &[u8], fonts: &Arc<DrawingFonts>) -> Result<Decoded<Picture>, ImageError> {
    examine(bytes)?;
    let file = ImageFile::new(bytes).map_err(|why| error(&why))?;
    let own = file.size();
    let most = px(MAX_SIDE);
    // A drawing fills the room it is given, so it is given no more than its own size.
    let room = Size::new(own.w().min(most), own.h().min(most));
    let read = file.read(room, &**fonts).map_err(|why| error(&why))?;
    let drawing = (file.format() == ImageFormat::Svg).then(|| {
        Arc::new(Drawing {
            file: bytes.to_vec(),
            fonts: Arc::clone(fonts),
        })
    });
    Ok(Decoded {
        picture: Picture {
            image: Arc::new(read.image),
            drawing,
        },
        natural: (own.w().into(), own.h().into()),
    })
}

/// A drawing of our own, which has no text, in a size.
#[must_use]
pub fn drawing(file: &[u8], size: Size) -> Option<Image> {
    let image = ImageFile::new(file).ok()?.read(size, &NoFonts).ok()?.image;
    if image.size() == size {
        Some(image)
    } else {
        stretched(&image, size)
    }
}

impl Picture {
    /// The picture, if it is just this size.
    pub(crate) fn at(&self, size: Size) -> Option<&Arc<Image>> {
        (self.image.size() == size).then_some(&self.image)
    }

    /// The picture made in a size, if it can be. A drawing is read again here, so a panic is contained as
    /// in `decode`.
    pub(crate) fn in_size(&self, size: Size) -> Option<Arc<Image>> {
        contained(|| self.made(size)).flatten().map(Arc::new)
    }

    /// Whether it is made from its file in each size, which may take any time.
    pub(crate) const fn is_drawing(&self) -> bool {
        self.drawing.is_some()
    }

    /// The picture made in a size.
    fn made(&self, size: Size) -> Option<Image> {
        if size.w() < 1 || size.h() < 1 || i64::from(size.w()) * i64::from(size.h()) > MAX_DRAWN {
            return None;
        }
        let drawn = self.drawing.as_ref().and_then(|drawing| {
            let file = ImageFile::new(&drawing.file).ok()?;
            Some(file.read(size, &*drawing.fonts).ok()?.image)
        });
        let image = drawn.as_ref().unwrap_or(&self.image).shrunk(size);
        if image.size() == size {
            Some(image)
        } else {
            stretched(&image, size)
        }
    }
}

/// Where a pixel of a side of `to` comes from on one of `from`: the two pixels it lies between, and
/// how far it is to the second, in 256ths.
fn source(at: usize, from: usize, to: usize) -> (usize, usize, u64) {
    let place = ((2 * at + 1) * from * 128 / to.max(1)).saturating_sub(128);
    let first = (place / 256).min(from.saturating_sub(1));
    let second = (first + 1).min(from.saturating_sub(1));
    (first, second, u64::try_from(place % 256).unwrap_or(0))
}

/// The image made larger, each pixel mixed from the four around its place.
fn stretched(image: &Image, size: Size) -> Option<Image> {
    let count = |length: i32| usize::try_from(length).unwrap_or(0);
    let (from_w, from_h) = (count(image.size().w()), count(image.size().h()));
    let (to_w, to_h) = (count(size.w()), count(size.h()));
    let across: Vec<_> = (0..to_w).map(|x| source(x, from_w, to_w)).collect();
    let mut pixels = Vec::with_capacity(to_w * to_h);
    for y in 0..to_h {
        let (upper, lower, down) = source(y, from_h, to_h);
        for &(left, right, along) in &across {
            // Colours count by how opaque they are, or the unseen ones of clear pixels would show.
            let (mut sums, mut opacity) = ([0_u64; 3], 0_u64);
            for (row, column, share) in [
                (upper, left, (256 - down) * (256 - along)),
                (upper, right, (256 - down) * along),
                (lower, left, down * (256 - along)),
                (lower, right, down * along),
            ] {
                let [red, green, blue, alpha] = *image.pixels().get(row * from_w + column)?;
                let weight = share * u64::from(alpha);
                opacity += weight;
                for (sum, channel) in sums.iter_mut().zip([red, green, blue]) {
                    *sum += weight * u64::from(channel);
                }
            }
            let channel = |sum: u64| {
                let mean = sum.checked_div(opacity).unwrap_or(0);
                u8::try_from(mean).unwrap_or(u8::MAX)
            };
            let [red, green, blue] = sums.map(channel);
            let alpha = u8::try_from(opacity / 65_536).unwrap_or(u8::MAX);
            pixels.push([red, green, blue, alpha]);
        }
    }
    Image::new(size, pixels)
}

/// A picture made in the size it is drawn at; `None` if it cannot be.
#[derive(Debug, Clone)]
pub struct Made {
    pub(crate) id: ImageId,
    pub(crate) size: Size,
    pub(crate) image: Option<Arc<Image>>,
}

/// What is wished of the thread: a picture each, in the size wanted last.
type Wishes = Arc<Mutex<BTreeMap<ImageId, (Picture, Size)>>>;

/// The thread that makes them, started when first asked. While it is at one, a newer wish for another
/// takes the place of the older: of the sizes a window passes through, only the last is made.
#[derive(Debug, Default)]
pub(crate) struct Maker {
    wishes: Wishes,
    /// Wakes the thread.
    bell: Option<Sender<()>>,
}

impl Maker {
    /// Asks for a picture in a size. False if the thread is gone.
    pub(crate) fn ask(&mut self, tell: &Tell, id: ImageId, picture: Picture, size: Size) -> bool {
        lock(&self.wishes).insert(id, (picture, size));
        let bell = self.bell.get_or_insert_with(|| {
            let (bell, rung) = mpsc::channel();
            let (tell, wishes) = (Arc::clone(tell), Arc::clone(&self.wishes));
            drop(threads::start(move || {
                // Rung once a wish, so none is left when it is waited for.
                for () in rung {
                    let Some((id, (picture, size))) = lock(&wishes).pop_first() else {
                        continue;
                    };
                    let image = picture.in_size(size);
                    if !tell(News::Made(Made { id, size, image })) {
                        return;
                    }
                }
            }));
            bell
        });
        bell.send(()).is_ok()
    }
}

fn lock(
    wishes: &Mutex<BTreeMap<ImageId, (Picture, Size)>>,
) -> MutexGuard<'_, BTreeMap<ImageId, (Picture, Size)>> {
    wishes.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const CLEAR: [u8; 4] = [0, 255, 0, 0];

    #[test]
    fn a_picture_made_larger_keeps_its_edges_and_mixes_between() {
        let blue = [0, 0, 255, 255];
        let two = Image::new(Size::new(2, 1), vec![RED, blue]).expect("an image");
        let large = stretched(&two, Size::new(8, 2)).expect("larger");
        let row = large.pixels().get(..8).expect("a row");
        assert_eq!((row.first(), row.last()), (Some(&RED), Some(&blue)));
        let reds: Vec<u8> = row.iter().map(|[red, ..]| *red).collect();
        assert!(reds.is_sorted_by(|a, b| a >= b), "{reds:?}");
        assert_eq!(large.pixels().get(8..), Some(row));
    }

    #[test]
    fn clear_pixels_give_no_colour() {
        let two = Image::new(Size::new(2, 1), vec![RED, CLEAR]).expect("an image");
        let large = stretched(&two, Size::new(9, 1)).expect("larger");
        for [red, green, _, alpha] in large.pixels() {
            assert!(*alpha == 0 || (*red, *green) == (255, 0));
        }
    }

    #[test]
    fn a_drawing_is_drawn_anew_and_a_giant_one_is_not_made() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#f00"/></svg>"##;
        let fonts = Arc::new(DrawingFonts::default());
        let Decoded { picture, natural } = decode(svg, &fonts).expect("a drawing");
        assert_eq!(natural, (10, 10));
        assert!(picture.at(Size::new(10, 10)).is_some());
        assert!(picture.at(Size::new(40, 40)).is_none());
        let large = picture.made(Size::new(40, 40)).expect("made");
        assert!(large.pixels().iter().all(|pixel| *pixel == RED));
        // Not its own shape: stretched to it.
        let wide = picture.made(Size::new(40, 20)).expect("made");
        assert_eq!(wide.size(), Size::new(40, 20));
        assert!(picture.made(Size::new(40_000, 40_000)).is_none());
    }

    #[test]
    fn what_the_toolkit_cannot_read_is_no_image() {
        let fonts = Arc::new(DrawingFonts::default());
        let refused = |bytes: &[u8]| decode(bytes, &fonts).map(|_| ());
        assert_eq!(refused(b"not an image"), Err(ImageError::NotAnImage));
        // A BMP of 640 by 480.
        let mut bmp = b"BM".to_vec();
        bmp.resize(14, 0);
        bmp.extend(40_u32.to_le_bytes());
        bmp.extend(640_i32.to_le_bytes());
        bmp.extend(480_i32.to_le_bytes());
        bmp.resize(64, 0);
        assert_eq!(refused(&bmp), Err(ImageError::NotAnImage));
    }

    /// The toolkit decodes in this process. A panic would be contained, and is a fault all the same: no
    /// damage to a file may cause one, so this goes around `decode`, which hides them. Each file is cut off at every byte, and
    /// has every byte replaced.
    #[test]
    fn damaged_files_are_refused_or_drawn_and_never_panic() {
        let files: [&[u8]; 6] = [
            include_bytes!("../tests/data/dot.png"),
            include_bytes!("../tests/data/dot.jpg"),
            include_bytes!("../tests/data/progressive.jpg"),
            include_bytes!("../tests/data/dot.gif"),
            include_bytes!("../tests/data/dot.svg"),
            include_bytes!("../tests/data/turned.webp"),
        ];
        let fonts = Arc::new(DrawingFonts::default());
        let (mut drawn, mut refused) = (0, 0);
        let mut try_one = |bytes: &[u8]| match read(bytes, &fonts) {
            Ok(_) => drawn += 1,
            Err(_) => refused += 1,
        };
        for file in files {
            // The WebP is stored on its side, 64 by 48.
            let is_webp = file.starts_with(b"RIFF");
            let size = if is_webp { (48, 64) } else { (9, 7) };
            assert_eq!(decode(file, &fonts).expect("whole").natural, size);
            for at in 0..file.len() {
                try_one(file.get(..at).expect("a part"));
                let mut damaged = file.to_vec();
                let byte = *file.get(at).expect("a byte");
                for other in [0, 0xff, byte ^ 1, byte ^ 0x80] {
                    *damaged.get_mut(at).expect("a byte") = other;
                    try_one(&damaged);
                }
            }
        }
        assert!(drawn > 100 && refused > 1000, "{drawn} {refused}");
    }
}
