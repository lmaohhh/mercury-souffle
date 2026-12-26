//! Exercise desktop startup and task delivery against an isolated backdrop profile.
use super::{DEFAULT_OPACITY, picture, size_of};
use crate::{Mercury, Message};
use iced::futures::StreamExt;
use std::path::PathBuf;

#[test]
fn the_desktop_starts_with_the_saved_backdrop_preferences() {
    if !crate::interaction_tests::in_isolated_profile() { return; }
    let profile = PathBuf::from(std::env::var_os("MERCURY_DATA_DIR").unwrap());
    let (app, _) = Mercury::new();
    assert!(!app.backdrop, "a fresh profile has no backdrop");
    assert_eq!(app.backdrop_opacity, DEFAULT_OPACITY);
    assert!(!app.backdrop_custom);
    drop(app);

    std::fs::write(profile.join("chat-backdrop"), "on\n").unwrap();
    std::fs::write(profile.join("chat-backdrop-opacity"), "0.4\n").unwrap();
    std::fs::write(profile.join("chat-backdrop.jpg"), picture(3, 2, ::image::ImageFormat::Jpeg)).unwrap();
    let (app, _) = Mercury::new();
    assert!(app.backdrop, "the saved switch is on");
    assert_eq!(app.backdrop_opacity, 0.4, "the saved blend is loaded");
    assert!(app.backdrop_custom, "the saved picture is detected");
}

#[tokio::test]
async fn load_backdrop_decodes_the_profile_picture_into_the_chat() {
    if !crate::interaction_tests::in_isolated_profile() { return; }
    let profile = PathBuf::from(std::env::var_os("MERCURY_DATA_DIR").unwrap());
    let bundled = Mercury::load_backdrop();
    let messages: Vec<_> = iced_runtime::task::into_stream(bundled).unwrap().collect().await;
    let [iced_runtime::Action::Output(Message::BackdropLoaded(Ok(handle)))] = &messages[..] else {
        panic!("loading the backdrop produced {messages:?}");
    };
    assert_ne!(size_of(handle), (3, 2), "an empty profile decodes the bundled statue");

    std::fs::write(profile.join("chat-backdrop.jpg"), picture(3, 2, ::image::ImageFormat::Jpeg)).unwrap();
    let refreshed = Mercury::load_backdrop();
    let messages: Vec<_> = iced_runtime::task::into_stream(refreshed).unwrap().collect().await;
    let [iced_runtime::Action::Output(Message::BackdropLoaded(Ok(handle)))] = &messages[..] else {
        panic!("refreshing the backdrop produced {messages:?}");
    };
    assert_eq!(size_of(handle), (3, 2), "the profile's picture is what the chat renders");
}
