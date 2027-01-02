//! Actual supervisor/lock/extractor checks with authored gzip bytes, never a model.
use super::*;
use std::sync::mpsc;
use tokio::sync::oneshot;

struct Release(Option<mpsc::Sender<()>>);
impl Release {
    fn send(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}
impl Drop for Release {
    fn drop(&mut self) {
        self.send();
    }
}

fn gzip(dir: &Path, raw: &[u8]) -> NamedTempFile {
    use flate2::{Compression, write::GzEncoder};
    let mut encoded = GzEncoder::new(Vec::new(), Compression::default());
    encoded.write_all(raw).unwrap();
    let mut file = NamedTempFile::new_in(dir).unwrap();
    file.write_all(&encoded.finish().unwrap()).unwrap();
    file
}

fn lease(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap()
}

#[derive(Clone, Copy)]
enum Ending {
    Complete,
    Cancel,
    DropCaller,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publication_retains_the_install_lock_until_the_blocking_worker_settles() {
    for ending in [Ending::Complete, Ending::Cancel, Ending::DropCaller] {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join(".install.lock");
        let target = dir.path().join("pack.tzf");
        fs::write(&target, b"TZF3 original").unwrap();
        let archive = gzip(dir.path(), b"TZF3 replacement");
        let token = CancellationToken::new();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut release = Release(Some(release_tx));
        let worker_lock = lock_path.clone();
        let worker_target = target.clone();
        let caller = tokio::spawn(supervised_install(
            token.clone(),
            move |operation| async move {
                let lock = lease(&worker_lock);
                fs2::FileExt::try_lock_exclusive(&lock).unwrap();
                let worker_cancel = operation.clone();
                let result = tokio::task::spawn_blocking(move || {
                    extract_before_publish(archive, &worker_target, true, &worker_cancel, || {
                        let _ = ready_tx.send(operation);
                        release_rx
                            .recv_timeout(Duration::from_secs(10))
                            .expect("bounded publication release");
                    })
                })
                .await;
                // The non-abortable worker has exited before another installer may enter.
                drop(lock);
                let _ = done_tx.send(());
                result?
            },
        ));
        let operation = tokio::time::timeout(Duration::from_secs(5), ready_rx)
            .await
            .unwrap()
            .unwrap();
        let next_lock = lease(&lock_path);
        assert!(fs2::FileExt::try_lock_exclusive(&next_lock).is_err());
        match ending {
            Ending::Complete => {}
            Ending::Cancel => token.cancel(),
            Ending::DropCaller => {
                caller.abort();
                assert!(caller.await.unwrap_err().is_cancelled());
                assert!(operation.is_cancelled());
                assert!(
                    !token.is_cancelled(),
                    "dropping one operation cannot cancel its parent"
                );
                assert!(
                    fs2::FileExt::try_lock_exclusive(&next_lock).is_err(),
                    "detached worker still owns its serialization lease"
                );
                release.send();
                tokio::time::timeout(Duration::from_secs(5), done_rx)
                    .await
                    .unwrap()
                    .unwrap();
                fs2::FileExt::try_lock_exclusive(&next_lock).unwrap();
                assert_eq!(fs::read(&target).unwrap(), b"TZF3 original");
                continue;
            }
        }
        release.send();
        let result = tokio::time::timeout(Duration::from_secs(5), caller)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .unwrap()
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&next_lock).unwrap();
        match ending {
            Ending::Complete => {
                result.unwrap();
                assert_eq!(fs::read(&target).unwrap(), b"TZF3 replacement");
            }
            Ending::Cancel => {
                assert!(result.unwrap_err().to_string().contains("cancelled"));
                assert_eq!(fs::read(&target).unwrap(), b"TZF3 original");
            }
            Ending::DropCaller => unreachable!(),
        }
    }
}

#[tokio::test]
async fn failed_supervised_extraction_releases_the_lock_and_preserves_the_old_asset() {
    let dir = tempfile::tempdir().unwrap();
    let lock_path = dir.path().join(".install.lock");
    let target = dir.path().join("pack.tzf");
    fs::write(&target, b"TZF3 original").unwrap();
    let archive = gzip(dir.path(), b"not a model");
    let worker_lock = lock_path.clone();
    let worker_target = target.clone();
    let result = supervised_install(CancellationToken::new(), move |operation| async move {
        let _lock = lease(&worker_lock);
        fs2::FileExt::try_lock_exclusive(&_lock).unwrap();
        tokio::task::spawn_blocking(move || extract_gzip(archive, &worker_target, true, &operation))
            .await?
    })
    .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Not a supported TinyASR TZF model")
    );
    fs2::FileExt::try_lock_exclusive(&lease(&lock_path)).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"TZF3 original");
}
