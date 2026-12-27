//! Speakers: which one each channel is for, and which others can play it.

use std::f64::consts::FRAC_1_SQRT_2 as HALF_POWER;

/// In the order of a WAV: the first ones are the bits of its channel mask.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Place {
    Left,
    Right,
    Center,
    Lfe,
    BackLeft,
    BackRight,
    /// Between the left and the centre.
    InnerLeft,
    InnerRight,
    Back,
    SideLeft,
    SideRight,
    Top,
    TopLeft,
    TopCenter,
    TopRight,
    TopBackLeft,
    TopBackRight = 17,
    /// Without a bit from here on.
    WideLeft,
    WideRight,
    DirectLeft,
    DirectRight,
    Lfe2,
}

use Place::*;

impl Place {
    /// Its bit in the channel mask of a WAV, if it has one.
    pub fn mask(self) -> Option<u32> {
        (self < WideLeft).then_some(1 << self as u32)
    }

    /// The speakers that play it if its own is not there, the best ones
    /// first, and how loud each one.
    fn others(self) -> &'static [&'static [(Place, f64)]] {
        const FRONT: &[(Place, f64)] = &[(Left, HALF_POWER), (Right, HALF_POWER)];
        const ALL: &[(Place, f64)] = &[(Left, 0.5), (Right, 0.5)];
        match self {
            Left | Right => &[&[(Center, 0.5)]],
            Center => &[FRONT],
            // It is left out, as everywhere else: the other speakers have
            // their low frequencies already.
            Lfe => &[],
            Lfe2 => &[&[(Lfe, 1.0)]],
            SideLeft => &[&[(BackLeft, 1.0)], &[(Back, HALF_POWER)], &[(Left, HALF_POWER)], &[(Center, 0.35)]],
            SideRight => &[&[(BackRight, 1.0)], &[(Back, HALF_POWER)], &[(Right, HALF_POWER)], &[(Center, 0.35)]],
            BackLeft => &[&[(SideLeft, 1.0)], &[(Back, HALF_POWER)], &[(Left, HALF_POWER)], &[(Center, 0.35)]],
            BackRight => &[&[(SideRight, 1.0)], &[(Back, HALF_POWER)], &[(Right, HALF_POWER)], &[(Center, 0.35)]],
            Back => &[
                &[(BackLeft, HALF_POWER), (BackRight, HALF_POWER)],
                &[(SideLeft, HALF_POWER), (SideRight, HALF_POWER)],
                ALL,
                &[(Center, 0.35)],
            ],
            InnerLeft | WideLeft | TopLeft | TopBackLeft => &[&[(Left, HALF_POWER)], &[(Center, 0.35)]],
            InnerRight | WideRight | TopRight | TopBackRight => &[&[(Right, HALF_POWER)], &[(Center, 0.35)]],
            DirectLeft => &[&[(SideLeft, 1.0)], &[(BackLeft, 1.0)], &[(Left, HALF_POWER)]],
            DirectRight => &[&[(SideRight, 1.0)], &[(BackRight, 1.0)], &[(Right, HALF_POWER)]],
            Top | TopCenter => &[ALL, &[(Center, 0.35)]],
        }
    }

    /// Gives where it goes among the speakers there are: their numbers and
    /// how loud.
    pub fn route(self, there: &[Place], mut add: impl FnMut(usize, f64)) {
        let find = |place: Place| there.iter().position(|p| *p == place);
        if let Some(at) = find(self) {
            return add(at, 1.0);
        }
        let fits = |set: &&&[(Place, f64)]| set.iter().all(|(place, _)| there.contains(place));
        for (place, gain) in self.others().iter().find(fits).into_iter().flat_map(|set| set.iter()) {
            if let Some(at) = find(*place) {
                add(at, *gain);
            }
        }
    }

    /// Whether it can be heard there in its own place or in one next to it.
    pub fn fits(self, there: &[Place]) -> bool {
        there.contains(&self)
            || match self {
                SideLeft | SideRight | BackLeft | BackRight => self.others()[0].iter().all(|(p, _)| there.contains(p)),
                _ => false,
            }
    }
}

/// The speakers of the coded channels of a mode, in their order.
pub fn of_mode(mode: u8, lfe: bool, out: &mut Vec<Place>) {
    let places: &[Place] = match mode {
        1 => &[Center],
        3 => &[Left, Center, Right],
        4 => &[Left, Right, Back],
        5 => &[Left, Center, Right, Back],
        6 => &[Left, Right, SideLeft, SideRight],
        7 => &[Left, Center, Right, SideLeft, SideRight],
        // Two programmes of one channel are played as they are in FFmpeg and
        // in many a player: one at each side.
        _ => &[Left, Right],
    };
    out.clear();
    out.extend_from_slice(places);
    out.extend(lfe.then_some(Lfe));
}

/// The speakers of a dependent substream's channels, by its map.
pub fn of_map(map: u16, out: &mut Vec<Place>) {
    const PLACES: [&[Place]; 16] = [
        &[Left],
        &[Center],
        &[Right],
        &[SideLeft],
        &[SideRight],
        &[InnerLeft, InnerRight],
        &[BackLeft, BackRight],
        &[Back],
        &[Top],
        &[DirectLeft, DirectRight],
        &[WideLeft, WideRight],
        &[TopLeft, TopRight],
        &[TopCenter],
        &[TopBackLeft, TopBackRight],
        &[Lfe2],
        &[Lfe],
    ];
    out.clear();
    for (i, places) in PLACES.iter().enumerate() {
        if map << i & 0x8000 != 0 {
            out.extend_from_slice(places);
        }
    }
}
