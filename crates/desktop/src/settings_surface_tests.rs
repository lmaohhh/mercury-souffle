//! The settings surface's place in each shell: a card over the chat in the classic shell, so its
//! close button sits inside the window, clear of the frame's own close button, and a page in the
//! portal. Either way it is drawn once, and nothing floats over the plain chat.
use super::*;
use crate::interaction_tests::{element_texts, isolated_ui_test};

/// Settings and Import ride the same surface in both shells (ui.rs#view).
#[test]
fn settings_is_a_page_in_the_portal_and_a_card_over_the_chat_in_the_classic_shell() {
    isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        for (artwork, floating) in [(Some(shell_art::Artwork::Ascend), None), (None, Some("Provider".to_owned()))] {
            app.artwork = artwork;
            app.screen = Screen::Chat;
            let texts = element_texts(app.view());
            assert!(!texts.iter().any(|text| text == "About Mercury"), "no card floats over the chat (portal: {})", artwork.is_some());
            assert_eq!(app.floating_surface(), None, "portal: {}", artwork.is_some());
            let without = texts.iter().filter(|text| *text == "Keyboard Shortcuts").count();
            app.screen = Screen::Provider;
            app.settings_view = settings::View::Shortcuts;
            let texts = element_texts(app.view());
            // The nav row and the page title are drawn once each, by the one settings surface.
            assert_eq!(texts.iter().filter(|text| *text == "Keyboard Shortcuts").count(), without + 2, "portal: {}", artwork.is_some());
            assert_eq!(app.floating_surface(), floating, "portal: {}", artwork.is_some());
        }
    });
}
