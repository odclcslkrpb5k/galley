//! Loading images off the main thread (docs/plan.md §4.6).
//!
//! The view marks an image wanted once its placeholder has been drawn while the view is still
//! (not mid-fling), and sends what it wants after the frame, so nothing is read or fetched
//! before the first frame. A few threads, started on the first request, read local files or
//! fetch `http(s)` URLs with a timeout and a size cap, decode with what the program's toolkit
//! has (`Decode`), and hand back a picture it can draw (`Picture`). The view collects arrivals
//! between frames. Images with the same source load once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::image::{ImageInfo, ImageSource, ImageTable, too_many_pixels};
use crate::links;
use crate::paint::LeafPaint;
use crate::sniff::{Format, Sniffed, sniff};
use crate::threads;
use galley_core::units::ImageId;

/// Threads loading at once: enough for a README's row of badges, few enough to be polite.
const THREADS: usize = 4;
/// Most bytes read or fetched for one image.
const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// A remote image that takes longer than this, redirects included, fails.
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: u32 = 5;
/// An image still loading after this is shown as failed, whatever its thread is doing (a
/// decoder that never returns would otherwise leave it "loading" for good).
const DEADLINE: Duration = Duration::from_secs(30);
/// Decoded images kept beyond this many bytes are forgotten when far from the view.
pub const PICTURE_BUDGET: usize = 256 * 1024 * 1024;

/// A decoded image that a program's toolkit can draw.
pub trait Picture: Clone + Send + 'static {
    /// The memory it takes.
    fn bytes(&self) -> usize;
}

/// Decodes an image file whose format and size have been looked at (`examine`): on a loading
/// thread, by the toolkit's own means.
pub type Decode<P> = dyn Fn(&[u8]) -> Result<Decoded<P>, ImageError> + Send + Sync;

/// What the view has of an image.
#[derive(Debug, Clone)]
pub enum ImageState<P> {
    /// Not wanted yet: its placeholder has not been drawn.
    Waiting,
    /// Wanted; sent to the threads after this frame.
    Wanted,
    Loading {
        /// `None` without a clock: whoever was asked (`ask`) answers in the end.
        since: Option<Instant>,
    },
    Ready(P),
    Failed(ImageError),
    /// A remote image, with `--offline`.
    Offline,
    /// Nowhere to load it from: an unsupported source, or no document file to start from.
    NoSource,
}

/// Images shown, failed, and still loading, for the probe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageCounts {
    pub loaded: usize,
    pub failed: usize,
    pub loading: usize,
}

/// The view's images: the shared table of sizes, what each image is now, and the loads in
/// flight.
#[derive(Debug)]
pub struct Gallery<P> {
    table: Arc<ImageTable>,
    states: Vec<ImageState<P>>,
    /// Each image's id, by index (core makes the ids).
    ids: Vec<ImageId>,
    fetcher: Fetcher<P>,
    /// The paints each image is in, to draw again when it arrives.
    paints: HashMap<ImageId, Vec<usize>>,
    /// For each source being loaded, the images waiting on it.
    sharing: HashMap<Fetch, Vec<ImageId>>,
    /// The document's file, which relative paths start from.
    file: Option<PathBuf>,
    /// Fetch no remote images (`--offline`).
    offline: bool,
    /// Load nothing (while `--check-heights` compares layouts without `--wait-images`).
    enabled: bool,
}

impl<P: Picture> Gallery<P> {
    /// The images of `paints`, described by `infos` (in id order).
    pub fn new(
        infos: Vec<ImageInfo>,
        paints: &[LeafPaint],
        file: Option<PathBuf>,
        offline: bool,
        enabled: bool,
        decode: Arc<Decode<P>>,
    ) -> Self {
        let mut by_image: HashMap<ImageId, Vec<usize>> = HashMap::new();
        let mut ids: Vec<Option<ImageId>> = vec![None; infos.len()];
        for (index, paint) in paints.iter().enumerate() {
            for image in &paint.images {
                by_image.entry(*image).or_default().push(index);
                if let Some(slot) = ids.get_mut(image.index()) {
                    *slot = Some(*image);
                }
            }
        }
        let count = infos.len();
        Self {
            table: Arc::new(ImageTable::new(infos)),
            states: vec![ImageState::Waiting; count],
            ids: ids.into_iter().flatten().collect(),
            fetcher: Fetcher::new(decode),
            paints: by_image,
            sharing: HashMap::new(),
            file,
            offline,
            enabled,
        }
    }

    /// Takes the remote images `old` has shown, for the same addresses here: a reloaded file
    /// (docs/plan.md §4.5, "As built in M6") must not fetch its badges again on every save.
    /// Local files load again, so a changed image file shows.
    pub fn adopt(&mut self, old: &Self) {
        let shown: HashMap<String, (P, (i64, i64))> = old
            .ids
            .iter()
            .filter_map(|&image| {
                let Some(ImageState::Ready(picture)) = old.state(image) else {
                    return None;
                };
                let Ok(Fetch::Url(url)) = old.source(image) else {
                    return None;
                };
                Some((url, (picture.clone(), old.table.natural(image)?)))
            })
            .collect();
        for image in self.ids.clone() {
            if let Ok(Fetch::Url(url)) = self.source(image)
                && let Some((picture, natural)) = shown.get(&url)
            {
                self.table.set_natural(image, *natural);
                self.set(image, ImageState::Ready(picture.clone()));
            }
        }
    }

    #[must_use]
    pub fn table(&self) -> &Arc<ImageTable> {
        &self.table
    }

    #[must_use]
    pub fn state(&self, image: ImageId) -> Option<&ImageState<P>> {
        self.states.get(image.index())
    }

    /// The paints showing an image.
    pub fn paints_of(&self, image: ImageId) -> &[usize] {
        self.paints.get(&image).map_or(&[], Vec::as_slice)
    }

    /// Marks a drawn paint's waiting images as wanted (`dispatch` sends them); returns
    /// whether any was.
    pub fn want(&mut self, paint: &LeafPaint) -> bool {
        if !self.enabled {
            return false;
        }
        let mut wanted = false;
        for &image in &paint.images {
            if !matches!(self.state(image), Some(ImageState::Waiting)) {
                continue;
            }
            let state = match self.source(image) {
                Ok(_) => {
                    wanted = true;
                    ImageState::Wanted
                }
                Err(state) => state,
            };
            self.set(image, state);
        }
        wanted
    }

    /// Sends the wanted images to the threads: each source once.
    pub fn dispatch(&mut self, now: Instant) {
        for (_, fetch) in self.begin(Some(now)) {
            self.fetcher.request(fetch);
        }
    }

    /// Without threads: the wanted images, each source once, for the caller to get. It answers with
    /// `answer`, for the image named here.
    pub fn ask(&mut self) -> Vec<(ImageId, ImageSource)> {
        let wanted = self.begin(None).into_iter();
        wanted
            .map(|(image, fetch)| match fetch {
                Fetch::Url(url) => (image, ImageSource::Url(url)),
                Fetch::File { path, .. } => (image, ImageSource::Path(path)),
            })
            .collect()
    }

    /// Takes the file of an image that `ask` named, or that there is none, and decodes it here.
    /// Returns the images whose state changed: none for one that is not waited for.
    pub fn answer(&mut self, image: ImageId, bytes: Option<&[u8]>) -> Vec<ImageId> {
        let Ok(fetch) = self.source(image) else {
            return Vec::new();
        };
        if !self.sharing.contains_key(&fetch) {
            return Vec::new();
        }
        let result = match bytes {
            Some(bytes) => (self.fetcher.decode)(bytes),
            None => Err(ImageError::FetchFailed),
        };
        self.settle(&fetch, &result)
    }

    /// Leaves an image out that `ask` named, until `try_again`. Returns the images whose state changed.
    pub fn leave_out(&mut self, image: ImageId) -> Vec<ImageId> {
        match self.source(image) {
            Ok(fetch) => self.settle(&fetch, &Err(ImageError::LeftOut)),
            Err(_) => Vec::new(),
        }
    }

    #[must_use]
    pub fn is_left_out(&self, image: ImageId) -> bool {
        let state = self.state(image);
        matches!(state, Some(ImageState::Failed(ImageError::LeftOut)))
    }

    /// Has an image that was left out wanted again, with the others of its source. Returns them all.
    pub fn try_again(&mut self, image: ImageId) -> Vec<ImageId> {
        let Ok(fetch) = self.source(image) else {
            return Vec::new();
        };
        let all = self.ids.clone().into_iter();
        let again: Vec<ImageId> = all
            .filter(|&other| {
                self.is_left_out(other) && self.source(other).is_ok_and(|its| its == fetch)
            })
            .collect();
        for &image in &again {
            self.set(image, ImageState::Waiting);
        }
        again
    }

    /// Notes the wanted images as loading, and returns each source once.
    fn begin(&mut self, since: Option<Instant>) -> Vec<(ImageId, Fetch)> {
        let mut sources = Vec::new();
        let wanted: Vec<ImageId> = self
            .ids
            .iter()
            .copied()
            .filter(|&image| matches!(self.state(image), Some(ImageState::Wanted)))
            .collect();
        for image in wanted {
            let Ok(fetch) = self.source(image) else {
                continue;
            };
            self.set(image, ImageState::Loading { since });
            if let Some(waiting) = self.sharing.get_mut(&fetch) {
                waiting.push(image);
            } else {
                self.sharing.insert(fetch.clone(), vec![image]);
                sources.push((image, fetch));
            }
        }
        sources
    }

    /// Where an image loads from, or the state it takes if it does not load.
    fn source(&self, image: ImageId) -> Result<Fetch, ImageState<P>> {
        let source = self
            .table
            .info(image)
            .and_then(|info| info.source.as_ref())
            .ok_or(ImageState::NoSource)?;
        match source {
            ImageSource::Url(_) if self.offline => Err(ImageState::Offline),
            ImageSource::Url(url) => Ok(Fetch::Url(url.clone())),
            ImageSource::Path(path) => {
                let file = self.file.clone().ok_or(ImageState::NoSource)?;
                Ok(Fetch::File {
                    document: file,
                    path: path.clone(),
                })
            }
        }
    }

    /// Takes the loads finished since last asked, and fails those past the deadline; returns
    /// the images whose state changed.
    pub fn collect(&mut self, now: Instant) -> Vec<ImageId> {
        let mut changed = Vec::new();
        for Arrival { fetch, result } in self.fetcher.arrivals() {
            changed.extend(self.settle(&fetch, &result));
        }
        let late: Vec<ImageId> = self
            .ids
            .iter()
            .copied()
            .filter(|&image| {
                matches!(self.state(image), Some(ImageState::Loading { since: Some(since) })
                    if now.duration_since(*since) > DEADLINE)
            })
            .collect();
        for image in late {
            self.set(image, ImageState::Failed(ImageError::TimedOut));
            changed.push(image);
        }
        changed
    }

    /// Gives what came from a source to the images that wait for it. Returns those.
    fn settle(&mut self, fetch: &Fetch, result: &Result<Decoded<P>, ImageError>) -> Vec<ImageId> {
        let mut changed = Vec::new();
        for image in self.sharing.remove(fetch).unwrap_or_default() {
            // Too late: already shown as failed.
            if !matches!(self.state(image), Some(ImageState::Loading { .. })) {
                continue;
            }
            let state = match result {
                Ok(Decoded { picture, natural }) => {
                    self.table.set_natural(image, *natural);
                    ImageState::Ready(picture.clone())
                }
                Err(error) => ImageState::Failed(error.clone()),
            };
            self.set(image, state);
            changed.push(image);
        }
        changed
    }

    fn set(&mut self, image: ImageId, state: ImageState<P>) {
        if let Some(slot) = self.states.get_mut(image.index()) {
            *slot = state;
        }
    }

    /// Above `budget` bytes of decoded images (`PICTURE_BUDGET`), forgets those not `kept`
    /// (images of paints near the view): they go back to waiting, keeping their size (so
    /// nothing moves), and load again when next drawn.
    pub fn trim(&mut self, budget: usize, kept: &dyn Fn(ImageId) -> bool) {
        let bytes = |state: &ImageState<P>| match state {
            ImageState::Ready(picture) => picture.bytes(),
            ImageState::Waiting
            | ImageState::Wanted
            | ImageState::Loading { .. }
            | ImageState::Failed(_)
            | ImageState::Offline
            | ImageState::NoSource => 0,
        };
        let total: usize = self.states.iter().map(bytes).sum();
        if total <= budget {
            return;
        }
        let far: Vec<ImageId> = self
            .ids
            .iter()
            .copied()
            .filter(|&image| {
                !kept(image) && matches!(self.state(image), Some(ImageState::Ready(_)))
            })
            .collect();
        for image in far {
            self.set(image, ImageState::Waiting);
        }
    }

    /// Whether anything is wanted or loading.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.states
            .iter()
            .any(|state| matches!(state, ImageState::Wanted | ImageState::Loading { .. }))
    }

    #[must_use]
    pub fn counts(&self) -> ImageCounts {
        let mut counts = ImageCounts::default();
        for state in &self.states {
            match state {
                ImageState::Ready(_) => counts.loaded += 1,
                ImageState::Failed(_) => counts.failed += 1,
                ImageState::Wanted | ImageState::Loading { .. } => counts.loading += 1,
                ImageState::Waiting | ImageState::Offline | ImageState::NoSource => {}
            }
        }
        counts
    }
}

/// Where to load an image from. A relative path is resolved on the loading thread (finding
/// the repository's root touches the disk).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Fetch {
    Url(String),
    File { document: PathBuf, path: String },
}

/// Why an image could not be shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("cannot read {0}: {1}")]
    Read(PathBuf, std::io::ErrorKind),
    #[error("{0} is not a file")]
    NotFile(PathBuf),
    #[error("larger than {MAX_BYTES} bytes")]
    TooLarge,
    #[error("the server answered {0}")]
    Status(u16),
    #[error("took too long")]
    TimedOut,
    #[error("its server was not found")]
    HostNotFound,
    #[error("a network error: {0}")]
    Network(std::io::ErrorKind),
    #[error("cannot fetch it")]
    FetchFailed,
    #[error("not an image this viewer can show")]
    NotAnImage,
    #[error("the image data is damaged")]
    Corrupt,
    #[error("declares {0} × {1} pixels, more than shown")]
    TooManyPixels(i64, i64),
    #[error("the image loader stopped")]
    LoaderGone,
    /// It ended the program when it was decoded before (`Gallery::leave_out`).
    #[error("left out, as it took too long; click to try again")]
    LeftOut,
}

impl From<ureq::Error> for ImageError {
    fn from(error: ureq::Error) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "ureq's error is not ours to list; any other failure is just a failed fetch"
        )]
        match error {
            ureq::Error::StatusCode(status) => Self::Status(status),
            ureq::Error::Timeout(_) => Self::TimedOut,
            ureq::Error::HostNotFound => Self::HostNotFound,
            ureq::Error::Io(error) => Self::Network(error.kind()),
            ureq::Error::BodyExceedsLimit(_) => Self::TooLarge,
            _ => Self::FetchFailed,
        }
    }
}

/// A finished load.
#[derive(Debug)]
struct Arrival<P> {
    fetch: Fetch,
    result: Result<Decoded<P>, ImageError>,
}

/// The loading threads, started on the first request.
struct Fetcher<P> {
    decode: Arc<Decode<P>>,
    requests: Option<Sender<Fetch>>,
    arrivals: Receiver<Arrival<P>>,
    arrivals_sender: Sender<Arrival<P>>,
}

impl<P> std::fmt::Debug for Fetcher<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher")
            .field("started", &self.requests.is_some())
            .finish_non_exhaustive()
    }
}

impl<P: Picture> Fetcher<P> {
    fn new(decode: Arc<Decode<P>>) -> Self {
        let (arrivals_sender, arrivals) = mpsc::channel();
        Self {
            decode,
            requests: None,
            arrivals,
            arrivals_sender,
        }
    }

    fn request(&mut self, fetch: Fetch) {
        let requests = self
            .requests
            .get_or_insert_with(|| start(&self.arrivals_sender, &self.decode));
        if let Err(mpsc::SendError(fetch)) = requests.send(fetch) {
            // Every thread has stopped: say so for this image, through the usual path.
            drop(self.arrivals_sender.send(Arrival {
                fetch,
                result: Err(ImageError::LoaderGone),
            }));
        }
    }

    fn arrivals(&self) -> Vec<Arrival<P>> {
        self.arrivals.try_iter().collect()
    }
}

/// Starts the threads; returns where to send requests.
fn start<P: Picture>(arrivals: &Sender<Arrival<P>>, decode: &Arc<Decode<P>>) -> Sender<Fetch> {
    let (requests, queue) = mpsc::channel::<Fetch>();
    let queue = Arc::new(Mutex::new(queue));
    let agent = Arc::new(agent());
    for _ in 0..THREADS {
        let queue = Arc::clone(&queue);
        let arrivals = arrivals.clone();
        let agent = Arc::clone(&agent);
        let decode = Arc::clone(decode);
        drop(threads::start(move || {
            loop {
                // One thread waits on the queue at a time; the lock is released before loading.
                let next = queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                let Ok(fetch) = next else {
                    return;
                };
                let result = bytes_of(&agent, &fetch).and_then(|bytes| decode(&bytes));
                if arrivals.send(Arrival { fetch, result }).is_err() {
                    return;
                }
            }
        }));
    }
    requests
}

/// An HTTP client: rustls with ring, certificates checked against the system's store.
fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .max_redirects(MAX_REDIRECTS)
        .user_agent(concat!("galley/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .build()
        .new_agent()
}

/// The file an image is in.
fn bytes_of(agent: &ureq::Agent, fetch: &Fetch) -> Result<Vec<u8>, ImageError> {
    let bytes = match fetch {
        Fetch::File { document, path } => {
            let is_repository = |folder: &Path| folder.join(".git").exists();
            read(&links::resolve_path(document, path, &is_repository))?
        }
        Fetch::Url(url) => agent
            .get(url)
            .call()?
            .body_mut()
            .with_config()
            .limit(MAX_BYTES)
            .read_to_vec()?,
    };
    Ok(bytes)
}

fn read(path: &Path) -> Result<Vec<u8>, ImageError> {
    let fail = |error: std::io::Error| ImageError::Read(path.to_path_buf(), error.kind());
    let file = std::fs::File::open(path).map_err(fail)?;
    // Checked on the open file, so what is read is what was checked (not a FIFO or device
    // swapped in after).
    let metadata = file.metadata().map_err(fail)?;
    if !metadata.is_file() {
        return Err(ImageError::NotFile(path.to_path_buf()));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_BYTES + 1), &mut bytes)
        .map_err(fail)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BYTES {
        return Err(ImageError::TooLarge);
    }
    Ok(bytes)
}

/// A decoded image: its picture, no larger than `image::MAX_SIDE`, and its own size.
#[derive(Debug, Clone)]
pub struct Decoded<P> {
    pub picture: P,
    pub natural: (i64, i64),
}

/// An image file's format, and its size if its first bytes say it (a drawing's do not).
pub type Examined = (Format, Option<(i64, i64)>);

/// Recognises an image file, before any decoder sees it.
///
/// # Errors
/// When it is of no format known here, damaged, or declares too many pixels (a decompression
/// bomb).
pub fn examine(bytes: &[u8]) -> Result<Examined, ImageError> {
    match sniff(bytes) {
        Sniffed::Raster(_, width, height) if width <= 0 || height <= 0 => Err(ImageError::Corrupt),
        Sniffed::Raster(_, width, height) if too_many_pixels(width, height) => {
            Err(ImageError::TooManyPixels(width, height))
        }
        Sniffed::Raster(format, width, height) => Ok((format, Some((width, height)))),
        Sniffed::Vector => Ok((Format::Svg, None)),
        Sniffed::Unknown => Err(ImageError::NotAnImage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in: a "file" of three bytes, `W`, `x`, `H`, whose picture has 4 bytes a pixel.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Drawn(usize);

    impl Picture for Drawn {
        fn bytes(&self) -> usize {
            self.0
        }
    }

    fn decode(bytes: &[u8]) -> Result<Decoded<Drawn>, ImageError> {
        let [width, b'x', height] = bytes else {
            return Err(ImageError::NotAnImage);
        };
        let (width, height) = (width - b'0', height - b'0');
        Ok(Decoded {
            picture: Drawn(usize::from(width) * usize::from(height) * 4),
            natural: (width.into(), height.into()),
        })
    }

    fn png() -> Vec<u8> {
        b"2x1".to_vec()
    }

    #[test]
    fn foreign_errors_map_to_ours_by_kind() {
        assert_eq!(
            ImageError::from(ureq::Error::StatusCode(404)),
            ImageError::Status(404)
        );
        assert_eq!(
            ImageError::from(ureq::Error::Timeout(ureq::Timeout::Global)),
            ImageError::TimedOut
        );
        assert_eq!(
            ImageError::from(ureq::Error::HostNotFound),
            ImageError::HostNotFound
        );
        assert_eq!(
            ImageError::from(ureq::Error::Io(std::io::Error::from(
                std::io::ErrorKind::ConnectionReset
            ))),
            ImageError::Network(std::io::ErrorKind::ConnectionReset)
        );
        assert_eq!(
            ImageError::from(ureq::Error::BodyExceedsLimit(9)),
            ImageError::TooLarge
        );
        assert_eq!(
            ImageError::from(ureq::Error::ConnectionFailed),
            ImageError::FetchFailed
        );
    }

    #[test]
    fn files_up_to_the_cap_are_read_and_no_more() {
        let dir = std::env::temp_dir().join(format!("gbk-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let cap = usize::try_from(MAX_BYTES).expect("small");
        assert_eq!(cap, 10 * 1024 * 1024);
        std::fs::write(dir.join("exact"), vec![0_u8; cap]).expect("write");
        std::fs::write(dir.join("over"), vec![0_u8; cap + 1]).expect("write");
        assert_eq!(read(&dir.join("exact")).map(|bytes| bytes.len()), Ok(cap));
        assert_eq!(read(&dir.join("over")), Err(ImageError::TooLarge));
        assert_eq!(PICTURE_BUDGET, 256 * 1024 * 1024);
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn files_are_read_within_the_cap() {
        let dir = std::env::temp_dir().join(format!("gbk-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("dot.png"), png()).expect("write");
        let agent = agent();
        let file = |path: &str| Fetch::File {
            document: dir.join("doc.md"),
            path: path.to_owned(),
        };
        let bytes = bytes_of(&agent, &file("dot.png")).expect("loaded");
        assert_eq!(bytes, png());
        assert_eq!(
            bytes_of(&agent, &file(".")).map(|_| ()),
            Err(ImageError::NotFile(dir.clone()))
        );
        assert_eq!(
            bytes_of(&agent, &file("missing.png")).map(|_| ()),
            Err(ImageError::Read(
                dir.join("missing.png"),
                std::io::ErrorKind::NotFound
            ))
        );
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    /// Collects until nothing is loading, or 5 s.
    fn settle(gallery: &mut Gallery<Drawn>) -> Vec<ImageId> {
        let mut changed = Vec::new();
        for _ in 0..500 {
            changed.extend(gallery.collect(Instant::now()));
            if !gallery.busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        changed
    }

    #[test]
    fn a_reloaded_gallery_keeps_remote_images_it_has_shown() {
        let doc = galley_core::load(b"![a](https://x.org/a.png) ![b](local.png)\n");
        let paints = crate::paint::paint_document(&doc);
        let infos = || crate::paint::image_infos(&doc);
        let file = Some(std::env::temp_dir().join("doc.md"));
        let mut old = Gallery::new(
            infos(),
            &paints,
            file.clone(),
            false,
            true,
            Arc::new(decode),
        );
        let [remote, local] = paints.first().expect("paragraph").images.as_slice() else {
            panic!("two images");
        };
        let shown = decode(&png()).expect("a picture");
        old.set(*remote, ImageState::Ready(shown.picture.clone()));
        old.table.set_natural(*remote, shown.natural);
        old.set(*local, ImageState::Ready(shown.picture.clone()));
        // The same document again: the remote image is shown at once, the local one loads.
        let doc = galley_core::load(b"New text.\n\n![b](local.png) ![a](https://x.org/a.png)\n");
        let paints = crate::paint::paint_document(&doc);
        let mut new = Gallery::new(
            crate::paint::image_infos(&doc),
            &paints,
            file,
            false,
            true,
            Arc::new(decode),
        );
        new.adopt(&old);
        let [local, remote] = paints.get(1).expect("paragraph").images.as_slice() else {
            panic!("two images");
        };
        assert!(matches!(new.state(*remote), Some(ImageState::Ready(_))));
        assert_eq!(new.table().natural(*remote), Some(shown.natural));
        assert!(matches!(new.state(*local), Some(ImageState::Waiting)));
        // Offline, a remote image is not shown, adopted or not.
        let mut offline = Gallery::new(
            crate::paint::image_infos(&doc),
            &paints,
            None,
            true,
            true,
            Arc::new(decode),
        );
        offline.adopt(&old);
        assert!(matches!(offline.state(*remote), Some(ImageState::Waiting)));
    }

    #[test]
    fn without_threads_the_caller_is_asked_once_per_source() {
        let doc =
            galley_core::load(b"![a](a.png) ![b](https://x.org/b.png) ![c](a.png) ![d](d.png)\n");
        let paints = crate::paint::paint_document(&doc);
        let infos = crate::paint::image_infos(&doc);
        let file = Some(PathBuf::from("/nonexistent/doc.md"));
        let mut gallery = Gallery::new(infos, &paints, file, false, true, Arc::new(decode));
        let paint = paints.first().expect("paragraph");
        let [a, b, c, d] = paint.images.as_slice() else {
            panic!("four images");
        };
        assert!(gallery.ask().is_empty(), "nothing is wanted yet");
        gallery.want(paint);
        let path = |path: &str| ImageSource::Path(path.to_owned());
        let url = ImageSource::Url("https://x.org/b.png".to_owned());
        assert_eq!(
            gallery.ask(),
            [(*a, path("a.png")), (*b, url), (*d, path("d.png"))]
        );
        assert!(gallery.ask().is_empty(), "asked once");
        assert_eq!(gallery.answer(*a, Some(&png())), [*a, *c]);
        assert_eq!(gallery.answer(*a, Some(&png())), [], "answered already");
        assert_eq!(gallery.answer(*b, None), [*b]);
        assert_eq!(gallery.answer(*d, Some(b"no image")), [*d]);
        let counts = gallery.counts();
        assert_eq!((counts.loaded, counts.failed, counts.loading), (2, 2, 0));
        assert!(gallery.fetcher.requests.is_none(), "no thread was started");
    }

    #[test]
    fn the_gallery_loads_wanted_images_once_per_source() {
        let dir = std::env::temp_dir().join(format!("gbk-gallery-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("dot.png"), png()).expect("write");
        let markdown =
            "![a](dot.png) ![b](https://x.org/b.png) ![c](missing.png) ![d](#x) ![e](dot.png)\n";
        let doc = galley_core::load(markdown.as_bytes());
        let paints = crate::paint::paint_document(&doc);
        let infos = crate::paint::image_infos(&doc);
        let mut gallery = Gallery::new(
            infos,
            &paints,
            Some(dir.join("doc.md")),
            true,
            true,
            Arc::new(decode),
        );
        let paint = paints.first().expect("paragraph");
        let [first, remote, missing, fragment, again] = paint.images.as_slice() else {
            panic!("five images");
        };
        assert!(matches!(gallery.state(*first), Some(ImageState::Waiting)));
        assert!(gallery.want(paint));
        assert!(!gallery.want(paint));
        assert!(matches!(gallery.state(*first), Some(ImageState::Wanted)));
        assert!(matches!(gallery.state(*remote), Some(ImageState::Offline)));
        assert!(matches!(
            gallery.state(*fragment),
            Some(ImageState::NoSource)
        ));
        gallery.dispatch(Instant::now());
        // a and e share a source: one fetch for both.
        assert_eq!(gallery.sharing.len(), 2);
        assert_eq!(gallery.counts().loading, 3);
        let mut changed = settle(&mut gallery);
        changed.sort_unstable();
        let mut expected = vec![*first, *missing, *again];
        expected.sort_unstable();
        assert_eq!(changed, expected);
        assert!(matches!(gallery.state(*first), Some(ImageState::Ready(_))));
        assert!(matches!(gallery.state(*again), Some(ImageState::Ready(_))));
        assert!(matches!(
            gallery.state(*missing),
            Some(ImageState::Failed(ImageError::Read(..)))
        ));
        assert_eq!(gallery.table().natural(*again), Some((2, 1)));
        assert_eq!(
            gallery.counts(),
            ImageCounts {
                loaded: 2,
                failed: 1,
                loading: 0
            }
        );
        assert_eq!(gallery.paints_of(*first), &[0]);
        // Online, the remote image is wanted.
        let infos = crate::paint::image_infos(&doc);
        let mut online = Gallery::new(infos, &paints, None, false, true, Arc::new(decode));
        online.want(paint);
        assert!(matches!(online.state(*remote), Some(ImageState::Wanted)));
        // Disabled (--check-heights), nothing is wanted.
        let infos = crate::paint::image_infos(&doc);
        let mut quiet = Gallery::new(infos, &paints, None, false, false, Arc::new(decode));
        assert!(!quiet.want(paint));
        assert!(matches!(quiet.state(*remote), Some(ImageState::Waiting)));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn far_images_are_forgotten_over_the_budget() {
        let dir = std::env::temp_dir().join(format!("gbk-trim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        // 3 × 2 pixels: 24 bytes decoded.
        std::fs::write(dir.join("dot.png"), b"3x2").expect("write");
        let doc = galley_core::load(b"text\n\n![a](dot.png)\n\n![b](dot.png)\n");
        let paints = crate::paint::paint_document(&doc);
        let infos = crate::paint::image_infos(&doc);
        let mut gallery = Gallery::new(
            infos,
            &paints,
            Some(dir.join("doc.md")),
            true,
            true,
            Arc::new(decode),
        );
        for paint in &paints {
            gallery.want(paint);
        }
        gallery.dispatch(Instant::now());
        settle(&mut gallery);
        let near = *paints.get(1).and_then(|p| p.images.first()).expect("a");
        let far = *paints.get(2).and_then(|p| p.images.first()).expect("b");
        assert_eq!(gallery.paints_of(far), &[2]);
        // Two images of 24 bytes: within 48, nothing goes; over 47, the far one does.
        gallery.trim(48, &|image| image == near);
        assert_eq!(gallery.counts().loaded, 2);
        gallery.trim(47, &|image| image == near);
        assert!(matches!(gallery.state(near), Some(ImageState::Ready(_))));
        assert!(matches!(gallery.state(far), Some(ImageState::Waiting)));
        // Its size stays known, so its paint keeps its height.
        assert_eq!(gallery.table().natural(far), Some((3, 2)));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn loads_past_the_deadline_fail() {
        let doc = galley_core::load(b"![a](https://example.invalid/a.png)\n");
        let paints = crate::paint::paint_document(&doc);
        let mut gallery = Gallery::new(
            crate::paint::image_infos(&doc),
            &paints,
            None,
            false,
            true,
            Arc::new(decode),
        );
        let paint = paints.first().expect("paragraph");
        let image = *paint.images.first().expect("an image");
        // Marked loading long ago, without sending it: the deadline fails it.
        let long_ago = Instant::now()
            .checked_sub(DEADLINE * 2)
            .expect("a past instant");
        gallery.set(
            image,
            ImageState::Loading {
                since: Some(long_ago),
            },
        );
        assert_eq!(gallery.collect(Instant::now()), vec![image]);
        assert!(matches!(
            gallery.state(image),
            Some(ImageState::Failed(ImageError::TimedOut))
        ));
        assert!(!gallery.busy());
    }
}
