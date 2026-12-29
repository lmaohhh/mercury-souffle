use super::*;

#[test]
fn backdrop_blend_accepts_a_fraction_and_saves_it_on_release() {
    use iced_core::{Event, clipboard, mouse, renderer::Headless};
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let dir = PathBuf::from(std::env::var_os("MERCURY_DATA_DIR").unwrap());
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(UI_FONT, 16.into(), None),
        ).unwrap();
        let mut ui = iced_runtime::UserInterface::build(
            backdrop_blend(app.backdrop_opacity), iced::Size::new(180.0, 24.0),
            iced_runtime::user_interface::Cache::new(), &mut renderer,
        );
        let mut messages = Vec::new();
        let at = mouse::Cursor::Available(iced::Point::new(72.0, 8.0));
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let _ = ui.update(&[press], at, &mut renderer, &mut clipboard::Null, &mut messages);
        assert_eq!(messages.len(), 1, "one live adjustment");
        let _ = app.update(messages.pop().unwrap());
        assert!((app.backdrop_opacity - 0.4).abs() < 0.001, "the slider is not an on/off switch");
        assert!(!dir.join("chat-backdrop-opacity").exists());

        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let _ = ui.update(&[release], at, &mut renderer, &mut clipboard::Null, &mut messages);
        assert_eq!(messages.len(), 1, "one commit on release");
        let _ = app.update(messages.pop().unwrap());
        assert!((crate::backdrop::opacity(&dir) - 0.4).abs() < 0.001);
    });
}

fn rgb(value: u32) -> Color {
    Color::from_rgb8((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

#[test]
fn appearance_marks_only_the_selected_accent_and_background_swatch() {
    crate::interaction_tests::isolated_ui_test(|| {
        use crate::shell_art::{Accent, Ground};
        let (mut app, _) = Mercury::new();
        let _ = app.update(Message::PortalAccent(Accent::Green));
        let _ = app.update(Message::PortalBackground(Ground::Espresso));
        let palette = ui::palette(app.dark);

        for choice in [Accent::Green, Accent::Blue] {
            let style = preset_swatch_style(choice.fill(), choice, crate::shell_art::accent(), palette);
            let expected = if choice == Accent::Green { palette.foreground } else { palette.ink(0.18) };
            assert_eq!(style.border.color, expected, "accent swatch {choice:?}");
        }
        for choice in [Ground::Espresso, Ground::Slate] {
            let fill = choice.colors(app.dark).base;
            let style = preset_swatch_style(fill, choice, crate::shell_art::chosen_ground(), palette);
            let expected = if choice == Ground::Espresso { palette.foreground } else { palette.ink(0.18) };
            assert_eq!(style.border.color, expected, "background swatch {choice:?}");
        }
    });
}

#[test]
fn single_palette_themes_have_the_stock_light_preview() {
    // Expected bytes from stock 0284ce17 `synthLightColors`, including its
    // rounding, rather than the dark foreground on a white native surface.
    for (skin, sidebar, secondary, muted, accent, border) in [
        (
            Skin::Midnight,
            0xf4f4f9,
            0xf3f2fd,
            0x706e83,
            0x8b80e8,
            0xdeddee,
        ),
        (
            Skin::Ember,
            0xf8f3ef,
            0xfbf1e8,
            0x7d6c62,
            0xd97316,
            0xe9dbd1,
        ),
        (Skin::Mono, 0xf5f5f5, 0xf5f5f5, 0x737377, 0x9a9a9a, 0xe1e1e3),
        (
            Skin::Cyberpunk,
            0xeefaf1,
            0xe6ffec,
            0x5a8368,
            0x00ff41,
            0xcbefd7,
        ),
        (
            Skin::Slate,
            0xf2f6fa,
            0xeef6ff,
            0x687487,
            0x58a6ff,
            0xd7e2f1,
        ),
    ] {
        let preview = palette_for(skin, false);
        assert_eq!(preview.background, Color::WHITE, "{skin:?} background");
        assert_eq!(preview.foreground, rgb(0x161616), "{skin:?} text");
        assert_eq!(preview.card, Color::WHITE, "{skin:?} card");
        assert_eq!(preview.sidebar, rgb(sidebar), "{skin:?} sidebar");
        assert_eq!(preview.secondary, rgb(secondary), "{skin:?} secondary");
        assert_eq!(preview.muted, rgb(muted), "{skin:?} muted text");
        assert_eq!(preview.accent, rgb(accent), "{skin:?} accent");
        assert_eq!(preview.border, rgb(border), "{skin:?} border");
    }
}

#[test]
fn existing_light_and_dark_palettes_are_preserved() {
    for (skin, light_background, light_foreground, dark_background, dark_foreground) in [
        (Skin::Nous, 0xffffff, 0x1f2328, 0x0d1117, 0xe6edf3),
        (Skin::Github, 0xffffff, 0x1f2328, 0x0d1117, 0xe6edf3),
        (Skin::Catppuccin, 0xeff1f5, 0x4c4f69, 0x1e1e2e, 0xcdd6f4),
        (Skin::Everforest, 0xfdf6e3, 0x5c6a72, 0x2d353b, 0xd3c6aa),
        (Skin::Solarized, 0xfdf6e3, 0x1f1f1f, 0x002b36, 0x839496),
        (Skin::NousAlt, 0xf8faff, 0x17171a, 0x0d2f86, 0xffe6cb),
    ] {
        let light = palette_for(skin, false);
        assert_eq!(
            light.background,
            rgb(light_background),
            "{skin:?} light background"
        );
        assert_eq!(
            light.foreground,
            rgb(light_foreground),
            "{skin:?} light text"
        );
        let dark = palette_for(skin, true);
        assert_eq!(
            dark.background,
            rgb(dark_background),
            "{skin:?} dark background"
        );
        assert_eq!(dark.foreground, rgb(dark_foreground), "{skin:?} dark text");
    }
    for (skin, background, foreground) in [
        (Skin::Midnight, 0x08081c, 0xddd6ff),
        (Skin::Ember, 0x160800, 0xffd8b0),
        (Skin::Mono, 0x0e0e0e, 0xeaeaea),
        (Skin::Cyberpunk, 0x000a00, 0x00ff41),
        (Skin::Slate, 0x0d1117, 0xc9d1d9),
    ] {
        let dark = palette_for(skin, true);
        assert_eq!(dark.background, rgb(background), "{skin:?} dark background");
        assert_eq!(dark.foreground, rgb(foreground), "{skin:?} dark text");
    }
}

#[test]
fn saved_theme_modes_and_system_changes_repaint_the_selected_brightness() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _boot) = Mercury::new();
        let _ = app.update(Message::PortalLayout { classic: false });
        let root = app.library.as_ref().unwrap().root().to_path_buf();
        for skin in Skin::ALL {
            let _ = app.update(Message::Appearance(Action::Skin(skin)));
            for (mode, expected) in [
                (Mode::Light, [false, false, false]),
                (Mode::Dark, [true, true, true]),
                (Mode::System, [false, true, false]),
            ] {
                let _ = app.update(Message::Appearance(Action::Mode(mode)));
                // Cold startup loads the same saved state before the OS theme arrives.
                app.appearance = State::load(&root);
                assert_eq!(app.appearance.preferences.skin, skin);
                assert_eq!(app.appearance.preferences.mode, mode);
                for (system, dark) in [
                    iced::theme::Mode::Light,
                    iced::theme::Mode::Dark,
                    iced::theme::Mode::Light,
                ]
                .into_iter()
                .zip(expected)
                {
                    let _ = app.update(Message::SystemTheme(system));
                    assert_eq!(app.dark, dark, "{skin:?} / {mode:?} / {system:?}");
                    let rendered = ui::palette(app.dark);
                    assert_eq!(
                        rendered.background,
                        if dark {
                            crate::shell_art::roles::NAVY_STAGE
                        } else {
                            rgb(0xfafafa)
                        },
                        "{skin:?} / {mode:?} surface",
                    );
                    assert_eq!(
                        rendered.foreground,
                        palette_for(skin, dark).foreground,
                        "{skin:?} / {mode:?} preview and text agree",
                    );
                }
            }
        }
    });
}

#[test]
fn appearance_switches_between_the_current_and_classic_layouts() {
    crate::interaction_tests::isolated_ui_test(|| {
        let (mut app, _) = Mercury::new();
        let _ = app.update(Message::PortalLayout { classic: false });
        assert!(app.artwork.is_some(), "this fixture explicitly uses Current");
        let texts = |element| crate::interaction_tests::element_texts(element);
        assert!(texts(super::view(&app)).iter().any(|line| line == "Classic"), "Appearance offers the layouts");
        assert!(!texts(super::make_it_yours(&app)).iter().any(|line| line == "Classic"), "onboarding keeps its own panel");
        let _ = app.update(Message::PortalLayout { classic: true });
        assert_eq!(app.artwork, None, "the classic layout draws no artwork");
        let (reopened, _) = Mercury::new();
        assert_eq!(reopened.artwork, None, "the classic layout is remembered");

        let _ = app.update(Message::PortalArtwork(crate::shell_art::Artwork::Ascend));
        assert_eq!(app.artwork, Some(crate::shell_art::Artwork::Ascend), "an artwork returns to the current layout");
        let (reopened, _) = Mercury::new();
        assert!(reopened.artwork.is_some());

        let _ = app.update(Message::PortalLayout { classic: true });
        let _ = app.update(Message::PortalLayout { classic: false });
        assert_eq!(app.artwork, Some(crate::shell_art::Artwork::Ascend), "the chosen artwork comes back");
    });
}

#[test]
fn only_the_showing_layout_is_tinted() {
    let theme = iced::Theme::Light;
    let active = iced::widget::button::Status::Active;
    let tinted = super::layout_style(true)(&theme, active).background;
    assert_eq!(tinted, Some(Color { a: 0.1, ..theme.palette().primary }.into()));
    assert_eq!(super::layout_style(false)(&theme, active).background, iced::widget::button::text(&theme, active).background);
    // Only the button for the layout showing is tinted.
    assert!(super::layout_showing(false, false) && super::layout_showing(true, true));
    assert!(!super::layout_showing(true, false) && !super::layout_showing(false, true));
}

#[test]
fn text_outside_the_bundled_fonts_falls_back_to_system_fonts() {
    // Mona Sans has no CJK, Cyrillic or Arabic glyphs. Basic shaping never looks past the chosen
    // font, so such text would render as empty boxes. The default must choose per string: cheap
    // shaping for ASCII, shaping with font fallback for anything else.
    assert_eq!(iced::widget::text::Shaping::default(), iced::widget::text::Shaping::Auto);
}

#[test]
fn language_choices_keep_their_own_names_and_localize_system_default() {
    for (language, system, mode) in [
        (Language::English, "System default", "System"),
        (Language::Simplified, "系统默认", "跟随系统"),
        (Language::Traditional, "系統預設", "跟隨系統"),
    ] {
        i18n::activate(Some(language));
        assert_eq!(InterfaceLanguage(None).to_string(), system);
        assert_eq!(Mode::System.to_string(), mode);
        assert_eq!(InterfaceLanguage(Some(Language::English)).to_string(), "English");
        assert_eq!(InterfaceLanguage(Some(Language::Simplified)).to_string(), "简体中文");
        assert_eq!(InterfaceLanguage(Some(Language::Traditional)).to_string(), "繁體中文");
    }
}

#[test]
fn regional_fonts_follow_the_ui_language_unless_the_user_chose_a_font() {
    crate::interaction_tests::isolated_ui_test(|| {
        use iced::advanced::graphics::text::font_system;
        // Give the isolated font database both family names even on CI without CJK fonts.
        // Actual glyph coverage is checked separately with installed fonts.
        {
            let mut system = font_system().write().unwrap();
            let db = system.raw().db_mut();
            db.load_font_data(UI_FONT_FILES[0].to_vec());
            let face = db.faces().next().unwrap().clone();
            for name in ["Microsoft YaHei UI", "Microsoft JhengHei UI"] {
                let mut alias = face.clone();
                alias.families[0].0 = name.to_owned();
                db.push_face_info(alias);
            }
        }
        let mut state = State::default();
        for (language, expected) in [
            (Language::Simplified, Font::with_name("Microsoft YaHei UI")),
            (Language::Traditional, Font::with_name("Microsoft JhengHei UI")),
            (Language::English, UI_FONT),
        ] {
            state.preferences.language = InterfaceLanguage(Some(language));
            state.preferences.font_family.clear();
            state.activate();
            assert_eq!(font(), expected);
            state.preferences.font_family = "monospace".into();
            state.activate();
            assert_eq!(font(), Font::MONOSPACE);
        }
    });
}

#[test]
fn installed_chinese_ui_fonts_shape_both_scripts_without_missing_glyphs() {
    use crate::i18n::Language;
    use iced::advanced::graphics::text::{cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping}, font_system};

    assert_eq!(chinese_font(Language::English), None);
    for (language, sample) in [(Language::Simplified, "简体中文，设置。"), (Language::Traditional, "繁體中文，設定。")] {
        // CI hosts without an installed regional font still use Iced's regular fallback.
        let Some(font) = chinese_font(language) else { continue };
        let iced::font::Family::Name(name) = font.family else { panic!("expected a named family") };
        let mut system = font_system().write().unwrap();
        let fonts = system.raw();
        let mut buffer = Buffer::new(fonts, Metrics::new(14., 20.));
        buffer.set_text(fonts, sample, &Attrs::new().family(Family::Name(name)), Shaping::Advanced, None);
        buffer.shape_until_scroll(fonts, false);
        let glyphs: Vec<_> = buffer.layout_runs().flat_map(|run| run.glyphs).collect();
        assert!(!glyphs.is_empty() && glyphs.iter().all(|glyph| glyph.glyph_id != 0), "{name}: {sample}");
    }
}

#[test]
fn reading_defaults_are_runtime_only_and_restore_the_previous_appearance() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("appearance-preferences.json");
        let old = r#"{"skin":"catppuccin","font_family":"Lexend","terminal_font_family":"Menlo","chat_scale":125,"ui_scale":150}"#;
        std::fs::write(&path, old).unwrap();
        let mut state = State::load(dir.path());
        assert_eq!(state.preferences.neutral, None);
        assert_eq!(state.preferences.serif, None);
        assert_eq!(reply_font(), Font::with_name("Lexend"));
        let original = palette(true);
        state.set_reading(true);
        assert_eq!(palette(false).background, rgb(0xfaf9f5));
        assert_eq!(palette(false).sidebar, rgb(0xf5f4ed));
        assert_eq!(palette(true).background, rgb(0x262624));
        assert_eq!(palette(true).sidebar, rgb(0x1f1e1d));
        assert_ne!(reply_font(), font());
        assert_eq!(font(), Font::with_name("Lexend"));
        assert_eq!(terminal_font(), Font::with_name("Menlo"));
        assert_eq!(chat_size(16.0), 20.0);
        assert_eq!(state.preferences.ui_scale, 150);
        state.set_reading(false);
        assert_eq!(reply_font(), font());
        assert_eq!(palette(true).background, original.background);
        assert_eq!(palette(true).foreground, rgb(0xcdd6f4));
        assert_eq!(palette(true).accent, original.accent);
        state.flush(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), old);
    });
}

#[test]
fn reading_palette_and_serif_overrides_are_independent_and_persist() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut state = State::load(root);
        let _ = state.update(Action::Neutral(Some(true)), root).unwrap();
        let _ = state.update(Action::Serif(Some(false)), root).unwrap();
        state = State::load(root);
        for reading in [false, true] {
            state.set_reading(reading);
            assert_eq!(palette(true).background, rgb(0x262624));
            assert_eq!(reply_font(), font());
        }
        // Choosing a theme must have an immediate effect, even in Reading.
        let _ = state.update(Action::Skin(Skin::Catppuccin), root).unwrap();
        let _ = state.update(Action::Serif(Some(true)), root).unwrap();
        state = State::load(root);
        assert_ne!(reply_font(), font());
        assert_eq!(palette(true).background, crate::shell_art::roles::NAVY_STAGE);
        state.set_reading(true);
        assert_eq!(palette(true).background, rgb(0x1e1e2e));
        assert_eq!(palette(false).background, rgb(0xeff1f5));
        assert_ne!(reply_font(), font());
        assert!(state.update(Action::Neutral(None), &root.join("absent")).is_err());
        assert_eq!(palette(true).background, rgb(0x1e1e2e), "failed change rolled back");
        let _ = state.update(Action::Neutral(None), root).unwrap();
        let _ = state.update(Action::Serif(None), root).unwrap();
        assert_eq!(palette(true).background, rgb(0x262624));
        state.set_reading(false);
        assert_eq!(reply_font(), font());
        assert_eq!(state.preferences.skin, Skin::Catppuccin);
    });
}

#[test]
fn reading_rotation_respects_fixed_custom_disabled_and_language_preferences() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut state = State::load(root);
        state.set_reading(true);
        let _ = state
            .update(Action::GreetingMode(GreetingMode::Fixed), root)
            .unwrap();
        let _ = state
            .update(Action::GreetingName("Lin".into()), root)
            .unwrap();
        state.prepare_greeting(root, false);
        assert_eq!(state.reading_greeting().as_deref(), Some("Hello, Lin"));
        let _ = state
            .update(
                Action::Language(InterfaceLanguage(Some(Language::Traditional))),
                root,
            )
            .unwrap();
        state.prepare_greeting(root, false);
        assert_eq!(state.reading_greeting().as_deref(), Some("你好，Lin"));
        let _ = state
            .update(Action::GreetingMode(GreetingMode::Custom), root)
            .unwrap();
        let action = Action::GreetingPool("Private {name} | Welcome | Welcome".into());
        assert!(!format!("{action:?}").contains("Private"));
        let _ = state.update(action, root).unwrap();
        state.flush(root).unwrap();
        state.prepare_greeting(root, false);
        let first = state.reading_greeting().unwrap();
        assert!(matches!(first.as_str(), "Private Lin" | "Welcome"));
        state = State::load(root);
        state.set_reading(true);
        state.prepare_greeting(root, false);
        let second = state.reading_greeting().unwrap();
        assert!(matches!(second.as_str(), "Private Lin" | "Welcome"));
        assert_ne!(first, second);
        let _ = state.update(Action::ShowGreeting(false), root).unwrap();
        assert_eq!(state.reading_greeting(), None);
        let _ = state.update(Action::ShowGreeting(true), root).unwrap();
        let _ = state
            .update(Action::GreetingName(String::new()), root)
            .unwrap();
        state.prepare_greeting(root, true);
        assert_eq!(state.reading_greeting().as_deref(), Some("Welcome"));
        let _ = state
            .update(Action::GreetingPool("  |   ".into()), root)
            .unwrap();
        state.prepare_greeting(root, true);
        assert_eq!(state.reading_greeting().as_deref(), Some("你好"));
    });
}

#[test]
fn reading_greeting_is_optional_local_and_preserves_the_name_while_disabled() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut state = State::load(root);
        assert_eq!(state.preferences.greeting().as_deref(), Some("Hello"));
        let action = Action::GreetingName("  Lin 林  ".into());
        assert!(!format!("{action:?}").contains("Lin"));
        let _ = state.update(action, root).unwrap();
        assert_eq!(state.preferences.greeting().as_deref(), Some("Hello, Lin 林"));
        state.flush(root).unwrap();
        state = State::load(root);
        let _ = state.update(Action::ShowGreeting(false), root).unwrap();
        state = State::load(root);
        assert_eq!(state.preferences.greeting(), None);
        let _ = state.update(Action::ShowGreeting(true), root).unwrap();
        assert_eq!(state.preferences.greeting().as_deref(), Some("Hello, Lin 林"));
        let _ = state.update(Action::GreetingName("   ".into()), root).unwrap();
        assert_eq!(state.preferences.greeting().as_deref(), Some("Hello"));
    });
}

#[test]
fn reading_layout_button_enters_reading_and_preserves_both_original_routes() {
    use crate::interaction_tests::{click_label, element_texts};
    isolated(|| {
        let (mut app, _) = Mercury::new();
        let _ = app.update(Message::PortalLayout { classic: false });
        assert!(!app.reading);
        assert!(!element_texts(make_it_yours(&app)).iter().any(|s| s == "Reading"));
        let mut messages = click_label(view(&app), "Reading");
        assert!(matches!(messages.as_slice(), [Message::Reading(crate::ReadingAction::Layout)]));
        let _ = app.update(messages.pop().unwrap());
        assert!(app.reading && app.artwork.is_none());
        assert_eq!(ui::palette(true).background, rgb(0x262624));
        let (mut reopened, _) = Mercury::new();
        assert!(reopened.reading && reopened.artwork.is_none());
        assert_ne!(reply_font(), font());
        for (label, expected) in [("Classic", true), ("Current", false)] {
            let mut messages = click_label(view(&reopened), label);
            assert!(matches!(messages.as_slice(), [Message::PortalLayout { classic }] if *classic == expected));
            let _ = reopened.update(messages.pop().unwrap());
            assert!(!reopened.reading);
            assert_eq!(reopened.artwork.is_none(), expected);
            assert_eq!(reply_font(), font());
        }
    });
}

#[test]
fn reading_style_choices_route_to_their_own_preferences_in_every_layout() {
    use crate::interaction_tests::click_label;
    isolated(|| {
        for (label, expected) in [("Layout default", None), ("On", Some(true)), ("Off", Some(false))] {
            let neutral = click_label(style_picker(None, Action::Neutral), label);
            assert!(matches!(neutral.as_slice(), [Message::Appearance(Action::Neutral(value))] if *value == expected));
            let serif = click_label(style_picker(None, Action::Serif), label);
            assert!(matches!(serif.as_slice(), [Message::Appearance(Action::Serif(value))] if *value == expected));
        }
    });
}

#[test]
fn reading_controls_persist_and_restore_without_resetting_other_preferences() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("appearance-preferences.json");
        std::fs::write(&path, r#"{"mode":"dark"}"#).unwrap();
        let mut state = State::load(root);
        assert_eq!(state.preferences.controls, Controls::default());
        assert!(!state.customize);
        let _ = state.update(Action::ToggleCustomize, root).unwrap();
        assert!(state.customize);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"mode":"dark"}"#);
        let hide = Action::Place(Control::Projects, Placement::Hidden);
        let _ = state.update(hide, root).unwrap();
        state = State::load(root);
        assert!(!state.customize, "disclosure is not a preference");
        for reading in [true, false] {
            assert_eq!(state.preferences.controls.placement(Control::Projects, reading), Placement::Hidden);
        }
        assert!(state.update(Action::RestoreControls, &root.join("absent")).is_err());
        assert_eq!(state.preferences.controls.placement(Control::Projects, true), Placement::Hidden);
        let _ = state.update(Action::RestoreControls, root).unwrap();
        let restored = State::load(root).preferences;
        assert_eq!(restored.controls, Controls::default());
        assert_eq!(restored.controls.placement(Control::Projects, true), Placement::Visible);
        assert_eq!(restored.mode, Mode::Dark);
    });
}

#[test]
fn reading_customize_interface_exposes_all_controls_and_recovers_hidden_shortcuts() {
    use crate::interaction_tests::{click_label, element_texts};
    isolated(|| {
        let (mut app, _) = Mercury::new();
        assert!(!element_texts(view(&app)).iter().any(|s| s == "Restore defaults"));
        let mut toggle = click_label(view(&app), "Customize interface");
        assert!(matches!(toggle.as_slice(), [Message::Appearance(Action::ToggleCustomize)]));
        let _ = app.update(toggle.pop().unwrap());
        let labels = element_texts(customize_interface(&app));
        for control in Control::ALL.iter().copied() {
            assert!(labels.iter().any(|s| s == control.label()), "{control:?}");
        }
        let first = Control::ALL[0];
        for (label, choice) in [("More", Placement::More), ("Hidden", Placement::Hidden)] {
            let mut messages = click_label(view(&app), label);
            assert!(matches!(messages.as_slice(), [Message::Appearance(Action::Place(c, p))] if *c == first && *p == choice));
            let _ = app.update(messages.pop().unwrap());
            assert_eq!(app.appearance.preferences.controls.placement(first, app.reading), choice);
        }
        let mut restore = click_label(view(&app), "Restore defaults");
        assert!(matches!(restore.as_slice(), [Message::Appearance(Action::RestoreControls)]));
        let _ = app.update(restore.pop().unwrap());
        assert_eq!(app.appearance.preferences.controls, Controls::default());
        let _ = app.update(Message::Appearance(Action::ToggleCustomize));
        assert!(!app.appearance.customize);
    });
}

#[test]
fn reading_name_edits_are_bounded_single_line_and_ignore_stale_saves() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut state = State::load(root);
        let via_name = |s: &str| Action::GreetingName(s.to_owned());
        let _ = state.update(via_name("not final"), root).unwrap();
        let stale = state.revision;
        let _ = state.update(via_name("林\r\n👩‍💻\u{2028}✦"), root).unwrap();
        let _ = state.update(Action::Persist(stale), root).unwrap();
        assert!(!root.join("appearance-preferences.json").exists());
        let _ = state.update(Action::Persist(state.revision), root).unwrap();
        assert_eq!(State::load(root).preferences.greeting_name, "林👩‍💻✦");
        assert_eq!(greeting_name(&"林".repeat(50)), "林".repeat(48));
        // One grapheme can be arbitrarily long. Don't split it or save the tail.
        assert_eq!(greeting_name(&format!("Ada X{}!", "\u{0301}".repeat(200))), "Ada ");
    });
}

#[test]
fn reading_prefers_installed_regional_serifs_without_changing_custom_fonts() {
    use iced::advanced::graphics::text::font_system;
    isolated(|| {
        // Alias the same face under known family names so CI needs no system fonts.
        {
            let mut system = font_system().write().unwrap();
            let db = system.raw().db_mut();
            db.load_font_data(UI_FONT_FILES[0].to_vec());
            let face = db.faces().next().unwrap().clone();
            for name in ["Georgia", "Songti SC", "Songti TC"] {
                let mut alias = face.clone();
                alias.families[0].0 = name.to_owned();
                db.push_face_info(alias);
            }
        }
        let mut state = State::default();
        state.preferences.font_family = "Lexend".into();
        state.preferences.terminal_font_family = "Menlo".into();
        for (language, family) in [
            (Language::English, "Georgia"),
            (Language::Simplified, "Songti SC"),
            (Language::Traditional, "Songti TC"),
        ] {
            state.preferences.language = InterfaceLanguage(Some(language));
            state.set_reading(true);
            assert_eq!(reply_font(), Font::with_name(family));
            assert_eq!(font(), Font::with_name("Lexend"));
            assert_eq!(terminal_font(), Font::with_name("Menlo"));
            state.set_reading(false);
            assert_eq!(reply_font(), Font::with_name("Lexend"));
        }
    });
}

#[test]
fn reading_font_edits_remain_debounced_and_keep_invalid_scales_out() {
    isolated(|| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut state = State::load(root);
        state.set_reading(true);
        let _ = state.update(Action::FontFamily("Lexend".into()), root).unwrap();
        let _ = state.update(Action::TerminalFont("Menlo".into()), root).unwrap();
        assert_eq!(font(), Font::with_name("Lexend"));
        assert_eq!(terminal_font(), Font::with_name("Menlo"));
        let pending = state.revision;
        let _ = state.update(Action::FontFamily("a".repeat(257)), root).unwrap();
        assert_eq!(state.revision, pending);
        assert!(!root.join("appearance-preferences.json").exists());
        let _ = state.update(Action::ChatScale(125), root).unwrap();
        let _ = state.update(Action::ChatScale(0), root).unwrap();
        let _ = state.update(Action::UiScale(175), root).unwrap();
        let _ = state.update(Action::UiScale(900), root).unwrap();
        let saved = State::load(root).preferences;
        assert_eq!(saved.font_family, "Lexend");
        assert_eq!(saved.terminal_font_family, "Menlo");
        assert_eq!(saved.chat_scale, 125);
        assert_eq!(saved.ui_scale, 175);
    });
}
