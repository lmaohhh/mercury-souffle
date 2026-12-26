//! Rust rendering of the public chat Backdrop. The original JPEG is decoded
//! away from the event loop once and retained under one image handle, which the
//! user's own picture from Settings replaces until it is removed again.
use iced::widget::image;
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// The stock blend of the backdrop behind the conversation.
pub(super) const DEFAULT_OPACITY: f32 = 0.025;

/// The profile files a custom backdrop picture can live in, in resolution order.
const USER_IMAGES: [(&str, ::image::ImageFormat); 2] = [
    ("chat-backdrop.jpg", ::image::ImageFormat::Jpeg),
    ("chat-backdrop.png", ::image::ImageFormat::Png),
];

/// One decoded backdrop per profile, kept until that profile's picture changes.
static TEXTURE: OnceLock<Mutex<HashMap<PathBuf, Result<image::Handle, String>>>> = OnceLock::new();

pub(super) fn texture(directory: &Path) -> Result<image::Handle, String> {
    let mut cache = TEXTURE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("the backdrop texture cache is sound");
    if let Some(result) = cache.get(directory) {
        return result.clone();
    }
    let result = resolve(directory);
    cache.insert(directory.to_owned(), result.clone());
    result
}

/// Forget a profile's decoded backdrop so the next texture call picks up its new picture.
fn invalidate(directory: &Path) {
    TEXTURE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("the backdrop texture cache is sound")
        .remove(directory);
}

/// The profile's own picture wins over the bundled statue; a picture that is
/// absent or undecodable falls back to the bundled one.
fn resolve(directory: &Path) -> Result<image::Handle, String> {
    for (name, format) in USER_IMAGES {
        if let Ok(bytes) = std::fs::read(directory.join(name))
            && let Ok(picture) = ::image::load_from_memory_with_format(&bytes, format)
        {
            return Ok(handle(picture));
        }
    }
    let asset = include_bytes!("../../../public/ds-assets/filler-bg0.jpg");
    let picture = ::image::load_from_memory_with_format(asset, ::image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(handle(picture))
}

fn handle(picture: ::image::DynamicImage) -> image::Handle {
    let pixels = picture.into_rgba8();
    image::Handle::from_rgba(pixels.width(), pixels.height(), pixels.into_raw())
}

/// Whether the profile carries its own backdrop picture.
pub(super) fn has_custom(directory: &Path) -> bool {
    USER_IMAGES.iter().any(|(name, _)| directory.join(name).is_file())
}

/// Decode `bytes` and install them as the profile's custom backdrop picture.
/// A picture that does not decode is an error and leaves the profile untouched.
pub(super) fn install(directory: &Path, bytes: &[u8], ext: &str) -> Result<image::Handle, String> {
    let format = match ext {
        "png" => ::image::ImageFormat::Png,
        "jpg" | "jpeg" => ::image::ImageFormat::Jpeg,
        _ => return Err(format!(".{ext} is not a supported backdrop picture")),
    };
    let picture =
        ::image::load_from_memory_with_format(bytes, format).map_err(|e| e.to_string())?;
    let name = USER_IMAGES.iter().find(|(_, candidate)| *candidate == format).map(|(name, _)| *name).unwrap();
    // One custom picture at a time: the new file replaces the other kind's leftovers.
    for (other, _) in USER_IMAGES {
        if other != name {
            let _ = std::fs::remove_file(directory.join(other));
        }
    }
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    temp.write_all(bytes).map_err(|e| e.to_string())?;
    temp.persist(directory.join(name)).map_err(|e| e.to_string())?;
    invalidate(directory);
    Ok(handle(picture))
}

/// Delete the profile's custom backdrop picture so the bundled statue returns.
pub(super) fn remove_custom(directory: &Path) -> Result<(), String> {
    for (name, _) in USER_IMAGES {
        if let Err(error) = std::fs::remove_file(directory.join(name))
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.to_string());
        }
    }
    invalidate(directory);
    Ok(())
}

/// The saved blend of the backdrop behind the conversation, as the render uses it.
pub(super) fn opacity(directory: &Path) -> f32 {
    std::fs::read_to_string(directory.join("chat-backdrop-opacity"))
        .ok()
        .and_then(|value| value.trim().parse::<f32>().ok())
        .map(|value| value.clamp(0.0, 1.0))
        .unwrap_or(DEFAULT_OPACITY)
}

pub(super) fn save_opacity(directory: &Path, opacity: f32) -> Result<(), String> {
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    temp.write_all(opacity.clamp(0.0, 1.0).to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    temp.persist(directory.join("chat-backdrop-opacity"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn enabled(directory:&Path) -> bool {
    std::fs::read_to_string(directory.join("chat-backdrop")).ok().map(|s|s.trim()=="on")
        .unwrap_or_else(||mercury_engine::environment::var_os("MERCURY_BACKDROP").as_deref()==Some(std::ffi::OsStr::new("1")))
}
pub(super) fn save(directory:&Path,enabled:bool)->Result<(),String>{
    use std::io::Write;
    let mut temp=tempfile::NamedTempFile::new_in(directory).map_err(|e|e.to_string())?;
    temp.write_all(if enabled {b"on\n"} else {b"off\n"}).map_err(|e|e.to_string())?;
    temp.persist(directory.join("chat-backdrop")).map_err(|e|e.to_string())?;
    Ok(())
}

#[test]
fn saved_backdrop_beats_both_environment_aliases() {
    let old = mercury_engine::environment::legacy("MERCURY_BACKDROP").unwrap();
    if !super::interaction_tests::in_profile_with(&[(old, "0"), ("MERCURY_BACKDROP", "1")]) { return; }
    let root = tempfile::tempdir().unwrap();
    assert!(enabled(root.path()));
    save(root.path(), false).unwrap();
    assert!(!enabled(root.path()));
    save(root.path(), true).unwrap();
    assert!(enabled(root.path()));
}

/// A tiny encoded picture for the fixtures below; every pixel carries its spot.
#[cfg(test)]
fn picture(width: u32, height: u32, format: ::image::ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    ::image::RgbaImage::from_fn(width, height, |x, y| ::image::Rgba([x as u8, y as u8, 7, 255]))
        .write_to(&mut std::io::Cursor::new(&mut bytes), format)
        .unwrap();
    bytes
}

#[cfg(test)]
fn size_of(handle: &image::Handle) -> (u32, u32) {
    match handle {
        image::Handle::Rgba { width, height, .. } => (*width, *height),
        other => panic!("unexpected backdrop handle {other:?}"),
    }
}

#[test]
fn the_profile_picture_wins_until_it_is_absent_or_undecodable() {
    let root = tempfile::tempdir().unwrap();
    let bundled = resolve(root.path()).unwrap();
    let bundled_size = size_of(&bundled);
    assert_ne!(bundled_size, (3, 2), "the bundled statue is not a fixture-sized picture");

    std::fs::write(root.path().join("chat-backdrop.jpg"), picture(3, 2, ::image::ImageFormat::Jpeg)).unwrap();
    assert_eq!(size_of(&resolve(root.path()).unwrap()), (3, 2), "the profile's picture replaces the bundled one");

    // A picture that no longer decodes falls back to the bundled statue.
    std::fs::write(root.path().join("chat-backdrop.jpg"), b"not an image").unwrap();
    assert_eq!(size_of(&resolve(root.path()).unwrap()), bundled_size, "an undecodable picture falls back");

    // The PNG slot is honoured too, and a decodable JPG beats a present PNG.
    std::fs::write(root.path().join("chat-backdrop.jpg"), picture(5, 3, ::image::ImageFormat::Jpeg)).unwrap();
    std::fs::write(root.path().join("chat-backdrop.png"), picture(3, 2, ::image::ImageFormat::Png)).unwrap();
    assert_eq!(size_of(&resolve(root.path()).unwrap()), (5, 3), "the JPG is resolved first");
    std::fs::remove_file(root.path().join("chat-backdrop.jpg")).unwrap();
    assert_eq!(size_of(&resolve(root.path()).unwrap()), (3, 2), "the PNG takes over without the JPG");
}

#[test]
fn install_validates_the_picture_and_replaces_stale_files() {
    let root = tempfile::tempdir().unwrap();
    let installed = install(root.path(), &picture(5, 3, ::image::ImageFormat::Jpeg), "jpg").unwrap();
    assert_eq!(size_of(&installed), (5, 3));
    assert!(root.path().join("chat-backdrop.jpg").is_file());
    assert!(has_custom(root.path()), "the installed picture is the profile's custom one");

    // A PNG install removes the leftover JPG so exactly one custom picture remains.
    install(root.path(), &picture(3, 2, ::image::ImageFormat::Png), "png").unwrap();
    assert!(!root.path().join("chat-backdrop.jpg").exists(), "the stale JPG is gone");
    assert_eq!(size_of(&resolve(root.path()).unwrap()), (3, 2), "the PNG is now the picture");

    // An undecodable picture is refused without corrupting what the profile already has.
    let refused = install(root.path(), b"not an image", "jpg").unwrap_err();
    assert!(refused.contains("image"), "the refusal names the decode problem: {refused}");
    assert!(root.path().join("chat-backdrop.png").is_file(), "the old picture survived the refusal");
    assert_eq!(size_of(&resolve(root.path()).unwrap()), (3, 2));
    assert!(install(root.path(), b"irrelevant", "webp").is_err(), "unsupported kinds are refused");

    remove_custom(root.path()).unwrap();
    assert!(!has_custom(root.path()), "removing clears both slots");
    for name in ["chat-backdrop.jpg", "chat-backdrop.png"] {
        assert!(!root.path().join(name).exists(), "{name} is gone");
    }
    assert!(remove_custom(root.path()).is_ok(), "removing without a picture is not an error");
}

#[test]
fn the_blend_persists_and_stays_a_usable_opacity() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(opacity(root.path()), DEFAULT_OPACITY, "a fresh profile keeps the stock blend");
    save_opacity(root.path(), 0.4).unwrap();
    assert_eq!(opacity(root.path()), 0.4, "the saved blend survives a restart");
    save_opacity(root.path(), 7.0).unwrap();
    assert_eq!(opacity(root.path()), 1.0, "an over-large blend is clamped to full");
    save_opacity(root.path(), -1.0).unwrap();
    assert_eq!(opacity(root.path()), 0.0, "a negative blend is clamped to none");
    std::fs::write(root.path().join("chat-backdrop-opacity"), "garbage").unwrap();
    assert_eq!(opacity(root.path()), DEFAULT_OPACITY, "an unreadable blend falls back to the stock one");
}

#[test]
fn the_texture_cache_reuses_one_decode_and_refreshes_after_a_change() {
    // The only test that touches `texture`: the cache is process-wide state.
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let first = texture(root.path()).unwrap();
    let again = texture(root.path()).unwrap();
    assert_eq!(first.id(), again.id(), "the decoded backdrop is reused between renders");

    install(root.path(), &picture(3, 2, ::image::ImageFormat::Jpeg), "jpg").unwrap();
    let custom = texture(root.path()).unwrap();
    assert_eq!(size_of(&custom), (3, 2), "the installed picture replaces the cached bundled one");

    let foreign = texture(other.path()).unwrap();
    assert_ne!(size_of(&foreign), (3, 2), "another profile's cache entry is not reused");

    remove_custom(root.path()).unwrap();
    let bundled_again = texture(root.path()).unwrap();
    assert_eq!(size_of(&bundled_again), size_of(&first), "removing the picture brings the bundled statue back");
}

#[test]
fn the_desktop_starts_with_the_saved_backdrop_preferences() {
    if !super::interaction_tests::in_isolated_profile() { return; }
    let profile = PathBuf::from(std::env::var_os("MERCURY_DATA_DIR").unwrap());
    let (app, _) = super::Mercury::new();
    assert!(!app.backdrop, "a fresh profile has no backdrop");
    assert_eq!(app.backdrop_opacity, DEFAULT_OPACITY);
    assert!(!app.backdrop_custom);
    drop(app);

    std::fs::write(profile.join("chat-backdrop"), "on\n").unwrap();
    std::fs::write(profile.join("chat-backdrop-opacity"), "0.4\n").unwrap();
    std::fs::write(profile.join("chat-backdrop.jpg"), picture(3, 2, ::image::ImageFormat::Jpeg)).unwrap();
    let (app, _) = super::Mercury::new();
    assert!(app.backdrop, "the saved switch is on");
    assert_eq!(app.backdrop_opacity, 0.4, "the saved blend is loaded");
    assert!(app.backdrop_custom, "the saved picture is detected");
}

#[tokio::test]
async fn load_backdrop_decodes_the_profile_picture_into_the_chat() {
    if !super::interaction_tests::in_isolated_profile() { return; }
    let profile = PathBuf::from(std::env::var_os("MERCURY_DATA_DIR").unwrap());
    use iced::futures::StreamExt;
    let bundled = super::Mercury::load_backdrop();
    let messages: Vec<_> = iced_runtime::task::into_stream(bundled).unwrap().collect().await;
    let [iced_runtime::Action::Output(super::Message::BackdropLoaded(Ok(handle)))] = messages[..] else {
        panic!("loading the backdrop produced {messages:?}");
    };
    assert_ne!(size_of(&handle), (3, 2), "an empty profile decodes the bundled statue");

    std::fs::write(profile.join("chat-backdrop.jpg"), picture(3, 2, ::image::ImageFormat::Jpeg)).unwrap();
    let refreshed = super::Mercury::load_backdrop();
    let messages: Vec<_> = iced_runtime::task::into_stream(refreshed).unwrap().collect().await;
    let [iced_runtime::Action::Output(super::Message::BackdropLoaded(Ok(handle)))] = messages[..] else {
        panic!("refreshing the backdrop produced {messages:?}");
    };
    assert_eq!(size_of(&handle), (3, 2), "the profile's picture is what the chat renders");
}
