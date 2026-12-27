//! One step of the transform, for each way of splitting it.

use crate::Complex;
use crate::lanes::{Lanes, Many, for_lanes};

/// Real and imaginary parts.
pub type Parts<'a> = (&'a mut [f64], &'a mut [f64]);

/// The transform of `P` numbers.
trait Small<const P: usize> {
    fn go<L: Lanes>(a: [Many<L>; P]) -> [Many<L>; P];
}
struct Two;
struct Three;
struct Four;
struct Five;
struct Seven;

impl Small<2> for Two {
    #[inline(always)]
    fn go<L: Lanes>(a: [Many<L>; 2]) -> [Many<L>; 2] {
        [a[0].add(a[1]), a[0].sub(a[1])]
    }
}
impl Small<3> for Three {
    #[inline(always)]
    fn go<L: Lanes>(a: [Many<L>; 3]) -> [Many<L>; 3] {
        const SIN: f64 = 0.866_025_403_784_438_6;
        let sum = a[1].add(a[2]);
        let mid = a[0].sub(sum.scale(0.5));
        let side = a[1].sub(a[2]).scale(SIN).quarter();
        [a[0].add(sum), mid.add(side), mid.sub(side)]
    }
}
impl Small<4> for Four {
    #[inline(always)]
    fn go<L: Lanes>(a: [Many<L>; 4]) -> [Many<L>; 4] {
        let (even, odd) = (a[0].add(a[2]), a[1].add(a[3]));
        let (apart, side) = (a[0].sub(a[2]), a[1].sub(a[3]).quarter());
        [even.add(odd), apart.add(side), even.sub(odd), apart.sub(side)]
    }
}
impl Small<5> for Five {
    #[inline(always)]
    fn go<L: Lanes>(a: [Many<L>; 5]) -> [Many<L>; 5] {
        const C1: f64 = 0.309_016_994_374_947_45;
        const C2: f64 = -0.809_016_994_374_947_5;
        const S1: f64 = 0.951_056_516_295_153_5;
        const S2: f64 = 0.587_785_252_292_473_1;
        let (p1, p2) = (a[1].add(a[4]), a[2].add(a[3]));
        let (d1, d2) = (a[1].sub(a[4]), a[2].sub(a[3]));
        let m1 = a[0].add(p1.scale(C1).add(p2.scale(C2)));
        let m2 = a[0].add(p1.scale(C2).add(p2.scale(C1)));
        let s1 = d1.scale(S1).add(d2.scale(S2)).quarter();
        let s2 = d1.scale(S2).sub(d2.scale(S1)).quarter();
        [a[0].add(p1).add(p2), m1.add(s1), m2.add(s2), m2.sub(s2), m1.sub(s1)]
    }
}

impl Small<7> for Seven {
    #[inline(always)]
    fn go<L: Lanes>(a: [Many<L>; 7]) -> [Many<L>; 7] {
        const C1: f64 = 0.623_489_801_858_733_5;
        const C2: f64 = -0.222_520_933_956_314_4;
        const C3: f64 = -0.900_968_867_902_419_1;
        const S1: f64 = 0.781_831_482_468_029_8;
        const S2: f64 = 0.974_927_912_181_823_6;
        const S3: f64 = 0.433_883_739_117_558_1;
        let (p1, p2, p3) = (a[1].add(a[6]), a[2].add(a[5]), a[3].add(a[4]));
        let (d1, d2, d3) = (a[1].sub(a[6]), a[2].sub(a[5]), a[3].sub(a[4]));
        let m1 = a[0].add(p1.scale(C1).add(p2.scale(C2)).add(p3.scale(C3)));
        let m2 = a[0].add(p1.scale(C2).add(p2.scale(C3)).add(p3.scale(C1)));
        let m3 = a[0].add(p1.scale(C3).add(p2.scale(C1)).add(p3.scale(C2)));
        let s1 = d1.scale(S1).add(d2.scale(S2)).add(d3.scale(S3)).quarter();
        let s2 = d1.scale(S2).sub(d2.scale(S3)).sub(d3.scale(S1)).quarter();
        let s3 = d1.scale(S3).sub(d2.scale(S1)).add(d3.scale(S2)).quarter();
        let sum = a[0].add(p1).add(p2).add(p3);
        [sum, m1.add(s1), m2.add(s2), m3.add(s3), m3.sub(s3), m2.sub(s2), m1.sub(s1)]
    }
}

/// A step of `P` ways: `s` transforms side by side of `P·m` numbers each,
/// from `x` to `y`. Whoever makes one answers for the pointers: `P·m·s`
/// numbers behind the first four, and `2·m·(P - 1)` in `turns`.
struct Step<const P: usize> {
    m: usize,
    s: usize,
    x: [*const f64; 2],
    y: [*mut f64; 2],
    turns: *const f64,
}

// SAFETY, of the blocks here: the places come from q < m, k < s and j < P, so
// they are under P·m·s, and under 2·m·(P - 1) in the turns; `L::WIDTH` more
// fit because `run` stops before.
impl<const P: usize> Step<P> {
    /// The first step (s = 1), from part `q`: what goes in is together, what
    /// comes out goes by turns.
    #[inline(always)]
    unsafe fn first<T: Small<P>, L: Lanes>(&self, q: usize) {
        unsafe {
            let m = self.m;
            let mut a = [Many::<L>::all(0.0, 0.0); P];
            for j in 0..P {
                a[j] = Many::load(self.x[0].add(q + m * j), self.x[1].add(q + m * j));
            }
            let mut b = T::go::<L>(a);
            for j in 1..P {
                let t = self.turns.add(2 * m * (j - 1) + q);
                b[j] = b[j].mul(Many::load(t, t.add(m)));
            }
            L::store_by_turns(b.map(|b| b.re), self.y[0].add(P * q));
            L::store_by_turns(b.map(|b| b.im), self.y[1].add(P * q));
        }
    }

    /// Part `q`, from transform `k`.
    #[inline(always)]
    unsafe fn later<T: Small<P>, L: Lanes>(&self, q: usize, k: usize, w: &[Many<L>; P]) {
        unsafe {
            let (m, s) = (self.m, self.s);
            let mut a = [Many::<L>::all(0.0, 0.0); P];
            for j in 0..P {
                let at = k + s * (q + m * j);
                a[j] = Many::load(self.x[0].add(at), self.x[1].add(at));
            }
            let b = T::go::<L>(a);
            for j in 0..P {
                let at = k + s * (P * q + j);
                let b = if j == 0 { b[0] } else { b[j].mul(w[j]) };
                b.store(self.y[0].add(at), self.y[1].add(at));
            }
        }
    }

    #[inline(always)]
    unsafe fn run<T: Small<P>, L: Lanes>(&self) {
        let (m, s) = (self.m, self.s);
        unsafe {
            if s == 1 {
                let whole = m / L::WIDTH * L::WIDTH;
                let mut q = 0;
                while q < whole {
                    self.first::<T, L>(q);
                    q += L::WIDTH;
                }
                while q < m {
                    self.first::<T, f64>(q);
                    q += 1;
                }
                return;
            }
            let whole = s / L::WIDTH * L::WIDTH;
            for q in 0..m {
                let mut wide = [Many::<L>::all(1.0, 0.0); P];
                let mut one = [Many::<f64>::all(1.0, 0.0); P];
                for j in 1..P {
                    let t = self.turns.add(2 * m * (j - 1) + q);
                    (wide[j], one[j]) = (Many::all(*t, *t.add(m)), Many::all(*t, *t.add(m)));
                }
                let mut k = 0;
                while k < whole {
                    self.later::<T, L>(q, k, &wide);
                    k += L::WIDTH;
                }
                while k < s {
                    self.later::<T, f64>(q, k, &one);
                    k += 1;
                }
            }
        }
    }
}

/// Any other number of ways, the long way.
fn any(p: usize, m: usize, s: usize, turns: &[f64], x: &Parts, y: &mut Parts) {
    let small: Vec<Complex> = (0..p).map(|j| crate::fourier::turn(j, p)).collect();
    for q in 0..m {
        for k in 0..s {
            for j in 0..p {
                let mut sum = Complex::ZERO;
                for i in 0..p {
                    let at = k + s * (q + m * i);
                    sum += Complex::new(x.0[at], x.1[at]) * small[i * j % p];
                }
                if j > 0 {
                    let t = 2 * m * (j - 1) + q;
                    sum *= Complex::new(turns[t], turns[t + m]);
                }
                let at = k + s * (p * q + j);
                (y.0[at], y.1[at]) = (sum.re, sum.im);
            }
        }
    }
}

for_lanes! {
    /// One step: `s` transforms side by side of `p·m` numbers each.
    pub fn step(p: usize, m: usize, s: usize, turns: &[f64], x: &Parts, y: &mut Parts) {
        let n = p * m * s;
        assert!(x.0.len() >= n && x.1.len() >= n && y.0.len() >= n && y.1.len() >= n && turns.len() >= 2 * m * (p - 1));
        let (from, to) = ([x.0.as_ptr(), x.1.as_ptr()], [y.0.as_mut_ptr(), y.1.as_mut_ptr()]);
        let turn = turns.as_ptr();
        // SAFETY: as many numbers as `Step` asks for, checked just above.
        unsafe {
            match p {
                2 => Step::<2> { m, s, x: from, y: to, turns: turn }.run::<Two, L>(),
                3 => Step::<3> { m, s, x: from, y: to, turns: turn }.run::<Three, L>(),
                4 => Step::<4> { m, s, x: from, y: to, turns: turn }.run::<Four, L>(),
                5 => Step::<5> { m, s, x: from, y: to, turns: turn }.run::<Five, L>(),
                7 => Step::<7> { m, s, x: from, y: to, turns: turn }.run::<Seven, L>(),
                _ => any(p, m, s, turns, x, y),
            }
        }
    }
}
