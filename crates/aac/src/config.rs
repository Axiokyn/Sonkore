//! What a stream says of itself: the `AudioSpecificConfig` and the
//! `program_config_element`, and where each of its channels goes.

use crate::Error;
use crate::bits::Bits;

pub const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Main,
    Lc,
    Ltp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Single,
    Pair,
    Coupling,
    Lfe,
}

impl Kind {
    pub fn channels(self) -> usize {
        if self == Kind::Pair { 2 } else { 1 }
    }
}

/// A place around the listener. They are numbered as the bits of a WAV's
/// channel mask, whose order is also that of the channels of a file; those a
/// WAV does not have come after.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Place(pub u8);

#[rustfmt::skip]
impl Place {
    pub const LEFT: Place = Place(0);
    pub const RIGHT: Place = Place(1);
    pub const CENTER: Place = Place(2);
    pub const LFE: Place = Place(3);
    pub const BACK_LEFT: Place = Place(4);
    pub const BACK_RIGHT: Place = Place(5);
    const INNER_LEFT: Place = Place(6);
    const INNER_RIGHT: Place = Place(7);
    const BACK: Place = Place(8);
    pub const SIDE_LEFT: Place = Place(9);
    pub const SIDE_RIGHT: Place = Place(10);
    const TOP: Place = Place(11);
    const TOP_LEFT: Place = Place(12);
    const TOP_CENTER: Place = Place(13);
    const TOP_RIGHT: Place = Place(14);
    const TOP_BACK_LEFT: Place = Place(15);
    const TOP_BACK: Place = Place(16);
    const TOP_BACK_RIGHT: Place = Place(17);
    const LFE_2: Place = Place(35);
    const TOP_SIDE_LEFT: Place = Place(36);
    const TOP_SIDE_RIGHT: Place = Place(37);
    const LOW_CENTER: Place = Place(38);
    const LOW_LEFT: Place = Place(39);
    const LOW_RIGHT: Place = Place(40);
    /// Nobody said where it goes: such channels stay in the stream's order.
    const UNSAID: u8 = 64;

    /// The closest place: the sides for the back and the back for the sides.
    pub fn other(self) -> Place {
        match self {
            Place::BACK_LEFT => Place::SIDE_LEFT,
            Place::BACK_RIGHT => Place::SIDE_RIGHT,
            Place::SIDE_LEFT => Place::BACK_LEFT,
            Place::SIDE_RIGHT => Place::BACK_RIGHT,
            other => other,
        }
    }
}

/// A channel element of the stream and where its channels go.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Slot {
    pub kind: Kind,
    pub tag: u8,
    /// The second one only counts in a pair.
    pub places: [Place; 2],
}

/// The elements a stream is made of, coupling ones apart: those come and go.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Layout {
    pub slots: Vec<Slot>,
    /// Elements are told apart by their tags; if not, by their order, which
    /// is what the numbered channel configurations define.
    pub tagged: bool,
}

impl Layout {
    pub fn channels(&self) -> usize {
        self.slots.iter().map(|s| s.kind.channels()).sum()
    }

    /// The places of all channels, in the order of a WAV.
    pub fn places(&self) -> Vec<Place> {
        let mut places: Vec<Place> = self.slots.iter().flat_map(|s| s.places[..s.kind.channels()].to_vec()).collect();
        places.sort();
        places
    }

    /// The elements of a `channel_configuration`.
    pub fn numbered(config: u32) -> Option<Layout> {
        use Kind::*;
        let one = |kind, tag, place| Slot { kind, tag, places: [place; 2] };
        let two = |tag, left, right| Slot { kind: Pair, tag, places: [left, right] };
        let center = one(Single, 0, Place::CENTER);
        let front = |tag| two(tag, Place::LEFT, Place::RIGHT);
        let back = |tag| two(tag, Place::BACK_LEFT, Place::BACK_RIGHT);
        let side = |tag| two(tag, Place::SIDE_LEFT, Place::SIDE_RIGHT);
        let low = one(Lfe, 0, Place::LFE);
        let slots = match config {
            1 => vec![center],
            2 => vec![front(0)],
            3 => vec![center, front(0)],
            4 => vec![center, front(0), one(Single, 1, Place::BACK)],
            5 => vec![center, front(0), back(1)],
            6 => vec![center, front(0), back(1), low],
            // The standard calls the second pair "outside front"; but who
            // makes 7.1 files puts the sides there, as every player expects.
            7 | 12 => vec![center, front(0), side(1), back(2), low],
            11 => vec![center, front(0), side(1), one(Single, 1, Place::BACK), low],
            13 => vec![
                center,
                two(0, Place::INNER_LEFT, Place::INNER_RIGHT),
                front(1),
                side(2),
                back(3),
                one(Single, 1, Place::BACK),
                low,
                one(Lfe, 1, Place::LFE_2),
                one(Single, 2, Place::TOP_CENTER),
                two(4, Place::TOP_LEFT, Place::TOP_RIGHT),
                two(5, Place::TOP_SIDE_LEFT, Place::TOP_SIDE_RIGHT),
                one(Single, 3, Place::TOP),
                two(6, Place::TOP_BACK_LEFT, Place::TOP_BACK_RIGHT),
                one(Single, 4, Place::TOP_BACK),
                one(Single, 5, Place::LOW_CENTER),
                two(7, Place::LOW_LEFT, Place::LOW_RIGHT),
            ],
            14 => vec![center, front(0), back(1), low, two(2, Place::TOP_LEFT, Place::TOP_RIGHT)],
            _ => return None,
        };
        Some(Layout { slots, tagged: false })
    }

    /// The elements of a frame when nothing says what they are: one pair is
    /// stereo, two singles are too, and the rest go by the numbered
    /// configuration made of the same ones, if there is one.
    pub fn guess(found: &[(Kind, u8)]) -> Option<Layout> {
        let kinds = |layout: &Layout| layout.slots.iter().map(|s| s.kind).collect::<Vec<_>>();
        let found: Vec<(Kind, u8)> = found.iter().copied().filter(|(k, _)| *k != Kind::Coupling).collect();
        if let [(Kind::Single, a), (Kind::Single, b)] = found[..] {
            return Some(Layout::two_singles(a, b));
        }
        let wanted: Vec<Kind> = found.iter().map(|(k, _)| *k).collect();
        [1, 2, 3, 4, 5, 6, 11, 12, 13].into_iter().filter_map(Layout::numbered).find(|l| kinds(l) == wanted)
    }

    /// Stereo made of two separate channels.
    pub fn two_singles(a: u8, b: u8) -> Layout {
        let slot = |tag, place| Slot { kind: Kind::Single, tag, places: [place; 2] };
        Layout { slots: vec![slot(a, Place::LEFT), slot(b, Place::RIGHT)], tagged: false }
    }
}

/// The stream's configuration.
#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub profile: Profile,
    pub rate: u32,
    /// Row of the band tables: that of the closest rate the standard has.
    pub index: usize,
    /// 960 samples per frame instead of 1024.
    pub short_frame: bool,
    /// None until a `program_config_element` in the stream says it.
    pub layout: Option<Layout>,
    /// Whether there is SBR, when it says.
    pub sbr: Option<bool>,
    pub ps: Option<bool>,
    /// The output rate, when it says.
    pub sbr_rate: Option<u32>,
}

impl Config {
    pub fn read(data: &[u8]) -> Result<Config, Error> {
        let bits = &mut Bits::new(data);
        let mut kind = object_type(bits);
        let (rate, index) = sampling_rate(bits)?;
        let channels = bits.get(4);
        let (mut sbr, mut ps, mut sbr_rate) = (None, None, None);
        if kind == 5 || kind == 29 {
            sbr = Some(true);
            ps = (kind == 29).then_some(true);
            sbr_rate = Some(sampling_rate(bits)?.0);
            kind = object_type(bits);
        }
        let profile = match kind {
            1 => Profile::Main,
            2 => Profile::Lc,
            4 => Profile::Ltp,
            3 => return Err(Error::Unsupported("AAC SSR")),
            17 | 19 | 20 | 21 | 22 => return Err(Error::Unsupported("error resilient AAC")),
            23 | 39 => return Err(Error::Unsupported("low delay AAC")),
            42 => return Err(Error::Unsupported("xHE-AAC")),
            0 => return Err(Error::Invalid("not an AAC configuration")),
            _ => return Err(Error::Unsupported("an MPEG-4 audio that is not AAC")),
        };
        let short_frame = bits.bit();
        if bits.bit() {
            bits.skip(14); // The delay of a core coder: scalable AAC only.
        }
        let _extension = bits.bit();
        let layout = if channels == 0 {
            // From an ADTS header there is nothing else: the packets tell.
            if bits.left() == 0 { None } else { Some(program(bits, 0)?.0) }
        } else {
            Some(Layout::numbered(channels).ok_or(Error::Invalid("a channel configuration that does not exist"))?)
        };
        if bits.over() {
            return Err(Error::Invalid("a configuration cut short"));
        }
        // SBR told in a way that old decoders skip.
        if sbr.is_none() {
            while bits.left() > 15 {
                if bits.peek() >> 21 != 0x2b7 {
                    bits.skip(1);
                    continue;
                }
                bits.skip(11);
                if object_type(bits) == 5 {
                    let present = bits.bit();
                    sbr = Some(present);
                    if present {
                        let output = sampling_rate(bits)?.0;
                        sbr_rate = Some(output);
                        // Some write this for plain AAC too: the packets say.
                        if output == rate {
                            sbr = None;
                        }
                        if bits.left() > 11 && bits.get(11) == 0x548 {
                            ps = Some(bits.bit());
                        }
                    }
                }
                break;
            }
        }
        Ok(Config { profile, rate, index, short_frame, layout, sbr, ps, sbr_rate })
    }
}

fn object_type(bits: &mut Bits) -> u32 {
    match bits.get(5) {
        31 => 32 + bits.get(6),
        kind => kind,
    }
}

/// A rate and the index of its tables.
fn sampling_rate(bits: &mut Bits) -> Result<(u32, usize), Error> {
    match bits.get(4) as usize {
        15 => {
            let rate = bits.get(24);
            // Table 4.82: the tables another rate uses.
            const FROM: [u32; 12] = [92017, 75132, 55426, 46009, 37566, 27713, 23004, 18783, 13856, 11502, 9391, 0];
            if !(1000..=192_000).contains(&rate) {
                return Err(Error::Invalid("an impossible sampling rate"));
            }
            Ok((rate, FROM.iter().position(|&from| rate >= from).unwrap_or(11)))
        }
        index => Ok((*RATES.get(index).ok_or(Error::Invalid("a sampling rate that does not exist"))?, index)),
    }
}

/// A `program_config_element`, whose comment starts at a byte counted from
/// `origin`. Gives its elements and its tag.
pub fn program(bits: &mut Bits, origin: usize) -> Result<(Layout, u8), Error> {
    let tag = bits.get(4) as u8;
    bits.skip(2 + 4); // Profile and rate, which the configuration has.
    let counts = [bits.get(4), bits.get(4), bits.get(4), bits.get(2)];
    let (data, coupled) = (bits.get(3), bits.get(4));
    for n in [4, 4, 3] {
        if bits.bit() {
            bits.skip(n); // What to mix down to mono or stereo with.
        }
    }
    let mut groups: [Vec<(Kind, u8)>; 4] = Default::default();
    for (at, (group, n)) in groups.iter_mut().zip(counts).enumerate() {
        for _ in 0..n {
            let kind = match at {
                3 => Kind::Lfe,
                _ if bits.bit() => Kind::Pair,
                _ => Kind::Single,
            };
            group.push((kind, bits.get(4) as u8));
        }
    }
    for _ in 0..data {
        bits.skip(4);
    }
    for _ in 0..coupled {
        bits.skip(5);
    }
    let over = (bits.pos() - origin) % 8;
    if over != 0 {
        bits.skip(8 - over as u32);
    }
    let comment = bits.get(8);
    for _ in 0..comment {
        bits.skip(8);
    }
    if bits.over() {
        return Err(Error::Invalid("a channel list cut short"));
    }
    let slots = arrange(&groups);
    if slots.is_empty() {
        return Err(Error::Invalid("a channel list without channels"));
    }
    let twice = |a: usize| slots[..a].iter().any(|s| s.kind == slots[a].kind && s.tag == slots[a].tag);
    if (0..slots.len()).any(twice) {
        return Err(Error::Invalid("a channel list that repeats itself"));
    }
    Ok((Layout { slots, tagged: true }, tag))
}

/// Finds the place of each element given what a `program_config_element`
/// says: which are in front (from the center out), at the sides, behind
/// (from the outside in) and the low frequency ones.
fn arrange(groups: &[Vec<(Kind, u8)>; 4]) -> Vec<Slot> {
    let count = |g: &[(Kind, u8)]| g.iter().map(|(k, _)| k.channels()).sum::<usize>();
    let [front, side, back, low] = groups;
    let sides = [Place::SIDE_LEFT, Place::SIDE_RIGHT];
    let behind = [Place::BACK_LEFT, Place::BACK_RIGHT];
    let ahead = [Place::LEFT, Place::RIGHT];
    let inner = [Place::INNER_LEFT, Place::INNER_RIGHT];
    // Of two pairs, the first one is these; of one, the second.
    let (fronts, backs) = ([inner, ahead], [sides, behind]);
    let two_backs = count(back) > 3 && side.is_empty();
    // The pairs of each group, whether of one element or of two.
    let places = (|| {
        let mut all: Vec<Vec<Place>> = Vec::new();
        for (group, center, pairs) in [
            (front, Some(Place::CENTER), &fronts[usize::from(count(front) <= 3)..]),
            (side, None, &backs[..1]),
            (back, Some(Place::BACK), &backs[usize::from(!two_backs)..]),
        ] {
            let odd = count(group) % 2 == 1;
            if count(group) / 2 > pairs.len() {
                return None;
            }
            let mut order: Vec<Place> = pairs[..count(group) / 2].concat();
            if odd {
                let center = center?;
                order.insert(if center == Place::CENTER { 0 } else { order.len() }, center);
            }
            let mut at = 0;
            for (kind, _) in group {
                let these = &order[at..at + kind.channels()];
                // A pair cannot be a center and a left.
                if *kind == Kind::Pair && these[0].0 + 1 != these[1].0 {
                    return None;
                }
                all.push(these.to_vec());
                at += kind.channels();
            }
        }
        for (i, _) in low.iter().enumerate() {
            all.push(vec![*[Place::LFE, Place::LFE_2].get(i)?]);
        }
        Some(all)
    })();
    let mut unsaid = Place::UNSAID;
    groups
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, &(kind, tag))| {
            let places = match &places {
                Some(all) => [all[i][0], *all[i].last().unwrap_or(&all[i][0])],
                None => {
                    let first = unsaid;
                    unsaid += kind.channels() as u8;
                    [Place(first), Place(unsaid - 1)]
                }
            };
            Slot { kind, tag, places }
        })
        .collect()
}
