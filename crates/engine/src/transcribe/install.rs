use super::catalog::{CompressedAsset, PACKS, VAD, normalize_language_code, pack_for_language};
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use mercury_native_speech::Recognizer;
use ring::digest::{Context as Hasher, SHA256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio_util::sync::CancellationToken;

const MAX_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallOutcome {
    pub language: String,
    pub pack_id: &'static str,
    pub downloaded_pack: bool,
    pub downloaded_vad: bool,
}

pub fn is_language_installed(data: &Path, language: &str) -> bool {
    model_paths(data, language)
        .is_some_and(|(asr, vad)| valid_raw(&asr, true) && valid_raw(&vad, false))
}

pub fn installed_languages(data: &Path) -> Vec<&'static str> {
    PACKS
        .iter()
        .flat_map(|pack| pack.languages.iter().copied())
        .filter(|code| is_language_installed(data, code))
        .collect()
}

pub(crate) fn model_paths(data: &Path, language: &str) -> Option<(PathBuf, PathBuf)> {
    let code = normalize_language_code(language)?;
    let pack = pack_for_language(code)?;
    let root = data.join("speech-models").join("tinyasr");
    Some((
        root.join("packs").join(pack.asset.file),
        root.join("silero_vad.onnx"),
    ))
}

pub async fn install_language(
    data: PathBuf,
    language: String,
    cancelled: CancellationToken,
) -> Result<InstallOutcome> {
    supervised_install(cancelled, move |operation| {
        install_language_owned(data, language, operation)
    })
    .await
}

async fn supervised_install<T, F>(
    cancelled: CancellationToken,
    work: impl FnOnce(CancellationToken) -> F,
) -> Result<T>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T>> + Send + 'static,
{
    let operation = cancelled.child_token();
    let _cancel_on_drop = operation.clone().drop_guard();
    // The owned supervisor retains every lease until non-abortable work settles.
    tokio::spawn(work(operation)).await?
}

async fn install_language_owned(
    data: PathBuf,
    language: String,
    cancelled: CancellationToken,
) -> Result<InstallOutcome> {
    let language = normalize_language_code(&language)
        .with_context(|| format!("Unsupported TinyASR language code {language:?}"))?
        .to_owned();
    let pack =
        pack_for_language(&language).expect("normalization returns a manifest language");
    let root = data.join("speech-models").join("tinyasr");
    let pack_dir = root.join("packs");
    fs::create_dir_all(&pack_dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".install.lock"))?;
    loop {
        if cancelled.is_cancelled() {
            anyhow::bail!("TinyASR model setup cancelled");
        }
        match fs2::FileExt::try_lock_exclusive(&lock) {
            Ok(()) => break,
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                tokio::select! {
                    _ = cancelled.cancelled() => anyhow::bail!("TinyASR model setup cancelled"),
                    _ = tokio::time::sleep(Duration::from_millis(150)) => {}
                }
            }
            Err(error) => return Err(error).context("Could not lock TinyASR model installation"),
        }
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .https_only(true)
        .build()?;

    let vad_path = root.join("silero_vad.onnx");
    let pack_path = pack_dir.join(pack.asset.file);
    let had_existing_assets = valid_raw(&vad_path, false) || valid_raw(&pack_path, true);
    let mut downloaded_vad = if valid_raw(&vad_path, false) {
        false
    } else {
        download_extract(&client, &VAD, &vad_path, false, &cancelled).await?;
        true
    };
    let mut downloaded_pack = if valid_raw(&pack_path, true) {
        false
    } else {
        download_extract(&client, &pack.asset, &pack_path, true, &cancelled).await?;
        true
    };
    ensure!(!cancelled.is_cancelled(), "TinyASR model setup cancelled");

    // Validate the exact extracted pair before the UI can Apply this language.
    let mut validation = validate_pair(pack_path.clone(), vad_path.clone(), pack.languages).await;
    if validation.is_err() && had_existing_assets && !cancelled.is_cancelled() {
        // A previously cached file may have been truncated after installation. One
        // explicit repair attempt replaces only this pack and the shared VAD.
        download_extract(&client, &VAD, &vad_path, false, &cancelled).await?;
        download_extract(&client, &pack.asset, &pack_path, true, &cancelled).await?;
        downloaded_vad = true;
        downloaded_pack = true;
        validation = validate_pair(pack_path.clone(), vad_path.clone(), pack.languages).await;
    }
    validation.context("Downloaded TinyASR model failed validation")?;
    ensure!(!cancelled.is_cancelled(), "TinyASR model setup cancelled");

    Ok(InstallOutcome {
        language,
        pack_id: pack.id,
        downloaded_pack,
        downloaded_vad,
    })
}

async fn validate_pair(
    asr: PathBuf,
    vad: PathBuf,
    languages: &'static [&'static str],
) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        let recognizer = Recognizer::load(&asr, &vad)?;
        for language in languages {
            recognizer.validate_language(language)?;
        }
        Ok(())
    })
    .await??;
    Ok(())
}

async fn download_extract(
    client: &reqwest::Client,
    asset: &CompressedAsset,
    destination: &Path,
    expect_tzf: bool,
    cancelled: &CancellationToken,
) -> Result<bool> {
    if cancelled.is_cancelled() {
        anyhow::bail!("TinyASR model setup cancelled");
    }
    let parent = destination
        .parent()
        .context("Missing TinyASR model directory")?;
    let mut compressed = NamedTempFile::new_in(parent)?;
    let request = client.get(asset.url).send();
    let mut response = tokio::select! {
        _ = cancelled.cancelled() => anyhow::bail!("TinyASR model setup cancelled"),
        response = request => response?.error_for_status()?,
    };
    let mut digest = Hasher::new(&SHA256);
    let mut bytes = 0u64;
    loop {
        let next = tokio::select! {
            _ = cancelled.cancelled() => anyhow::bail!("TinyASR model setup cancelled"),
            chunk = response.chunk() => chunk?,
        };
        let Some(chunk) = next else { break };
        bytes = bytes
            .checked_add(u64::try_from(chunk.len())?)
            .context("TinyASR asset size overflow")?;
        ensure!(
            bytes <= asset.bytes,
            "TinyASR compressed asset exceeds its pinned size"
        );
        digest.update(&chunk);
        compressed.write_all(&chunk)?;
    }
    ensure!(
        bytes == asset.bytes && matches_hash(digest, asset.sha256),
        "TinyASR compressed asset checksum mismatch"
    );
    compressed.as_file().sync_all()?;

    let compressed = compressed;
    let destination = destination.to_owned();
    let cancel = cancelled.clone();
    tokio::task::spawn_blocking(move || {
        extract_gzip(compressed, &destination, expect_tzf, &cancel)
    })
    .await??;
    Ok(true)
}

fn extract_gzip(
    compressed: NamedTempFile,
    destination: &Path,
    expect_tzf: bool,
    cancelled: &CancellationToken,
) -> Result<()> {
    extract_before_publish(compressed, destination, expect_tzf, cancelled, || {})
}

fn extract_before_publish(
    compressed: NamedTempFile,
    destination: &Path,
    expect_tzf: bool,
    cancelled: &CancellationToken,
    before_publish: impl FnOnce(),
) -> Result<()> {
    let mut decoder = GzDecoder::new(compressed.reopen()?);
    let parent = destination
        .parent()
        .context("Missing TinyASR model directory")?;
    let mut staged = NamedTempFile::new_in(parent)?;
    let mut raw_bytes = 0u64;
    let mut header = [0u8; 4];
    let mut header_len = 0usize;
    let mut buffer = [0u8; 64 * 1024];
    let mut raw_hash = Hasher::new(&SHA256);
    loop {
        ensure!(!cancelled.is_cancelled(), "TinyASR model setup cancelled");
        let count = decoder.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        raw_bytes = raw_bytes
            .checked_add(u64::try_from(count)?)
            .context("TinyASR extracted size overflow")?;
        ensure!(
            raw_bytes <= MAX_EXTRACTED_BYTES,
            "TinyASR extracted asset exceeds 256 MiB"
        );
        if header_len < header.len() {
            let copied = (header.len() - header_len).min(count);
            header[header_len..header_len + copied].copy_from_slice(&buffer[..copied]);
            header_len += copied;
        }
        raw_hash.update(&buffer[..count]);
        staged.write_all(&buffer[..count])?;
    }
    ensure!(raw_bytes > 0, "TinyASR extracted asset is empty");
    if expect_tzf {
        ensure!(
            matches!(
                &header,
                b"TZF1" | b"TZF2" | b"TZF3" | b"TZF4" | b"TZF5" | b"TZF6" | b"TZF7"
            ),
            "Not a supported TinyASR TZF model"
        );
    }
    before_publish();
    ensure!(!cancelled.is_cancelled(), "TinyASR model setup cancelled");
    staged.as_file().sync_all()?;
    // NamedTempFile::persist replaces an existing file atomically. Never unlink
    // the old asset first: a failed replacement must leave it available.
    staged.persist(destination)?;
    let _raw_sha256 = finish_hash(raw_hash);
    Ok(())
}

fn valid_raw(path: &Path, expect_tzf: bool) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    if !expect_tzf {
        return true;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0; 4];
    file.read_exact(&mut magic).is_ok()
        && matches!(
            &magic,
            b"TZF1" | b"TZF2" | b"TZF3" | b"TZF4" | b"TZF5" | b"TZF6" | b"TZF7"
        )
}

fn finish_hash(hash: Hasher) -> String {
    hash.finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn matches_hash(hash: Hasher, expected: &str) -> bool {
    finish_hash(hash) == expected
}

#[cfg(test)]
mod tests {
    use super::{download_extract, extract_gzip, model_paths};
    use super::super::catalog::{CompressedAsset, pack_for_language};
    use ring::digest::SHA256;
    use std::{fs, io::Write, path::Path, time::Duration};
    use tempfile::NamedTempFile;
    use tokio_util::sync::CancellationToken;
    use flate2::{Compression, write::GzEncoder};

    fn compressed(raw: &[u8], dir: &Path) -> NamedTempFile {
        let mut file = NamedTempFile::new_in(dir).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw).unwrap();
        file.write_all(&encoder.finish().unwrap()).unwrap();
        file.as_file().sync_all().unwrap();
        file
    }

    #[test]
    fn extraction_publishes_only_a_complete_plain_tzf_and_leaves_no_gzip_cache() {
        let dir = tempfile::tempdir().unwrap();
        let raw = b"TZF3tiny model fixture";
        let gzip = compressed(raw, dir.path());
        let gzip_path = gzip.path().to_owned();
        let target = dir.path().join("test.tzf");
        extract_gzip(gzip, &target, true, &CancellationToken::new()).unwrap();
        assert_eq!(fs::read(&target).unwrap(), raw);
        assert!(!gzip_path.exists(), "compressed temporary is discarded");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn invalid_magic_or_cancelled_extraction_does_not_publish_a_model() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("bad.tzf");
        assert!(
            extract_gzip(
                compressed(b"not a model", dir.path()),
                &target,
                true,
                &CancellationToken::new()
            )
            .is_err()
        );
        assert!(!target.exists());
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(
            extract_gzip(
                compressed(b"TZF3model", dir.path()),
                &target,
                true,
                &cancelled
            )
            .is_err()
        );
        assert!(!target.exists());
    }

    #[test]
    fn invalid_or_cancelled_replacement_preserves_the_existing_asset() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("existing.tzf");
        let original = b"TZF3 previous complete asset";
        fs::write(&target, original).unwrap();
        assert!(
            extract_gzip(
                compressed(b"invalid replacement", dir.path()),
                &target,
                true,
                &CancellationToken::new()
            )
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), original);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(
            extract_gzip(
                compressed(b"TZF3 replacement", dir.path()),
                &target,
                true,
                &cancelled
            )
            .is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), original);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn successful_replacement_keeps_only_the_new_extracted_asset() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("existing.tzf");
        fs::write(&target, b"TZF3 original").unwrap();
        let replacement = b"TZF3 complete replacement";
        extract_gzip(
            compressed(replacement, dir.path()),
            &target,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), replacement);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    struct AssetServer {
        asset: CompressedAsset,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for AssetServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn asset_server(body: Vec<u8>) -> AssetServer {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let bytes = u64::try_from(body.len()).unwrap();
        let sha256: String = ring::digest::digest(&SHA256, &body)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let hits = Arc::new(AtomicUsize::new(0));
        let request_hits = hits.clone();
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(move || {
                request_hits.fetch_add(1, Ordering::SeqCst);
                let body = body.clone();
                async move { body }
            }),
        );
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        AssetServer {
            asset: CompressedAsset {
                file: "fixture.tzf",
                url: Box::leak(url.into_boxed_str()),
                bytes,
                sha256: Box::leak(sha256.into_boxed_str()),
            },
            hits,
            task,
        }
    }

    #[tokio::test]
    async fn downloader_rejects_wrong_size_or_digest_before_replacing_an_asset() {
        let dir = tempfile::tempdir().unwrap();
        let raw = b"TZF3 authored HTTP fixture, not a real model";
        let gzip = compressed(raw, dir.path());
        let body = fs::read(gzip.path()).unwrap();
        drop(gzip);
        let server = asset_server(body).await;
        let client = reqwest::Client::new();
        let target = dir.path().join("existing.tzf");
        let original = b"TZF3 previous complete asset";
        fs::write(&target, original).unwrap();
        for size in [server.asset.bytes - 1, server.asset.bytes + 1] {
            let asset = CompressedAsset {
                bytes: size,
                ..server.asset
            };
            let result = tokio::time::timeout(
                Duration::from_secs(5),
                download_extract(&client, &asset, &target, true, &CancellationToken::new()),
            )
            .await
            .unwrap();
            assert!(result.is_err());
            assert_eq!(fs::read(&target).unwrap(), original);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
        let asset = CompressedAsset {
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            ..server.asset
        };
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            download_extract(&client, &asset, &target, true, &CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.to_string().contains("checksum mismatch"), "{error:#}");
        assert_eq!(fs::read(&target).unwrap(), original);
        tokio::time::timeout(
            Duration::from_secs(5),
            download_extract(
                &client,
                &server.asset,
                &target,
                true,
                &CancellationToken::new(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), raw);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn cancelled_download_sends_no_request_and_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let server = asset_server(b"unused response".to_vec()).await;
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let target = dir.path().join("absent.tzf");
        let error = download_extract(
            &reqwest::Client::new(),
            &server.asset,
            &target,
            true,
            &cancelled,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error:#}");
        assert!(!target.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn all_recommended_codes_resolve_to_three_packs_and_chinese_variants_share_one_file() {
        let data = Path::new("profile");
        let hans = model_paths(data, "zh-Hans").unwrap();
        let hant = model_paths(data, "zh-Hant").unwrap();
        assert_eq!(hans, hant);
        let ids = ["en", "zh-Hans", "zh-Hant", "vi", "ru", "uk"]
            .map(|code| pack_for_language(code).unwrap().id);
        assert_eq!(
            ids.into_iter().collect::<std::collections::BTreeSet<_>>(),
            ["en-ru-uk", "vi", "zh"].into_iter().collect()
        );
    }
}

// Explicit real-pair language-capability regression.
#[cfg(test)]
mod lifecycle_tests;

#[cfg(test)]
mod final_review_regressions {
    use super::validate_pair;
    use anyhow::{Context, Result};
    use std::path::PathBuf;

    #[tokio::test]
    #[ignore = "requires explicitly provisioned pinned TinyASR/VAD; run exact selector in focused CI"]
    async fn pinned_tinyasr_pair_rejects_missing_routed_language() -> Result<()> {
        let source = PathBuf::from(
            std::env::var_os("MERCURY_TEST_TINYASR_DIR")
                .context("Provision the pinned TinyASR fixture before running this test")?,
        );
        let asr = source.join("en-ru-uk.tzf");
        let vad = source.join("silero_vad.onnx");
        // A real loadable sibling must reach capability validation; missing or
        // malformed fixture errors must not satisfy the negative assertion.
        validate_pair(asr.clone(), vad.clone(), &["en", "ru", "uk"]).await?;
        let error = validate_pair(asr, vad, &["en", "vi"])
            .await
            .expect_err("a loadable English pack cannot certify Vietnamese");
        assert!(
            error
                .to_string()
                .contains("does not have the language given"),
            "expected the pinned single-language capability error, got {error:#}"
        );
        Ok(())
    }
}
