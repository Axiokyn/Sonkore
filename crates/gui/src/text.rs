//! Texts: which font, how big they are, where each letter goes, and letters
//! turned into pixels.
//!
//! Parley chooses the letters and cuts the lines. What is decided here: which
//! lines are seen, where the three dots go, and how letters are painted.

use crate::draw::{self, Canvas, Paint, Rect, Shape, Solid, Stencil, Texture};
use crate::image::PixelRgba;
use crate::unit;
use crate::value::{Color, SharedText};
use parley::editing::{Cursor, Selection};
use parley::fontique::{self, Blob, GenericFamily, QueryFamily};
use parley::style::{FontFamily, FontFamilyName, LineHeight, OverflowWrap, TextWrapMode, WordBreak};
use parley::{Affinity, AlignmentOptions, FontData, PositionedLayoutItem, StyleProperty};
use skrifa::MetadataProvider;
use skrifa::instance::Size;
use std::cell::RefCell;
use std::collections::HashMap;
use std::num::NonZeroU16;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// When nobody says the size.
pub const DEFAULT_SIZE: f32 = 12.0;

/// How a text looks, but for its colour.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Style {
    /// "": the one of the system.
    pub family: SharedText,
    /// 0: normal.
    pub weight: i32,
    pub size: f32,
    pub spacing: f32,
    /// How many times its natural height a line has.
    pub line: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Wrap {
    #[default]
    No,
    Word,
    Char,
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Side {
    #[default]
    Start,
    Center,
    End,
}

/// A font chosen for a family and a weight.
struct Found {
    font: fontique::QueryFont,
    /// The height of a line for a size of 1.
    line: Option<f32>,
}

/// A font at a size, ready to paint its letters.
struct Face {
    font: FontData,
    key: swash::CacheKey,
    offset: u32,
    size: f32,
    coords: Box<[i16]>,
    skew: Option<f32>,
    /// Some letters have colours of their own.
    colored: bool,
}

/// The pixels of a letter.
struct Glyph {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    pixels: Ink,
    used: u32,
}

enum Ink {
    None,
    Mask(Box<[u8]>),
    Colors(Box<[PixelRgba]>),
}

impl Glyph {
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + match &self.pixels {
                Ink::None => 0,
                Ink::Mask(m) => m.len(),
                Ink::Colors(c) => c.len() * 4,
            }
    }
}

/// The face, the letter, the part of a pixel it is moved, and the colour of
/// the text if it matters.
type GlyphKey = (u32, NonZeroU16, u8, u32);

/// Letters kept, in bytes; with more, the ones that are not being used go.
const KEPT: usize = 1 << 20;
/// Places a letter can start at in a pixel.
const PLACES: i32 = 4;

struct Fonts {
    context: parley::FontContext,
    layouts: parley::LayoutContext<()>,
    found: HashMap<(SharedText, i32), Option<Found>>,
    faces: Vec<Face>,
    glyphs: HashMap<GlyphKey, Glyph>,
    bytes: usize,
    frame: u32,
    scaler: swash::scale::ScaleContext,
}

thread_local! {
    static FONTS: RefCell<Option<Fonts>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Fonts) -> R) -> R {
    FONTS.with(|c| f(c.borrow_mut().get_or_insert_with(Fonts::new)))
}

/// What the letters used from now on are for: the ones of two frames ago can go.
pub fn begin_frame() {
    FONTS.with(|f| {
        let Some(f) = &mut *f.borrow_mut() else { return };
        f.frame = f.frame.wrapping_add(1);
        if f.bytes > KEPT {
            let frame = f.frame;
            f.glyphs.retain(|_, g| frame.wrapping_sub(g.used) <= 2);
            f.bytes = f.glyphs.values().map(Glyph::bytes).sum();
        }
    })
}

const FAMILIES: [GenericFamily; 2] = [GenericFamily::SystemUi, GenericFamily::SansSerif];

impl Fonts {
    fn new() -> Self {
        let mut context = parley::FontContext::new();
        for &r in &unit::unit().unit.fonts {
            context.collection.register_fonts(Blob::new(Arc::new(unit::resource(r))), None);
        }
        Self {
            context,
            layouts: parley::LayoutContext::new(),
            found: HashMap::new(),
            faces: Vec::new(),
            glyphs: HashMap::new(),
            bytes: 0,
            frame: 0,
            scaler: swash::scale::ScaleContext::new(),
        }
    }

    fn find(&mut self, s: &Style) -> Option<&Found> {
        let context = &mut self.context;
        self.found
            .entry((s.family.clone(), s.weight))
            .or_insert_with(|| {
                let mut query = context.collection.query(&mut context.source_cache);
                let named = (!s.family.is_empty()).then(|| QueryFamily::from(s.family.as_str()));
                query.set_families(named.into_iter().chain(FAMILIES.map(QueryFamily::Generic)));
                query.set_attributes(fontique::Attributes {
                    weight: match s.weight {
                        0 => Default::default(),
                        w => fontique::FontWeight::new(w as f32),
                    },
                    ..Default::default()
                });
                let mut font = None;
                query.matches_with(|f| {
                    font = Some(f.clone());
                    fontique::QueryStatus::Stop
                });
                let font = font?;
                let face = skrifa::FontRef::from_index(font.blob.data(), font.index).ok()?;
                let place = face.axes().location(font.synthesis.variation_settings());
                let m = face.metrics(Size::unscaled(), &place);
                let em = m.units_per_em as f32;
                let line = (em > 0.0).then(|| (m.ascent - m.descent + m.leading) / em);
                Some(Found { font, line })
            })
            .as_ref()
    }

    /// The height of a line for a size of 1.
    fn line_ratio(&mut self, s: &Style) -> Option<f32> {
        Some(self.find(s)?.line? * s.line.unwrap_or(1.0))
    }

    /// `whole_words`: never cut in the middle of one, not even if it does not fit.
    fn shape(&mut self, s: &Style, wrap: Wrap, whole_words: bool, scale: f32, text: &str) -> parley::Layout<()> {
        let ratio = self.line_ratio(s);
        let mut b = self.layouts.ranged_builder(&mut self.context, text, scale, false);
        if let Some(r) = ratio {
            b.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(r)));
        }
        let generic = FAMILIES.map(FontFamilyName::Generic);
        let mut families = Vec::with_capacity(3);
        if !s.family.is_empty() {
            families.push(FontFamilyName::named(s.family.as_str()));
        }
        families.extend(generic);
        b.push_default(FontFamily::List(families.into()));
        if s.weight != 0 {
            b.push_default(StyleProperty::FontWeight(parley::style::FontWeight::new(s.weight as f32)));
        }
        b.push_default(StyleProperty::LetterSpacing(s.spacing));
        b.push_default(StyleProperty::FontSize(s.size));
        b.push_default(StyleProperty::WordBreak(match wrap {
            Wrap::No => WordBreak::KeepAll,
            Wrap::Word => WordBreak::Normal,
            Wrap::Char => WordBreak::BreakAll,
        }));
        b.push_default(StyleProperty::OverflowWrap(match wrap {
            Wrap::Word | Wrap::Char if !whole_words => OverflowWrap::Anywhere,
            _ => OverflowWrap::Normal,
        }));
        if wrap == Wrap::No {
            b.push_default(StyleProperty::TextWrapMode(TextWrapMode::NoWrap));
        }
        b.build(text)
    }

    /// The number of a font at a size.
    fn face(&mut self, font: &FontData, size: f32, coords: &[i16], skew: Option<f32>) -> u32 {
        let same = |f: &Face| f.font.data.id() == font.data.id() && f.font.index == font.index;
        let found = self.faces.iter().position(|f| same(f) && f.size == size && *f.coords == *coords && f.skew == skew);
        if let Some(i) = found {
            return i as u32;
        }
        let (key, offset, colored) = match self.faces.iter().find(|f| same(f)) {
            Some(f) => (f.key, f.offset, f.colored),
            None => match swash::FontRef::from_index(font.data.data(), font.index as usize) {
                Some(f) => (f.key, f.offset, f.table(swash::tag_from_bytes(b"COLR")).is_some()),
                None => (swash::CacheKey::new(), u32::MAX, false),
            },
        };
        self.faces.push(Face { font: font.clone(), key, offset, size, coords: coords.into(), skew, colored });
        self.faces.len() as u32 - 1
    }

    fn glyph(&mut self, face: u32, id: NonZeroU16, place: u8, color: Color) -> &Glyph {
        let f = &self.faces[face as usize];
        let rgb = if f.colored { color.bits() & 0xff_ffff } else { 0 };
        let g = self.glyphs.entry((face, id, place, rgb)).or_insert_with(|| {
            let g = paint_glyph(&mut self.scaler, f, id, place, rgb).unwrap_or(Glyph {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                pixels: Ink::None,
                used: 0,
            });
            self.bytes += g.bytes();
            g
        });
        g.used = self.frame;
        g
    }
}

fn paint_glyph(
    context: &mut swash::scale::ScaleContext,
    f: &Face,
    id: NonZeroU16,
    place: u8,
    rgb: u32,
) -> Option<Glyph> {
    use swash::scale::{Render, Source, StrikeWith, image::Content};
    if f.offset == u32::MAX {
        return None;
    }
    let font = swash::FontRef { data: f.font.data.data(), offset: f.offset, key: f.key };
    let mut scaler = context.builder(font).size(f.size).normalized_coords(&*f.coords).build();
    let mut render = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]);
    render
        .format(zeno::Format::Alpha)
        .offset(zeno::Vector::new(place as f32 / PLACES as f32, 0.0))
        .transform(f.skew.map(|d| zeno::Transform::skew(zeno::Angle::from_degrees(d), zeno::Angle::ZERO)))
        .default_color([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255]);
    let image = render.render(&mut scaler, id.get())?;
    let p = image.placement;
    let pixels = match image.content {
        Content::Color => {
            let mut all: Vec<PixelRgba> = bytemuck::pod_collect_to_vec(&image.data);
            if matches!(image.source, Source::ColorBitmap(_)) {
                for p in &mut all {
                    let by = |c: u8| ((c as u16 * p.a as u16 + 127) / 255) as u8;
                    *p = PixelRgba::new(by(p.r), by(p.g), by(p.b), p.a);
                }
            }
            Ink::Colors(all.into())
        }
        _ => Ink::Mask(image.data.into()),
    };
    Some(Glyph { left: p.left, top: p.top, width: p.width as i32, height: p.height as i32, pixels, used: 0 })
}

struct Paragraph {
    range: Range<usize>,
    y: f32,
    layout: parley::Layout<()>,
    /// Where the control characters are: they are not painted.
    controls: Box<[usize]>,
}

/// Where the lines were cut, and for what. In pixels.
struct Lines {
    width: Option<f32>,
    side: Side,
    dots: Option<Dots>,
    size: [f32; 2],
}

/// The three dots of a text that does not fit.
struct Dots {
    id: u32,
    advance: f32,
    font: FontData,
}

/// The place a text is given, and what is done with the one that does not fit.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Space {
    pub width: f32,
    pub height: f32,
    pub across: Side,
    pub down: Side,
    /// It ends in three dots, instead of being cut.
    pub elide: bool,
}

/// What is selected and where the caret is, for the texts that are written.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Marks {
    pub selected: Range<usize>,
    /// The byte it is at, if it belongs to the line above, and its width.
    pub caret: Option<(usize, bool, f32)>,
}

/// A text with its letters chosen.
pub struct Text {
    text: SharedText,
    style: Style,
    wrap: Wrap,
    scale: f32,
    paragraphs: Vec<Paragraph>,
    lines: Option<Lines>,
    /// Its size without a width.
    natural: Option<[f32; 2]>,
    /// The narrowest it can be, and the widest it wants to be.
    widths: Option<[f32; 2]>,
    placed: Option<(Space, Marks, Rc<Placed>)>,
}

/// Where the letters of a text go, in pixels from its element.
#[derive(Default)]
pub struct Placed {
    /// Behind the selected ones.
    selected: Vec<[f32; 4]>,
    runs: Vec<Run>,
    letters: Vec<At>,
    caret: Option<[f32; 4]>,
    /// Nothing is painted out of the element.
    pub clipped: bool,
}

/// The same one, as it is only laid again when something changes.
impl PartialEq for Placed {
    fn eq(&self, o: &Self) -> bool {
        std::ptr::eq(self, o)
    }
}

struct Run {
    face: u32,
    letters: Range<u32>,
    /// The top of its paragraph.
    top: f32,
    selected: bool,
    /// Only from one place to another.
    part: Option<[f32; 2]>,
}

struct At {
    id: NonZeroU16,
    x: f32,
    y: f32,
}

fn paragraphs(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    text.split('\n').map(move |p| {
        let from = start;
        start += p.len() + 1;
        from..from + p.strip_suffix('\r').unwrap_or(p).len()
    })
}

/// The size of a letter, and of a line of this text.
pub fn letter_size(s: &Style, c: char) -> [f32; 2] {
    with(|f| {
        let font = &f.find(s)?.font;
        let id = font.charmap()?.map(c)?;
        let face = skrifa::FontRef::from_index(font.blob.data(), font.index).ok()?;
        let place = face.axes().location(font.synthesis.variation_settings());
        let width = face.glyph_metrics(Size::new(s.size), &place).advance_width(id.into())?;
        let m = face.metrics(Size::new(s.size), &place);
        Some([width, (m.ascent - m.descent) * s.line.unwrap_or(1.0)])
    })
    .unwrap_or_default()
}

/// Ascent, height of the capitals, descent and height of an x.
pub fn metrics(s: &Style) -> [f32; 4] {
    with(|f| {
        let font = &f.find(s)?.font;
        let face = skrifa::FontRef::from_index(font.blob.data(), font.index).ok()?;
        let place = face.axes().location(font.synthesis.variation_settings());
        let m = face.metrics(Size::unscaled(), &place);
        let all = [m.ascent, m.cap_height.unwrap_or_default(), m.descent, m.x_height.unwrap_or_default()];
        Some(all.map(|v| v * s.size / m.units_per_em as f32))
    })
    .unwrap_or_default()
}

/// The height of a text that is only a line.
pub fn line_height(s: &Style) -> Option<f32> {
    with(|f| f.line_ratio(s)).map(|r| s.size * r)
}

fn fits(bottom: f32, height: f32) -> bool {
    bottom <= height + LITTLE
}

impl Text {
    pub fn new(text: SharedText, style: Style, wrap: Wrap, scale: f32) -> Self {
        let paragraphs = with(|f| {
            paragraphs(&text)
                .map(|range| {
                    let part = &text[range.clone()];
                    Paragraph {
                        y: 0.0,
                        layout: f.shape(&style, wrap, false, scale, part),
                        controls: part.char_indices().filter(|c| c.1.is_control()).map(|c| c.0).collect(),
                        range,
                    }
                })
                .collect()
        });
        Self { text, style, wrap, scale, paragraphs, lines: None, natural: None, widths: None, placed: None }
    }

    pub fn is(&self, text: &SharedText, style: &Style, wrap: Wrap, scale: f32) -> bool {
        self.wrap == wrap && self.scale == scale && self.text == *text && self.style == *style
    }

    /// Its size when it can be this wide, or as wide as it wants.
    pub fn size(&mut self, width: Option<f32>) -> [f32; 2] {
        if let (None, Some(s)) = (width, self.natural) {
            return s;
        }
        let scale = self.scale;
        let size = self.cut(width, Side::Start, false).size.map(|v| v / scale);
        if width.is_none() {
            self.natural = Some(size);
        }
        size
    }

    /// The width of its longest word, and the one it has in a single line.
    pub fn widths(&mut self) -> [f32; 2] {
        if let Some(w) = self.widths {
            return w;
        }
        let style = Style { line: None, ..self.style.clone() };
        let [min, max] = with(|f| {
            paragraphs(&self.text).fold([0.0f32; 2], |[min, max], range| {
                let w = f.shape(&style, Wrap::Word, true, self.scale, &self.text[range]).calculate_content_widths();
                [min.max(w.min), max.max(w.max)]
            })
        });
        *self.widths.insert([min / self.scale, max / self.scale])
    }

    fn cut(&mut self, width: Option<f32>, side: Side, elide: bool) -> &Lines {
        let width = width.map(|w| w * self.scale);
        let same = |l: &Lines| l.width == width && l.side == side && l.dots.is_some() == (elide && width.is_some());
        if !self.lines.as_ref().is_some_and(same) {
            let dots = (elide && width.is_some()).then(|| self.dots()).flatten();
            let mut y = 0.0;
            for p in &mut self.paragraphs {
                p.layout.break_all_lines(width);
                let side = match side {
                    Side::Start => parley::Alignment::Left,
                    Side::Center => parley::Alignment::Center,
                    Side::End => parley::Alignment::Right,
                };
                p.layout.align(side, AlignmentOptions::default());
                p.y = y;
                y += p.layout.height();
            }
            let widest = self.paragraphs.iter().map(|p| p.layout.full_width()).fold(0.0, f32::max);
            let height = self.paragraphs.last().map_or(0.0, |p| p.y + p.layout.height());
            self.lines = Some(Lines { width, side, dots, size: [widest, height] });
        }
        self.lines.as_ref().unwrap()
    }

    fn dots(&self) -> Option<Dots> {
        let mut layout = with(|f| f.shape(&self.style, self.wrap, false, self.scale, "…"));
        layout.break_all_lines(None);
        let line = layout.lines().next()?;
        let PositionedLayoutItem::GlyphRun(run) = line.items().next()? else { return None };
        let g = run.positioned_glyphs().next()?;
        Some(Dots { id: g.id, advance: g.advance, font: run.run().font().clone() })
    }

    /// How far down the first line starts.
    fn top(&self, s: &Space) -> f32 {
        let height = self.lines.as_ref().map_or(0.0, |l| l.size[1]);
        match s.down {
            Side::Start => 0.0,
            Side::Center => (s.height * self.scale - height) / 2.0,
            Side::End => s.height * self.scale - height,
        }
    }

    /// Where everything goes.
    pub fn place(&mut self, space: &Space, marks: &Marks) -> Rc<Placed> {
        if let Some((s, m, p)) = &self.placed {
            if s == space && m == marks {
                return p.clone();
            }
        }
        self.cut(Some(space.width), space.across, space.elide);
        let p = Rc::new(with(|f| self.lay(f, space, marks)));
        self.placed = Some((*space, marks.clone(), p.clone()));
        p
    }

    fn lay(&self, fonts: &mut Fonts, space: &Space, marks: &Marks) -> Placed {
        let (width, height) = (space.width * self.scale, space.height * self.scale);
        let mut out = Placed { clipped: !space.elide, ..Default::default() };
        let top = self.top(space);
        let dots = self.lines.as_ref().and_then(|l| l.dots.as_ref());
        let first = self.paragraphs.first().and_then(|p| p.layout.lines().next());
        if first.is_some_and(|l| !fits(l.metrics().block_max_coord, height)) {
            out.clipped = true;
        }
        // With dots, only the lines that fit are painted.
        let inside = |p: &Paragraph, from: f32, to: f32| {
            let y = top + p.y;
            dots.is_none() || (fits(y + to, height) && y + from >= -LITTLE)
        };
        let last = dots.map(|_| {
            let mut all = self.paragraphs.iter().enumerate().rev().flat_map(|(i, p)| {
                let n = p.layout.lines().len();
                (0..n).rev().map(move |k| (i, k))
            });
            let end = all.clone().next();
            let seen = all.find(|&(i, k)| {
                let p = &self.paragraphs[i];
                p.layout.get(k).is_some_and(|l| inside(p, l.metrics().block_min_coord, l.metrics().block_max_coord))
            });
            let last = seen.unwrap_or((0, 0));
            (last, end.is_some_and(|e| e != last))
        });

        let mut spans = Vec::new();
        if !marks.selected.is_empty() {
            self.select(&marks.selected, top, &mut spans);
            out.selected.extend(spans.iter().map(|s| s.area));
        }
        for (i, p) in self.paragraphs.iter().enumerate() {
            let y = top + p.y;
            let n = p.layout.lines().len();
            let (end, more) = match last {
                Some((l, _)) if i > l.0 => break,
                Some((l, more)) if i == l.0 => (l.1, more),
                _ => (n.saturating_sub(1), false),
            };
            for (k, line) in p.layout.lines().enumerate().take(end + 1) {
                let m = line.metrics();
                if k != end && !inside(p, m.block_min_coord, m.block_max_coord) {
                    continue;
                }
                let cut = match dots {
                    Some(d) if k == end => End::new(d, &line, p.layout.is_rtl(), more, width),
                    _ => None,
                };
                let spans: Vec<_> = spans.iter().filter(|s| s.line == (i, k)).map(|s| s.across()).collect();
                let hidden = p.hidden(&line);
                let mut hidden = hidden.iter();
                let mut number = 0;
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(run) = item else { continue };
                    let from = out.letters.len() as u32;
                    for g in run.positioned_glyphs() {
                        let shown = hidden.next() != Some(&true);
                        let kept = cut.as_ref().is_none_or(|c| c.keeps(g.x, g.advance));
                        let id = NonZeroU16::new(g.id as u16);
                        if let (true, Some(id)) = (shown && kept, id) {
                            out.letters.push(At { id, x: g.x, y: g.y });
                        }
                    }
                    let r = run.run();
                    let coords = bytemuck::cast_slice(r.normalized_coords());
                    let to = out.letters.len() as u32;
                    if to > from {
                        let face = fonts.face(r.font(), r.font_size(), coords, r.synthesis().skew());
                        let x = run.offset()..run.offset() + run.advance();
                        parts(&x, &spans, |selected, part| {
                            out.runs.push(Run { face, letters: from..to, top: y, selected, part });
                        });
                    }
                    if let (Some(d), Some(c)) = (dots, &cut) {
                        if let (true, Some(id)) = (c.run == number, NonZeroU16::new(d.id as u16)) {
                            let face = fonts.face(&d.font, r.font_size(), coords, None);
                            out.letters.push(At { id, x: c.x, y: run.baseline() });
                            out.runs.push(Run { face, letters: to..to + 1, top: y, selected: false, part: None });
                        }
                    }
                    number += 1;
                }
            }
        }
        out.caret = marks.caret.map(|(at, above, width)| self.caret_at(at, above, width * self.scale, top));
        out
    }

    fn select(&self, range: &Range<usize>, top: f32, out: &mut Vec<Span>) {
        for (i, p) in self.paragraphs.iter().enumerate() {
            let (from, to) = (range.start.max(p.range.start), range.end.min(p.range.end));
            if from >= to {
                continue;
            }
            let at = |b: usize| Cursor::from_byte_index(&p.layout, b - p.range.start, Affinity::default());
            Selection::new(at(from), at(to)).geometry_with(&p.layout, |r, line| {
                let (x0, x1) = ((r.x0 as f32).round(), (r.x1 as f32).round());
                if x1 > x0 {
                    let y = r.y0 as f32 + (top + p.y);
                    out.push(Span { line: (i, line), area: [x0, y, x1 - x0, r.height() as f32] });
                }
            });
        }
        out.sort_by(|a, b| a.line.cmp(&b.line).then(a.area[0].total_cmp(&b.area[0])));
    }

    fn caret_at(&self, at: usize, above: bool, width: f32, top: f32) -> [f32; 4] {
        let Some(p) = self.paragraphs.iter().take_while(|p| p.range.start <= at).last() else {
            return [0.0, 0.0, 1.0, 1.0];
        };
        let affinity = if above { Affinity::Upstream } else { Affinity::Downstream };
        let c = Cursor::from_byte_index(&p.layout, (at - p.range.start).min(p.range.len()), affinity);
        let r = c.geometry(&p.layout, width);
        [r.x0 as f32, r.y0 as f32 + top + p.y, r.width() as f32, r.height() as f32]
    }

    /// Where the caret goes at a byte, and if it belongs to the line above.
    pub fn caret(&mut self, space: &Space, at: usize, above: bool, width: f32) -> [f32; 4] {
        if space.width <= 0.0 || space.height <= 0.0 {
            return [0.0, 0.0, 1.0, self.style.size];
        }
        self.cut(Some(space.width), space.across, space.elide);
        let top = self.top(space);
        self.caret_at(at, above, width * self.scale, top).map(|v| v / self.scale)
    }

    /// The byte at a place, and if it belongs to the line above.
    pub fn byte_at(&mut self, space: &Space, x: f32, y: f32) -> (usize, bool) {
        let (x, y) = (x * self.scale, y * self.scale);
        if space.width <= 0.0 || space.height <= 0.0 || y < 0.0 {
            return (0, false);
        }
        self.cut(Some(space.width), space.across, space.elide);
        let y = y - self.top(space);
        let found = self.paragraphs.iter().find(|p| y < p.y + p.layout.height());
        let Some(p) = found.or(self.paragraphs.last()) else { return (0, true) };
        let c = Cursor::from_point(&p.layout, x, y - p.y);
        (p.range.start + c.index(), c.affinity() == Affinity::Upstream)
    }
}

impl Paragraph {
    /// Which letters of a line are control characters; empty if none.
    fn hidden(&self, line: &parley::layout::Line<'_, ()>) -> Vec<bool> {
        let range = line.text_range();
        if !self.controls.iter().any(|c| range.contains(c)) {
            return Vec::new();
        }
        let clusters = line.runs().flat_map(|r| r.visual_clusters().collect::<Vec<_>>());
        clusters
            .flat_map(|c| {
                let hidden = self.controls.binary_search(&c.text_range().start).is_ok();
                c.glyphs().map(move |_| hidden).collect::<Vec<_>>()
            })
            .collect()
    }
}

/// A piece of a line that is selected.
struct Span {
    line: (usize, usize),
    area: [f32; 4],
}

impl Span {
    fn across(&self) -> Range<f32> {
        self.area[0]..self.area[0] + self.area[2]
    }
}

/// The pieces of some letters that are selected and the ones that are not.
fn parts(run: &Range<f32>, spans: &[Range<f32>], mut f: impl FnMut(bool, Option<[f32; 2]>)) {
    if run.end <= run.start || !spans.iter().any(|s| s.start < run.end && s.end > run.start) {
        return f(false, None);
    }
    if spans.iter().any(|s| s.start <= run.start && s.end >= run.end) {
        return f(true, None);
    }
    let mut piece = |selected, from: f32, to: f32| {
        if to > from {
            f(selected, Some([from, to]));
        }
    };
    let mut x = run.start;
    for s in spans.iter().filter(|s| s.end > run.start && s.start < run.end) {
        let (from, to) = (s.start.max(run.start), s.end.min(run.end));
        piece(false, x, from);
        piece(true, from, to);
        x = to;
    }
    piece(false, x, run.end);
}

/// The end of a line that does not fit, with its dots.
struct End {
    /// The letters that are left are between these two places.
    kept: Range<f32>,
    /// Where the dots go, and the run whose font they have.
    x: f32,
    run: usize,
}

impl End {
    /// `more`: there are lines after it that are not seen. `None` if it can
    /// stay as it is.
    fn new(d: &Dots, line: &parley::layout::Line<'_, ()>, rtl: bool, more: bool, width: f32) -> Option<Self> {
        // Every letter, from left to right: where it starts and ends, and its run.
        let mut letters: Vec<(f32, f32, usize)> = Vec::new();
        let runs = line.items().filter_map(|i| match i {
            PositionedLayoutItem::GlyphRun(run) => Some(run),
            _ => None,
        });
        for (i, run) in runs.enumerate() {
            letters.extend(run.positioned_glyphs().map(|g| (g.x, g.x + g.advance, i)));
        }
        let m = line.metrics();
        // Spaces at the end do not need a place.
        let left = m.inline_min_coord + m.offset;
        let over = if rtl {
            left + m.hanging_advance < -LITTLE
        } else {
            left + m.advance - m.hanging_advance > width + LITTLE
        };
        if letters.is_empty() || !(over || more) {
            return None;
        }
        if rtl {
            let first = letters.iter().position(|l| l.0 >= d.advance);
            let (x, run) = first.map_or((width, letters.len() - 1), |i| (letters[i].0, i));
            return Some(Self { kept: x..f32::MAX, x: x - d.advance, run: letters[run].2 });
        }
        let last = letters.iter().rposition(|l| l.1 <= width - d.advance);
        let (x, run) = last.map_or((left.max(0.0), 0), |i| (letters[i].1, i));
        Some(Self { kept: f32::MIN..x, x, run: letters[run].2 })
    }

    fn keeps(&self, x: f32, advance: f32) -> bool {
        // Its middle, so that the last digit does not matter.
        self.kept.contains(&(x + advance / 2.0))
    }
}

/// Less than this out of its place is not seen, in pixels.
const LITTLE: f32 = 0.5;

/// The colours a text is painted with.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Inks {
    pub text: Color,
    pub selected: Color,
    pub behind_selected: Color,
}

impl Placed {
    /// `at`: where the element is, in pixels. `clip`: out of it nothing is
    /// painted. `alpha`: of what is around, for the letters.
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        at: [f32; 2],
        clip: Rect,
        rounds: &[Shape],
        inks: &Inks,
        alpha: f32,
        part: impl Fn([f32; 2]) -> [i32; 2],
    ) {
        let area = |[x, y, w, h]: [f32; 4]| draw::Area::new(x + at[0], y + at[1], w, h).round();
        let mut fill = |area: Rect, c: Color| {
            if let Some(r) = area.and(&clip) {
                let c = draw::premultiply(c);
                if c >> 24 != 0 {
                    canvas.paint(r, rounds, &Solid(c));
                }
            }
        };
        for s in &self.selected {
            fill(area(*s), inks.behind_selected);
        }
        with(|f| {
            for run in &self.runs {
                let c = if run.selected { inks.selected } else { inks.text };
                let faded = match alpha < 1.0 {
                    true => draw::with_opacity(c, (alpha.max(0.0) * 255.0 + 0.5) as u32),
                    false => c,
                };
                let paint = Paint::Solid(draw::premultiply(faded));
                let mut clip = clip;
                if let Some([x0, x1]) = run.part.map(&part) {
                    (clip.x0, clip.x1) = (clip.x0.max(x0), clip.x1.min(x1));
                }
                for l in &self.letters[run.letters.start as usize..run.letters.end as usize] {
                    let quarters = ((at[0] + l.x) * PLACES as f32).round() as i32;
                    let (x, place) = (quarters.div_euclid(PLACES), quarters.rem_euclid(PLACES) as u8);
                    let y = (at[1] + l.y + run.top).round() as i32;
                    let g = f.glyph(run.face, l.id, place, c);
                    let (x, y) = (x + g.left, y - g.top);
                    let all = Rect::new(x, y, x + g.width, y + g.height);
                    let Some(r) = all.and(&clip) else { continue };
                    if !canvas.touches(&r) {
                        continue;
                    }
                    match &g.pixels {
                        Ink::None => {}
                        Ink::Mask(mask) => canvas.paint(r, rounds, &Stencil { mask, area: all, paint: &paint }),
                        Ink::Colors(pixels) => {
                            let size = [g.width, g.height];
                            let alpha = faded.alpha() as u32;
                            let what = Texture { pixels, size, premultiplied: true, to: all, tint: None, alpha };
                            canvas.paint(r, rounds, &what);
                        }
                    }
                }
            }
        });
        if let Some(c) = self.caret {
            fill_caret(canvas, area(c), clip, rounds, inks.text);
        }
    }
}

fn fill_caret(canvas: &mut Canvas, area: Rect, clip: Rect, rounds: &[Shape], c: Color) {
    if let Some(r) = area.and(&clip) {
        canvas.paint(r, rounds, &Solid(draw::premultiply(c)));
    }
}
