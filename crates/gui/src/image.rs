//! Pictures: the ones of the design and the ones the app makes.

use resvg::{tiny_skia, usvg};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
#[repr(C)]
pub struct PixelRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl PixelRgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// The pixels of a picture. They can go to another thread, and copying it
/// does not copy them until one of the two is changed.
#[derive(Clone, Debug)]
pub struct PixelBuffer<P> {
    width: u32,
    height: u32,
    pixels: Arc<Vec<P>>,
}

impl<P> PixelBuffer<P> {
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn as_slice(&self) -> &[P] {
        &self.pixels
    }
}

impl<P: Clone + Default> PixelBuffer<P> {
    pub fn new(width: u32, height: u32) -> Self {
        let n = width as usize * height as usize;
        Self { width, height, pixels: Arc::new(vec![P::default(); n]) }
    }
    pub fn pixels_mut(&mut self) -> &mut [P] {
        Arc::make_mut(&mut self.pixels).as_mut_slice()
    }
}

impl PixelBuffer<PixelRgba> {
    /// Copies pixels of four bytes each.
    pub fn clone_from_slice(bytes: &[u8], width: u32, height: u32) -> Self {
        let pixels: Vec<_> = bytes.as_chunks().0.iter().map(|&[r, g, b, a]| PixelRgba { r, g, b, a }).collect();
        assert_eq!(pixels.len(), width as usize * height as usize);
        Self { width, height, pixels: Arc::new(pixels) }
    }
    pub fn as_bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.pixels)
    }
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        bytemuck::cast_slice_mut(self.pixels_mut())
    }
}

// Four bytes and nothing else.
unsafe impl bytemuck::Zeroable for PixelRgba {}
unsafe impl bytemuck::Pod for PixelRgba {}

pub type Pixels = PixelBuffer<PixelRgba>;

#[allow(clippy::large_enum_variant)]
enum Kind {
    Pixels { pixels: Pixels, premultiplied: bool },
    Drawing(usvg::Tree),
}

struct Picture {
    kind: Kind,
    /// A drawing at the sizes it has been painted, the last one first.
    painted: RefCell<Vec<([u32; 2], Pixels)>>,
}

/// A picture, or none.
#[derive(Clone, Default)]
pub struct Image(Option<Rc<Picture>>);

impl PartialEq for Image {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            (Some(a), Some(b)) => {
                Rc::ptr_eq(a, b)
                    || matches!((&a.kind, &b.kind), (Kind::Pixels { pixels: a, .. }, Kind::Pixels { pixels: b, .. })
                        if Arc::ptr_eq(&a.pixels, &b.pixels))
            }
            (None, None) => true,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let [w, h] = self.dims();
        write!(f, "Image({w}x{h})")
    }
}

/// A picture is painted at a few sizes at most.
const SIZES: usize = 4;

impl Image {
    fn of(kind: Kind) -> Self {
        Self(Some(Rc::new(Picture { kind, painted: RefCell::default() })))
    }
    pub fn from_pixels(pixels: Pixels) -> Self {
        Self::of(Kind::Pixels { pixels, premultiplied: false })
    }
    pub fn from_premultiplied(pixels: Pixels) -> Self {
        Self::of(Kind::Pixels { pixels, premultiplied: true })
    }

    pub fn from_resource(bytes: &[u8], kind: &str) -> Self {
        match kind {
            "svg" => match usvg::Tree::from_data(bytes, &usvg::Options::default()) {
                Ok(t) => Self::of(Kind::Drawing(t)),
                Err(_) => Self::default(),
            },
            _ => match tiny_skia::Pixmap::decode_png(bytes) {
                Ok(p) => Self::from_premultiplied(Pixels::clone_from_slice(p.data(), p.width(), p.height())),
                Err(_) => Self::default(),
            },
        }
    }

    /// Its own size, in pixels.
    pub fn size(&self) -> crate::screen::PhysicalSize {
        let [width, height] = self.dims();
        crate::screen::PhysicalSize { width, height }
    }
    pub fn dims(&self) -> [u32; 2] {
        match self.0.as_deref() {
            None => [0; 2],
            Some(Picture { kind: Kind::Pixels { pixels, .. }, .. }) => [pixels.width, pixels.height],
            Some(Picture { kind: Kind::Drawing(t), .. }) => {
                let s = t.size().to_int_size();
                [s.width(), s.height()]
            }
        }
    }

    /// Its pixels, a drawing painted to fit in a size; and if their colours
    /// are already multiplied by their alpha.
    pub fn pixels(&self, fit: [u32; 2]) -> Option<(Pixels, bool)> {
        let p = self.0.as_deref()?;
        let tree = match &p.kind {
            Kind::Pixels { pixels, premultiplied } => return Some((pixels.clone(), *premultiplied)),
            Kind::Drawing(t) => t,
        };
        let mut all = p.painted.borrow_mut();
        if let Some(i) = all.iter().position(|x| x.0 == fit) {
            all[..=i].rotate_right(1);
            return Some((all[0].1.clone(), true));
        }
        let size = tree.size().to_int_size().scale_to(tiny_skia::IntSize::from_wh(fit[0], fit[1])?);
        let mut out = Pixels::new(size.width(), size.height());
        let scale = tiny_skia::Transform::from_scale(
            size.width() as f32 / tree.size().width(),
            size.height() as f32 / tree.size().height(),
        );
        let mut map = tiny_skia::PixmapMut::from_bytes(out.bytes_mut(), size.width(), size.height())?;
        resvg::render(tree, scale, &mut map);
        all.truncate(SIZES - 1);
        all.insert(0, (fit, out.clone()));
        Some((out, true))
    }
}
