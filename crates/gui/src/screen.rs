//! A window as the app sees it, whoever puts it on the screen.

use crate::api::ScreenError;
use crate::window::Window;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

/// In the design's units.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct LogicalSize {
    pub width: f32,
    pub height: f32,
}
/// In pixels.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct PhysicalSize {
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct LogicalPosition {
    pub x: f32,
    pub y: f32,
}

impl LogicalSize {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
    pub fn to_physical(self, scale: f32) -> PhysicalSize {
        PhysicalSize::new((self.width * scale).round() as u32, (self.height * scale).round() as u32)
    }
}
impl PhysicalSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
    pub fn to_logical(self, scale: f32) -> LogicalSize {
        LogicalSize::new(self.width as f32 / scale, self.height as f32 / scale)
    }
}
impl LogicalPosition {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum WindowSize {
    Logical(LogicalSize),
    Physical(PhysicalSize),
}
impl From<LogicalSize> for WindowSize {
    fn from(s: LogicalSize) -> Self {
        Self::Logical(s)
    }
}
impl From<PhysicalSize> for WindowSize {
    fn from(s: PhysicalSize) -> Self {
        Self::Physical(s)
    }
}
impl WindowSize {
    pub fn to_physical(self, scale: f32) -> PhysicalSize {
        match self {
            Self::Logical(s) => s.to_physical(scale),
            Self::Physical(s) => s,
        }
    }
}

/// What to do when the desktop asks a window to close.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnClose {
    Hide,
    Stay,
}

/// The side of a window that belongs to the desktop.
pub trait Screen {
    fn show(&self) -> Result<(), ScreenError> {
        Ok(())
    }
    fn hide(&self) {}
    fn resize(&self, size: WindowSize);
    fn set_maximized(&self, _on: bool) {}
    fn is_maximized(&self) -> bool {
        false
    }
    fn set_minimized(&self, _on: bool) {}
    fn is_minimized(&self) -> bool {
        false
    }
    /// There is something to paint.
    fn redraw(&self) {}
    fn set_cursor(&self, _cursor: u32) {}
    /// A text is being written there (in units), or nowhere.
    fn set_writing(&self, _at: Option<[f32; 4]>) {}
    fn as_any(&self) -> &dyn std::any::Any;
}

/// What a window has to do with the desktop.
#[derive(Default)]
pub struct Shown {
    screen: OnceCell<Rc<dyn Screen>>,
    /// While it is shown it does not need anyone to hold it.
    myself: RefCell<Option<Rc<Window>>>,
    visible: Cell<bool>,
    close: RefCell<Option<Rc<RefCell<dyn FnMut() -> OnClose>>>>,
}

type Maker = Rc<dyn Fn(&Rc<Window>) -> Rc<dyn Screen>>;
thread_local!(static MAKER: RefCell<Option<Maker>> = const { RefCell::new(None) });

/// Who gives each new window its place on the screen.
pub fn set_screens(f: impl Fn(&Rc<Window>) -> Rc<dyn Screen> + 'static) {
    MAKER.with(|m| *m.borrow_mut() = Some(Rc::new(f)));
}

/// A window that is nowhere, for pictures and tests.
struct Nowhere(std::rc::Weak<Window>);

impl Screen for Nowhere {
    fn resize(&self, size: WindowSize) {
        if let Some(w) = self.0.upgrade() {
            let s = size.to_physical(w.scale());
            w.resize([s.width as i32, s.height as i32], w.scale());
        }
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(crate) fn attach(w: &Rc<Window>) {
    let maker = MAKER.with(|m| m.borrow().clone());
    let s = match maker {
        Some(m) => m(w),
        None => Rc::new(Nowhere(Rc::downgrade(w))),
    };
    let _ = w.shown.screen.set(s);
}

impl Window {
    pub fn screen(&self) -> &dyn Screen {
        &**self.shown.screen.get().expect("a window has a screen")
    }

    pub fn show(&self) -> Result<(), ScreenError> {
        *self.shown.myself.borrow_mut() = self.me();
        self.shown.visible.set(true);
        self.set_awake(true);
        self.screen().show()
    }
    pub fn hide(&self) -> Result<(), ScreenError> {
        if self.shown.visible.replace(false) {
            self.set_awake(false);
            self.screen().hide();
        }
        let me = self.shown.myself.borrow_mut().take();
        drop(me);
        Ok(())
    }
    pub fn is_visible(&self) -> bool {
        self.shown.visible.get()
    }

    /// Pixels in a unit.
    pub fn scale_factor(&self) -> f32 {
        self.scale()
    }
    pub fn size(&self) -> PhysicalSize {
        let [w, h] = self.pixels();
        PhysicalSize::new(w as u32, h as u32)
    }
    pub fn set_size(&self, size: impl Into<WindowSize>) {
        self.screen().resize(size.into());
    }
    pub fn set_maximized(&self, on: bool) {
        self.screen().set_maximized(on);
    }
    pub fn is_maximized(&self) -> bool {
        self.screen().is_maximized()
    }
    pub fn set_minimized(&self, on: bool) {
        self.screen().set_minimized(on);
    }
    pub fn is_minimized(&self) -> bool {
        self.screen().is_minimized()
    }
    pub fn request_redraw(&self) {
        self.repaint();
        self.screen().redraw();
    }

    pub fn on_close(&self, f: impl FnMut() -> OnClose + 'static) {
        *self.shown.close.borrow_mut() = Some(Rc::new(RefCell::new(f)));
    }
    /// The desktop asks it to close.
    pub fn close_requested(&self) {
        let f = self.shown.close.borrow().clone();
        let answer = f.map_or(OnClose::Hide, |f| (f.borrow_mut())());
        if answer == OnClose::Hide {
            let _ = self.hide();
        }
    }
}
