//! The envelope of type 1: straight lines, in decibels, between points that
//! are said as differences from where a line without them would go.

use crate::bits::{Bits, length};
use crate::book::Book;
use crate::decibels::DECIBELS;
use crate::{Error, invalid};

/// The most points that there may be.
pub const POINTS: usize = 65;

pub struct Floor1 {
    /// The class of each group of points.
    groups: Vec<Class>,
    multiplier: i32,
    points: Vec<Point>,
    /// The points from left to right.
    order: Vec<u8>,
}

#[derive(Clone)]
struct Class {
    /// How many points each group has.
    count: usize,
    /// How many bits of `chooser`'s entry choose the book of each point.
    bits: u32,
    chooser: usize,
    /// None: the point is always 0.
    books: [Option<usize>; 8],
}

struct Point {
    x: i32,
    /// Of those before in the list, the nearest at either side.
    neighbours: [u8; 2],
}

/// What a packet says of it.
pub struct Curve {
    /// Height of each point; None: the line passes over it.
    heights: [Option<u8>; POINTS],
}

impl Default for Curve {
    fn default() -> Curve {
        Curve { heights: [None; POINTS] }
    }
}

impl Floor1 {
    pub fn parse(bits: &mut Bits, books: &[Book]) -> Result<Floor1, Error> {
        let list = (0..bits.need(5)?).map(|_| Ok(bits.need(4)? as usize)).collect::<Result<Vec<_>, Error>>()?;
        let mut classes = Vec::new();
        for _ in 0..list.iter().max().map_or(0, |&highest| highest + 1) {
            let count = bits.need(3)? as usize + 1;
            let choice = bits.need(2)?;
            let chooser = if choice > 0 { bits.need(8)? as usize } else { 0 };
            let mut class = Class { count, bits: choice, chooser, books: [None; 8] };
            for book in &mut class.books[..1 << choice] {
                *book = (bits.need(8)? as usize).checked_sub(1);
            }
            if class.books.iter().flatten().chain([&chooser]).any(|&book| book >= books.len()) {
                return invalid("a codebook that isn't there");
            }
            classes.push(class);
        }
        let multiplier = bits.need(2)? as i32 + 1;
        let size = bits.need(4)?;
        let groups: Vec<Class> = list.iter().map(|&class| classes[class].clone()).collect();
        let count = 2 + groups.iter().map(|class| class.count).sum::<usize>();
        if count > POINTS {
            return invalid("an envelope with too many points");
        }
        let mut places = vec![0, 1 << size];
        for _ in 2..count {
            places.push(bits.need(size)? as i32);
        }
        let mut order: Vec<u8> = (0..count as u8).collect();
        order.sort_by_key(|&i| places[usize::from(i)]);
        if order.windows(2).any(|pair| places[usize::from(pair[0])] == places[usize::from(pair[1])]) {
            return invalid("an envelope with two points in one place");
        }
        let points = places.iter().enumerate().map(|(i, &x)| {
            let before = || (0..i as u8).map(|i| (places[usize::from(i)], i));
            let low = before().filter(|&(other, _)| other < x).max();
            let high = before().filter(|&(other, _)| other > x).min();
            // The first two have nothing at one of the sides, and don't need it.
            Point { x, neighbours: [low, high].map(|found| found.map_or(0, |(_, i)| i)) }
        });
        let points = points.collect();
        Ok(Floor1 { groups, multiplier, points, order })
    }

    /// How high a point can be, plus one.
    fn range(&self) -> i32 {
        [256, 128, 86, 64][self.multiplier as usize - 1]
    }

    /// Whether the channel has sound; None if the packet ends before.
    pub fn read(&self, bits: &mut Bits, books: &[Book], curve: &mut Curve) -> Option<bool> {
        if bits.get(1)? == 0 {
            return Some(false);
        }
        let range = self.range();
        let size = length(range as usize - 1);
        let mut said = [0; POINTS];
        said[0] = bits.get(size)? as i32;
        said[1] = bits.get(size)? as i32;
        let mut at = 2;
        for class in &self.groups {
            let mut choice = if class.bits > 0 { books[class.chooser].read(bits)? } else { 0 };
            for said in &mut said[at..at + class.count] {
                if let Some(book) = class.books[choice & ((1 << class.bits) - 1)] {
                    *said = books[book].read(bits)? as i32;
                }
                choice >>= class.bits;
            }
            at += class.count;
        }
        let mut heights = [0; POINTS];
        let mut there = [false; POINTS];
        heights[..2].copy_from_slice(&said[..2]);
        there[..2].fill(true);
        for (i, point) in self.points.iter().enumerate().skip(2) {
            let [low, high] = point.neighbours.map(usize::from);
            let line = height([low, high].map(|i| (self.points[i].x, heights[i])), point.x);
            let said = said[i];
            if said == 0 {
                heights[i] = line;
                continue;
            }
            there[low] = true;
            there[high] = true;
            there[i] = true;
            // Up and down in turns, while there is room at both sides.
            let (above, below) = (range - line, line);
            let other = if said >= 2 * above.min(below) {
                if above > below { said } else { range - 1 - said }
            } else if said % 2 == 1 {
                line - (said + 1) / 2
            } else {
                line + said / 2
            };
            // Only a broken file leaves the range.
            heights[i] = other.clamp(0, range - 1);
        }
        for (i, out) in curve.heights.iter_mut().enumerate() {
            *out = there[i].then_some((heights[i].clamp(0, range - 1) * self.multiplier) as u8);
        }
        Some(true)
    }

    /// Multiplies the frequencies by it.
    pub fn apply(&self, curve: &Curve, x: &mut [f64]) {
        let there = |&i: &u8| Some((self.points[usize::from(i)].x as usize, curve.heights[usize::from(i)]?.into()));
        let mut points = self.order.iter().filter_map(there);
        let Some(mut from) = points.next() else { return };
        for to in points {
            line(from, to, x);
            from = to;
        }
        if let Some(rest) = x.get_mut(from.0..) {
            rest.iter_mut().for_each(|x| *x *= DECIBELS[from.1 as usize]);
        }
    }
}

/// Of the line between two points, at `x`.
fn height([(x0, y0), (x1, y1)]: [(i32, i32); 2], x: i32) -> i32 {
    let far = (y1 - y0).abs() * (x - x0) / (x1 - x0);
    if y1 < y0 { y0 - far } else { y0 + far }
}

/// Multiplies by the line from one point up to the other, which isn't in it.
/// It is drawn with whole numbers, as the encoder did.
fn line((x0, y0): (usize, i32), (x1, y1): (usize, i32), out: &mut [f64]) {
    let end = x1.min(out.len());
    let Some(out) = out.get_mut(x0..end) else { return };
    let (width, rise) = ((x1 - x0) as i32, y1 - y0);
    let step = rise / width;
    let more = rise.abs() - step.abs() * width;
    let (mut y, mut error) = (y0, 0);
    for out in out {
        *out *= DECIBELS[(y & 255) as usize];
        error += more;
        y += step;
        if error >= width {
            error -= width;
            y += rise.signum();
        }
    }
}
