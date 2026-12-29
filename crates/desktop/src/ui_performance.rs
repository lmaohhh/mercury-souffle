//! Comparison of the native view/layout/draw path for composer edits.
use super::*;
use iced_core::renderer::Headless;
use std::time::{Duration, Instant};

const ISOLATED_HOME: &str = "HERMES_HOME";

#[tokio::test]
async fn composer_frame_timings() {
    if !crate::interaction_tests::in_isolated_profile() {
        return;
    }
    let dir=std::env::var_os("MERCURY_DATA_DIR").map(PathBuf::from).expect("Set MERCURY_DATA_DIR to an empty temporary directory");
    assert!(dir.is_absolute() && dir.is_dir() && dir.read_dir().unwrap().next().is_none());
    assert!(std::env::var_os(ISOLATED_HOME).is_some(),"Set HERMES_HOME to an isolated empty path");
    let (mut app,_)=Mercury::new();
    let _ = app.update(Message::PortalLayout { classic: false });
    let mut renderer=<iced::Renderer as Headless>::new(iced::Font::DEFAULT,16.into(),None).await.unwrap();
    let mut cache=iced_runtime::user_interface::Cache::new();
    let mut layouts=Vec::new(); let mut frames=Vec::new();
    let theme=ui::theme_for(false);
    for i in 0..11 {
        let started=Instant::now();
        let _=app.update(Message::Edit(text_editor::Action::Edit(text_editor::Edit::Insert('x'))));
        let mut tree=iced_runtime::UserInterface::build(app.view(),iced::Size::new(1220.0,800.0),cache,&mut renderer);
        tree.draw(&mut renderer,&theme,&iced_core::renderer::Style::default(),iced::mouse::Cursor::Unavailable);
        let layout=started.elapsed();
        let pixels=Headless::screenshot(&mut renderer,iced::Size::new(1220,800),1.0,iced::Color::WHITE);
        assert_eq!(pixels.len(),1220*800*4);
        let elapsed=started.elapsed();
        cache=tree.into_cache();
        if i>0 { layouts.push(layout); frames.push(elapsed); }
    }
    fn report(name:&str, mut samples:Vec<Duration>) {
        samples.sort();
        eprintln!("{name}: median {:.2} ms, maximum {:.2} ms (10 warmed edits)",samples[5].as_secs_f64()*1000.0,samples[9].as_secs_f64()*1000.0);
    }
    report("edit + layout + draw preparation",layouts);
    report("edit through full 1220x800 raster readback",frames);
}

// A diagnostic, not a speed gate. Keep this separate from composer_frame_timings:
// it measures presentation for the same completed edit, not application updates.
const LAYOUTS: [&str; 3] = ["Current", "Classic", "Reading"];
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [1, 2, 0],
    [2, 0, 1],
    [0, 2, 1],
    [2, 1, 0],
    [1, 0, 2],
];
const WARMUP: usize = 12;
const ROUNDS: usize = 36;

struct Surface {
    renderer: iced::Renderer,
    cache: iced_runtime::user_interface::Cache,
}

impl Surface {
    async fn new() -> Self {
        let renderer =
            <iced::Renderer as Headless>::new(appearance::UI_FONT, 16.into(), Some("tiny-skia"))
                .await
                .expect("tiny-skia headless renderer");
        assert_eq!(Headless::name(&renderer), "tiny-skia");
        Self {
            renderer,
            cache: iced_runtime::user_interface::Cache::new(),
        }
    }

    fn measure(&mut self, app: &Mercury) -> (Duration, Duration, Vec<u8>) {
        let renderer = &mut self.renderer;
        let cache = std::mem::replace(&mut self.cache, iced_runtime::user_interface::Cache::new());
        let theme = ui::theme_for(app.dark);
        let style = iced_core::renderer::Style {
            text_color: theme.palette().text,
        };
        let cursor = iced::mouse::Cursor::Unavailable;
        let started = Instant::now();
        let mut tree = iced_runtime::UserInterface::build(
            app.view(),
            iced::Size::new(1220.0, 800.0),
            cache,
            renderer,
        );
        let redraw = iced::Event::Window(iced::window::Event::RedrawRequested(Instant::now()));
        let mut messages = Vec::new();
        let _ = tree.update(
            &[redraw],
            cursor,
            renderer,
            &mut iced_core::clipboard::Null,
            &mut messages,
        );
        tree.draw(renderer, &theme, &style, cursor);
        let prepared = started.elapsed();
        let pixels = Headless::screenshot(
            renderer,
            iced::Size::new(1220, 800),
            1.0,
            iced::Color::WHITE,
        );
        let total = started.elapsed();
        self.cache = tree.into_cache();
        assert_eq!(pixels.len(), 1220 * 800 * 4);
        (prepared, total, pixels)
    }
}

fn use_layout(app: &mut Mercury, arm: usize) {
    // Explicit artwork avoids the randomized launch choice. Do not write the
    // user's layout preference for every sample or time that configuration IO.
    app.artwork = (arm == 0).then_some(shell_art::Artwork::Ascend);
    app.reading = arm == 2;
    app.appearance.set_reading(app.reading);
}

async fn sample_case(app: &mut Mercury, dark: bool, turns: usize, csv: &mut String) {
    use std::fmt::Write as _;
    app.dark = dark;
    app.composer = text_editor::Content::new();
    assert_eq!(app.history.turns.len(), turns);
    assert!(app.screen == Screen::Chat && app.sidebar_open && !app.onboarding.open);
    let mut surfaces = [
        Surface::new().await,
        Surface::new().await,
        Surface::new().await,
    ];
    let mut first: Vec<Vec<u8>> = Vec::new();
    for round in 0..WARMUP + 2 * ROUNDS {
        let edit = text_editor::Action::Edit(text_editor::Edit::Insert('x'));
        let _ = app.update(Message::Edit(edit));
        assert_eq!(app.composer.text(), "x".repeat(round + 1));
        let pass = round.saturating_sub(WARMUP) / ROUNDS;
        let order = if pass == 0 {
            round % ORDERS.len()
        } else {
            ORDERS.len() - 1 - round % ORDERS.len()
        };
        for (position, arm) in ORDERS[order].into_iter().enumerate() {
            use_layout(app, arm);
            let (ready, total, pixels) = surfaces[arm].measure(app);
            if round == WARMUP {
                assert!(pixels.chunks_exact(4).any(|p| p != &pixels[..4]));
                assert!(
                    first.iter().all(|other| other != &pixels),
                    "duplicate shell frame"
                );
                first.push(pixels);
            }
            if round < WARMUP {
                continue;
            }
            writeln!(
                csv,
                "{dark},{turns},{pass},{},{position},{},{},{}",
                (round - WARMUP) % ROUNDS,
                LAYOUTS[arm],
                ready.as_nanos(),
                total.as_nanos()
            )
            .unwrap();
        }
    }
    assert_eq!(first.len(), LAYOUTS.len());
}

#[tokio::test]
#[ignore = "requires a new timings file; runs in a temporary desktop profile"]
async fn compare_native_layouts() {
    if !crate::interaction_tests::in_isolated_profile() {
        return;
    }
    let home = PathBuf::from(std::env::var_os(ISOLATED_HOME).expect("isolated home"));
    std::fs::create_dir(&home).unwrap();
    for key in ["MERCURY_DATA_DIR", ISOLATED_HOME] {
        let root = PathBuf::from(std::env::var_os(key).expect("isolated profile"));
        assert!(root.is_absolute() && root.read_dir().unwrap().next().is_none());
    }
    let output = PathBuf::from(std::env::var_os("MERCURY_TIMINGS").expect("new output file"));
    assert!(output.is_absolute() && !output.exists());
    let (mut app, _boot) = Mercury::new();
    app.chat = Default::default();
    app.onboarding.open = false;
    app.sidebar_open = true;
    app.backdrop = false;
    app.screen = Screen::Chat;
    app.current = None;
    app.fresh_draft = true;
    app.select_layout(false, true, None);
    assert!(app.reading && app.artwork.is_none());
    screens::register_desktop_fonts();
    let mut csv = String::from("dark,turns,pass,round,position,layout,prepare_ns,full_ns\n");
    for dark in [false, true] {
        sample_case(&mut app, dark, 0, &mut csv).await;
    }
    let chat = app
        .library
        .as_ref()
        .unwrap()
        .create_session(None, Some("Garden"))
        .unwrap();
    app.tabs.activate(&chat, false);
    app.current = Some(chat);
    app.chat.ready = true;
    app.fresh_draft = false;
    screens::populate_sample_history(&mut app, 16);
    for dark in [true, false] {
        sample_case(&mut app, dark, 16, &mut csv).await;
    }
    let count = 4 * 2 * ROUNDS * LAYOUTS.len();
    assert_eq!(csv.lines().count(), count + 1);
    use std::io::Write as _;
    let mut file = std::fs::File::create_new(output).unwrap();
    file.write_all(csv.as_bytes()).unwrap();
    println!(
        "{count} warmed tiny-skia samples, 1220x800, debug_assertions={}",
        cfg!(debug_assertions)
    );
}
