use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::Path,
};

use futures_util::{TryStreamExt, poll};

// More than one batch
const MANY: usize = 100;

fn create_many(dir: &Path) -> BTreeSet<String> {
    (0..MANY)
        .map(|i| {
            let name = i.to_string();
            std::fs::write(dir.join(&name), b"").unwrap();
            name
        })
        .collect()
}

#[compio_macros::test]
async fn read_files_and_dirs() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("file"), b"bytes").unwrap();
    std::fs::create_dir(temp.path().join("dir")).unwrap();
    std::fs::write(temp.path().join("dir").join("nested"), b"").unwrap();

    let mut entries = BTreeMap::new();
    let mut read_dir = compio_fs::read_dir(temp.path()).await.unwrap();
    while let Some(entry) = read_dir.next_entry().await.unwrap() {
        entries.insert(entry.file_name().into_string().unwrap(), entry);
    }
    assert!(read_dir.next_entry().await.unwrap().is_none());

    assert_eq!(entries.len(), 2);
    let file = &entries["file"];
    assert_eq!(file.path(), temp.path().join("file"));
    assert!(file.file_type().await.unwrap().is_file());
    assert_eq!(file.metadata().await.unwrap().len(), 5);
    let dir = &entries["dir"];
    assert!(dir.file_type().await.unwrap().is_dir());
    assert!(dir.metadata().await.unwrap().is_dir());
}

#[compio_macros::test]
async fn read_batches() {
    let temp = tempfile::tempdir().unwrap();
    let expected = create_many(temp.path());

    let mut names = Vec::new();
    let mut read_dir = compio_fs::read_dir(temp.path()).await.unwrap();
    while let Some(entry) = read_dir.next_entry().await.unwrap() {
        names.push(entry.file_name().into_string().unwrap());
    }
    assert_eq!(names.len(), MANY);
    assert_eq!(BTreeSet::from_iter(names), expected);
}

#[compio_macros::test]
async fn read_as_stream() {
    let temp = tempfile::tempdir().unwrap();
    let expected = create_many(temp.path());

    let read_dir = compio_fs::read_dir(temp.path()).await.unwrap();
    let entries: Vec<_> = read_dir.try_collect().await.unwrap();
    assert_eq!(entries.len(), MANY);
    let names = entries
        .iter()
        .map(|entry| entry.file_name().into_string().unwrap());
    assert_eq!(BTreeSet::from_iter(names), expected);
}

#[compio_macros::test]
async fn cancel_next_entry() {
    let temp = tempfile::tempdir().unwrap();
    let expected = create_many(temp.path());

    let mut names = Vec::new();
    let mut dropped = 0;
    let mut read_dir = compio_fs::read_dir(temp.path()).await.unwrap();
    loop {
        let polled = poll!(Box::pin(read_dir.next_entry()));
        let entry = if let std::task::Poll::Ready(entry) = polled {
            entry
        } else {
            dropped += 1;
            read_dir.next_entry().await
        };
        let Some(entry) = entry.unwrap() else { break };
        names.push(entry.file_name().into_string().unwrap());
    }
    assert!(dropped > 0);
    assert_eq!(names.len(), MANY);
    assert_eq!(BTreeSet::from_iter(names), expected);
}

#[compio_macros::test]
async fn read_empty_dir() {
    let temp = tempfile::tempdir().unwrap();
    let mut read_dir = compio_fs::read_dir(temp.path()).await.unwrap();
    assert!(read_dir.next_entry().await.unwrap().is_none());
}

#[compio_macros::test]
async fn read_invalid_path() {
    let temp = tempfile::tempdir().unwrap();
    let missing = compio_fs::read_dir(temp.path().join("missing")).await;
    assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);

    let file = temp.path().join("file");
    std::fs::write(&file, b"").unwrap();
    compio_fs::read_dir(file).await.unwrap_err();
}

#[cfg(unix)]
#[compio_macros::test]
async fn read_unix_file_types() {
    use std::os::unix::{
        fs::{FileTypeExt, symlink},
        net::UnixListener,
    };

    let temp = tempfile::tempdir().unwrap();
    symlink("missing", temp.path().join("link")).unwrap();
    let _listener = UnixListener::bind(temp.path().join("socket")).unwrap();

    let mut count = 0;
    let mut read_dir = compio_fs::read_dir(temp.path()).await.unwrap();
    while let Some(entry) = read_dir.next_entry().await.unwrap() {
        count += 1;
        let file_type = entry.file_type().await.unwrap();
        assert_eq!(file_type, entry.metadata().await.unwrap().file_type());
        if entry.file_name() == "link" {
            assert!(file_type.is_symlink());
        } else {
            assert!(file_type.is_socket());
        }
    }
    assert_eq!(count, 2);
}
