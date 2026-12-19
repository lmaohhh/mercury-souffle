use anyhow::{Context as _, Result, anyhow, bail, ensure};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const MAX_KEYS: usize = 8;
const MAX_KEY_SOURCE_BYTES: usize = 65_536;
const MAX_KEY_BYTES: usize = 8192;
const MAX_URLS: usize = 10;
const MAX_RESPONSE_BYTES: usize = 8_388_608;
const POOL_FILE: &str = "exa-pool.json";
const LOCK_FILE: &str = ".exa-pool.lock";
const PROFILE_SCOPE_PREFIX: &str = "mercury-exa-profile-v1:";
const SEARCH_URL: &str = "https://api.exa.ai/search";
const CONTENTS_URL: &str = "https://api.exa.ai/contents";

/// Replace one profile's private Exa pool from caller-supplied text. The text
/// is parsed in memory only; every stored value must be sealed by the existing
/// credential service before any file is published.
pub(super) fn import_keys(profile_root: &Path, source: &str) -> Result<usize> {
    let keys = parse_key_source(source)?;
    ExaStore::open(profile_root)?.replace(&keys)?;
    Ok(keys.len())
}

fn parse_key_source(source: &str) -> Result<Vec<String>> {
    ensure!(source.len() <= MAX_KEY_SOURCE_BYTES, "Exa key source exceeds the size limit");
    let source = source.trim();
    ensure!(!source.is_empty(), "Exa key source is empty");
    let candidates: Vec<String> = if source.starts_with('{') || source.starts_with('[') {
        let value: Value = serde_json::from_str(source).map_err(|_| anyhow!("Exa key source JSON is invalid"))?;
        let values = match &value {
            Value::Array(values) => values,
            Value::Object(object) => {
                ensure!(object.contains_key("keys") ^ object.contains_key("api_keys"), "Exa key source must contain exactly one keys array");
                let list = object.get("keys").or_else(|| object.get("api_keys")).and_then(Value::as_array)
                    .context("Exa key source must contain a string array")?;
                return normalize_keys(list.iter().map(|value| value.as_str().map(str::to_owned).context("Exa key source entries must be strings")).collect::<Result<Vec<_>>>()?);
            }
            _ => bail!("Exa key source must be a JSON array or object"),
        };
        values.iter().map(|value| value.as_str().map(str::to_owned).context("Exa key source entries must be strings")).collect::<Result<Vec<_>>>()?
    } else {
        source.split(|character: char| character.is_whitespace() || matches!(character, ',' | ';' | '|'))
            .map(str::to_owned).collect()
    };
    normalize_keys(candidates)
}

fn normalize_keys(candidates: Vec<String>) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for candidate in candidates {
        let key = candidate.trim().to_owned();
        if key.is_empty() { continue; }
        ensure!(valid_key(&key), "An Exa key has an unsupported format");
        if seen.insert(key.clone()) {
            ensure!(keys.len() < MAX_KEYS, "An Exa pool can hold at most eight unique keys");
            keys.push(key);
        }
    }
    ensure!(!keys.is_empty(), "Exa key source contains no keys");
    Ok(keys)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY_BYTES && key.bytes().all(|byte| byte.is_ascii_graphic())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PoolDocument {
    version: u8,
    #[serde(default)]
    next: usize,
    #[serde(default)]
    keys: Vec<String>,
}

impl Default for PoolDocument {
    fn default() -> Self { Self { version: 1, next: 0, keys: Vec::new() } }
}

struct ExaStore {
    profile_root: PathBuf,
    directory: PathBuf,
}

impl ExaStore {
    fn open(profile_root: &Path) -> Result<Self> {
        let root = profile_root.canonicalize().context("Could not bind Exa credentials to this profile")?;
        ensure!(root.is_dir(), "The Exa credential profile is not a directory");
        Ok(Self { directory: root.join("providers"), profile_root: root })
    }

    fn profile_scope(&self) -> Result<String> {
        let identity = crate::profile_home::identity(&self.profile_root)
            .map_err(|_| anyhow!("The Exa profile identity is unavailable"))?;
        if let Some(identity) = identity {
            return Ok(identity);
        }
        ensure!(
            !crate::profile_home::is_named_home(&self.profile_root),
            "The Exa profile identity is unavailable"
        );
        #[cfg(test)]
        if self.profile_root.join(".sealed-in-tests").exists() {
            return Ok(format!("test:{}", self.profile_root.to_string_lossy()));
        }
        let default_root = crate::history::Store::application_dir()
            .map_err(|_| anyhow!("The Exa profile identity is unavailable"))?
            .canonicalize()
            .map_err(|_| anyhow!("The Exa profile identity is unavailable"))?;
        ensure!(
            self.profile_root == default_root,
            "The Exa profile identity is unavailable"
        );
        Ok("default".to_owned())
    }

    fn ensure_directory(&self) -> Result<()> {
        fs::create_dir_all(&self.directory).context("Could not open the profile's Exa credential store")?;
        let metadata = fs::symlink_metadata(&self.directory).context("Could not inspect the profile's Exa credential store")?;
        ensure!(metadata.is_dir() && !metadata.file_type().is_symlink(), "The profile's Exa credential store must be a regular directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.directory, fs::Permissions::from_mode(0o700))
                .context("Could not protect the profile's Exa credential store")?;
        }
        Ok(())
    }

    fn lock(&self) -> Result<File> {
        self.ensure_directory()?;
        let path = self.directory.join(LOCK_FILE);
        reject_link(&path)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).context("Could not lock the profile's Exa credential store")?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match file.try_lock_exclusive() {
                Ok(()) => return Ok(file),
                Err(error)
                    if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return Err(anyhow!("The profile's Exa credential store is busy")),
            }
        }
    }

    fn read(&self) -> Result<PoolDocument> {
        let path = self.directory.join(POOL_FILE);
        reject_link(&path)?;
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(PoolDocument::default()),
            Err(_) => return Err(anyhow!("The saved Exa pool is unavailable")),
        };
        ensure!(metadata.is_file(), "The saved Exa pool is not a regular file");
        ensure!(metadata.len() <= MAX_KEY_SOURCE_BYTES as u64, "The saved Exa pool exceeds its size limit");
        let bytes = fs::read(path).map_err(|_| anyhow!("The saved Exa pool is unavailable"))?;
        let document: PoolDocument = serde_json::from_slice(&bytes).map_err(|_| anyhow!("The saved Exa pool is invalid"))?;
        ensure!(document.version == 1 && document.keys.len() <= MAX_KEYS, "The saved Exa pool is invalid");
        ensure!(document.keys.iter().all(|value| crate::secret::is_sealed(value)), "The saved Exa pool is not encrypted");
        Ok(document)
    }

    fn unsealed_keys(&self, document: &PoolDocument) -> Result<Vec<String>> {
        let expected_prefix = format!("{PROFILE_SCOPE_PREFIX}{}\0", self.profile_scope()?);
        document.keys.iter().map(|value| {
            let sealed = crate::secret::unseal(value).map_err(|_| anyhow!("The saved Exa credentials are unavailable"))?;
            let key = sealed.strip_prefix(&expected_prefix)
                .ok_or_else(|| anyhow!("The saved Exa credentials are unavailable"))?;
            ensure!(valid_key(key), "The saved Exa credentials are invalid");
            Ok(key.to_owned())
        }).collect()
    }

    fn write(&self, document: &PoolDocument) -> Result<()> {
        self.ensure_directory()?;
        let mut temporary = NamedTempFile::new_in(&self.directory)
            .context("Could not prepare the profile's Exa credential store")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temporary.as_file().set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        serde_json::to_writer(&mut temporary, document).map_err(|_| anyhow!("Could not encode the profile's Exa credential store"))?;
        temporary.as_file().sync_all().context("Could not flush the profile's Exa credential store")?;
        temporary.persist(self.directory.join(POOL_FILE))
            .map_err(|_| anyhow!("Could not save the profile's Exa credential store"))?;
        Ok(())
    }

    fn replace(&self, keys: &[String]) -> Result<()> {
        self.replace_with_crypto(keys, crate::secret::seal, crate::secret::unseal)
    }

    fn replace_with_crypto(
        &self,
        keys: &[String],
        seal: impl Fn(&Path, &str) -> Result<String>,
        unseal: impl Fn(&str) -> Result<String>,
    ) -> Result<()> {
        ensure!(keys.len() <= MAX_KEYS && keys.iter().all(|key| valid_key(key)), "The Exa key pool is invalid");
        let _lock = self.lock()?;
        let scope_prefix = format!("{PROFILE_SCOPE_PREFIX}{}\0", self.profile_scope()?);
        let sealed = keys.iter().map(|key| {
            let scoped = format!("{scope_prefix}{key}");
            let value = seal(&self.profile_root, &scoped)
                .map_err(|_| anyhow!("The system credential store could not seal Exa credentials"))?;
            ensure!(crate::secret::is_sealed(&value), "The system credential store is unavailable; no Exa keys were saved");
            let restored = unseal(&value)
                .map_err(|_| anyhow!("The system credential store could not verify sealed Exa credentials"))?;
            ensure!(restored == scoped, "The system credential store could not verify sealed Exa credentials");
            Ok(value)
        }).collect::<Result<Vec<_>>>()?;
        self.write(&PoolDocument { version: 1, next: 0, keys: sealed })
    }

    fn reserve(&self) -> Result<Vec<String>> {
        let _lock = self.lock()?;
        let mut document = self.read()?;
        let keys = self.unsealed_keys(&document)?;
        ensure!(!keys.is_empty(), "No Exa keys are configured for this profile");
        let start = document.next % keys.len();
        let ordered = (0..keys.len()).map(|offset| keys[(start + offset) % keys.len()].clone()).collect();
        document.next = (start + 1) % keys.len();
        self.write(&document)?;
        Ok(ordered)
    }
}

fn reject_link(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(metadata.is_file() && !metadata.file_type().is_symlink(), "The Exa credential path must be a regular file"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
        Err(_) => return Err(anyhow!("The Exa credential path is unavailable")),
    }
    Ok(())
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchArgs {
    query: String,
    #[serde(default = "default_results")]
    num_results: u64,
    #[serde(rename = "type", default = "default_search_type")]
    search_type: String,
}

fn default_results() -> u64 { 10 }
fn default_search_type() -> String { "auto".into() }

pub(super) fn parse_search(arguments: &Value) -> Result<SearchArgs> {
    let args: SearchArgs = serde_json::from_value(arguments.clone()).map_err(|_| anyhow!("Invalid web_search arguments"))?;
    ensure!(!args.query.trim().is_empty() && args.query.len() <= 2048 && !args.query.chars().any(char::is_control), "query must be a nonempty printable string of at most 2048 bytes");
    ensure!((1..=20).contains(&args.num_results), "num_results must be between 1 and 20");
    ensure!(matches!(args.search_type.as_str(), "auto" | "instant" | "fast" | "deep-lite" | "deep" | "deep-reasoning"), "type must be instant, fast, auto, deep-lite, deep or deep-reasoning");
    Ok(args)
}

pub(super) struct ExtractArgs {
    urls: Vec<String>,
}

pub(super) fn parse_extract(arguments: &Value) -> Result<ExtractArgs> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WireArgs { urls: Value }
    let args: WireArgs = serde_json::from_value(arguments.clone()).map_err(|_| anyhow!("Invalid web_extract arguments"))?;
    let urls = match args.urls {
        Value::String(url) => vec![url],
        Value::Array(values) => values.into_iter().map(|value| value.as_str().map(str::to_owned).context("urls must be a string or an array of strings")).collect::<Result<Vec<_>>>()?,
        _ => bail!("urls must be a string or an array of strings"),
    };
    ensure!(!urls.is_empty() && urls.len() <= MAX_URLS, "urls must contain between 1 and 10 addresses");
    for url in &urls {
        ensure!(url.len() <= 2048, "Each extraction address is too long");
        let parsed = reqwest::Url::parse(url).map_err(|_| anyhow!("Each extraction address must be an HTTP or HTTPS URL"))?;
        let host = parsed.host_str().context("Each extraction address must have a public hostname")?;
        ensure!(public_extraction_host(host), "Each extraction address must use a public DNS hostname, not a local name or IP literal");
        ensure!(matches!(parsed.scheme(), "http" | "https") && parsed.username().is_empty() && parsed.password().is_none(), "Each extraction address must be an HTTP or HTTPS URL without embedded credentials");
    }
    Ok(ExtractArgs { urls })
}

fn public_extraction_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let address = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(&host);
    !(host == "localhost" || host.ends_with(".localhost")
        || host.ends_with(".local") || host.ends_with(".internal")
        || address.parse::<std::net::IpAddr>().is_ok())
}

#[derive(Clone, Copy)]
pub(super) enum Endpoint { Search, Contents }

struct HttpReply { status: u16, body: Value }
struct TransportFailure;

trait Transport: Send + Sync {
    fn post(&self, endpoint: Endpoint, key: &str, payload: &Value) -> std::result::Result<HttpReply, TransportFailure>;
}

impl<T: Transport + ?Sized> Transport for &T {
    fn post(&self, endpoint: Endpoint, key: &str, payload: &Value) -> std::result::Result<HttpReply, TransportFailure> {
        (**self).post(endpoint, key, payload)
    }
}

struct HttpTransport;

impl Transport for HttpTransport {
    fn post(&self, endpoint: Endpoint, key: &str, payload: &Value) -> std::result::Result<HttpReply, TransportFailure> {
        let url = match endpoint { Endpoint::Search => SEARCH_URL, Endpoint::Contents => CONTENTS_URL };
        let key = key.to_owned();
        let payload = payload.clone();
        let worker = std::thread::Builder::new().name("mercury-exa-request".into()).spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| TransportFailure)?;
            runtime.block_on(async move {
                use futures_util::StreamExt;
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(90))
                    .redirect(reqwest::redirect::Policy::none())
                    .build().map_err(|_| TransportFailure)?;
                let response = client.post(url).header("x-api-key", key).json(&payload).send().await.map_err(|_| TransportFailure)?;
                let status = response.status().as_u16();
                if !(200..300).contains(&status) {
                    return Ok(HttpReply { status, body: Value::Null });
                }
                let mut stream = response.bytes_stream();
                let mut bytes = Vec::new();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|_| TransportFailure)?;
                    if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES { return Err(TransportFailure); }
                    bytes.extend_from_slice(&chunk);
                }
                let body: Value = serde_json::from_slice(&bytes).map_err(|_| TransportFailure)?;
                if !body.is_object() { return Err(TransportFailure); }
                Ok(HttpReply { status, body })
            })
        }).map_err(|_| TransportFailure)?;
        worker.join().map_err(|_| TransportFailure)?
    }
}

struct ExaProvider<T: Transport> {
    store: ExaStore,
    transport: T,
}

impl<T: Transport> ExaProvider<T> {
    fn new(profile_root: &Path, transport: T) -> Result<Self> {
        Ok(Self { store: ExaStore::open(profile_root)?, transport })
    }

    fn search(&self, args: &SearchArgs) -> Result<Value> {
        let payload = json!({"query":&args.query,"type":&args.search_type,"numResults":args.num_results});
        self.call(Endpoint::Search, &payload)
    }

    fn extract(&self, args: &ExtractArgs) -> Result<Value> {
        let payload = json!({"urls":&args.urls,"text":{"maxCharacters":10000}});
        self.call(Endpoint::Contents, &payload)
    }

    fn call(&self, endpoint: Endpoint, payload: &Value) -> Result<Value> {
        let keys = self.store.reserve()?;
        let mut last_status = 0;
        for (index, key) in keys.iter().enumerate() {
            let response = self.transport.post(endpoint, key, payload)
                .map_err(|_| anyhow!("Exa request could not be completed"))?;
            if (200..300).contains(&response.status) {
                ensure!(response.body.is_object(), "Exa returned an invalid response");
                let mut body = response.body;
                redact_json(&mut body, &keys);
                return Ok(body);
            }
            last_status = response.status;
            if !key_failure(response.status) || index + 1 == keys.len() {
                return Err(anyhow!("Exa request failed (HTTP {})", response.status));
            }
        }
        Err(anyhow!("Exa request failed after trying the configured keys (HTTP {last_status})"))
    }
}

fn key_failure(status: u16) -> bool {
    matches!(status, 401 | 402 | 403 | 408 | 409 | 425 | 429) || (500..=599).contains(&status)
}

fn redact_json(value: &mut Value, keys: &[String]) {
    match value {
        Value::String(text) => {
            for key in keys { *text = text.replace(key, "[redacted]"); }
        }
        Value::Array(values) => for value in values { redact_json(value, keys); },
        Value::Object(object) => {
            let previous = std::mem::take(object);
            for (mut name, mut value) in previous {
                for key in keys { name = name.replace(key, "[redacted]"); }
                redact_json(&mut value, keys);
                object.insert(name, value);
            }
        }
        _ => {}
    }
}

pub(super) fn search(profile_root: &Path, args: &SearchArgs) -> Result<Value> {
    ExaProvider::new(profile_root, HttpTransport)?.search(args)
}

pub(super) fn extract(profile_root: &Path, args: &ExtractArgs) -> Result<Value> {
    ExaProvider::new(profile_root, HttpTransport)?.extract(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{collections::VecDeque, sync::Mutex};

    const FIRST: &str = "exa-synthetic-alpha";
    const SECOND: &str = "exa-synthetic-beta";
    const THIRD: &str = "exa-synthetic-gamma";

    struct FakeTransport {
        replies: Mutex<VecDeque<std::result::Result<HttpReply, TransportFailure>>>,
        keys: Mutex<Vec<String>>,
    }

    impl FakeTransport {
        fn new(statuses: impl IntoIterator<Item = u16>) -> Self {
            let replies = statuses.into_iter().map(|status| {
                Ok(HttpReply { status, body: json!({"results": []}) })
            }).collect();
            Self { replies: Mutex::new(replies), keys: Mutex::new(Vec::new()) }
        }

        fn with_replies(replies: impl IntoIterator<Item = HttpReply>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().map(Ok).collect()),
                keys: Mutex::new(Vec::new()),
            }
        }

        fn with_results(replies: impl IntoIterator<Item = std::result::Result<HttpReply, TransportFailure>>) -> Self {
            Self { replies: Mutex::new(replies.into_iter().collect()), keys: Mutex::new(Vec::new()) }
        }
    }

    impl Transport for FakeTransport {
        fn post(
            &self,
            _endpoint: Endpoint,
            key: &str,
            _payload: &Value,
        ) -> std::result::Result<HttpReply, TransportFailure> {
            self.keys.lock().unwrap().push(key.to_owned());
            self.replies.lock().unwrap().pop_front().unwrap_or_else(|| {
                Ok(HttpReply { status: 200, body: json!({"results": []}) })
            })
        }
    }

    fn profile() -> tempfile::TempDir {
        let profile = tempfile::tempdir().unwrap();
        std::fs::write(profile.path().join(".sealed-in-tests"), []).unwrap();
        profile
    }

    fn named_profile(registry: &Path, name: &str) -> PathBuf {
        let home = registry.join("profiles").join(name);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".sealed-in-tests"), []).unwrap();
        crate::profile_home::write_identity(&home).unwrap();
        home
    }

    fn search_args() -> SearchArgs {
        SearchArgs { query: "synthetic query".into(), num_results: 5, search_type: "auto".into() }
    }

    #[test]
    fn parser_accepts_supported_json_and_delimited_sources_with_deduplication() {
        let object_source = json!({"keys":[FIRST," exa-synthetic-beta ",FIRST]}).to_string();
        assert_eq!(parse_key_source(&object_source).unwrap(), vec![FIRST.to_owned(), SECOND.to_owned()]);
        assert_eq!(parse_key_source("exa-synthetic-alpha | exa-synthetic-beta\nexa-synthetic-alpha").unwrap(), vec![FIRST.to_owned(), SECOND.to_owned()]);
        let array_source = json!([FIRST, SECOND]).to_string();
        assert_eq!(parse_key_source(&array_source).unwrap(), vec![FIRST.to_owned(), SECOND.to_owned()]);
        let alias_source = json!({"api_keys":[FIRST]}).to_string();
        assert_eq!(parse_key_source(&alias_source).unwrap(), vec![FIRST.to_owned()]);
        assert!(parse_key_source("{broken json").is_err());
        let eight = [FIRST, SECOND, THIRD, "exa-synthetic-delta", "exa-synthetic-epsilon", "exa-synthetic-zeta", "exa-synthetic-eta", "exa-synthetic-theta"].join(",");
        assert_eq!(parse_key_source(&eight).unwrap().len(), MAX_KEYS);
        assert!(parse_key_source(&[FIRST, SECOND, THIRD, "exa-synthetic-delta", "exa-synthetic-epsilon", "exa-synthetic-zeta", "exa-synthetic-eta", "exa-synthetic-theta", "exa-synthetic-iota"].join(",")).is_err());
    }

    #[test]
    fn search_type_accepts_current_exa_modes_and_rejects_stale_modes() {
        for search_type in ["instant", "fast", "auto", "deep-lite", "deep", "deep-reasoning"] {
            assert!(parse_search(&json!({"query":"synthetic query","type":search_type})).is_ok(), "{search_type}");
        }
        for search_type in ["neural", "keyword"] {
            assert!(parse_search(&json!({"query":"synthetic query","type":search_type})).is_err(), "{search_type}");
        }
    }

    #[test]
    fn unsupported_profile_storage_is_refused_and_profile_pools_are_isolated() {
        let unsealed_profile = tempfile::tempdir().unwrap();
        assert!(import_keys(unsealed_profile.path(), FIRST).is_err());
        assert!(!unsealed_profile.path().join("providers/exa-pool.json").exists());

        let first_profile = profile();
        let second_profile = profile();
        assert_eq!(crate::tools::import_exa_keys(first_profile.path(), FIRST).unwrap(), 1);
        assert_eq!(crate::tools::import_exa_keys(second_profile.path(), SECOND).unwrap(), 1);
        let first_fake = FakeTransport::new([200]);
        let second_fake = FakeTransport::new([200]);
        ExaProvider::new(first_profile.path(), &first_fake).unwrap().search(&search_args()).unwrap();
        ExaProvider::new(second_profile.path(), &second_fake).unwrap().search(&search_args()).unwrap();
        assert_eq!(*first_fake.keys.lock().unwrap(), vec![FIRST.to_owned()]);
        assert_eq!(*second_fake.keys.lock().unwrap(), vec![SECOND.to_owned()]);
        for file in [first_profile.path().join("providers/exa-pool.json"), second_profile.path().join("providers/exa-pool.json")] {
            let saved = std::fs::read_to_string(file).unwrap();
            assert!(!saved.contains(FIRST) && !saved.contains(SECOND));
            assert!(saved.contains("mercury-sealed:1:"));
        }
    }

    #[test]
    fn plaintext_from_an_unavailable_credential_store_never_replaces_the_pool() {
        let profile = profile();
        let store = ExaStore::open(profile.path()).unwrap();
        store.ensure_directory().unwrap();
        let existing = r#"{"version":1,"next":0,"keys":[]}"#;
        let pool_path = profile.path().join("providers/exa-pool.json");
        std::fs::write(&pool_path, existing).unwrap();
        let error = store.replace_with_crypto(
            &[FIRST.to_owned()],
            |_, text| Ok(text.to_owned()),
            |text| Ok(text.to_owned()),
        ).unwrap_err().to_string();
        assert!(error.contains("no Exa keys were saved"));
        assert_eq!(std::fs::read_to_string(&pool_path).unwrap(), existing);
        assert!(!std::fs::read_to_string(&pool_path).unwrap().contains(FIRST));
    }

    #[test]
    fn sealed_keys_cannot_be_moved_between_named_profiles() {
        let registry = tempfile::tempdir().unwrap();
        let first = named_profile(registry.path(), "first");
        let second = named_profile(registry.path(), "second");
        import_keys(&first, FIRST).unwrap();
        std::fs::create_dir_all(second.join("providers")).unwrap();
        std::fs::copy(first.join("providers/exa-pool.json"), second.join("providers/exa-pool.json")).unwrap();

        let fake = FakeTransport::new([200]);
        let error = ExaProvider::new(&second, &fake).unwrap().search(&search_args()).unwrap_err().to_string();
        assert!(error.contains("credentials are unavailable"));
        assert!(fake.keys.lock().unwrap().is_empty(), "a copied ciphertext must be rejected before any request");
        assert!(!error.contains(FIRST));
    }

    #[test]
    fn each_request_starts_at_the_next_round_robin_key() {
        let profile = profile();
        import_keys(profile.path(), &format!("{FIRST},{SECOND}")).unwrap();
        let fake = FakeTransport::new([200, 200]);
        let provider = ExaProvider::new(profile.path(), &fake).unwrap();
        provider.search(&search_args()).unwrap();
        provider.search(&search_args()).unwrap();
        assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned(), SECOND.to_owned()]);
    }

    #[test]
    fn key_failures_retry_each_configured_key_at_most_once() {
        let profile = profile();
        import_keys(profile.path(), &format!("{FIRST},{SECOND},{THIRD}")).unwrap();
        let fake = FakeTransport::new([429, 403, 503, 200]);
        let provider = ExaProvider::new(profile.path(), &fake).unwrap();
        let error = provider.search(&search_args()).unwrap_err().to_string();
        assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned(), SECOND.to_owned(), THIRD.to_owned()]);
        assert!(![FIRST, SECOND, THIRD].iter().any(|key| error.contains(*key)));
    }

    #[test]
    fn every_documented_key_failure_rotates_once_and_client_errors_veto_rotation() {
        for status in [401, 402, 403, 408, 409, 425, 429, 500, 599] {
            let profile = profile();
            import_keys(profile.path(), &format!("{FIRST},{SECOND}")).unwrap();
            let fake = FakeTransport::new([status, 200]);
            let provider = ExaProvider::new(profile.path(), &fake).unwrap();
            assert!(provider.search(&search_args()).is_ok(), "HTTP {status}");
            assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned(), SECOND.to_owned()], "HTTP {status}");
        }
        for status in [400, 404, 422] {
            let profile = profile();
            import_keys(profile.path(), &format!("{FIRST},{SECOND}")).unwrap();
            let fake = FakeTransport::new([status, 200]);
            let provider = ExaProvider::new(profile.path(), &fake).unwrap();
            assert!(provider.search(&search_args()).is_err(), "HTTP {status}");
            assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned()], "HTTP {status}");
        }
    }

    #[test]
    fn transport_failure_does_not_rotate_to_another_key() {
        let profile = profile();
        import_keys(profile.path(), &format!("{FIRST},{SECOND}")).unwrap();
        let fake = FakeTransport::with_results([
            Err(TransportFailure),
            Ok(HttpReply { status: 200, body: json!({"results": []}) }),
        ]);
        let provider = ExaProvider::new(profile.path(), &fake).unwrap();
        assert!(provider.search(&search_args()).is_err());
        assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned()]);
    }

    #[test]
    fn a_malformed_success_body_is_not_returned_as_a_result() {
        let profile = profile();
        import_keys(profile.path(), FIRST).unwrap();
        let fake = FakeTransport::with_replies([HttpReply { status: 200, body: Value::Null }]);
        let provider = ExaProvider::new(profile.path(), &fake).unwrap();
        let error = provider.search(&search_args()).unwrap_err().to_string();
        assert!(error.contains("invalid response"));
        assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned()]);
        assert!(!error.contains(FIRST));
    }

    #[test]
    fn http_400_vetoes_key_rotation() {
        let profile = profile();
        import_keys(profile.path(), &format!("{FIRST},{SECOND}")).unwrap();
        let fake = FakeTransport::with_replies([
            HttpReply { status: 400, body: json!({"error":FIRST}) },
            HttpReply { status: 200, body: json!({"results":[]}) },
        ]);
        let provider = ExaProvider::new(profile.path(), &fake).unwrap();
        let error = provider.search(&search_args()).unwrap_err().to_string();
        assert_eq!(*fake.keys.lock().unwrap(), vec![FIRST.to_owned()]);
        assert!(!error.contains(FIRST));
    }

    #[test]
    fn crawl_origin_statuses_are_results_not_key_failures() {
        let profile = profile();
        import_keys(profile.path(), &format!("{FIRST},{SECOND}")).unwrap();
        let fake = FakeTransport::with_replies([HttpReply {
            status: 200,
            body: json!({
                "results": [{"url":"https://example.test/a","text":FIRST}],
                "statuses": [{"id":"https://example.test/a","status":"CRAWL_HTTP_429","message":SECOND}]
            }),
        }]);
        let provider = ExaProvider::new(profile.path(), &fake).unwrap();
        let result = provider.extract(&parse_extract(&json!({"urls":"https://example.test/a"})).unwrap()).unwrap();
        assert_eq!(fake.keys.lock().unwrap().len(), 1);
        assert_eq!(result["statuses"][0]["status"], "CRAWL_HTTP_429");
        assert!(!result.to_string().contains(FIRST) && !result.to_string().contains(SECOND));
    }

    #[test]
    fn extract_url_argument_accepts_only_a_string_or_string_array() {
        assert_eq!(parse_extract(&json!({"urls":"https://example.test/a"})).unwrap().urls, vec!["https://example.test/a".to_owned()]);
        assert_eq!(parse_extract(&json!({"urls":["https://example.test/a","https://example.test/b"]})).unwrap().urls.len(), 2);
        assert!(parse_extract(&json!({"urls":true})).is_err());
    }

    #[test]
    fn extraction_rejects_local_names_and_ip_literals() {
        for url in [
            "http://localhost/private",
            "http://service.localhost/private",
            "http://router.local/admin",
            "http://service.internal/secret",
            "http://127.0.0.1/secret",
            "http://[::1]/secret",
        ] {
            assert!(parse_extract(&json!({"urls":url})).is_err(), "{url}");
        }
        assert!(parse_extract(&json!({"urls":"https://example.com/public"})).is_ok());
    }

    #[test]
    fn oversized_integer_arguments_are_preserved_exactly_then_rejected_by_bounds() {
        let input: Value = serde_json::from_str(r#"{"query":"synthetic query","num_results":9007199254740993}"#).unwrap();
        assert_eq!(input["num_results"].as_u64(), Some(9_007_199_254_740_993));
        assert!(parse_search(&input).is_err());
    }
}
