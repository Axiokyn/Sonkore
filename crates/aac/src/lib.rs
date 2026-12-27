//! AAC (ISO/IEC 14496-3), in double precision: LC, Main and LTP, with the
//! high band rebuilt (SBR, HE-AAC) and stereo out of one channel (PS, HE-AAC
//! v2). A [`Decoder`] is given the stream's configuration
//! (`AudioSpecificConfig`) and then its packets (`raw_data_block`), one by
//! one.
//!
//! What comes out is what the standard's formulas give, without rounding,
//! dither or limits: a full wave is ±1.0, and a louder one is louder.

pub mod adts;
mod bits;
mod channel;
mod config;
mod coupling;
mod element;
mod filterbank;
mod huffman;
mod ltp;
mod packet;
mod predict;
mod ps;
mod sbr;
mod stereo;
mod tables;
mod tns;

use bits::Bits;
use channel::Setup;
use config::{Config, Kind, Layout, Place};
use coupling::Point;
use element::Element;
use filterbank::Filterbank;
use packet::Item;
use stereo::Noise;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// A kind of AAC that is not decoded here.
    Unsupported(&'static str),
    /// Not AAC, or damaged.
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported(why) | Error::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// What the decoder gives, the same for all of the stream.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Info {
    pub rate: u32,
    pub channels: usize,
    /// The speaker of each channel, as in the header of a WAV
    /// (`dwChannelMask`); 0 if some has none there.
    pub mask: u32,
    /// Output frames of each packet.
    pub frame: usize,
    pub sbr: bool,
    pub ps: bool,
}

/// The loudest a sample can be, 30 dB over full scale: past it the packet is
/// damaged, whatever it says.
const LOUDEST: f64 = 32.0;

/// A channel of the stream and the output one it is added to.
struct Route {
    element: usize,
    channel: usize,
    out: usize,
    gain: f64,
}

pub struct Decoder {
    info: Info,
    setup: Setup,
    /// What was promised: the places of the output's channels.
    places: Vec<Place>,
    layout: Layout,
    /// The one it started with.
    first: Layout,
    elements: Vec<Element>,
    couplings: Vec<Element>,
    routes: Vec<Route>,
    bank: Filterbank,
    noise: Noise,
    /// One output frame: its channels are added up here.
    mixed: Vec<f64>,
    used: usize,
}

impl Decoder {
    /// `config`: the `AudioSpecificConfig`. `first`: the first packets of the
    /// stream (a few), looked into for what the configuration does not say
    /// (SBR, PS, the channels), so that [`info`](Decoder::info) is right and
    /// never changes afterwards.
    pub fn new(config: &[u8], first: &[&[u8]]) -> Result<Decoder, Error> {
        let config = Config::read(config)?;
        let setup =
            Setup { profile: config.profile, index: config.index, frame: if config.short_frame { 960 } else { 1024 } };
        let mut found = Found::default();
        for packet in first {
            // A damaged one says what it says before the damage.
            let _ = found.look(packet, &config, &setup);
        }
        let layout = found.layout(&config)?;
        let sbr = config.sbr.unwrap_or(found.sbr);
        let down = config.sbr_rate.is_some_and(|rate| rate <= config.rate);
        // One channel with SBR that has not told yet is most likely to turn
        // out stereo: then both are promised, the same until it does.
        let ps = sbr && layout.channels() == 1 && config.ps.or(found.ps).unwrap_or(true);
        let mut places = layout.places();
        if ps {
            places = vec![Place::LEFT, Place::RIGHT];
        }
        let double = if sbr && !down { 2 } else { 1 };
        let info = Info {
            rate: config.rate * double,
            channels: places.len(),
            mask: places.iter().try_fold(0, |mask, p| (p.0 < 18).then(|| mask | 1 << p.0)).unwrap_or(0),
            frame: setup.frame * double as usize,
            sbr,
            ps,
        };
        let mut decoder = Decoder {
            setup,
            bank: Filterbank::new(setup.frame),
            noise: Noise::NEW,
            mixed: vec![0.0; info.frame * info.channels],
            places,
            layout: Layout::default(),
            first: layout.clone(),
            elements: Vec::new(),
            couplings: Vec::new(),
            routes: Vec::new(),
            used: 0,
            info,
        };
        decoder.adopt(layout);
        // What they say of the high band serves until it is said again.
        for packet in first {
            let _ = decoder.read(packet);
            decoder.elements.iter_mut().for_each(Element::keep);
        }
        decoder.reset();
        Ok(decoder)
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Decodes a packet and appends [`Info::frame`] frames to `out`: their
    /// channels are interleaved, in the order of a WAV. With an error it
    /// appends nothing, and goes on with the next packet.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f64>) -> Result<usize, Error> {
        let result = self.read(packet).and_then(|()| self.play());
        if let Err(e) = result {
            self.lost();
            return Err(e);
        }
        out.extend_from_slice(&self.mixed);
        Ok(self.info.frame)
    }

    /// Bytes the last packet took, or all if it was damaged. An ADTS frame
    /// with several packets does not always say where each one starts: after
    /// one ends.
    pub fn used(&self) -> usize {
        self.used
    }

    /// Frames of delay added by SBR to that of plain AAC LC, for exact
    /// gapless trimming.
    pub fn delay(&self) -> usize {
        if self.info.sbr { sbr::delay(self.info.frame > self.setup.frame) } else { 0 }
    }

    /// Forgets all that was decoded, to go on from another place: it is left
    /// as a new one.
    pub fn reset(&mut self) {
        self.adopt(self.first.clone());
        self.couplings.clear();
        self.noise = Noise::NEW;
        self.elements.iter_mut().for_each(Element::reset);
        self.used = 0;
    }

    /// Whether what comes out now is what comes out when decoding from the
    /// start. After a [`reset`](Decoder::reset) the high band and the stereo
    /// of HE-AAC may have to wait for a packet that does not lean on those
    /// before it: until then there is only the low band, or mono.
    pub fn settled(&self) -> bool {
        self.elements.iter().all(Element::settled)
    }

    /// A packet is missing: what was half made does not match what comes.
    fn lost(&mut self) {
        self.elements.iter_mut().chain(&mut self.couplings).for_each(Element::lost);
    }

    /// Takes the packet apart.
    fn read(&mut self, packet: &[u8]) -> Result<(), Error> {
        self.elements.iter_mut().chain(&mut self.couplings).for_each(|e| e.present = false);
        let mut last = None;
        self.noise.start(packet);
        let mut noise = self.noise;
        self.used = packet.len();
        self.used = packet::walk(packet, |item, bits| {
            match item {
                Item::Element(kind, tag) => {
                    let setup = self.setup;
                    let (list, at) = self.place(kind, tag)?;
                    let element = &mut if list { &mut self.couplings } else { &mut self.elements }[at];
                    element.present = true;
                    element.read(bits, &setup, &mut noise)?;
                    last = Some((list, at));
                }
                Item::Program(layout) => {
                    let started = self.elements.iter().any(|e| e.present);
                    if layout != self.layout && !started {
                        self.adopt(layout);
                    }
                }
                Item::Sbr(data, end) => {
                    if let Some((list, at)) = last {
                        let element = &mut if list { &mut self.couplings } else { &mut self.elements }[at];
                        element.read_sbr(data, end);
                    }
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// The element of the stream a packet's one is: (in the coupling ones,
    /// where).
    fn place(&mut self, kind: Kind, tag: u8) -> Result<(bool, usize), Error> {
        if kind == Kind::Coupling {
            if let Some(at) = self.couplings.iter().position(|e| e.tag == tag) {
                if self.couplings[at].present {
                    return Err(Error::Invalid("a channel that comes twice"));
                }
                return Ok((true, at));
            }
            self.couplings.push(Element::new(kind, tag, &self.setup, &self.info));
            return Ok((true, self.couplings.len() - 1));
        }
        let free = |e: &Element, k: Kind| !e.present && e.kind == k;
        let elements = &self.elements;
        if self.layout.tagged
            && let Some(at) = elements.iter().position(|e| free(e, kind) && e.tag == tag)
        {
            return Ok((false, at));
        }
        if let Some(at) = elements.iter().position(|e| free(e, kind)) {
            self.elements[at].tag = tag;
            return Ok((false, at));
        }
        // Some encoders take the low frequency channel for a plain one, or
        // the other way round.
        let other = match kind {
            Kind::Single => Kind::Lfe,
            _ => Kind::Single,
        };
        let left = elements.iter().filter(|e| !e.present).count();
        if kind != Kind::Pair
            && elements.len() > 2
            && left == 1
            && let Some(at) = elements.iter().position(|e| free(e, other))
        {
            self.elements[at].tag = tag;
            return Ok((false, at));
        }
        // Mono in a stereo stream or stereo in a mono one.
        if self.elements.iter().all(|e| !e.present) && self.layout.channels() <= 2 {
            match kind {
                Kind::Pair => self.adopt(Layout::numbered(2).unwrap_or_default()),
                _ => self.adopt(Layout::two_singles(tag, tag ^ 1)),
            }
            if let Some(at) = self.elements.iter().position(|e| free(e, kind)) {
                self.elements[at].tag = tag;
                return Ok((false, at));
            }
        }
        Err(Error::Invalid("a channel that is not in the stream"))
    }

    /// Changes the elements the stream is made of, but not what was promised.
    fn adopt(&mut self, layout: Layout) {
        let same = self.elements.len() == layout.slots.len()
            && self.elements.iter().zip(&layout.slots).all(|(e, s)| e.kind == s.kind);
        if same {
            self.elements.iter_mut().zip(&layout.slots).for_each(|(e, s)| e.tag = s.tag);
        } else {
            let new = |s: &config::Slot| Element::new(s.kind, s.tag, &self.setup, &self.info);
            self.elements = layout.slots.iter().map(new).collect();
        }
        self.routes.clear();
        let single = layout.slots.len() == 1 && layout.slots[0].kind != Kind::Pair;
        let mut add = |element, channel, out, gain| self.routes.push(Route { element, channel, out, gain });
        for (element, slot) in layout.slots.iter().enumerate() {
            for channel in 0..slot.kind.channels() {
                let place = slot.places[channel];
                let find = |place: Place| self.places.iter().position(|p| *p == place);
                if let Some(out) = find(place) {
                    // One channel with parametric stereo is two.
                    add(element, channel, out, 1.0);
                } else if let [_, _] = self.places[..]
                    && single
                {
                    add(element, 0, 0, 1.0);
                    add(element, self.elements[0].sound.len() - 1, 1, 1.0);
                } else if let [_] = self.places[..]
                    && layout.channels() == 2
                {
                    add(element, channel, 0, 0.5);
                } else if let Some(out) = find(place.other()) {
                    add(element, channel, out, 1.0);
                } else if place == Place::CENTER
                    && let (Some(left), Some(right)) = (find(Place::LEFT), find(Place::RIGHT))
                {
                    add(element, channel, left, std::f64::consts::FRAC_1_SQRT_2);
                    add(element, channel, right, std::f64::consts::FRAC_1_SQRT_2);
                }
            }
        }
        self.layout = layout;
    }

    /// Turns what was read into sound.
    fn play(&mut self) -> Result<(), Error> {
        for element in &mut self.couplings {
            element.shape(&self.setup, &mut self.bank, &[]);
            if element.present && element.point() == Some(Point::Sound) {
                element.play(&mut self.bank, &[]);
            }
        }
        for element in &mut self.elements {
            element.shape(&self.setup, &mut self.bank, &self.couplings);
            element.play(&mut self.bank, &self.couplings);
        }
        // A pair sent as two channels, of which only one came: mono.
        let singles = |a: &Element, b: &Element| a.kind == Kind::Single && b.kind == Kind::Single;
        let alone = matches!(&self.elements[..], [a, b] if singles(a, b) && a.present && !b.present);
        let count = self.info.channels;
        self.mixed.fill(0.0);
        for route in &self.routes {
            let element = if alone { 0 } else { route.element };
            let sound = &self.elements[element].sound[route.channel];
            let gain = route.gain / 32768.0;
            for (y, x) in self.mixed[route.out..].iter_mut().step_by(count).zip(sound) {
                *y += x * gain;
            }
        }
        let sane = |x: &f64| x.abs() <= LOUDEST;
        if self.mixed.iter().all(sane) { Ok(()) } else { Err(Error::Invalid("a packet with an impossible loudness")) }
    }
}

/// What the first packets say.
#[derive(Default)]
struct Found {
    elements: Vec<(Kind, u8)>,
    program: Option<Layout>,
    sbr: bool,
    /// None until a packet has the header that it takes to know.
    ps: Option<bool>,
    /// To follow a single channel's SBR, which says if there is PS.
    single: Option<Box<sbr::Sbr>>,
}

impl Found {
    fn look(&mut self, packet: &[u8], config: &Config, setup: &Setup) -> Result<(), Error> {
        let mut elements = Vec::new();
        let result = packet::walk(packet, |item, bits: &mut Bits| {
            match item {
                Item::Element(kind, tag) => {
                    let info =
                        Info { rate: config.rate, channels: 1, mask: 0, frame: setup.frame, sbr: false, ps: false };
                    let mut noise = Noise::NEW;
                    Element::new(kind, tag, setup, &info).read(bits, setup, &mut noise)?;
                    elements.push((kind, tag));
                }
                Item::Program(layout) => self.program = self.program.take().or(Some(layout)),
                Item::Sbr(data, end) => {
                    self.sbr = true;
                    if let [(Kind::Single, _)] = elements[..] {
                        let new = || Box::new(sbr::Sbr::new(config.rate, setup.frame, 1, false, true));
                        let single = self.single.get_or_insert_with(new);
                        self.ps = single.look(data, end);
                    }
                }
            }
            Ok(())
        });
        // One that is whole counts more than what a damaged one started.
        if result.is_ok() && (self.elements.is_empty() || elements.len() > self.elements.len()) {
            self.elements = elements;
        }
        result.map(|_| ())
    }

    fn layout(&self, config: &Config) -> Result<Layout, Error> {
        let plain = |(kind, _): &&(Kind, u8)| *kind != Kind::Coupling;
        let kinds: Vec<Kind> = self.elements.iter().filter(plain).map(|(k, _)| *k).collect();
        let layout = match (&self.program, &config.layout) {
            (Some(program), _) => program.clone(),
            (None, Some(layout)) if layout.channels() == 1 && kinds == [Kind::Pair] => {
                Layout::numbered(2).unwrap_or_default()
            }
            (None, Some(layout)) => layout.clone(),
            (None, None) => {
                Layout::guess(&self.elements).ok_or(Error::Unsupported("a stream that does not say its channels"))?
            }
        };
        if layout.slots.is_empty() { Err(Error::Invalid("a stream without channels")) } else { Ok(layout) }
    }
}
