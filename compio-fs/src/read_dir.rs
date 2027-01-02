use std::{
    collections::VecDeque,
    ffi::OsString,
    future::{Future, poll_fn},
    io, mem,
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context, Poll},
};

use compio_runtime::{JoinHandle, ResumeUnwind, SpawnMeta};
use futures_util::Stream;

use crate::{FileType, Metadata, spawn_blocking_named};

/// How many entries one blocking task reads.
const BATCH_SIZE: usize = 32;

/// Returns a stream over the entries of a directory.
///
/// The entries are read in batches on the blocking pool. Their order is
/// unspecified, and `.` and `..` are left out.
///
/// # Examples
/// ```no_run
/// # compio_runtime::Runtime::new().unwrap().block_on(async {
/// let mut dir = compio_fs::read_dir("foo").await?;
/// while let Some(entry) = dir.next_entry().await? {
///     println!("{:?}", entry.file_name());
/// }
/// # std::io::Result::Ok(()) });
/// ```
pub async fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
    let path = path.as_ref().to_path_buf();
    let batch = spawn_blocking_named("fs::read_dir", move || {
        std::fs::read_dir(path).map(|dir| Batch::read(Box::new(dir)))
    })
    .await?;
    Ok(ReadDir::new(batch))
}

#[derive(Debug)]
struct Batch {
    entries: VecDeque<io::Result<DirEntry>>,
    /// `None` at the end of the directory.
    dir: Option<Box<std::fs::ReadDir>>,
}

impl Batch {
    fn read(mut dir: Box<std::fs::ReadDir>) -> Self {
        let mut entries = VecDeque::with_capacity(BATCH_SIZE);
        while entries.len() < BATCH_SIZE {
            match dir.next() {
                Some(entry) => entries.push_back(entry.map(DirEntry::from_std)),
                None => return Self { entries, dir: None },
            }
        }
        Self {
            entries,
            dir: Some(dir),
        }
    }
}

#[derive(Debug)]
enum State {
    Idle(Box<std::fs::ReadDir>),
    Reading(JoinHandle<Batch>),
    Finished,
}

/// A stream over the entries of a directory, returned by [`read_dir`].
#[derive(Debug)]
pub struct ReadDir {
    entries: VecDeque<io::Result<DirEntry>>,
    state: State,
}

impl ReadDir {
    fn new(batch: Batch) -> Self {
        Self {
            entries: batch.entries,
            state: batch.dir.map_or(State::Finished, State::Idle),
        }
    }

    /// Returns the next entry, or `None` at the end of the directory.
    ///
    /// This operation is cancel-safe.
    pub async fn next_entry(&mut self) -> io::Result<Option<DirEntry>> {
        poll_fn(|cx| self.poll_next_entry(cx)).await.transpose()
    }

    fn poll_next_entry(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<DirEntry>>> {
        loop {
            if let Some(entry) = self.entries.pop_front() {
                return Poll::Ready(Some(entry));
            }
            match mem::replace(&mut self.state, State::Finished) {
                State::Idle(dir) => {
                    let meta = SpawnMeta::capture().named("fs::read_dir");
                    let handle = compio_runtime::spawn_blocking_at(move || Batch::read(dir), meta);
                    self.state = State::Reading(handle);
                }
                State::Reading(mut handle) => {
                    let Poll::Ready(res) = Pin::new(&mut handle).poll(cx) else {
                        self.state = State::Reading(handle);
                        return Poll::Pending;
                    };
                    *self = Self::new(res.resume_unwind().expect("shouldn't be cancelled"));
                }
                State::Finished => return Poll::Ready(None),
            }
        }
    }
}

impl Stream for ReadDir {
    type Item = io::Result<DirEntry>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().poll_next_entry(cx)
    }
}

/// An entry of a directory, returned by [`ReadDir`].
#[derive(Debug)]
pub struct DirEntry {
    path: PathBuf,
    /// `None` if it couldn't be read along with the entry.
    file_type: Option<FileType>,
}

impl DirEntry {
    fn from_std(entry: std::fs::DirEntry) -> Self {
        Self {
            path: entry.path(),
            file_type: entry.file_type().ok().map(FileType::from_std),
        }
    }

    /// Returns the path given to [`read_dir`], joined with the name of this
    /// entry.
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    /// Returns the name of this entry, without the directory.
    pub fn file_name(&self) -> OsString {
        self.path
            .file_name()
            .expect("an entry has a name")
            .to_os_string()
    }

    /// Queries the metadata of this entry, without following symlinks.
    pub async fn metadata(&self) -> io::Result<Metadata> {
        crate::symlink_metadata(&self.path).await
    }

    /// Returns the type of this entry, without following symlinks.
    pub async fn file_type(&self) -> io::Result<FileType> {
        match self.file_type {
            Some(file_type) => Ok(file_type),
            None => Ok(self.metadata().await?.file_type()),
        }
    }
}
