//! Renders the window offscreen to a PNG (SONKORE_SCREENSHOT=file.png,
//! SONKORE_SCREENSHOT_SIZE=1320x840, SONKORE_SCREENSHOT_SCALE=1.5): for
//! checking the interface without a display. Time is made up (`pass`): two
//! runs, or two builds, are at the same instant in every frame.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gui::platform::pictures::{Keeps, PicturePixel, PictureWindow};
use gui::platform::{Stage, WindowPlace};
use gui::{PhysicalSize, ScreenError};

struct Offscreen {
    window: Rc<PictureWindow>,
}

impl Stage for Offscreen {
    fn place_for_window(&self) -> Result<Rc<dyn WindowPlace>, ScreenError> {
        Ok(self.window.clone())
    }

    fn time_since_start(&self) -> Duration {
        Duration::from_millis(CLOCK.load(Ordering::Relaxed))
    }
}

/// Milliseconds since the start.
static CLOCK: AtomicU64 = AtomicU64::new(100);

/// Time goes by; the covers asked for do not count.
fn pass(ms: u64) {
    crate::covers::settle();
    CLOCK.fetch_add(ms, Ordering::Relaxed);
    gui::platform::advance_time();
}

/// Installs the offscreen platform; returns its window.
pub fn install() -> Rc<PictureWindow> {
    // SONKORE_SCREENSHOT_PARTIAL=1: over the frame before, only what changed,
    // as in a real window. It has to come out the same.
    let partial = std::env::var_os("SONKORE_SCREENSHOT_PARTIAL").is_some();
    let kind = if partial { Keeps::TheLast } else { Keeps::Nothing };
    let window = PictureWindow::new(kind);
    gui::platform::set_stage(Box::new(Offscreen { window: window.clone() })).expect("platform");
    window
}

/// Lays out, lets timers and animations settle, and saves a frame.
pub fn capture(window: &PictureWindow, path: &str) {
    let (w, h) = std::env::var("SONKORE_SCREENSHOT_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))))
        .unwrap_or((1320u32, 840u32));
    let scale: f32 = std::env::var("SONKORE_SCREENSHOT_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let (pw, ph) = ((w as f32 * scale).round() as u32, (h as f32 * scale).round() as u32);
    window.tell_event(gui::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
    window.set_size(PhysicalSize::new(pw, ph));
    let mut buffer = vec![PicturePixel::default(); (pw * ph) as usize];
    // SONKORE_SCREENSHOT_EVENTS="move:x,y;click:x,y;rclick:x,y;press:x,y": the pointer
    // moved / clicked there (logical pixels) once the window is laid out.
    let events = std::env::var("SONKORE_SCREENSHOT_EVENTS").unwrap_or_default();
    // SONKORE_SCREENSHOT_FILM="folder,step,frames": from the events on, every
    // frame is also saved there, a step (ms) after the one before.
    let film = std::env::var("SONKORE_SCREENSHOT_FILM").ok();
    let film = film.as_deref().and_then(|v| {
        let mut parts = v.rsplitn(3, ',');
        let frames: u32 = parts.next()?.parse().ok()?;
        let step: u64 = parts.next()?.parse().ok()?;
        Some((parts.next()?, step, frames))
    });
    let (step, frames) = film.map_or((20, 30), |(_, step, frames)| (step, 10 + frames));
    // "wait:ms" between two events: the frames of that time are drawn.
    let mut events = events.split(';').filter(|e| !e.is_empty()).peekable();
    let mut wait = 0u64;
    gui::platform::advance_time();
    let mut frame = 0;
    while frame < frames || events.peek().is_some() {
        while frame >= 10 && wait == 0 {
            let Some(event) = events.next() else { break };
            match event.strip_prefix("wait:") {
                Some(ms) => wait = ms.trim().parse().unwrap_or(0),
                None => pointer_events(window, event),
            }
        }
        window.request_redraw();
        window.draw_if_wanted(|renderer| {
            renderer.render(&mut buffer, pw as usize);
        });
        if let (Some((folder, ..)), 10..) = (film, frame) {
            save(&buffer, pw, ph, &format!("{folder}/{:03}.png", frame - 10));
        }
        let ms = if frame < 10 { 20 } else { step };
        wait = wait.saturating_sub(if frame < 10 { 0 } else { ms });
        pass(ms);
        frame += 1;
    }
    save(&buffer, pw, ph, path);
}

fn save(buffer: &[PicturePixel], pw: u32, ph: u32, path: &str) {
    let mut img = image::RgbaImage::new(pw, ph);
    for (i, p) in buffer.iter().enumerate() {
        let a = p.alpha as u32;
        let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a / 2) / a).min(255) as u8 };
        img.put_pixel(i as u32 % pw, i as u32 / pw, image::Rgba([un(p.red), un(p.green), un(p.blue), p.alpha]));
    }
    img.save(path).expect("png");
}

fn pointer_events(window: &PictureWindow, events: &str) {
    use gui::LogicalPosition;
    use gui::platform::{MouseButton, WindowEvent};
    for event in events.split(';').filter(|e| !e.is_empty()) {
        let Some((kind, at)) = event.split_once(':') else { continue };
        // "key:space|down|up|enter|escape|ctrl+a…": pressed and released.
        if kind == "key" {
            use gui::platform::Key;
            let (ctrl, name) = match at.strip_prefix("ctrl+") {
                Some(n) => (true, n),
                None => (false, at),
            };
            let text: gui::SharedText = match name {
                "space" => " ".into(),
                "down" => Key::Down.into(),
                "up" => Key::Up.into(),
                "enter" => Key::Return.into(),
                "escape" => Key::Escape.into(),
                "delete" => Key::Delete.into(),
                other => other.into(),
            };
            if ctrl {
                window.tell_event(WindowEvent::KeyPressed { text: Key::Control.into() });
            }
            window.tell_event(WindowEvent::KeyPressed { text: text.clone() });
            window.tell_event(WindowEvent::KeyReleased { text });
            if ctrl {
                window.tell_event(WindowEvent::KeyReleased { text: Key::Control.into() });
            }
            gui::platform::advance_time();
            continue;
        }
        // "wheel:x,y,dy": a wheel turned there (dy px, 60 a notch, up > 0),
        // then the time an ease takes.
        if kind == "wheel" {
            let v: Vec<f32> = at.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            if v.len() == 3 {
                let position = LogicalPosition::new(v[0], v[1]);
                window.tell_event(WindowEvent::MouseMoved { position });
                window.tell_event(WindowEvent::WheelTurned { position, delta_x: 0.0, delta_y: v[2] });
                // In a film, what it does is what is seen.
                if std::env::var_os("SONKORE_SCREENSHOT_FILM").is_none() {
                    for _ in 0..20 {
                        pass(10);
                    }
                }
            }
            continue;
        }
        // "drag:x1,y1,x2,y2": pressed at the first point, moved in steps to
        // the second, released there.
        if kind == "drag" {
            let v: Vec<f32> = at.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            if v.len() == 4 {
                let at = |t: f32| LogicalPosition::new(v[0] + (v[2] - v[0]) * t, v[1] + (v[3] - v[1]) * t);
                window.tell_event(WindowEvent::MouseMoved { position: at(0.0) });
                window.tell_event(WindowEvent::MousePressed { position: at(0.0), button: MouseButton::Left });
                for step in 1..=10 {
                    window.tell_event(WindowEvent::MouseMoved { position: at(step as f32 / 10.0) });
                    gui::platform::advance_time();
                }
                window.tell_event(WindowEvent::MouseReleased { position: at(1.0), button: MouseButton::Left });
                gui::platform::advance_time();
            }
            continue;
        }
        let Some((x, y)) =
            at.split_once(',').and_then(|(x, y)| Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?)))
        else {
            continue;
        };
        let position = LogicalPosition::new(x, y);
        window.tell_event(WindowEvent::MouseMoved { position });
        // "press": pressed, never released here (as when the compositor
        // takes the drag and keeps the release).
        if kind == "press" {
            window.tell_event(WindowEvent::MousePressed { position, button: MouseButton::Left });
            for _ in 0..3 {
                gui::platform::advance_time();
            }
            continue;
        }
        let button = match kind {
            "click" => Some(MouseButton::Left),
            "rclick" => Some(MouseButton::Right),
            _ => None,
        };
        if let Some(button) = button {
            window.tell_event(WindowEvent::MousePressed { position, button });
            window.tell_event(WindowEvent::MouseReleased { position, button });
        }
        gui::platform::advance_time();
    }
}

/// The settings window alone (SONKORE_SCREENSHOT_WINDOW=settings), at
/// SONKORE_SCREENSHOT_SIZE (920x760, the window's first size), scrolled down by
/// SONKORE_SCREENSHOT_SCROLL pixels.
pub fn capture_settings(window: &PictureWindow, path: &str, settings: sonkore_core::settings::Settings) {
    use gui::Handle;
    use std::cell::RefCell;
    let equalizer =
        Rc::new(RefCell::new(sonkore_eq::controller::EqController::with_default_paths(Default::default(), &settings)));
    let ctx = Rc::new(crate::context::Ctx {
        settings: Rc::new(RefCell::new(settings)),
        player: Rc::new(RefCell::new(sonkore_engine::Player::new(sonkore_engine::Engine::new()))),
        library: Rc::new(RefCell::new(crate::lib_shim::Library::load())),
        equalizer,
        notify: Box::new(|_| {}),
        online_art: None,
    });
    let ui = crate::settings_ui::SettingsUi::new(&ctx, Rc::new(crate::settings_ui::NoHooks)).expect("settings window");
    crate::i18n::select_interface();
    ui.window().show().expect("show");
    if std::env::var_os("SONKORE_SCREENSHOT_SIZE").is_none() {
        // SAFETY: single-threaded here.
        unsafe { std::env::set_var("SONKORE_SCREENSHOT_SIZE", "920x760") };
    }
    if let Some(y) = std::env::var("SONKORE_SCREENSHOT_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
        ui.window().global::<crate::SettingsData>().set_scroll(-y);
    }
    capture(window, path);
}
