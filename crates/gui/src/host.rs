//! The windows on the desktop, with winit: what happens to them goes in, and
//! what they show goes out, painted in memory and given to the desktop with
//! softbuffer. Only what changed is painted, and only when the desktop is
//! ready for another frame.

mod access;
mod clipboard;
mod frames;
mod keys;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(windows)]
mod windows;

use crate::api::ScreenError;
use crate::defs::item::window as win;
use crate::draw::{Rect, Region};
use crate::input;
use crate::pointer::{self, Event, Kind, Turn};
use crate::screen::{LogicalSize, PhysicalSize, Screen, WindowSize};
use crate::window::Window;
use crate::{graph, paint, timer, tree};
use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{CursorIcon, WindowAttributes, WindowButtons, WindowId, WindowLevel};

/// What is done in the thread of the windows.
enum Task {
    Call(Box<dyn FnOnce() + Send>),
    Quit,
    /// A screen reader wants something.
    Access(accesskit_winit::Event),
}

static PROXY: Mutex<Option<EventLoopProxy<Task>>> = Mutex::new(None);
thread_local!(static HOST: RefCell<Option<Rc<Host>>> = const { RefCell::new(None) });

/// There is nobody to do it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LoopError;

impl std::fmt::Display for LoopError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the event loop is not running")
    }
}
impl std::error::Error for LoopError {}

fn send(t: Task) -> Result<(), LoopError> {
    let p = PROXY.lock().map_err(|_| LoopError)?;
    p.as_ref().ok_or(LoopError)?.send_event(t).map_err(|_| LoopError)
}

/// Runs it in the thread of the windows, from any other.
pub fn on_main_thread(f: impl FnOnce() + Send + 'static) -> Result<(), LoopError> {
    send(Task::Call(Box::new(f)))
}

pub fn quit_loop() -> Result<(), LoopError> {
    send(Task::Quit)
}

/// Until someone calls [`quit_loop`]; windows may come and go.
pub fn run_loop() -> Result<(), ScreenError> {
    use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
    let host = HOST.with(|h| h.borrow().clone()).ok_or("there is no desktop")?;
    let mut events = host.events.borrow_mut().take().ok_or("it is running already")?;
    let mut run = Run { host: host.clone(), failed: None };
    let end = events.run_app_on_demand(&mut run);
    *host.events.borrow_mut() = Some(events);
    end.map_err(|e| ScreenError(format!("the event loop: {e}")))?;
    run.failed.map_or(Ok(()), Err)
}

type Hook = Box<dyn Fn(WindowAttributes) -> WindowAttributes>;

/// Shows the windows made from now on on the desktop.
#[derive(Default)]
pub struct OnDesktop(Option<Hook>);

impl OnDesktop {
    pub fn new() -> Self {
        Self::default()
    }
    /// How the app wants its windows.
    pub fn with_attributes(mut self, f: impl Fn(WindowAttributes) -> WindowAttributes + 'static) -> Self {
        self.0 = Some(Box::new(f));
        self
    }

    pub fn select(self) -> Result<(), ScreenError> {
        let events =
            EventLoop::<Task>::with_user_event().build().map_err(|e| ScreenError(format!("no desktop: {e}")))?;
        *PROXY.lock().map_err(|_| "no desktop")? = Some(events.create_proxy());
        #[cfg(target_os = "linux")]
        let wayland = winit::platform::wayland::EventLoopExtWayland::is_wayland(&events);
        #[cfg(not(target_os = "linux"))]
        let wayland = false;
        clipboard::install(&events);
        #[cfg(target_os = "linux")]
        portal::watch();
        #[cfg(windows)]
        windows::read_settings();
        let host = Rc::new(Host {
            hook: self.0,
            wayland,
            places: RefCell::default(),
            moved: RefCell::default(),
            events: RefCell::new(Some(events)),
        });
        HOST.with(|h| *h.borrow_mut() = Some(host.clone()));
        crate::screen::set_screens(move |w| Place::new(&host, w));
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // It uses the connection of the event loop.
        clipboard::remove();
    }
}

struct Host {
    hook: Option<Hook>,
    wayland: bool,
    places: RefCell<Vec<Weak<Place>>>,
    /// The mouse moves many times between two frames: only the last one is
    /// told, before anything else that happens.
    moved: RefCell<Option<(Weak<Place>, [f32; 2])>>,
    /// While it does not run.
    events: RefCell<Option<EventLoop<Task>>>,
}

impl Host {
    fn places(&self) -> Vec<Rc<Place>> {
        self.places.borrow().iter().filter_map(Weak::upgrade).collect()
    }

    fn tell_move(&self) {
        let m = self.moved.borrow_mut().take();
        if let Some((p, at)) = m {
            if let Some(w) = p.upgrade().and_then(|p| p.window.upgrade()) {
                w.mouse(Event::new(Kind::Move, at));
            }
        }
    }

    fn keep_move(&self, p: &Weak<Place>, at: [f32; 2]) {
        if self.moved.borrow().as_ref().is_some_and(|m| !m.0.ptr_eq(p)) {
            self.tell_move();
        }
        *self.moved.borrow_mut() = Some((p.clone(), at));
    }
}

struct Run {
    host: Rc<Host>,
    failed: Option<ScreenError>,
}

impl Run {
    /// Those that have to be shown and are not yet.
    fn create(&mut self, l: &ActiveEventLoop) {
        for p in self.host.places() {
            if p.shown.get() && p.native().is_none() {
                if let Err(e) = p.create(l) {
                    self.failed = Some(e);
                    l.exit();
                }
            }
        }
    }
}

impl ApplicationHandler<Task> for Run {
    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {
        crate::platform::advance_time();
    }

    fn resumed(&mut self, l: &ActiveEventLoop) {
        self.create(l);
    }

    fn window_event(&mut self, _: &ActiveEventLoop, id: WindowId, e: WindowEvent) {
        let p = self.host.places().into_iter().find(|p| p.native().is_some_and(|n| n.id() == id));
        if let Some(p) = p {
            p.event(&e);
        }
    }

    fn user_event(&mut self, l: &ActiveEventLoop, t: Task) {
        match t {
            Task::Call(f) => {
                f();
                crate::platform::advance_time();
            }
            Task::Quit => l.exit(),
            Task::Access(e) => {
                let p = self.host.places().into_iter().find(|p| p.native().is_some_and(|n| n.id() == e.window_id));
                if let Some((p, w)) = p.and_then(|p| Some((p.clone(), p.window.upgrade()?))) {
                    access::event(&p, &w, e.window_event);
                }
            }
        }
    }

    fn about_to_wait(&mut self, l: &ActiveEventLoop) {
        self.host.tell_move();
        self.create(l);
        if l.exiting() {
            return;
        }
        // What has just been done may have changed something.
        tree::settle();
        paint::mark_dirty();
        let places = self.host.places();
        let frames = places.iter().filter_map(|p| p.next_frame());
        let readers = places.iter().filter_map(|p| p.access.borrow_mut().as_mut()?.tell(&p.window.upgrade()?));
        let next = frames.chain(readers).chain(timer::next()).min();
        l.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

// ----------------------------------------------------------------- the scale
/// SONKORE_SCALE_FACTOR: this scale, whatever the desktop says.
fn fixed_scale() -> Option<f64> {
    static S: OnceLock<Option<f64>> = OnceLock::new();
    *S.get_or_init(|| number("SONKORE_SCALE_FACTOR"))
}
/// SONKORE_SCALE_FACTOR_MULTIPLIER: so many times the one of the desktop.
fn multiplier() -> f64 {
    static S: OnceLock<f64> = OnceLock::new();
    *S.get_or_init(|| number("SONKORE_SCALE_FACTOR_MULTIPLIER").unwrap_or(1.0))
}
fn number(name: &str) -> Option<f64> {
    std::env::var(name).ok()?.parse().ok().filter(|v| *v > 0.0)
}
fn scale(desktop: f64) -> f32 {
    fixed_scale().unwrap_or(desktop * multiplier()) as f32
}

/// A size of the design, as the desktop has to be told.
fn told(s: LogicalSize) -> winit::dpi::Size {
    let [w, h] = [s.width as f64, s.height as f64];
    match fixed_scale() {
        Some(f) => winit::dpi::PhysicalSize::new((w * f).round() as u32, (h * f).round() as u32).into(),
        None => winit::dpi::LogicalSize::new(w * multiplier(), h * multiplier()).into(),
    }
}

/// A whole number of units that is not smaller once in pixels.
fn round_up(v: f32, scale: f32) -> f32 {
    let (v, s) = (v as f64, scale as f64);
    let want = v * s;
    let r = v.ceil().max(((want.ceil() - 0.5) / s).ceil());
    (if (r * s).round() < want { r + 1.0 } else { r }) as f32
}

// ----------------------------------------------------------------- a window
/// What the design says of a window, as the desktop was told.
#[derive(Clone, PartialEq, Default)]
struct Told {
    title: crate::value::SharedText,
    on_top: bool,
    min: Option<LogicalSize>,
    max: Option<LogicalSize>,
}

impl Told {
    fn new(w: &Window) -> Self {
        let Some(t) = w.tree.borrow().clone() else { return Self::default() };
        graph::untracked(|| {
            let [x, y] = [false, true].map(|v| {
                let r = t.room(v);
                (r.least.min(r.most), r.most.max(r.least))
            });
            let limits = x.1 > 0.0 && y.1 > 0.0 && (x.1 < i32::MAX as f32 || y.1 < i32::MAX as f32);
            Self {
                title: t.string(0, win::TITLE),
                on_top: t.flag(0, win::ON_TOP),
                min: (x.0 > 0.0 || y.0 > 0.0).then(|| LogicalSize::new(x.0, y.0)),
                // The desktops do not take larger ones.
                max: limits.then(|| LogicalSize::new(x.1.min(16_777_215.0), y.1.min(16_777_215.0))),
            }
        })
    }

    fn resizable(&self) -> bool {
        self.min.zip(self.max).is_none_or(|(a, b)| a.width < b.width || a.height < b.height)
    }
    fn level(&self) -> WindowLevel {
        if self.on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }
    }
    fn limits(&self) -> [Option<winit::dpi::Size>; 2] {
        let some = |v: f32| if v == 0.0 { 10.0 } else { v };
        [self.min, self.max].map(|s| s.map(|s| told(LogicalSize::new(some(s.width), some(s.height)))))
    }
    /// The size within the limits; the least one wins.
    fn fit(&self, mut s: LogicalSize, scale: f32) -> LogicalSize {
        if let Some(m) = self.max {
            s = LogicalSize::new(s.width.min(m.width), s.height.min(m.height));
        }
        if let Some(m) = self.min {
            let up = |v: f32, m: f32| if (v * scale).round() < m * scale { round_up(m, scale) } else { v };
            s = LogicalSize::new(up(s.width, m.width), up(s.height, m.height));
        }
        s
    }
}

struct Native {
    // In this order: what is painted goes before the window does.
    surface: softbuffer::Surface<Arc<winit::window::Window>, Arc<winit::window::Window>>,
    _context: softbuffer::Context<Arc<winit::window::Window>>,
    window: Arc<winit::window::Window>,
}

type Listener = Box<dyn FnMut(&Window, &WindowEvent) -> AfterApp>;

/// The place of a window on the desktop.
struct Place {
    me: Weak<Place>,
    host: Weak<Host>,
    window: Weak<Window>,
    /// As the app wants it, before anything else.
    first: WindowAttributes,
    native: RefCell<Option<Native>>,
    shown: Cell<bool>,
    told: RefCell<Told>,
    /// The size the app asked for, for when it is on the desktop.
    asked: Cell<Option<LogicalSize>>,
    /// The size the desktop was asked for and has not answered yet.
    waiting: Cell<Option<LogicalSize>>,
    maximized: Cell<bool>,
    minimized: Cell<bool>,
    cursor: Cell<u32>,
    writing: Cell<bool>,
    listener: RefCell<Option<Listener>>,
    access: RefCell<Option<access::Access>>,
    /// Where the mouse is, in units, and whether a button is down.
    at: Cell<[f32; 2]>,
    pressed: Cell<bool>,
    /// The fingers on it, first the one that counts.
    fingers: RefCell<Vec<(u64, i32)>>,

    /// It has to be painted, even if nothing in it changed.
    wanted: Cell<bool>,
    /// The desktop will say when.
    on_its_way: Cell<bool>,
    /// When it was painted the last time, and whether the desktop will say
    /// when it is ready for another one.
    last: Cell<Option<Instant>>,
    paced: Cell<bool>,
    interval: Cell<Option<Duration>>,
    /// What was painted in the last frames, the newest first.
    painted: RefCell<Vec<Region>>,
}

/// So many frames back a buffer can come from and still be of use.
const FRAMES: usize = 4;

impl Place {
    fn new(host: &Rc<Host>, w: &Rc<Window>) -> Rc<dyn Screen> {
        let a = WindowAttributes::default().with_transparent(true);
        let first = host.hook.as_ref().map_or(a.clone(), |h| h(a.clone()));
        let p = Rc::new_cyclic(|me: &Weak<Self>| Self {
            me: me.clone(),
            host: Rc::downgrade(host),
            window: Rc::downgrade(w),
            first,
            native: RefCell::default(),
            shown: Cell::default(),
            told: RefCell::default(),
            asked: Cell::default(),
            waiting: Cell::default(),
            maximized: Cell::default(),
            minimized: Cell::default(),
            cursor: Cell::default(),
            writing: Cell::default(),
            listener: RefCell::default(),
            access: RefCell::default(),
            at: Cell::default(),
            pressed: Cell::default(),
            fingers: RefCell::default(),
            wanted: Cell::default(),
            on_its_way: Cell::default(),
            last: Cell::default(),
            paced: Cell::default(),
            interval: Cell::default(),
            painted: RefCell::default(),
        });
        let mut all = host.places.borrow_mut();
        all.retain(|p| p.strong_count() > 0);
        all.push(Rc::downgrade(&p));
        p
    }

    fn native(&self) -> Option<Arc<winit::window::Window>> {
        self.native.borrow().as_ref().map(|n| n.window.clone())
    }
    fn is_wayland(&self) -> bool {
        self.host.upgrade().is_some_and(|h| h.wayland)
    }

    /// The size the design would like.
    fn wants(w: &Window) -> Option<LogicalSize> {
        let t = w.tree.borrow().clone()?;
        graph::untracked(|| {
            let scale = w.scale();
            let width = round_up(t.room(false).size(), scale);
            // The height may depend on the width.
            t.set(0, win::WIDTH, crate::value::Value::Num(width as f64));
            let height = round_up(t.room(true).size(), scale);
            (width > 0.0 && height > 0.0).then(|| LogicalSize::new(width, height))
        })
    }

    /// The one the design gives it, for the bars of the desktop.
    fn icon(w: &Window) -> Option<winit::window::Icon> {
        let t = w.tree.borrow().clone()?;
        let source = graph::untracked(|| t.prop(0, win::ICON).map(|n| graph::read(n, |v| v.image())))?;
        let side = (64.0 * w.scale()).round() as u32;
        let (mut pixels, multiplied) = source.pixels([side; 2])?;
        if multiplied {
            for p in pixels.pixels_mut() {
                let own = |c: u8| (c as u32 * 255 + p.a as u32 / 2).checked_div(p.a as u32).unwrap_or(0).min(255) as u8;
                (p.r, p.g, p.b) = (own(p.r), own(p.g), own(p.b));
            }
        }
        winit::window::Icon::from_rgba(pixels.as_bytes().to_vec(), pixels.width(), pixels.height()).ok()
    }

    fn create(&self, l: &ActiveEventLoop) -> Result<(), ScreenError> {
        let Some(w) = self.window.upgrade() else { return Ok(()) };
        let t = Told::new(&w);
        let mut a = self.first.clone().with_visible(false).with_maximized(self.maximized.get());
        a = a.with_title(t.title.as_str()).with_window_level(t.level()).with_resizable(t.resizable());
        [a.min_inner_size, a.max_inner_size] = t.limits();
        let size = self.asked.get().map(|s| t.fit(s, w.scale())).or_else(|| Self::wants(&w));
        a.inner_size = size.map(told);
        #[cfg(target_os = "linux")]
        {
            use winit::platform::startup_notify::{
                EventLoopExtStartupNotify, WindowAttributesExtStartupNotify, reset_activation_token_env,
            };
            if let Some(token) = l.read_token_from_env() {
                a = a.with_activation_token(token);
            }
            reset_activation_token_env();
        }
        let error = |e: &dyn std::fmt::Display| ScreenError(format!("a window cannot be shown: {e}"));
        let window = Arc::new(l.create_window(a).map_err(|e| error(&e))?);
        let proxy = PROXY.lock().ok().and_then(|p| p.clone());
        *self.access.borrow_mut() = proxy.map(|p| access::Access::new(l, &window, p));
        let context = softbuffer::Context::new(window.clone()).map_err(|e| error(&e))?;
        let surface = softbuffer::Surface::new(&context, window.clone()).map_err(|e| error(&e))?;
        let mut buttons = window.enabled_buttons();
        buttons.set(WindowButtons::MAXIMIZE, t.resizable());
        window.set_enabled_buttons(buttons);
        *self.told.borrow_mut() = t;
        self.waiting.set(None);
        self.on_its_way.set(false);
        self.last.set(None);
        self.interval.set(None);
        self.pressed.set(false);
        self.fingers.borrow_mut().clear();
        self.painted.borrow_mut().clear();
        *self.native.borrow_mut() = Some(Native { surface, _context: context, window: window.clone() });
        // On Wayland it is the one of the .desktop file.
        if !self.is_wayland() {
            let icon = Self::icon(&w);
            #[cfg(windows)]
            winit::platform::windows::WindowExtWindows::set_taskbar_icon(&*window, icon.clone());
            window.set_window_icon(icon);
        }
        window.set_cursor(CURSORS[self.cursor.get() as usize]);
        let size = window.inner_size();
        w.resize([size.width as i32, size.height as i32], scale(window.scale_factor()));
        tree::settle();
        // Where the desktop shows a window as it is, it is painted before.
        if !self.is_wayland() {
            self.draw();
        }
        window.set_visible(true);
        self.wanted.set(true);
        Ok(())
    }

    /// Tells the desktop what changed in the design: the title, the limits.
    fn follow(&self, w: &Window, n: &winit::window::Window) {
        let t = Told::new(w);
        let old = self.told.borrow().clone();
        if t == old {
            return;
        }
        if t.title != old.title {
            n.set_title(&t.title);
        }
        if t.on_top != old.on_top {
            n.set_window_level(t.level());
        }
        let limits = (t.min, t.max) != (old.min, old.max);
        *self.told.borrow_mut() = t.clone();
        if limits {
            n.set_resizable(t.resizable());
            let [min, max] = t.limits();
            n.set_min_inner_size(min);
            n.set_max_inner_size(max);
            let now = self.waiting.get().unwrap_or_else(|| w.size().to_logical(w.scale()));
            let fits = t.fit(now, w.scale());
            if fits != now {
                self.ask_size(n, fits);
            }
        }
    }

    fn ask_size(&self, n: &winit::window::Window, size: LogicalSize) {
        match n.request_inner_size(told(size)) {
            Some(s) => self.resized(s.width, s.height),
            None => self.waiting.set(Some(size)),
        }
    }

    fn resized(&self, width: u32, height: u32) {
        let Some(w) = self.window.upgrade().filter(|_| width > 0 && height > 0) else { return };
        self.waiting.set(None);
        w.resize([width as i32, height as i32], w.scale());
        self.wanted.set(true);
    }

    fn read_state(&self) {
        let Some(n) = self.native() else { return };
        if let Some(m) = n.is_minimized() {
            self.minimized.set(m);
        }
        if !self.minimized.get() {
            self.maximized.set(n.is_maximized());
        }
    }

    // ------------------------------------------------------------- the frames
    /// Asks for a frame if one is needed. When it has to be asked again.
    fn next_frame(&self) -> Option<Instant> {
        let (w, n) = (self.window.upgrade()?, self.native()?);
        if !self.shown.get() {
            return None;
        }
        self.follow(&w, &n);
        let moving = graph::is_moving() && n.is_minimized() != Some(true);
        if self.on_its_way.get() || !(self.wanted.get() || moving || w.wants_paint()) {
            return None;
        }
        let now = Instant::now();
        let at = match self.last.get() {
            Some(t) if !self.paced.get() => t + self.interval(&n),
            _ => now,
        };
        if at > now {
            return Some(at);
        }
        self.on_its_way.set(true);
        n.request_redraw();
        None
    }

    /// The time between two frames of the screen it is on.
    fn interval(&self, n: &winit::window::Window) -> Duration {
        self.interval.get().unwrap_or_else(|| {
            let rate = n.current_monitor().and_then(|m| m.refresh_rate_millihertz()).filter(|r| *r > 0);
            let i = Duration::from_micros(1_000_000_000 / rate.unwrap_or(60_000) as u64);
            self.interval.set(Some(i));
            i
        })
    }

    fn draw(&self) {
        self.on_its_way.set(false);
        self.wanted.set(false);
        let Some(w) = self.window.upgrade().filter(|_| self.shown.get()) else { return };
        let start = Instant::now();
        let [width, height] = w.pixels();
        let (Some(pw), Some(ph)) = (NonZeroU32::new(width as u32), NonZeroU32::new(height as u32)) else { return };
        let region = w.prepare();
        self.last.set(Some(start));
        self.paced.set(false);
        if region.is_empty() {
            return;
        }
        if let Err(e) = self.present(&w, region, [pw, ph], start) {
            eprintln!("a frame could not be shown: {e}");
            w.repaint();
            self.wanted.set(true);
        }
    }

    fn present(
        &self,
        w: &Window,
        mut region: Region,
        [width, height]: [NonZeroU32; 2],
        start: Instant,
    ) -> Result<(), softbuffer::SoftBufferError> {
        let mut native = self.native.borrow_mut();
        let Some(n) = &mut *native else { return Ok(()) };
        n.surface.resize(width, height)?;
        let mut pixels = n.surface.buffer_mut()?;
        let all = Rect::new(0, 0, width.get() as i32, height.get() as i32);
        let whole = || {
            let mut r = Region::default();
            r.add(all);
            r
        };
        let mut age = pixels.age() as usize;
        if frames::always_whole() {
            (age, region) = (0, whole());
        }
        // The buffer is as the window was `age` frames ago.
        let mut painted = self.painted.borrow_mut();
        let paint = if age == 0 || age > painted.len() + 1 {
            whole()
        } else {
            let mut r = region.clone();
            painted.iter().take(age - 1).for_each(|p| r.add_all(p));
            r.within(&all)
        };
        let before = start.elapsed();
        w.paint(&mut pixels, width.get() as usize, &paint);
        let spent = start.elapsed();
        frames::dump(&n.window.title(), w.scale(), age, all, &pixels, &region);
        let damage: Vec<softbuffer::Rect> = region
            .areas()
            .iter()
            .filter_map(|r| {
                Some(softbuffer::Rect {
                    x: r.x0 as u32,
                    y: r.y0 as u32,
                    width: NonZeroU32::new(r.width() as u32)?,
                    height: NonZeroU32::new(r.height() as u32)?,
                })
            })
            .collect();
        n.window.pre_present_notify();
        pixels.present_with_damage(&damage)?;
        if let Some(a) = &mut *self.access.borrow_mut() {
            a.painted();
        }
        frames::count(start.elapsed(), [before, spent - before], age, &paint);
        self.paced.set(self.is_wayland());
        painted.insert(0, region);
        painted.truncate(FRAMES);
        Ok(())
    }

    // ------------------------------------------------------------- the events
    fn event(&self, e: &WindowEvent) {
        let (Some(w), Some(host)) = (self.window.upgrade(), self.host.upgrade()) else { return };
        // It may be told something new while it listens.
        let listener = self.listener.borrow_mut().take();
        if let Some(mut f) = listener {
            let answer = f(&w, e);
            self.listener.borrow_mut().get_or_insert(f);
            if answer == AfterApp::Stop {
                return;
            }
        }
        let Some(native) = self.native() else { return };
        if let Some(a) = &mut *self.access.borrow_mut() {
            a.window_event(&native, e);
        }
        if !matches!(e, WindowEvent::CursorMoved { .. } | WindowEvent::AxisMotion { .. }) {
            host.tell_move();
        }
        let unit = |x: f64, y: f64| [x, y].map(|v| (v / w.scale() as f64) as f32);
        match e {
            WindowEvent::RedrawRequested => {
                #[cfg(windows)]
                if self.native().is_some_and(|n| windows::was_uncovered(&n)) {
                    w.repaint();
                }
                self.draw();
            }
            WindowEvent::Resized(s) => {
                self.interval.set(None);
                self.resized(s.width, s.height);
                self.read_state();
            }
            WindowEvent::Moved(_) => self.interval.set(None),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.interval.set(None);
                w.resize(w.pixels(), scale(*scale_factor));
                self.wanted.set(true);
            }
            WindowEvent::Occluded(_) => {
                w.repaint();
                self.wanted.set(true);
                self.read_state();
            }
            WindowEvent::CloseRequested => w.close_requested(),
            WindowEvent::Focused(on) => {
                w.set_active(*on);
                #[cfg(windows)]
                windows::read_settings();
            }
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                let Some((text, plain)) = keys::text(event, *is_synthetic) else { return };
                w.key(&text, &plain, event.state == ElementState::Pressed, event.repeat);
            }
            WindowEvent::ModifiersChanged(m) => {
                let s = m.state();
                input::release_all_but(input::Modifiers {
                    alt: s.alt_key(),
                    control: s.control_key(),
                    meta: s.super_key(),
                    shift: s.shift_key(),
                });
            }
            WindowEvent::Ime(Ime::Preedit(text, selected)) => w.compose(text, *selected),
            WindowEvent::Ime(Ime::Commit(text)) => w.commit(text),
            WindowEvent::CursorMoved { position, .. } => {
                let at = unit(position.x, position.y);
                self.at.set(at);
                host.keep_move(&self.me, at);
            }
            // A drag goes on outside.
            WindowEvent::CursorLeft { .. } if !self.pressed.get() => {
                w.mouse(Event::new(Kind::Leave, [0.0; 2]));
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                let (by, turn) = match (delta, phase) {
                    (MouseScrollDelta::LineDelta(x, y), _) => ([x * 60.0, y * 60.0], Turn::Notch),
                    (MouseScrollDelta::PixelDelta(d), phase) => {
                        let turn = match phase {
                            TouchPhase::Started => Turn::Begin,
                            TouchPhase::Moved => Turn::Follow,
                            TouchPhase::Ended => Turn::End,
                            TouchPhase::Cancelled => Turn::Jump,
                        };
                        (unit(d.x, d.y), turn)
                    }
                };
                w.mouse(Event::wheel(self.at.get(), by, turn));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let down = *state == ElementState::Pressed;
                self.pressed.set(down);
                let kind = if down { Kind::Press } else { Kind::Release };
                let button = match button {
                    MouseButton::Other(_) => 0,
                    MouseButton::Left => 1,
                    MouseButton::Right => 2,
                    MouseButton::Middle => 3,
                    MouseButton::Back => 4,
                    MouseButton::Forward => 5,
                };
                w.mouse(Event::button(kind, self.at.get(), button));
            }
            WindowEvent::Touch(t) => self.touch(&w, t.id, t.phase, unit(t.location.x, t.location.y)),
            _ => {}
        }
    }

    /// The first finger is the mouse. A second one lets go of what the first
    /// had, until there is none.
    fn touch(&self, w: &Rc<Window>, id: u64, phase: TouchPhase, at: [f32; 2]) {
        let tell = |kind, finger| {
            w.mouse(Event { finger, ..Event::button(kind, at, pointer::LEFT) });
        };
        let mut f = self.fingers.borrow_mut();
        let i = f.iter().position(|x| x.0 == id);
        match (phase, i) {
            (TouchPhase::Started, None) => {
                let number = (1..).find(|n| f.iter().all(|x| x.1.abs() != *n)).unwrap_or(1);
                // Not the only one: none counts from here on.
                let others = f.iter().map(|x| x.1).find(|n| *n > 0);
                f.iter_mut().for_each(|x| x.1 = -x.1.abs());
                let only = f.is_empty();
                f.push((id, if only { number } else { -number }));
                drop(f);
                if only {
                    tell(Kind::Press, number);
                } else if let Some(n) = others {
                    tell(Kind::Release, n);
                }
            }
            (TouchPhase::Moved, Some(i)) if f[i].1 > 0 => {
                let n = f[i].1;
                drop(f);
                w.mouse(Event { finger: n, ..Event::new(Kind::Move, at) });
            }
            (TouchPhase::Ended | TouchPhase::Cancelled, Some(i)) => {
                let n = f.remove(i).1;
                drop(f);
                if n > 0 {
                    if phase == TouchPhase::Ended {
                        tell(Kind::Release, n);
                    }
                    w.mouse(Event::new(Kind::Leave, [0.0; 2]));
                }
            }
            _ => {}
        }
    }
}

impl Screen for Place {
    fn show(&self) -> Result<(), ScreenError> {
        self.shown.set(true);
        if let Some(n) = self.native() {
            n.set_visible(true);
            self.wanted.set(true);
        }
        Ok(())
    }

    fn hide(&self) {
        if !self.shown.replace(false) {
            return;
        }
        // Where a window cannot be hidden it goes, and another one comes.
        if self.is_wayland() {
            if let Some(w) = self.window.upgrade() {
                if self.asked.get().is_some() && self.native().is_some() {
                    self.asked.set(Some(w.size().to_logical(w.scale())));
                }
            }
            drop(self.access.borrow_mut().take());
            let old = self.native.borrow_mut().take();
            drop(old);
        } else if let Some(n) = self.native() {
            n.set_visible(false);
        }
    }

    fn resize(&self, size: WindowSize) {
        let Some(w) = self.window.upgrade() else { return };
        let scale = w.scale();
        let size = match size {
            WindowSize::Logical(s) => s,
            WindowSize::Physical(s) => s.to_logical(scale),
        };
        self.asked.set(Some(size));
        match self.native() {
            Some(n) => self.ask_size(&n, size),
            None => {
                let PhysicalSize { width, height } = size.to_physical(scale);
                self.resized(width, height);
            }
        }
    }

    fn set_maximized(&self, on: bool) {
        self.maximized.set(on);
        if let Some(n) = self.native() {
            n.set_maximized(on);
        }
    }
    fn is_maximized(&self) -> bool {
        self.maximized.get()
    }
    fn set_minimized(&self, on: bool) {
        self.minimized.set(on);
        if let Some(n) = self.native() {
            n.set_minimized(on);
        }
    }
    fn is_minimized(&self) -> bool {
        self.native().map_or(self.minimized.get(), |n| n.is_minimized() == Some(true))
    }
    fn redraw(&self) {
        self.wanted.set(true);
    }

    fn set_cursor(&self, cursor: u32) {
        let cursor = if (cursor as usize) < CURSORS.len() { cursor } else { 0 };
        if self.cursor.replace(cursor) != cursor {
            if let Some(n) = self.native() {
                n.set_cursor_visible(cursor != 1);
                n.set_cursor(CURSORS[cursor as usize]);
            }
        }
    }

    fn set_writing(&self, at: Option<[f32; 4]>) {
        let Some(n) = self.native() else { return self.writing.set(false) };
        if self.writing.replace(at.is_some()) != at.is_some() {
            n.set_ime_allowed(at.is_some());
        }
        if let (Some(at), Some(w)) = (at, self.window.upgrade()) {
            let [x, y, width, height] = at.map(|v| (v * w.scale()) as f64);
            let size = winit::dpi::PhysicalSize::new(width.max(1.0), height.max(1.0));
            n.set_ime_cursor_area(winit::dpi::PhysicalPosition::new(x, y), size);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// As the design numbers them.
const CURSORS: [CursorIcon; 29] = [
    CursorIcon::Default,
    // None: it is not seen.
    CursorIcon::Default,
    CursorIcon::Help,
    CursorIcon::Pointer,
    CursorIcon::Progress,
    CursorIcon::Wait,
    CursorIcon::Crosshair,
    CursorIcon::Text,
    CursorIcon::Alias,
    CursorIcon::Copy,
    CursorIcon::Move,
    CursorIcon::NoDrop,
    CursorIcon::NotAllowed,
    CursorIcon::Grab,
    CursorIcon::Grabbing,
    CursorIcon::ColResize,
    CursorIcon::RowResize,
    CursorIcon::NResize,
    CursorIcon::EResize,
    CursorIcon::SResize,
    CursorIcon::WResize,
    CursorIcon::NeResize,
    CursorIcon::NwResize,
    CursorIcon::SeResize,
    CursorIcon::SwResize,
    CursorIcon::EwResize,
    CursorIcon::NsResize,
    CursorIcon::NeswResize,
    CursorIcon::NwseResize,
];

// ------------------------------------------------------ what the app reaches
/// Whether an event goes on to the window after the app saw it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AfterApp {
    GoOn,
    Stop,
}

pub trait DesktopWindow {
    /// With the window of the desktop, while there is one.
    fn with_desktop_window<T>(&self, f: impl FnOnce(&winit::window::Window) -> T) -> Option<T>;
    /// Hears everything that happens to it, before it does.
    fn on_desktop_event(&self, f: impl FnMut(&Window, &WindowEvent) -> AfterApp + 'static);
}

impl DesktopWindow for Window {
    fn with_desktop_window<T>(&self, f: impl FnOnce(&winit::window::Window) -> T) -> Option<T> {
        let n = self.screen().as_any().downcast_ref::<Place>()?.native()?;
        Some(f(&n))
    }
    fn on_desktop_event(&self, f: impl FnMut(&Window, &WindowEvent) -> AfterApp + 'static) {
        if let Some(p) = self.screen().as_any().downcast_ref::<Place>() {
            *p.listener.borrow_mut() = Some(Box::new(f));
        }
    }
}
