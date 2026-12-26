//! What the code made from the design needs to be used from Rust, and what
//! the app uses besides: windows, handles to them, and the event loop.

use crate::graph;
use crate::tree::{self, Tree};
use crate::value::{Slot, Value};
use crate::window::Window;
use std::cell::{Cell, RefCell};
use std::marker::PhantomData;
use std::rc::{self, Rc};

/// Something that went wrong with the screen or its windows.
pub struct ScreenError(pub String);

impl std::fmt::Display for ScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::fmt::Debug for ScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ScreenError {}
impl From<String> for ScreenError {
    fn from(s: String) -> Self {
        Self(s)
    }
}
impl From<&str> for ScreenError {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}

/// The properties and callbacks of a window or of a global, by their slot.
pub struct Part(Rc<Tree>);

impl Part {
    /// What the app reads while it answers a pure callback counts: the design
    /// asks again when it changes.
    pub fn get<T: Slot>(&self, slot: u32) -> T {
        graph::read(self.0.base + slot, T::from_value)
    }
    pub fn set<T: Slot>(&self, slot: u32, value: T) {
        graph::set(self.0.base + slot, value.into_value());
    }
    pub fn on<R: Slot>(&self, slot: u32, f: impl FnMut(&[Value]) -> R + 'static) {
        // One that calls itself never gets here a second time.
        let f = RefCell::new(f);
        let f = move |a: &[Value]| (f.borrow_mut())(a).into_value();
        graph::set_handler(self.0.base + slot, Value::Handler(Rc::new(f)));
    }
    pub fn call<R: Slot>(&self, slot: u32, args: &[Value]) -> R {
        R::from_value(&tree::call(self.0.base + slot, args))
    }
    pub fn run<R: Slot>(&self, inst: u32, code: u32, args: &[Value]) -> R {
        R::from_value(&self.0.run(inst, code, args))
    }
}

pub fn arg<T: Slot>(a: &[Value], i: usize) -> T {
    a.get(i).map(T::from_value).unwrap_or_default()
}

thread_local! {
    /// Every window there is, with a number that is not used again.
    static WINDOWS: RefCell<Vec<(u64, rc::Weak<Window>)>> = const { RefCell::new(Vec::new()) };
    static LAST: Cell<u64> = const { Cell::new(0) };
}

/// Creates the window number `i` of the design.
pub fn create(i: usize) -> Rc<Window> {
    let w = Window::new(i);
    let id = LAST.with(|l| {
        l.set(l.get() + 1);
        l.get()
    });
    w.id.set(id);
    WINDOWS.with(|all| {
        let mut all = all.borrow_mut();
        all.retain(|w| w.1.strong_count() > 0);
        all.push((id, Rc::downgrade(&w)));
    });
    w
}

/// Every window that still exists.
pub fn windows() -> Vec<Rc<Window>> {
    WINDOWS.with(|all| all.borrow().iter().filter_map(|w| w.1.upgrade()).collect())
}

pub fn root(w: &Rc<Window>) -> Part {
    Part(w.tree.borrow().clone().expect("a window has a tree"))
}
pub fn global(w: &Rc<Window>, i: usize) -> Part {
    Part(w.global_trees[i].clone())
}

/// A window of the design. The app holds it with one of these, and it stays
/// as long as someone does or it is shown.
pub trait Handle: Sized {
    #[doc(hidden)]
    fn from_window(w: Rc<Window>) -> Self;
    #[doc(hidden)]
    fn rc(&self) -> &Rc<Window>;

    fn window(&self) -> &Window {
        self.rc()
    }
    fn another(&self) -> Self {
        Self::from_window(self.rc().clone())
    }
    fn weak(&self) -> Weak<Self> {
        Weak { id: self.rc().id.get(), of: PhantomData }
    }
    fn show(&self) -> Result<(), ScreenError> {
        self.window().show()
    }
    fn hide(&self) -> Result<(), ScreenError> {
        self.window().hide()
    }
    fn global<'a, T: Global<'a, Self>>(&'a self) -> T {
        T::get(self)
    }
}

/// The values and callbacks of the design that belong to no element.
pub trait Global<'a, C> {
    fn get(component: &'a C) -> Self;
}

/// Finds a window again, if it still exists. It can travel to other threads,
/// but only finds it in the one the window is in.
pub struct Weak<T> {
    id: u64,
    of: PhantomData<fn() -> T>,
}

impl<T> Clone for Weak<T> {
    fn clone(&self) -> Self {
        Self { id: self.id, of: PhantomData }
    }
}
impl<T> Default for Weak<T> {
    fn default() -> Self {
        Self { id: 0, of: PhantomData }
    }
}

impl<T: Handle> Weak<T> {
    pub fn upgrade(&self) -> Option<T> {
        // The thread may be ending.
        let found = WINDOWS.try_with(|all| all.borrow().iter().find(|w| w.0 == self.id).and_then(|w| w.1.upgrade()));
        found.ok().flatten().map(T::from_window)
    }
    pub fn unwrap(&self) -> T {
        self.upgrade().expect("the window is gone")
    }
}

/// Gives the program its interface: `interface!("ui.bin", ["r0", …])`, files
/// that the build script left in OUT_DIR.
#[macro_export]
macro_rules! interface {
    ($data:literal, [$($r:literal),* $(,)?]) => {
        fn interface() {
            static RESOURCES: &[&[u8]] = &[$(include_bytes!(concat!(env!("OUT_DIR"), "/", $r))),*];
            $crate::unit::load(include_bytes!(concat!(env!("OUT_DIR"), "/", $data)), RESOURCES);
        }
        /// Puts the texts of the interface in a language, "" the original one.
        pub fn select_language(name: &str) -> bool {
            interface();
            $crate::unit::select_language(name)
        }
    };
}

#[macro_export]
macro_rules! window {
    ($name:ident, $number:literal) => {
        pub struct $name($crate::api::Part, std::rc::Rc<$crate::Window>);
        impl $name {
            pub fn new() -> Result<Self, $crate::ScreenError> {
                interface();
                Ok($crate::Handle::from_window($crate::api::create($number)))
            }
        }
        impl $crate::Handle for $name {
            fn from_window(w: std::rc::Rc<$crate::Window>) -> Self {
                Self($crate::api::root(&w), w)
            }
            fn rc(&self) -> &std::rc::Rc<$crate::Window> {
                &self.1
            }
        }
    };
}

#[macro_export]
macro_rules! global {
    ($name:ident, $number:literal, [$($window:ident),*]) => {
        pub struct $name<'a>($crate::api::Part, std::marker::PhantomData<&'a ()>);
        $(impl<'a> $crate::Global<'a, $window> for $name<'a> {
            fn get(w: &'a $window) -> Self {
                Self($crate::api::global($crate::Handle::rc(w), $number), std::marker::PhantomData)
            }
        })*
    };
}

/// The fields of a struct, in alphabetical order.
#[macro_export]
macro_rules! fields {
    ($name:ident { $($f:ident),* }) => {
        impl $crate::Slot for $name {
            fn into_value(self) -> $crate::Value {
                $crate::Value::structure([$($crate::Slot::into_value(self.$f)),*])
            }
            #[allow(unused_assignments)]
            fn from_value(v: &$crate::Value) -> Self {
                let mut i = 0;
                $(let $f = $crate::Slot::from_value(&v.field(i)); i += 1;)*
                Self { $($f),* }
            }
        }
    };
}
