//! Stock desktop/electron/window-state.ts normal size calculation in macOS
//! logical points. Saved bounds belong to this Rust development instance.
use iced::{Point, Size, window::Position};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication,NSScreen,NSWindowStyleMask};
#[cfg(target_os = "macos")]
use objc2_foundation::MainThreadMarker;
use serde::{Deserialize,Serialize};
use std::path::Path;

#[derive(Serialize,Deserialize)]
struct Bounds {x:f64,y:f64,width:f64,height:f64}
impl Bounds{
    fn valid(&self)->bool{[self.x,self.y,self.width,self.height].into_iter().all(f64::is_finite)&&self.width>=400.&&self.height>=620.}
}
#[cfg(target_os = "macos")]
fn screens(main:MainThreadMarker)->Vec<Bounds>{
    let screens=NSScreen::screens(main);
    let top=screens.iter().next().map(|s|s.frame().size.height).unwrap_or(0.);
    screens.iter().map(|screen|{
        let r=screen.visibleFrame();
        Bounds{x:r.origin.x,y:top-r.origin.y-r.size.height,width:r.size.width,height:r.size.height}
    }).collect()
}
/// The primary screen's work area, in winit's logical points, with the taskbar left out. Like the
/// macOS `screens`, it grounds the first window's spawn in the screen it actually opens on; without
/// it the fixed 1280×820 request outran scaled monitors and the window arrived over their edge.
#[cfg(target_os = "windows")]
#[cfg_attr(test, mutants::skip)]
fn screens()->Vec<Bounds>{
    use windows_sys::Win32::{Foundation::RECT,UI::{HiDpi::GetDpiForSystem,WindowsAndMessaging::{SPI_GETWORKAREA,SystemParametersInfoW}}};
    let mut work=RECT{left:0,top:0,right:0,bottom:0};
    // SAFETY: GetDpiForSystem reads the process DPI alone, and SystemParametersInfoW only writes
    // the four coordinates of `work`.
    let dpi=unsafe{GetDpiForSystem()};
    let queried=unsafe{SystemParametersInfoW(SPI_GETWORKAREA,0,&mut work as *mut RECT as _,0)};
    if dpi==0||queried==0{return vec![];}
    let scale=f64::from(dpi)/96.;
    let px=|v:i32|f64::from(v)/scale;
    vec![Bounds{x:px(work.left),y:px(work.top),width:px(work.right-work.left),height:px(work.bottom-work.top)}]
}
pub(super) fn initial(root:Option<&Path>,ui_scale:f32)->(Size,Position){
    #[cfg(target_os = "macos")]
    let areas = MainThreadMarker::new().map(screens).unwrap_or_default();
    #[cfg(target_os = "windows")]
    let areas = screens();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let areas = [];
    initial_on_screens(root,&areas,ui_scale)
}
/// Iced scales the requested size, but passes the minimum to winit in native
/// logical points. A fixed minimum would undo the work-area clamp at high DPI.
pub(super) fn minimum_size(request: Size, ui_scale: f32) -> Size {
    Size::new((request.width * ui_scale).min(400.0), (request.height * ui_scale).min(620.0))
}

fn initial_on_screens(root:Option<&Path>,areas:&[Bounds],ui_scale:f32)->(Size,Position){
    let saved=root.and_then(|root|std::fs::File::open(root.join("desktop-window.json")).ok())
        .and_then(|file|serde_json::from_reader::<_,Bounds>(file).ok()).filter(Bounds::valid);
    if let Some(bounds)=saved && let Some(area)=areas.iter().find(|a|
        bounds.x+bounds.width>=a.x+48. && bounds.x<=a.x+a.width-48. && bounds.y>=a.y-1. && bounds.y<a.y+a.height-48.){
        // Stored frames are native points; the backend applies UI scale to the requested size.
        let size=Size::new((bounds.width.min(area.width)/f64::from(ui_scale)) as f32,
            (bounds.height.min(area.height)/f64::from(ui_scale)) as f32);
        return (size,Position::Specific(Point::new(bounds.x as f32,bounds.y as f32)));
    }
    if let Some(area)=areas.first(){
        // The native window is ~88% of the work area, floors and all, at every UI scale: the
        // backend multiplies the requested size by the preference, so the request is scaled down
        // here, as the restored frames above are. The spawn is placed in the area's own points,
        // centred and clamped to it, so a maximized-looking window never lands over the screen's
        // edge or under the taskbar, however the backend scales it.
        let scale=f64::from(ui_scale);
        let (width,height)=((area.width*0.88).round().clamp(1280.,1760.).min(area.width),
            (area.height*0.88).round().clamp(820.,1100.).min(area.height));
        let size=Size::new((width/scale) as f32,(height/scale) as f32);
        return (size,Position::Specific(Point::new((area.x+(area.width-width)/2.) as f32,
            (area.y+(area.height-height)/2.) as f32)));
    }
    (Size::new(1280.,820.),Position::Centered)
}
#[cfg(target_os = "macos")]
pub(super) fn save(root:&Path)->anyhow::Result<()>{
    let Some(main)=MainThreadMarker::new()else{return Ok(())};
    let Some(window)=NSApplication::sharedApplication(main).mainWindow()else{return Ok(())};
    if window.isZoomed() || window.styleMask().contains(NSWindowStyleMask::FullScreen){return Ok(());}
    let Some(primary)=NSScreen::screens(main).iter().next().map(|s|s.frame())else{return Ok(())};
    let rect=window.frame();
    let bounds=Bounds{x:rect.origin.x,y:primary.size.height-rect.origin.y-rect.size.height,width:rect.size.width,height:rect.size.height};
    if !bounds.valid(){return Ok(())}
    let mut tmp=tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut tmp,&bounds)?;tmp.as_file().sync_all()?;tmp.persist(root.join("desktop-window.json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_frame_keeps_its_native_size_and_position_across_ui_scales() {
        let root = tempfile::tempdir().unwrap();
        let areas = [Bounds { x: -1920.0, y: 24.0, width: 1920.0, height: 1056.0 }];
        for scale in [0.9, 1.0, 1.25, 1.75] {
            let mut frame = Bounds { x: -1400.0, y: 120.0, width: 1000.0, height: 800.0 };
            for _ in 0..3 {
                serde_json::to_writer(std::fs::File::create(root.path().join("desktop-window.json")).unwrap(), &frame).unwrap();
                let (size, position) = initial_on_screens(Some(root.path()), &areas, scale);
                assert!(matches!(position, Position::Specific(point) if point == Point::new(-1400.0, 120.0)));
                // The native backend applies the selected scale when it opens the window.
                frame.width = f64::from(size.width * scale);
                frame.height = f64::from(size.height * scale);
                assert!((frame.width - 1000.0).abs() < 0.001);
                assert!((frame.height - 800.0).abs() < 0.001);
            }
        }
    }

    #[test]
    fn window_keeps_its_minimum_and_handles_its_own_close_request() {
        crate::interaction_tests::isolated_ui_test(|| {
            let settings = crate::window_settings(1.0);
            assert_eq!(settings.min_size, Some(Size::new(400.0, 620.0)));
            assert!(!settings.exit_on_close_request);
            assert!(settings.size.width > 0.0 && settings.size.height > 0.0);
        });
    }

    #[test]
    fn restore_requires_a_reachable_title_bar_on_one_screen() {
        let root = tempfile::tempdir().unwrap();
        let areas = [Bounds {
            x: 100.0,
            y: 70.0,
            width: 1500.0,
            height: 1000.0,
        }];
        let path = root.path().join("desktop-window.json");
        for (x, y, visible) in [
            (-653.0, 200.0, false),
            (-652.0, 200.0, true),
            (1552.0, 200.0, true),
            (1553.0, 200.0, false),
            (200.0, 68.0, false),
            (200.0, 69.0, true),
            (200.0, 1021.0, true),
            (200.0, 1022.0, false),
        ] {
            let saved = Bounds {
                x,
                y,
                width: 800.0,
                height: 700.0,
            };
            std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
            let (size, position) = initial_on_screens(Some(root.path()), &areas, 1.0);
            if visible {
                assert!(
                    matches!(position, Position::Specific(point) if point == Point::new(x as f32, y as f32))
                );
                assert_eq!(size, Size::new(800.0, 700.0));
            } else {
                // The default spawn is centred on the work area the window opens on.
                assert!(
                    matches!(position, Position::Specific(point) if point == Point::new(190.0, 130.0)),
                    "unreachable frame at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn restored_frame_is_clamped_before_ui_scaling() {
        let root = tempfile::tempdir().unwrap();
        let areas = [Bounds { x: 0.0, y: 24.0, width: 1366.0, height: 740.0 }];
        let frame = Bounds { x: 0.0, y: 24.0, width: 2000.0, height: 1000.0 };
        serde_json::to_writer(std::fs::File::create(root.path().join("desktop-window.json")).unwrap(), &frame).unwrap();
        let scale = 1.75;
        let (size, position) = initial_on_screens(Some(root.path()), &areas, scale);
        assert!(matches!(position, Position::Specific(point) if point == Point::new(0.0, 24.0)));
        assert!((size.width * scale - 1366.0).abs() < 0.001);
        assert!((size.height * scale - 740.0).abs() < 0.001);
    }

    /// A 1080p screen at 150%: its work area, in logical points, with the taskbar left out. The old
    /// fixed 1280×820 spawn was taller than it, and the window arrived over the screen's edge,
    /// looking maximized but dragged off it. First open and reopen both take this path.
    #[test]
    fn the_first_window_fits_the_work_area_at_any_ui_scale() {
        let areas = [Bounds { x: 0.0, y: 0.0, width: 1280.0, height: 672.0 }];
        for scale in [0.75, 1.0, 1.25, 1.75] {
            let (size, position) = initial_on_screens(None, &areas, scale);
            // The backend multiplies the requested size by the UI scale when it opens the window,
            // so the scaled request is what has to stay inside the work area.
            assert!((f64::from(size.width) * f64::from(scale) - 1280.0).abs() < 0.001, "width at {scale}");
            assert!((f64::from(size.height) * f64::from(scale) - 672.0).abs() < 0.001, "height at {scale}");
            let Point { x, y } = match position {
                Position::Specific(point) => point,
                _ => panic!("the first window is placed on its screen, at {scale}"),
            };
            assert!((x, y) == (0.0, 0.0), "the window fills the work area from its corner at {scale}");
        }
    }

    #[test]
    fn the_native_minimum_cannot_grow_the_window_past_a_short_work_area() {
        let areas = [Bounds { x: 0.0, y: 0.0, width: 960.0, height: 500.0 }];
        for scale in [0.9, 1.0, 1.25, 1.75] {
            let (size, _) = initial_on_screens(None, &areas, scale);
            let min = minimum_size(size, scale);
            assert_eq!(min.width, 400.0);
            assert!((min.height - 500.0).abs() < 0.001, "minimum at {scale}: {min:?}");
        }
        assert_eq!(minimum_size(Size::new(800.0, 640.0), 1.25), Size::new(400.0, 620.0));
    }

    #[test]
    fn a_large_screen_keeps_the_eighty_eight_percent_spawn_centred() {
        let areas = [Bounds { x: 0.0, y: 0.0, width: 1920.0, height: 1040.0 }];
        let (size, position) = initial_on_screens(None, &areas, 1.0);
        assert_eq!(size, Size::new(1690.0, 915.0));
        assert!(matches!(position, Position::Specific(point) if point == Point::new(115.0, 62.5)));
    }

    /// The 1280×820 floors outrun a small work area, so the area wins and the spawn still lands
    /// whole on it, centred, at every UI scale.
    #[test]
    fn a_small_work_area_clamps_the_spawn_to_itself() {
        let areas = [Bounds { x: 40.0, y: 30.0, width: 1300.0, height: 900.0 }];
        for scale in [0.75, 1.0, 1.25] {
            let (size, position) = initial_on_screens(None, &areas, scale);
            assert!((f64::from(size.width) * f64::from(scale) - 1280.0).abs() < 0.001, "width at {scale}");
            assert!((f64::from(size.height) * f64::from(scale) - 820.0).abs() < 0.001, "height at {scale}");
            assert!(
                matches!(position, Position::Specific(point) if point == Point::new(50.0, 70.0)),
                "the window is centred inside the work area at {scale}"
            );
        }
    }
}
