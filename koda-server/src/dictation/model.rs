//! The files that speech recognition needs: Whisper's, which is a gigabyte, and a
//! small one that tells speech from other sound. They aren't part of Koda. They come
//! from a fixed version on Hugging Face, once a client asks for them, and count as
//! here only after their SHA-256 was right.
//!
//! A download that fails keeps what came, and the next one goes on from there.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use koda_protocol::dictation::{DictationModel, DictationModelError, DictationModelState};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;

/// A file, where it comes from and how it is known to be right.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct File {
    name: String,
    url: String,
    size: u64,
    sha256: String,
}

/// Where the files are in `folder`, or will be: Whisper's, then the speech detector's.
pub(super) fn places(folder: &Path, files: &[File]) -> Vec<PathBuf> {
    let files = files.iter().rev();
    files.map(|file| folder.join(&file.name)).collect()
}

/// The Silero speech detector and Whisper large-v3, both under the MIT license, in
/// whisper.cpp's format. Whisper's weights are stored in 5 bits: on recordings of
/// spoken instructions that heard every name the full ones did, in a third of the
/// size and half the memory.
const FILES: [(&str, &str, u64, &str); 2] = [
    (
        "ggml-silero-v6.2.0.bin",
        "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v6.2.0.bin",
        885_098,
        "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
    ),
    (
        "ggml-large-v3-q5_0.bin",
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-q5_0.bin",
        1_081_140_203,
        "d75795ecff3f83b5faa89d1900604ad8c780abd5739fae406de19f23ecd98ad1",
    ),
];

/// Which files there are: the detector's, then the model's. For tests,
/// `KODA_DICTATION_FILES` has others, as JSON.
pub(super) fn files() -> Vec<File> {
    if let Some(others) = koda_config::runtime_env::get("KODA_DICTATION_FILES") {
        let files: Vec<File> = serde_json::from_str(&others).unwrap_or_else(|why| {
            // Not the real ones instead, which a test would then fetch.
            tracing::error!("KODA_DICTATION_FILES can't be read: {why}");
            Vec::new()
        });
        let plain = |file: &File| Path::new(&file.name).file_name() == Some(file.name.as_ref());
        return files.into_iter().filter(plain).collect();
    }
    FILES
        .map(|(name, url, size, sha256)| File {
            name: name.into(),
            url: url.into(),
            size,
            sha256: sha256.into(),
        })
        .into()
}

/// How long to wait for a connection, and then for more of a file.
const WAIT: Duration = Duration::from_secs(30);
/// How often it is tried again after a connection broke, if nothing more came.
const TRIES: u32 = 4;
/// How long before it is.
const PAUSE: Duration = Duration::from_secs(2);
/// How often clients hear how far it is.
const TELL_EVERY: Duration = Duration::from_millis(500);
/// What stays free on the disk.
const ROOM: u64 = 200 * 1024 * 1024;

type Told = Box<dyn Fn(DictationModel) + Send + Sync>;
/// Called when it has just been downloaded.
type Came = Box<dyn Fn() + Send + Sync>;

pub(super) struct Model {
    inner: Arc<Inner>,
}

struct Inner {
    folder: PathBuf,
    files: Vec<File>,
    tell: Told,
    came: Came,
    pause: Duration,
    now: Mutex<Now>,
    /// Held while a download is begun or cancelled, so that one begun by another
    /// client doesn't start on what is being removed.
    changing: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Now {
    /// The download under way.
    download: Option<tokio::task::JoinHandle<()>>,
    /// Why the last one failed.
    error: Option<DictationModelError>,
}

impl Model {
    pub(super) fn new(folder: PathBuf, files: Vec<File>, tell: Told, came: Came) -> Self {
        Self {
            inner: Arc::new(Inner {
                folder,
                files,
                tell,
                came,
                pause: PAUSE,
                now: Mutex::default(),
                changing: tokio::sync::Mutex::default(),
            }),
        }
    }

    pub(super) fn now(&self) -> DictationModel {
        let now = self.inner.lock();
        self.inner.shown(&now)
    }

    /// Begin to download what is missing, unless that is under way.
    pub(super) async fn download(&self) -> DictationModel {
        let _changing = self.inner.changing.lock().await;
        let mut now = self.inner.lock();
        let begins = now.download.is_none() && !self.inner.ready();
        let (told, begin) = tokio::sync::oneshot::channel::<()>();
        if begins {
            now.error = None;
            let inner = Arc::clone(&self.inner);
            now.download = Some(tokio::spawn(async move {
                // Without room on the disk it ends at once, and clients hear of that last.
                let _ = begin.await;
                let ended = inner.fetch_all().await;
                if ended.is_ok() {
                    (inner.came)();
                }
                let shown = {
                    let mut now = inner.lock();
                    now.download = None;
                    now.error = ended.err();
                    inner.shown(&now)
                };
                (inner.tell)(shown);
            }));
        }
        let shown = self.inner.shown(&now);
        drop(now);
        if begins {
            (self.inner.tell)(shown.clone());
            let _ = told.send(());
        }
        shown
    }

    /// Whether a download is under way.
    pub(super) fn is_downloading(&self) -> bool {
        self.inner.lock().download.is_some()
    }

    /// Stop the download and remove what came of it, also of one that failed.
    pub(super) async fn cancel(&self) -> DictationModel {
        let _changing = self.inner.changing.lock().await;
        let under_way = self.inner.lock().download.take();
        if let Some(download) = under_way {
            download.abort();
            // It writes no more after this.
            let _ = download.await;
        }
        for file in &self.inner.files {
            let _ = tokio::fs::remove_file(self.inner.part(file)).await;
        }
        let shown = {
            let mut now = self.inner.lock();
            now.error = None;
            self.inner.shown(&now)
        };
        (self.inner.tell)(shown.clone());
        shown
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn whole(&self, file: &File) -> PathBuf {
        self.folder.join(&file.name)
    }

    fn part(&self, file: &File) -> PathBuf {
        self.folder.join(format!("{}.part", file.name))
    }

    /// Whether `file` is here. Its bytes were checked before it got its name.
    fn has(&self, file: &File) -> bool {
        size(&self.whole(file)) == Some(file.size)
    }

    fn ready(&self) -> bool {
        self.files.iter().all(|file| self.has(file))
    }

    fn shown(&self, now: &Now) -> DictationModel {
        let here = |file: &File| match self.has(file) {
            true => file.size,
            false => size(&self.part(file)).unwrap_or(0).min(file.size),
        };
        DictationModel {
            state: match now.download {
                Some(_) => DictationModelState::Downloading,
                None if self.ready() => DictationModelState::Ready,
                None => DictationModelState::Missing,
            },
            downloaded_bytes: self.files.iter().map(here).sum(),
            total_bytes: self.files.iter().map(|file| file.size).sum(),
            error: now.error,
        }
    }

    async fn fetch_all(&self) -> Result<(), DictationModelError> {
        use DictationModelError::{DiskSpace, Storage};
        tokio::fs::create_dir_all(&self.folder)
            .await
            .map_err(storage)?;
        let shown = self.shown(&Now::default());
        let missing = shown.total_bytes - shown.downloaded_bytes;
        if free(&self.folder).ok_or(Storage)? < missing.saturating_add(ROOM) {
            return Err(DiskSpace);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(WAIT)
            .read_timeout(WAIT)
            .user_agent(concat!("Koda/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(connection)?;
        for file in &self.files {
            if !self.has(file) {
                self.fetch(&client, file).await?;
            }
        }
        Ok(())
    }

    /// Fetch `file`, going on after a broken connection, and check it.
    async fn fetch(
        &self,
        client: &reqwest::Client,
        file: &File,
    ) -> Result<(), DictationModelError> {
        let part = self.part(file);
        let mut tries = TRIES;
        // Only more than there ever was is progress, or one that has to begin again
        // each time would never end.
        let mut most = size(&part).unwrap_or(0);
        loop {
            let before = size(&part).unwrap_or(0);
            if before >= file.size {
                break;
            }
            match self.fetch_rest(client, file, before).await {
                Err(DictationModelError::Connection) => {
                    let here = size(&part).unwrap_or(0);
                    tries = if here > most { TRIES } else { tries - 1 };
                    most = most.max(here);
                    if tries == 0 {
                        return Err(DictationModelError::Connection);
                    }
                    tokio::time::sleep(self.pause).await;
                }
                other => other?,
            }
        }
        let checked = {
            let part = part.clone();
            tokio::task::spawn_blocking(move || {
                // On the disk before it gets its name, which says that it is right.
                std::fs::File::open(&part)?.sync_all()?;
                sha256(&part)
            })
            .await
            .map_err(storage)?
            .map_err(storage)?
        };
        if checked != file.sha256 {
            tracing::warn!("dictation: {} isn't the file it should be", file.name);
            let _ = tokio::fs::remove_file(&part).await;
            return Err(DictationModelError::Damaged);
        }
        tokio::fs::rename(&part, self.whole(file))
            .await
            .map_err(storage)
    }

    /// Fetch what comes after the first `from` bytes of `file`, until its end or
    /// the connection's.
    async fn fetch_rest(
        &self,
        client: &reqwest::Client,
        file: &File,
        from: u64,
    ) -> Result<(), DictationModelError> {
        let mut request = client.get(&file.url);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let answer = request.send().await.map_err(connection)?;
        let answer = answer.error_for_status().map_err(connection)?;
        // A server may send all of it again.
        let goes_on = answer.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        if goes_on && begins_at(&answer) != Some(from) {
            // Not what was asked for: from the start, then.
            let removed = tokio::fs::remove_file(self.part(file)).await;
            return match removed {
                Err(why) if why.kind() != std::io::ErrorKind::NotFound => Err(storage(why)),
                _ => Err(DictationModelError::Connection),
            };
        }
        let mut to = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(goes_on)
            .truncate(!goes_on)
            .open(self.part(file))
            .await
            .map_err(storage)?;
        let mut here = if goes_on { from } else { 0 };
        let mut told = Instant::now();
        let mut pieces = answer.bytes_stream();
        let ended = loop {
            let piece = match pieces.next().await {
                Some(Ok(piece)) => piece,
                Some(Err(why)) => break Err(connection(why)),
                None => break Ok(()),
            };
            here += piece.len() as u64;
            if here > file.size {
                // No file of ours: what came is checked, and found wrong.
                break Ok(());
            }
            to.write_all(&piece).await.map_err(written)?;
            if told.elapsed() >= TELL_EVERY {
                told = Instant::now();
                to.flush().await.map_err(written)?;
                let shown = self.shown_under_way();
                (self.tell)(shown);
            }
        };
        to.flush().await.map_err(written)?;
        match here.cmp(&file.size) {
            std::cmp::Ordering::Less => ended.and(Err(DictationModelError::Connection)),
            std::cmp::Ordering::Equal => Ok(()),
            std::cmp::Ordering::Greater => {
                drop(to);
                let _ = tokio::fs::remove_file(self.part(file)).await;
                Err(DictationModelError::Damaged)
            }
        }
    }

    fn shown_under_way(&self) -> DictationModel {
        DictationModel {
            state: DictationModelState::Downloading,
            ..self.shown(&Now::default())
        }
    }
}

fn size(file: &Path) -> Option<u64> {
    std::fs::metadata(file).ok().map(|about| about.len())
}

/// The bytes that `folder`'s disk has free for the user.
fn free(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` is plain numbers, for which zeros are valid.
    let mut about: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a path that ends with a null byte, and room for the answer.
    let failed = unsafe { libc::statvfs(folder.as_ptr(), &raw mut about) } != 0;
    #[allow(
        clippy::useless_conversion,
        clippy::unnecessary_cast,
        reason = "these are 32 bits long on macOS and 64 on Linux"
    )]
    (!failed).then(|| u64::from(about.f_bavail) * about.f_frsize as u64)
}

fn sha256(file: &Path) -> std::io::Result<String> {
    use std::fmt::Write as _;
    use std::io::Read as _;
    let mut hash = Sha256::new();
    let mut from = std::fs::File::open(file)?;
    let mut piece = vec![0; 1024 * 1024];
    loop {
        match from.read(&mut piece)? {
            0 => break,
            read => hash.update(piece.get(..read).unwrap_or_default()),
        }
    }
    let mut text = String::new();
    for byte in hash.finalize() {
        let _ = write!(text, "{byte:02x}");
    }
    Ok(text)
}

/// The first byte of the part of the file that `answer` has.
fn begins_at(answer: &reqwest::Response) -> Option<u64> {
    let range = answer.headers().get("content-range")?.to_str().ok()?;
    let range = range.strip_prefix("bytes ")?;
    range.split('-').next()?.parse().ok()
}

fn connection(why: reqwest::Error) -> DictationModelError {
    // Without the address, which can hold a signature after a redirect.
    let why = why.without_url();
    let mut text = why.to_string();
    let mut cause = std::error::Error::source(&why);
    while let Some(why) = cause {
        text = format!("{text}: {why}");
        cause = why.source();
    }
    tracing::info!("dictation: the download stopped: {text}");
    DictationModelError::Connection
}

fn storage(why: impl std::fmt::Display) -> DictationModelError {
    tracing::warn!("dictation: the model can't be stored: {why}");
    DictationModelError::Storage
}

fn written(why: std::io::Error) -> DictationModelError {
    match why.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            DictationModelError::DiskSpace
        }
        _ => storage(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt as _, BufReader};
    use tokio::net::TcpListener;

    const LONG: Duration = Duration::from_secs(30);

    /// What the server does with one request for the rest of a file.
    #[derive(Clone, Copy)]
    enum Does {
        /// Sends it.
        Rest,
        /// Sends this many bytes of it and hangs up.
        Some(usize),
        /// Sends this many and nothing more, and doesn't hang up.
        Hang(usize),
        /// Sends the whole file, whatever was asked for.
        Whole,
        /// Says that it sends a part, and sends it from the start.
        WrongPart,
        Refuse,
        /// Sends the first byte, after this long half of it, and then the rest.
        Slow(Duration),
    }

    /// A server with one file, which does these things in turn, and then the last one
    /// again; with the first byte that each request asked for.
    async fn serve(file: &'static [u8], does: Vec<Does>) -> (String, Arc<Mutex<Vec<usize>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let turn = AtomicUsize::new(0);
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let turn = turn.fetch_add(1, Ordering::Relaxed).min(does.len() - 1);
                tokio::spawn(answer(stream, file, does[turn], Arc::clone(&log)));
            }
        });
        (url, asked)
    }

    async fn answer(
        stream: tokio::net::TcpStream,
        file: &'static [u8],
        does: Does,
        log: Arc<Mutex<Vec<usize>>>,
    ) {
        let (from, mut to) = stream.into_split();
        let mut lines = BufReader::new(from).lines();
        let mut start = 0;
        while let Ok(Some(line)) = lines.next_line().await {
            if line.is_empty() {
                break;
            }
            if let Some(range) = line.to_lowercase().strip_prefix("range: bytes=") {
                start = range.trim_end_matches('-').parse().unwrap();
            }
        }
        log.lock().unwrap().push(start);
        let (rest, status) = match does {
            Does::Refuse => (&[][..], "503 Service Unavailable"),
            Does::Whole => (file, "200 OK"),
            Does::WrongPart => (file, "206 Partial Content"),
            _ if start > 0 => (&file[start..], "206 Partial Content"),
            _ => (file, "200 OK"),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\ncontent-range: bytes {}-{}/{}\r\n\
             connection: close\r\n\r\n",
            rest.len(),
            file.len() - rest.len(),
            file.len() - 1,
            file.len(),
        );
        let sent = match does {
            Does::Some(count) | Does::Hang(count) => &rest[..count],
            Does::Slow(_) => &rest[11..],
            _ => rest,
        };
        // A client that was cancelled is gone.
        let _ = to.write_all(head.as_bytes()).await;
        if let Does::Slow(wait) = does {
            to.write_all(&rest[..1]).await.unwrap();
            tokio::time::sleep(wait).await;
            to.write_all(&rest[1..11]).await.unwrap();
            tokio::time::sleep(wait / 4).await;
        }
        let _ = to.write_all(sent).await;
        if let Does::Hang(_) = does {
            std::future::pending::<()>().await;
        }
    }

    fn hash_of(bytes: &[u8]) -> String {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("bytes");
        std::fs::write(&file, bytes).unwrap();
        sha256(&file).unwrap()
    }

    struct Test {
        folder: tempfile::TempDir,
        model: Model,
        told: tokio::sync::mpsc::UnboundedReceiver<DictationModel>,
    }

    /// A model that is the one file at `url`, `size` bytes with this hash.
    fn model(url: String, size: u64, sha256: String) -> Test {
        let folder = tempfile::tempdir().unwrap();
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        let file = File {
            name: "model.bin".into(),
            url,
            size,
            sha256,
        };
        let model = Model {
            inner: Arc::new(Inner {
                folder: folder.path().join("dictation"),
                files: vec![file],
                tell: Box::new(move |model| tell.send(model).unwrap_or(())),
                came: Box::new(|| ()),
                pause: Duration::from_millis(1),
                now: Mutex::default(),
                changing: tokio::sync::Mutex::default(),
            }),
        };
        Test {
            folder,
            model,
            told,
        }
    }

    impl Test {
        /// How the download under way ends.
        async fn end(&mut self) -> DictationModel {
            loop {
                let told = tokio::time::timeout(LONG, self.told.recv()).await;
                let told = told.expect("it ends").expect("it is told");
                if told.state != DictationModelState::Downloading {
                    return told;
                }
            }
        }
        /// Waits until this many bytes came.
        async fn came(&self, bytes: u64) {
            let deadline = Instant::now() + LONG;
            while self.model.now().downloaded_bytes < bytes {
                assert!(Instant::now() < deadline, "the first bytes come");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        fn kept(&self, name: &str) -> Option<Vec<u8>> {
            std::fs::read(self.folder.path().join("dictation").join(name)).ok()
        }
    }

    const BYTES: &[u8] = b"what a model is made of";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn it_is_ready_once_it_came_whole_and_right() {
        let (url, asked) = serve(BYTES, vec![Does::Rest]).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        let shown = test.model.now();
        assert_eq!(shown.state, DictationModelState::Missing);
        assert_eq!((shown.downloaded_bytes, shown.total_bytes), (0, 23));

        let shown = test.model.download().await;
        assert_eq!(shown.state, DictationModelState::Downloading);
        assert_eq!(
            test.told.recv().await,
            Some(shown),
            "all hear that it began"
        );
        // Asked for twice, it comes once.
        test.model.download().await;
        let ended = test.end().await;
        assert_eq!(
            (ended.state, ended.error),
            (DictationModelState::Ready, None)
        );
        assert_eq!(ended.downloaded_bytes, 23);
        assert_eq!(test.kept("model.bin").as_deref(), Some(BYTES));
        assert_eq!(test.kept("model.bin.part"), None);
        assert_eq!(
            test.model.download().await.state,
            DictationModelState::Ready
        );
        assert_eq!(*asked.lock().unwrap(), [0]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_a_broken_connection_it_goes_on_from_what_came() {
        // In all more often than it is tried without any progress.
        let mut does = vec![Does::Some(5)];
        does.extend([Does::Refuse; TRIES as usize - 1]);
        does.push(Does::Some(4));
        does.extend([Does::Refuse; TRIES as usize - 1]);
        does.push(Does::Rest);
        let (url, asked) = serve(BYTES, does).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        test.model.download().await;
        assert_eq!(test.end().await.state, DictationModelState::Ready);
        assert_eq!(*asked.lock().unwrap(), [0, 5, 5, 5, 5, 9, 9, 9, 9]);
        assert_eq!(test.kept("model.bin").as_deref(), Some(BYTES));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_that_failed_keeps_what_came_and_the_next_goes_on() {
        let mut does = vec![Does::Some(5)];
        does.extend([Does::Refuse; TRIES as usize]);
        // This time the server sends all of it again.
        does.push(Does::Whole);
        let (url, _) = serve(BYTES, does).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        test.model.download().await;
        let ended = test.end().await;
        assert_eq!(ended.state, DictationModelState::Missing);
        assert_eq!(ended.error, Some(DictationModelError::Connection));
        assert_eq!(ended.downloaded_bytes, 5);
        assert_eq!(
            test.model.now(),
            ended,
            "a client that asks later hears it too"
        );

        assert_eq!(test.model.download().await.error, None);
        assert_eq!(test.end().await.state, DictationModelState::Ready);
        assert_eq!(test.kept("model.bin").as_deref(), Some(BYTES));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_part_that_wasnt_asked_for_isnt_put_behind_what_came() {
        let does = vec![Does::Some(5), Does::WrongPart, Does::Rest];
        let (url, asked) = serve(BYTES, does).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        test.model.download().await;
        assert_eq!(test.end().await.state, DictationModelState::Ready);
        assert_eq!(*asked.lock().unwrap(), [0, 5, 0]);

        // From a server that does so each time it ends all the same.
        let does = [Does::Some(5), Does::WrongPart].repeat(20);
        let (url, _) = serve(BYTES, does).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        test.model.download().await;
        let ended = test.end().await;
        assert_eq!(ended.error, Some(DictationModelError::Connection));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn begun_as_it_is_cancelled_it_comes_whole() {
        let (url, _) = serve(BYTES, vec![Does::Hang(5), Does::Rest]).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        // Many files that are here already come first, so that cancelling takes long
        // enough for the other to begin before it gets to the last one.
        let inner = Arc::get_mut(&mut test.model.inner).unwrap();
        std::fs::create_dir_all(&inner.folder).unwrap();
        for at in 0..300 {
            let name = format!("{at}");
            std::fs::write(inner.folder.join(&name), "").unwrap();
            let (url, sha256) = Default::default();
            inner.files.insert(
                0,
                File {
                    name,
                    url,
                    size: 0,
                    sha256,
                },
            );
        }
        test.model.download().await;
        test.came(5).await;
        tokio::join!(test.model.cancel(), test.model.download());
        let ended = loop {
            let ended = test.end().await;
            // The one that was cancelled is told of first.
            if ended.downloaded_bytes > 0 || ended.error.is_some() {
                break ended;
            }
        };
        assert_eq!(
            (ended.state, ended.error),
            (DictationModelState::Ready, None)
        );
        assert_eq!(test.kept("model.bin").as_deref(), Some(BYTES));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clients_hear_how_far_it_is() {
        let (url, _) = serve(BYTES, vec![Does::Slow(TELL_EVERY + PAUSE / 4)]).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        test.model.download().await;
        let mut far = Vec::new();
        while let Some(told) = tokio::time::timeout(LONG, test.told.recv()).await.unwrap() {
            far.push(told.downloaded_bytes);
            if told.state != DictationModelState::Downloading {
                break;
            }
        }
        assert_eq!(far, [0, 11, 23], "as it begins, halfway and at the end");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_isnt_the_file_is_removed() {
        for (size, why) in [(23, "other bytes"), (20, "more than there should be")] {
            let (url, _) = serve(BYTES, vec![Does::Rest]).await;
            let mut test = model(url, size, hash_of(b"another model, not this"));
            test.model.download().await;
            let ended = test.end().await;
            assert_eq!(ended.error, Some(DictationModelError::Damaged), "{why}");
            assert_eq!(ended.downloaded_bytes, 0, "{why}");
            assert_eq!(test.kept("model.bin"), None, "{why}");
            assert_eq!(test.kept("model.bin.part"), None, "{why}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn without_room_for_it_nothing_is_fetched() {
        let (url, asked) = serve(BYTES, vec![Does::Rest]).await;
        let mut test = model(url, u64::MAX / 4, String::new());
        test.model.download().await;
        let ended = test.end().await;
        assert_eq!(ended.error, Some(DictationModelError::DiskSpace));
        assert!(asked.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_it_stops_and_leaves_nothing() {
        let (url, asked) = serve(BYTES, vec![Does::Hang(5), Does::Rest]).await;
        let mut test = model(url, BYTES.len() as u64, hash_of(BYTES));
        test.model.download().await;
        test.came(5).await;
        let shown = test.model.cancel().await;
        assert_eq!(shown.state, DictationModelState::Missing);
        assert_eq!((shown.downloaded_bytes, shown.error), (0, None));
        assert_eq!(test.end().await, shown, "every client hears it");
        assert_eq!(test.kept("model.bin.part"), None);

        test.model.download().await;
        assert_eq!(test.end().await.state, DictationModelState::Ready);
        assert_eq!(*asked.lock().unwrap(), [0, 0]);
    }

    #[test]
    fn the_files_come_from_fixed_versions() {
        for file in files() {
            let version = file.url.split("/resolve/").nth(1).unwrap();
            let version = version.split('/').next().unwrap();
            assert!(file.url.starts_with("https://"), "{}", file.url);
            assert_eq!(version.len(), 40, "a commit, not a branch: {}", file.url);
            assert!(file.url.ends_with(&file.name), "{}", file.url);
            assert_eq!(file.sha256.len(), 64, "{}", file.name);
        }
    }
}
