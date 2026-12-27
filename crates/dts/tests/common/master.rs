//! Writing DTS-HD Master Audio: an encoder, whose sound has to come back to
//! the last bit. How it codes each part is drawn at random.

use super::Dice;
use super::core::{Core, More};
use super::write::{Asset, Bits, Part, substream};

use sonkore_dts::Decoder;

#[path = "../../src/tables/xll.rs"]
mod numbers;

use numbers::{BANDS, MIX, MIX_INVERSE, REFLECTION};

/// How the low bits of the samples come.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Low {
    /// With the others.
    Together,
    /// Apart, each channel its own number of them, some of them zeros.
    Apart,
    /// Apart, always eight.
    Fixed,
}

#[derive(Clone, Copy, Debug)]
pub struct Master {
    pub rate: u32,
    /// Bits of the sound, and of what it is stored in.
    pub bits: u32,
    pub storage: u32,
    /// Loudspeakers of each set of channels. None for the only one: left and
    /// right, not said.
    pub sets: &'static [u32],
    /// Logarithms of the segments and of their samples.
    pub segments: u32,
    pub segment: u32,
    /// Under the first set.
    pub core: Option<Core>,
    /// Each set was mixed into the ones before.
    pub mixed: bool,
    pub low: Low,
    /// Which parts of the segments have checksums.
    pub checksums: u32,
    /// The same bytes in each packet.
    pub smooth: bool,
}

/// The channel of a WAV file for each of the first loudspeakers.
const WAV: [usize; 13] = [2, 0, 1, 9, 10, 3, 8, 4, 5, 9, 10, 6, 7];

type Planes = Vec<Vec<i32>>;

fn norm(x: i64, bits: u32) -> i32 {
    (x + (1 << bits >> 1) >> bits) as i32
}

fn mul(a: i32, b: i32, bits: u32) -> i32 {
    norm(i64::from(a) * i64::from(b), bits)
}

/// The sign in the lowest bit.
fn fold(x: i32) -> u32 {
    (x << 1 ^ x >> 31) as u32
}

fn wide(x: u32) -> u32 {
    32 - x.leading_zeros()
}

/// How a set was mixed into the channels before it.
#[derive(Clone, Default)]
struct Mix {
    /// What each of those was scaled by, as a place in the table, and the
    /// gain of each channel of this set in it, as a place and a sign.
    scales: Vec<usize>,
    gains: Vec<Vec<(usize, bool)>>,
}

/// A set in one of its bands.
#[derive(Clone, Default)]
struct Band {
    /// The samples to come, by channel, and the low bits taken off them.
    high: Planes,
    low: Planes,
    past: Vec<[i32; 8]>,
    order: Option<Vec<usize>>,
    pairs: Vec<i32>,
    adaptive: Vec<usize>,
    fixed: Vec<u32>,
    reflection: Vec<Vec<i32>>,
    low_bits: Vec<u32>,
    zeros: Vec<u32>,
    mixed: bool,
}

#[derive(Clone, Copy, Default)]
struct Coding {
    rice: bool,
    large: u32,
    start: usize,
    start_bits: u32,
    bits: u32,
}

impl Master {
    pub const PLAIN: Master = Master {
        rate: 48000,
        bits: 24,
        storage: 24,
        sets: &[0b110],
        segments: 1,
        segment: 8,
        core: None,
        mixed: false,
        low: Low::Together,
        checksums: 0,
        smooth: false,
    };

    fn bands(&self) -> usize {
        1 + usize::from(self.rate > 96000)
    }

    fn samples(&self) -> usize {
        1 << (self.segments + self.segment)
    }

    /// Of all the sets, in the order they are written.
    fn speakers(&self) -> Vec<usize> {
        let of = |set: u32| (0..32).filter(move |s| set >> s & 1 != 0);
        self.sets.iter().flat_map(|&set| of(if set == 0 { 0b110 } else { set })).collect()
    }

    /// Packets one after the other, and the sound that they are of,
    /// interleaved as it comes out.
    pub fn stream(&self, dice: &mut Dice, frames: usize) -> (Vec<u8>, Vec<i32>) {
        let speakers = self.speakers();
        let count = self.samples() * self.bands();
        let up = if self.storage == 16 { 16 } else { 24 } - self.bits;
        let sound: Planes = speakers.iter().map(|_| self.sound(dice, count * frames)).collect();
        let mut order: Vec<usize> = (0..speakers.len()).collect();
        // With two pairs around, the usual one is behind.
        let sides = speakers.contains(&9);
        order.sort_by_key(|&ch| match speakers[ch] {
            s @ (3 | 4) if sides => s + 1,
            s => WAV[s],
        });
        let whole = (0..count * frames).flat_map(|i| order.iter().map(move |&ch| (ch, i)));
        let whole = whole.map(|(ch, i)| sound[ch][i] << up).collect();

        // The bands of each channel, and what the lower one was before each
        // frame.
        let mut bands = vec![sound];
        let mut pasts = Vec::new();
        if self.bands() == 2 {
            let (low, high): (Planes, Planes) = bands[0]
                .iter()
                .map(|sound| {
                    let (low, high, past) = part(sound, self.samples());
                    pasts.push(past);
                    (low, high)
                })
                .unzip();
            bands = vec![low, high];
        }
        let cores: Vec<_> = (0..frames).map(|i| self.core.map(|c| c.frame(dice, i > 0))).collect();
        let core = self.core_sound(dice, &cores);
        let frames: Vec<Vec<u8>> = (0..frames)
            .map(|i| {
                let of = |planes: &Planes, from: usize| -> Planes {
                    planes.iter().map(|p| p[from..from + self.samples()].to_vec()).collect()
                };
                let from = i * self.samples();
                let bands = bands.iter().map(|b| of(b, from)).collect();
                let past = pasts.iter().map(|p| p[i]).collect();
                self.frame(dice, bands, past, core.as_ref().map(|c| of(c, from)))
            })
            .collect();
        (self.packets(&frames, cores), whole)
    }

    /// A packet for each frame.
    fn packets(&self, frames: &[Vec<u8>], cores: Vec<Option<(Vec<u8>, Vec<(Part, Vec<u8>)>)>>) -> Vec<u8> {
        let code = [48000, 96000, 192000].iter().position(|&r| r == self.rate).map(|i| 12 + i);
        let code = code.or([44100, 88200, 176400].iter().position(|&r| r == self.rate).map(|i| 6 + i)).unwrap();
        // The pairs of loudspeakers.
        let pairs = [0, 1, 1, 2, 2, 3, 4, 6, 6, 11, 11, 9, 9];
        let mask = self.speakers().iter().fold(0, |set, &s| set | 1 << pairs[s]);
        let mut asset = Asset {
            rate: code as u32,
            resolution: self.storage,
            channels: self.speakers().len() as u32,
            mask: if self.sets == [0] { 0 } else { mask },
            // 512 samples at 48 kHz.
            duration: (self.samples() * self.bands() * 48000).div_ceil(self.rate as usize * 512) as u32,
            sync: None,
        };
        // Where each frame starts, and as many bytes as all need to be there
        // in time.
        let mut starts = vec![0];
        frames.iter().for_each(|f| starts.push(starts.last().unwrap() + f.len()));
        let each = (1..starts.len()).map(|i| starts[i].div_ceil(i)).max().unwrap();
        let all = frames.concat();
        let mut data = Vec::new();
        for (i, core) in cores.into_iter().enumerate() {
            let (core, mut parts) = core.unwrap_or_default();
            data.extend(core);
            data.resize(data.len().next_multiple_of(4), 0);
            let own = if self.smooth {
                // No packet is left without any.
                let at = |i: usize| (i * each).min(all.len() + i - frames.len());
                let (from, to) = (at(i), at(i + 1));
                asset.sync = starts[..frames.len()]
                    .iter()
                    .position(|&s| s >= from && s < to)
                    .map(|next| ((next - i) as u32, (starts[next] - from) as u32));
                &all[from..to]
            } else {
                &frames[i]
            };
            parts.push((Part::Xll, own.to_vec()));
            let parts: Vec<(Part, &[u8])> = parts.iter().map(|(p, d)| (*p, &d[..])).collect();
            data.extend(substream(&asset, i % 4 == 0, &parts));
        }
        data
    }

    /// Something that goes up and down, with noise; some of it loud.
    fn sound(&self, dice: &mut Dice, count: usize) -> Vec<i32> {
        let most = 1i64 << (self.bits - 3);
        let step = most / (20 + dice.below(400) as i64);
        let noise = (most >> (2 + dice.below(9))).max(2);
        // Less resolution than there is room for.
        let zeros = if dice.below(3) == 0 { dice.below(5) } else { 0 };
        let (mut at, mut up) = (0, step);
        (0..count)
            .map(|_| {
                at += up;
                if at.abs() > most {
                    up = -step * at.signum();
                }
                let loud = if dice.below(97) == 0 { 6 } else { 1 };
                let x = at + loud * (dice.below(noise as usize) as i64 - noise / 2);
                (x >> zeros << zeros) as i32
            })
            .collect()
    }

    /// The core's sound as the residual needs it, of all the frames. It is
    /// the decoder's own, given nothing but the core.
    fn core_sound(&self, dice: &mut Dice, cores: &[Option<(Vec<u8>, Vec<(Part, Vec<u8>)>)>]) -> Option<Planes> {
        let core = self.core?;
        // A frame without residuals tells what is to come out.
        let first =
            Master { core: None, sets: &self.sets[..1], storage: 24, low: Low::Together, smooth: false, ..*self };
        let first = first.stream(dice, 1).0;
        let mut packets = Vec::new();
        for (data, parts) in cores.iter().flatten() {
            let mut packet = data.clone();
            packet.resize(data.len().next_multiple_of(4), 0);
            if !parts.is_empty() {
                let parts: Vec<(Part, &[u8])> = parts.iter().map(|(p, d)| (*p, &d[..])).collect();
                let asset = Asset { rate: 12, resolution: 24, channels: 2, mask: 0, duration: 1, sync: None };
                packet.extend(substream(&asset, true, &parts));
            }
            packets.push(packet);
        }
        let mut decoder = Decoder::new(&[&packets[0], &first]).unwrap();
        let mut sound = Vec::new();
        for packet in &packets {
            decoder.decode_exact(packet, &mut sound).unwrap();
        }
        let speakers: Vec<usize> = (0..13).filter(|s| self.sets[0] >> s & 1 != 0).collect();
        let mut order = speakers.clone();
        order.sort_by_key(|&s| WAV[s]);
        let place = |s| order.iter().position(|&o| o == s).unwrap();
        let plane = |s| sound.iter().skip(place(s)).step_by(order.len()).copied().collect::<Vec<i32>>();
        let mut planes: Planes = speakers.iter().map(|&s| plane(s)).collect();
        if core.more == More::Xch {
            // The channel behind is taken out of the others after this.
            let behind = plane(6);
            for (plane, _) in planes.iter_mut().zip(&speakers).filter(|(_, s)| [3, 4].contains(s)) {
                plane.iter_mut().zip(&behind).for_each(|(x, &y)| *x += mul(y, 5931520, 23));
            }
        }
        Some(planes)
    }

    /// `sound`: by band and channel.
    fn frame(&self, dice: &mut Dice, mut sound: Vec<Planes>, mut past: Vec<[i32; 8]>, core: Option<Planes>) -> Vec<u8> {
        let mut counts = Vec::new();
        for set in self.sets {
            counts.push(set.count_ones().max(2 * u32::from(*set == 0)) as usize);
        }
        // Each set goes into the channels before it, the last one first.
        let mut mixes: Vec<Mix> = Vec::new();
        for (i, &count) in counts.iter().enumerate() {
            let before: usize = counts[..i].iter().sum();
            let gain = |dice: &mut Dice| (dice.below(200), dice.below(3) > 0);
            mixes.push(Mix {
                scales: (0..before).map(|_| 160 + dice.below(81)).collect(),
                gains: (0..before).map(|_| (0..count).map(|_| gain(dice)).collect()).collect(),
            });
        }
        let mut upper = vec![true; counts.len()];
        let (inverses, gains) = self.gains(&mixes);
        for set in (1..counts.len()).rev().filter(|_| self.mixed) {
            let before: usize = counts[..set].iter().sum();
            upper[set] = dice.below(4) > 0;
            for (band, sound) in sound.iter_mut().enumerate().filter(|(band, _)| *band == 0 || upper[set]) {
                let (into, from) = sound.split_at_mut(before);
                for (into, gains) in into.iter_mut().zip(&gains[set]) {
                    for (from, &gain) in from.iter().zip(gains) {
                        into.iter_mut().zip(from).for_each(|(x, &y)| *x += mul(y, gain, 15));
                    }
                }
                if band == 1 {
                    let (into, from) = past.split_at_mut(before);
                    for (into, gains) in into.iter_mut().zip(&gains[set]) {
                        for (from, &gain) in from.iter().zip(gains) {
                            into.iter_mut().zip(from).for_each(|(x, &y)| *x += mul(y, gain, 15));
                        }
                    }
                }
            }
        }
        // What is left to code.
        let mut sets: Vec<Vec<Band>> = Vec::new();
        for (i, &count) in counts.iter().enumerate() {
            let before: usize = counts[..i].iter().sum();
            let mut bands = Vec::new();
            for (index, sound) in sound.iter().enumerate() {
                let core = core.as_ref().filter(|_| i == 0 && index == 0);
                let scaled = (self.mixed && counts.len() > 1).then(|| &inverses[1][..]);
                let mut band = self.band(dice, sound[before..before + count].to_vec(), index, core, scaled);
                band.past = if index == 1 { past[before..before + count].to_vec() } else { Vec::new() };
                band.mixed = upper[i];
                bands.push(band);
            }
            sets.push(bands);
        }
        self.write(dice, &mixes, &sets, core.is_some())
    }

    /// One over the scales, over 2^16, and the gains, over 2^15, as the
    /// decoder works them out: the sets were mixed the last one first.
    fn gains(&self, mixes: &[Mix]) -> (Vec<Vec<i32>>, Vec<Planes>) {
        let mut inverses: Vec<Vec<i32>> = Vec::new();
        let mut scales: Vec<Vec<i32>> = Vec::new();
        let mut gains: Vec<Planes> = Vec::new();
        for mix in mixes {
            let inverse: Vec<i32> = mix.scales.iter().map(|&s| MIX_INVERSE[s - 41] as i32).collect();
            scales.push(mix.scales.iter().map(|&s| i32::from(MIX[s])).collect());
            let own = |(gains, &inverse): (&Vec<(usize, bool)>, &i32)| {
                let gain = |&(gain, plus): &(usize, bool)| {
                    let gain = mul(inverse, i32::from(MIX[gain]), 16);
                    if plus { gain } else { -gain }
                };
                gains.iter().map(gain).collect()
            };
            gains.push(mix.gains.iter().zip(&inverse).map(own).collect());
            inverses.push(inverse);
        }
        for i in (1..mixes.len().saturating_sub(1)).rev() {
            let before = mixes[i].scales.len();
            for ch in 0..before {
                let inverse = inverses[i + 1][ch];
                scales[i][ch] = mul(scales[i][ch], scales[i + 1][ch], 15);
                inverses[i][ch] = mul(inverses[i][ch], inverse, 16);
                for (from, gain) in gains[i][ch].iter_mut().enumerate() {
                    *gain = mul(mul(*gain, inverse, 16), scales[i + 1][before + from], 15);
                }
            }
        }
        (inverses, gains)
    }

    /// Takes from the samples of a set all that can be foretold.
    fn band(
        &self,
        dice: &mut Dice,
        mut sound: Planes,
        index: usize,
        core: Option<&Planes>,
        scaled: Option<&[i32]>,
    ) -> Band {
        let count = sound.len();
        let mut band = Band { low_bits: vec![0; count], zeros: vec![0; count], ..Band::default() };
        for (ch, plane) in sound.iter_mut().enumerate() {
            let spare = plane.iter().fold(0, |all, x| all | x).trailing_zeros().min(15);
            let (low, zeros) = match self.low {
                Low::Together => (0, 0),
                // In the upper band the zeros can come by themselves.
                Low::Apart if index == 1 && dice.below(2) == 0 => (0, spare),
                Low::Apart => (dice.below(9) as u32, dice.below(spare as usize + 1) as u32),
                Low::Fixed => (8 - spare.min(3), spare.min(3)),
            };
            band.low_bits[ch] = low;
            band.zeros[ch] = zeros;
            let below = match self.low {
                Low::Fixed => 8,
                _ if low > 0 && zeros > 0 => low + zeros - 1,
                _ => low + zeros,
            };
            band.low.push(plane.iter().map(|x| x >> zeros & (1 << low) - 1).collect());
            for (x, low) in plane.iter_mut().zip(&band.low[ch]) {
                *x = *x - (low << zeros) >> below;
            }
            if let Some(core) = core {
                let down = 24 - self.bits + below;
                for (x, &y) in plane.iter_mut().zip(&core[ch]) {
                    let y = scaled.map_or(y, |scaled| mul(y, scaled[ch], 16));
                    *x -= norm(y.into(), down);
                }
            }
        }
        // Each to the place that the decoder will take it from.
        if count > 1 && dice.below(3) > 0 {
            let mut order: Vec<usize> = (0..count).collect();
            (1..count).rev().for_each(|i| order.swap(i, dice.below(i + 1)));
            let mut from: Vec<usize> = (0..count).collect();
            let mut left = order.clone();
            for i in 0..count {
                while left[i] != i {
                    let to = left[i];
                    from.swap(i, to);
                    left.swap(i, to);
                }
            }
            let mut coded = vec![Vec::new(); count];
            for (plane, &from) in sound.into_iter().zip(&from) {
                coded[from] = plane;
            }
            sound = coded;
            band.order = Some(order);
            for pair in sound.chunks_exact_mut(2) {
                let by = if dice.below(4) == 0 { 0 } else { dice.below(25) as i32 - 12 };
                let [a, b] = pair else { unreachable!() };
                b.iter_mut().zip(a).for_each(|(y, &mut x)| *y -= x * by + 4 >> 3);
                band.pairs.push(by);
            }
        }
        for plane in &mut sound {
            let order = if dice.below(2) == 0 { 0 } else { 1 + dice.below(15) };
            let fixed = if order > 0 { 0 } else { dice.below(4) as u32 };
            let reflection: Vec<i32> =
                (0..order).map(|n| dice.below(60 >> n.min(3)) as i32 - (30 >> n.min(3))).collect();
            let whole = |&r: &i32| i32::from(REFLECTION[r.unsigned_abs() as usize]) * r.signum();
            predict(plane, fixed, &reflection.iter().map(whole).collect::<Vec<_>>());
            band.adaptive.push(order);
            band.fixed.push(fixed);
            band.reflection.push(reflection);
        }
        band.high = sound;
        band
    }

    fn write(&self, dice: &mut Dice, mixes: &[Mix], sets: &[Vec<Band>], residual: bool) -> Vec<u8> {
        let parameter = if self.storage > 16 || sets.len() > 1 || self.bands() > 1 { 5 } else { 4 };
        // The segments go by band, and then all the sets of each.
        let mut segments = Vec::new();
        let mut low_sizes = Vec::new();
        for index in 0..self.bands() {
            low_sizes.push(vec![0; sets.len()]);
            let mut codings = vec![[Coding::default(); 16]; sets.len()];
            for segment in 0..1 << self.segments {
                for (i, set) in sets.iter().enumerate() {
                    let (mut data, low) = self.segment(dice, &set[index], index, segment, parameter, &mut codings[i]);
                    low_sizes[index][i] = low.len();
                    data.extend(low);
                    segments.push(data);
                }
            }
        }
        let widest = segments.iter().map(|s| wide(s.len() as u32)).max().unwrap() + dice.below(3) as u32;
        let mask_bits = 14 + dice.below(10) as u32;

        let mut head = Vec::new();
        for (i, set) in sets.iter().enumerate() {
            head.extend(self.set(dice, i, &mixes[i], set, residual && i == 0, widest, mask_bits, &low_sizes));
        }
        let mut table = Bits::default();
        table.all(widest, segments.iter().map(|s| s.len() as u32 - 1));
        table.align(8).sum(0);

        let mut frame = Bits::default();
        frame.put(32, 0x41a29547).put(4, 0).put(8, 0).put(5, 23).put(24, 0);
        frame.put(4, sets.len() as u32 - 1).put(4, self.segments).put(4, self.segment).put(5, widest - 1);
        frame.put(2, self.checksums).put(1, u32::from(self.low != Low::Together)).put(5, mask_bits - 1);
        if self.low != Low::Together {
            frame.put(4, if self.low == Low::Fixed { 8 } else { 0 });
        }
        frame.align(8);
        let size = frame.data.len() + 2;
        let len = size + head.len() + table.data.len() + segments.iter().map(Vec::len).sum::<usize>();
        frame.patch(36, 8, size as u32 - 1);
        frame.patch(49, 24, len as u32 - 1);
        frame.sum(4);
        let mut data = frame.data;
        data.extend(head);
        data.extend(table.data);
        segments.iter().for_each(|s| data.extend(s));
        assert_eq!(data.len(), len);
        data
    }

    /// The header of a set.
    #[allow(clippy::too_many_arguments)]
    fn set(
        &self,
        dice: &mut Dice,
        index: usize,
        mix: &Mix,
        bands: &[Band],
        residual: bool,
        widest: u32,
        mask_bits: u32,
        low_sizes: &[Vec<usize>],
    ) -> Vec<u8> {
        let count = bands[0].high.len() as u32;
        let mut bits = Bits::default();
        bits.put(10, 0).put(4, count - 1).put(count, if residual { 0 } else { (1 << count) - 1 });
        let code = [(44100, 6), (48000, 12), (88200, 7), (96000, 13), (176400, 8), (192000, 14)];
        let code = code.iter().find(|c| c.0 == self.rate).unwrap().1;
        bits.put(5, self.bits - 1).put(5, self.storage - 1).put(4, code).put(2, 0).put(2, 0);
        if self.sets == [0] {
            bits.put(1, 0);
        } else {
            let first = index == 0;
            let gains = if first { dice.below(2) == 0 } else { self.mixed };
            bits.put(1, first.into()).put(1, gains.into());
            if gains {
                bits.put(1, u32::from(!first));
            }
            // For two loudspeakers.
            if gains && first {
                bits.put(3, 1);
            }
            bits.put(1, 1);
            if gains && first {
                bits.all(9, (0..2 * count).map(|_| 256 + dice.below(242) as u32));
            }
            if gains && !first {
                for (&scale, gains) in mix.scales.iter().zip(&mix.gains) {
                    bits.put(9, 256 + scale as u32);
                    bits.all(9, gains.iter().map(|&(g, plus)| u32::from(plus) << 8 | g as u32));
                }
            }
            bits.put(1, 1).put(mask_bits, self.sets[index]);
        }
        if self.bands() == 2 {
            bits.put(1, 0);
        }
        for (i, band) in bands.iter().enumerate() {
            bits.put(1, band.order.is_some().into());
            if let Some(order) = &band.order {
                bits.all(wide(count - 1), order.iter().map(|&o| o as u32));
                for &by in &band.pairs {
                    bits.put(1, u32::from(by != 0));
                    if by != 0 {
                        bits.put(7, fold(by));
                    }
                }
            }
            bits.all(4, band.adaptive.iter().map(|&order| order as u32));
            for (&fixed, _) in band.fixed.iter().zip(&band.adaptive).filter(|(_, order)| **order == 0) {
                bits.put(2, fixed);
            }
            bits.all(8, band.reflection.iter().flatten().map(|&r| fold(r)));
            if i == 1 && index > 0 && self.mixed {
                bits.put(1, band.mixed.into());
            }
            let low = band.low_bits.iter().any(|&l| l > 0);
            let zeros = band.zeros.iter().any(|&z| z > 0);
            if i == 1 {
                bits.put(1, low.into());
            }
            if if i == 0 { self.low != Low::Together } else { low } {
                let sum = if band_checked(self.checksums, i, true) && low_sizes[i][index] > 0 { 2 } else { 0 };
                bits.put(widest, (low_sizes[i][index] - sum) as u32);
                bits.all(4, band.low_bits.iter().copied());
            }
            if i == 1 {
                bits.put(1, zeros.into());
            }
            if if i == 0 { self.low != Low::Together } else { zeros } {
                bits.all(4, band.zeros.iter().copied());
            }
        }
        bits.align(8);
        bits.patch(0, 10, bits.data.len() as u32 + 1);
        bits.sum(0).data.clone()
    }

    /// The two parts of a segment.
    fn segment(
        &self,
        dice: &mut Dice,
        band: &Band,
        index: usize,
        segment: usize,
        parameter: u32,
        codings: &mut [Coding; 16],
    ) -> (Vec<u8>, Vec<u8>) {
        let range = segment << self.segment..(segment + 1) << self.segment;
        let count = band.high.len();
        let samples: Vec<Vec<u32>> =
            band.high.iter().map(|p| p[range.clone()].iter().map(|&x| fold(x)).collect()).collect();
        let mut bits = Bits::default();
        let fits = codings.iter().zip(&samples).all(|(c, samples)| c.fits(samples));
        let again = segment > 0 && fits && dice.below(2) == 0;
        if segment > 0 {
            bits.put(1, again.into());
        }
        if !again {
            let common = dice.below(3) == 0;
            let most = (1 << parameter) - 1;
            let start = |ch: usize| if segment > 0 { 0 } else { band.adaptive[ch] };
            if common {
                let start = if segment > 0 { 0 } else { *band.adaptive.iter().max().unwrap() };
                let head: Vec<u32> = samples.iter().flat_map(|s| &s[..start]).copied().collect();
                let rest: Vec<u32> = samples.iter().flat_map(|s| &s[start..]).copied().collect();
                codings.fill(Coding { large: 0, start, ..Coding::best(dice, &head, &rest, most) });
            } else {
                for (ch, samples) in samples.iter().enumerate() {
                    let (head, rest) = samples.split_at(start(ch));
                    codings[ch] = Coding { start: start(ch), ..Coding::best(dice, head, rest, most) };
                }
            }
            let own = &codings[..if common { 1 } else { count }];
            bits.put(1, common.into());
            for c in own {
                bits.put(1, c.rice.into());
                if c.rice && !common {
                    bits.put(1, u32::from(c.large > 0));
                    if c.large > 0 {
                        bits.put(parameter, c.large - 1);
                    }
                }
            }
            for c in own {
                let length = |n: u32| if c.rice || n == 0 { n } else { n - 1 };
                if segment == 0 {
                    bits.put(parameter, length(c.start_bits));
                }
                bits.put(parameter, length(c.bits));
            }
        }
        for (samples, c) in samples.iter().zip(&*codings) {
            c.write(&mut bits, samples, self.segment);
        }
        if index == 1 && segment == 0 {
            let widest = band.past.iter().flat_map(|p| &p[1..]).map(|&x| wide(fold(x))).max().unwrap().max(1);
            bits.put(5, widest - 1);
            for &x in band.past.iter().flat_map(|p| &p[1..]) {
                bits.put(widest, x as u32 & (u32::MAX >> (32 - widest)));
            }
        }
        bits.align(8);
        if band_checked(self.checksums, index, false) {
            bits.sum(0);
        }
        let mut low = Bits::default();
        for (plane, &wide) in band.low.iter().zip(&band.low_bits) {
            low.all(wide, plane[range.clone()].iter().map(|&x| x as u32));
        }
        low.align(8);
        if !low.data.is_empty() && band_checked(self.checksums, index, true) {
            low.sum(0);
        }
        (bits.data, low.data)
    }
}

fn band_checked(checksums: u32, index: usize, low: bool) -> bool {
    checksums > if index == 1 { 2 } else { low.into() }
}

impl Coding {
    fn best(dice: &mut Dice, head: &[u32], rest: &[u32], most: u32) -> Coding {
        let widest = |x: &[u32]| x.iter().map(|&x| wide(x)).max().unwrap_or(0);
        // A number of 1 bit cannot be asked for.
        let fixed = |x: &[u32]| match widest(x) {
            1 => 2,
            n => n,
        };
        let rice = |x: &[u32]| {
            let mean = x.iter().map(|&x| u64::from(x)).sum::<u64>() / x.len().max(1) as u64;
            // No code of more than some 30 bits over it.
            (wide(mean as u32).saturating_sub(1)).max(widest(x).saturating_sub(5)).min(most)
        };
        let mut c = Coding::default();
        c.rice = dice.below(4) > 0 || fixed(head).max(fixed(rest)) > most + 1;
        c.start_bits = if c.rice { rice(head) } else { fixed(head) };
        c.bits = if c.rice { rice(rest) } else { fixed(rest) };
        // The big ones are written out.
        if c.rice && widest(rest) > c.bits && widest(rest) <= most + 1 && dice.below(2) == 0 {
            c.large = widest(rest);
            c.bits = c.bits.saturating_sub(2);
        }
        c
    }

    fn is_large(&self, x: u32) -> bool {
        self.large > 0 && x >> self.bits > 7
    }

    /// It is also good for these samples.
    fn fits(&self, samples: &[u32]) -> bool {
        let (head, rest) = samples.split_at(self.start);
        let good = |x: u32, bits: u32| if self.rice { x >> bits < 60 } else { wide(x) <= bits };
        head.iter().all(|&x| good(x, self.start_bits))
            && rest.iter().all(|&x| if self.is_large(x) { wide(x) <= self.large } else { good(x, self.bits) })
            && rest.iter().filter(|&&x| self.is_large(x)).count() < samples.len()
    }

    fn write(&self, bits: &mut Bits, samples: &[u32], log: u32) {
        let (head, rest) = samples.split_at(self.start);
        let put = |bits: &mut Bits, x: u32, wide: u32| {
            if self.rice {
                bits.all(1, (0..x >> wide).map(|_| 0));
                bits.put(1, 1).put(wide, x & (1u32 << wide) - 1);
            } else {
                bits.put(wide, x);
            }
        };
        head.iter().for_each(|&x| put(bits, x, self.start_bits));
        if self.large > 0 {
            let large: Vec<usize> = (0..rest.len()).filter(|&i| self.is_large(rest[i])).collect();
            bits.put(log, large.len() as u32);
            bits.all(log, large.iter().map(|&i| i as u32));
        }
        for &x in rest {
            if self.is_large(x) {
                bits.put(self.large, x);
            } else {
                put(bits, x, self.bits);
            }
        }
    }
}

/// From samples to what is left after predicting them.
fn predict(samples: &mut [i32], fixed: u32, reflection: &[i32]) {
    for _ in 0..fixed {
        let mut last = 0;
        for x in &mut *samples {
            let now = *x;
            *x = now.wrapping_sub(last);
            last = now;
        }
    }
    let mut filter: Vec<i32> = Vec::new();
    for &by in reflection {
        let back: Vec<i32> = filter.iter().rev().copied().collect();
        filter.iter_mut().zip(back).for_each(|(x, y)| *x += mul(by, y, 16));
        filter.push(by);
    }
    for i in (filter.len()..samples.len()).rev() {
        let sum = filter.iter().zip(samples[..i].iter().rev()).map(|(&c, &x)| i64::from(c) * i64::from(x)).sum();
        samples[i] = samples[i].wrapping_add(norm(sum, 16).clamp(-0x80_0000, 0x7f_ffff));
    }
}

/// Parts a sound in two bands of half its rate. Gives them, and the samples
/// that the lower one had before each frame, as the frame before left them.
fn part(sound: &[i32], frame: usize) -> (Vec<i32>, Vec<i32>, Vec<[i32; 8]>) {
    const BEFORE: usize = 8;
    let count = sound.len() / 2;
    let mut high: Vec<i32> = sound.iter().step_by(2).copied().collect();
    let mut low = vec![0; BEFORE + count];
    sound.iter().skip(1).step_by(2).enumerate().for_each(|(i, &x)| low[BEFORE - 7 + i] = x);
    let mut past = vec![[0; 8]; count / frame];
    let lift = |x: &mut [i32], y: &[i32], by: i32, bits: u32| {
        x.iter_mut().zip(y).for_each(|(x, &y)| *x = x.wrapping_add(mul(y, by, bits)));
    };
    for i in (0..8).rev() {
        past.iter_mut().enumerate().for_each(|(n, past)| past[7 - i] = low[BEFORE + n * frame - 1 - i]);
        let low = &mut low[BEFORE - i..][..count];
        lift(low, &high, BANDS[4 + i], 23);
        lift(&mut high, low, BANDS[12 + i], 23);
        lift(low, &high, BANDS[4 + i], 23);
    }
    let mut low = low.split_off(BEFORE);
    lift(&mut high, &low, BANDS[3], 22);
    lift(&mut low, &high, BANDS[2], 22);
    lift(&mut high, &low, BANDS[1], 22);
    lift(&mut low, &high, BANDS[0], 22);
    (low, high, past)
}
