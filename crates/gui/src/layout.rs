//! Rows and columns: how much room each thing gets, and where it goes.

use crate::value::Room;

/// Where things go when there is room left over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    /// Nothing is left over: they grow.
    Fill,
    Middle,
    Start,
    End,
}

impl Align {
    /// By its number in the design language.
    pub fn numbered(n: u32) -> Self {
        [Self::Fill, Self::Middle, Self::Start, Self::End].get(n as usize).copied().unwrap_or(Self::Fill)
    }
}

/// A row or a column, seen along the way its things go.
pub struct Line {
    pub align: Align,
    pub length: f32,
    pub spacing: f32,
    /// What stays empty at each end.
    pub ends: [f32; 2],
}

impl Line {
    /// Everything that is not for the things themselves.
    fn around(&self, things: usize) -> f32 {
        self.ends[0] + self.ends[1] + self.spacing * things.saturating_sub(1) as f32
    }
}

/// The places a line gives. A thing of the design can be several here: the
/// rows of a repeater, one after another.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Places {
    /// The first place of each thing of the design.
    first: Vec<u32>,
    /// Start and size.
    all: Vec<[f32; 2]>,
}

impl Places {
    /// `part`: twice the number of the thing, and one more for its size.
    pub fn get(&self, part: u32, row: usize) -> f32 {
        let first = self.first.get(part as usize / 2).copied().unwrap_or(0) as usize;
        self.all.get(first + row).map_or(0.0, |p| p[part as usize % 2])
    }

    /// The size of one, counting every row.
    pub fn size(&self, i: usize) -> f32 {
        self.all.get(i).map_or(0.0, |p| p[1])
    }
}

/// Shares a length out. Each one starts with what it wants. The rest, or what
/// is missing, is first for those that grow, each by its weight, and then for
/// the others in equal parts; nobody goes past its limits.
fn share(rooms: &[Room], length: f32) -> Vec<f32> {
    let mut sizes: Vec<f32> = rooms.iter().map(Room::size).collect();
    let mut left = length as f64 - sizes.iter().map(|s| *s as f64).sum::<f64>();
    for growing in [true, false] {
        // How far each one is from its limit, and its weight. Those that
        // arrive first go first, and leave the others what they do not take.
        let mut who: Vec<(f64, f64, usize)> = (0..rooms.len())
            .filter(|i| (rooms[*i].grow > 0.0) == growing)
            .map(|i| {
                let limit = if left > 0.0 { rooms[i].most } else { rooms[i].least };
                (limit as f64 - sizes[i] as f64, if growing { rooms[i].grow as f64 } else { 1.0 }, i)
            })
            .collect();
        who.sort_by(|a, b| (a.0.abs() / a.1).total_cmp(&(b.0.abs() / b.1)));
        let mut weights: f64 = who.iter().map(|w| w.1).sum();
        for (far, weight, i) in who {
            let part = left * (weight / weights).min(1.0);
            let part = if part.abs() < far.abs() { part } else { far };
            sizes[i] = (sizes[i] as f64 + part) as f32;
            left -= part;
            weights -= weight;
        }
    }
    sizes
}

/// Gives everything its place. `first`: where the rooms of each thing of the
/// design begin.
pub fn place(line: &Line, rooms: &[Room], first: Vec<u32>) -> Places {
    let inside = line.length - line.around(rooms.len());
    let mut sizes: Vec<f32> = rooms.iter().map(Room::size).collect();
    let mut spare = inside - sizes.iter().sum::<f32>();
    if line.align == Align::Fill || spare <= 0.0 {
        sizes = share(rooms, inside);
        spare = 0.0;
    }
    let before = match line.align {
        Align::Fill | Align::Start => 0.0,
        Align::Middle => spare / 2.0,
        Align::End => spare,
    };
    let mut at = line.ends[0] + before;
    let all = sizes.into_iter().map(|size| {
        let start = at;
        at += size + line.spacing;
        [start, size]
    });
    Places { all: all.collect(), first }
}

/// The room a line asks for along its way.
pub fn along(line: &Line, rooms: &[Room]) -> Room {
    let around = line.around(rooms.len());
    let sum = |f: fn(&Room) -> f32| rooms.iter().map(f).sum::<f32>();
    let least = sum(|r| r.least) + around;
    Room {
        least,
        wanted: sum(Room::size) + around,
        // Whoever leaves a hole takes whatever there is.
        most: if line.align == Align::Fill { (sum(|r| r.most) + around).clamp(least, f32::MAX) } else { f32::MAX },
        grow: sum(|r| r.grow),
    }
}

/// And the other way, where all of them have the same place.
pub fn across(rooms: &[Room], ends: [f32; 2]) -> Room {
    let around = ends[0] + ends[1];
    // With nothing inside, nothing keeps it from growing.
    let all = rooms.iter().copied().reduce(|a, b| a.both(&b)).unwrap_or(Room { grow: 1.0, ..Room::ANY });
    let least = all.least + around;
    Room { least, wanted: all.size() + around, most: (all.most + around).max(least), grow: all.grow }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(least: f32, wanted: f32, most: f32, grow: f32) -> Room {
        Room { least, wanted, most, grow }
    }
    fn line(align: Align, length: f32) -> Line {
        Line { align, length, spacing: 10.0, ends: [5.0, 15.0] }
    }

    #[test]
    fn what_is_left_goes_by_weight_until_the_limits() {
        let rooms = [room(0.0, 10.0, 30.0, 3.0), room(0.0, 10.0, 1e9, 1.0), room(0.0, 10.0, 1e9, 0.0)];
        // 40 more: 20 fill the first one, and the second one gets the rest.
        assert_eq!(share(&rooms, 70.0), [30.0, 30.0, 10.0]);
        // 8 more: three parts and one.
        assert_eq!(share(&rooms, 38.0), [16.0, 12.0, 10.0]);
        // Nobody who grows is left: the others, in equal parts.
        let rooms = [room(0.0, 10.0, 12.0, 1.0), room(0.0, 10.0, 1e9, 0.0), room(0.0, 10.0, 15.0, 0.0)];
        assert_eq!(share(&rooms, 60.0), [12.0, 33.0, 15.0]);
    }

    #[test]
    fn what_is_missing_is_taken_until_the_least() {
        let rooms = [room(40.0, 50.0, 1e9, 1.0), room(0.0, 50.0, 1e9, 0.0), room(45.0, 50.0, 1e9, 0.0)];
        assert_eq!(share(&rooms, 145.0), [45.0, 50.0, 50.0]);
        assert_eq!(share(&rooms, 100.0), [40.0, 15.0, 45.0]);
        // There is no more to take.
        assert_eq!(share(&rooms, 10.0), [40.0, 0.0, 45.0]);
    }

    #[test]
    fn rows_of_a_repeater_go_one_after_another() {
        let rooms = [room(20.0, 20.0, 20.0, 0.0); 5];
        // A thing, three rows, a repeater without any, and another thing.
        let p = place(&line(Align::Start, 500.0), &rooms, vec![0, 1, 4, 4]);
        assert_eq!([p.get(0, 0), p.get(1, 0)], [5.0, 20.0]);
        assert_eq!([p.get(2, 0), p.get(2, 1), p.get(2, 2)], [35.0, 65.0, 95.0]);
        assert_eq!([p.get(6, 0), p.get(7, 0)], [125.0, 20.0]);
        assert_eq!(p.get(4, 9), 0.0);
    }

    #[test]
    fn what_is_left_over_is_put_where_it_says() {
        let rooms = [room(20.0, 20.0, 20.0, 0.0); 2];
        let start = |align| place(&line(align, 170.0), &rooms, vec![0, 1]).get(0, 0);
        assert_eq!([start(Align::Start), start(Align::Middle), start(Align::End)], [5.0, 55.0, 105.0]);
        // Without room for all, everything starts at the beginning.
        assert_eq!(place(&line(Align::End, 40.0), &rooms, vec![0, 1]).get(0, 0), 5.0);
    }

    #[test]
    fn what_a_line_asks_for() {
        let rooms = [room(10.0, 5.0, 40.0, 1.0), room(0.0, 60.0, 50.0, 2.0)];
        assert_eq!(along(&line(Align::Fill, 0.0), &rooms), room(40.0, 90.0, 120.0, 3.0));
        assert_eq!(along(&line(Align::Start, 0.0), &rooms).most, f32::MAX);
        assert_eq!(across(&rooms, [1.0, 2.0]), room(13.0, 43.0, 43.0, 1.0));
        assert_eq!(along(&line(Align::Fill, 0.0), &[]), room(20.0, 20.0, 20.0, 0.0));
    }
}
