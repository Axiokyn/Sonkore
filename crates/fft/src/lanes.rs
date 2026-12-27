//! Several numbers that go through the same at once: four with AVX2, or one.

pub trait Lanes: Copy {
    const WIDTH: usize;
    fn all(v: f64) -> Self;
    /// # Safety
    /// `from` holds `WIDTH` numbers.
    unsafe fn load(from: *const f64) -> Self;
    /// # Safety
    /// `to` has room for `WIDTH` numbers.
    unsafe fn store(self, to: *mut f64);
    fn add(self, o: Self) -> Self;
    fn sub(self, o: Self) -> Self;
    fn mul(self, o: Self) -> Self;
    /// self·b + c.
    fn mul_add(self, b: Self, c: Self) -> Self;
    /// self·b - c.
    fn mul_sub(self, b: Self, c: Self) -> Self;
    fn neg(self) -> Self;
    /// The last one first.
    fn reversed(self) -> Self;
    /// The first of each, then the second of each…
    /// # Safety
    /// `to` has room for `P·WIDTH` numbers.
    unsafe fn store_by_turns<const P: usize>(all: [Self; P], to: *mut f64);
    /// Those at even places and those at odd ones.
    /// # Safety
    /// `from` holds `2·WIDTH` numbers.
    unsafe fn load_pairs(from: *const f64) -> [Self; 2];
}

impl Lanes for f64 {
    const WIDTH: usize = 1;
    #[inline(always)]
    fn all(v: f64) -> f64 {
        v
    }
    #[inline(always)]
    unsafe fn load(from: *const f64) -> f64 {
        unsafe { *from }
    }
    #[inline(always)]
    unsafe fn store(self, to: *mut f64) {
        unsafe { *to = self }
    }
    #[inline(always)]
    fn add(self, o: f64) -> f64 {
        self + o
    }
    #[inline(always)]
    fn sub(self, o: f64) -> f64 {
        self - o
    }
    #[inline(always)]
    fn mul(self, o: f64) -> f64 {
        self * o
    }
    #[inline(always)]
    fn mul_add(self, b: f64, c: f64) -> f64 {
        self * b + c
    }
    #[inline(always)]
    fn mul_sub(self, b: f64, c: f64) -> f64 {
        self * b - c
    }
    #[inline(always)]
    fn neg(self) -> f64 {
        -self
    }
    #[inline(always)]
    fn reversed(self) -> f64 {
        self
    }
    #[inline(always)]
    unsafe fn store_by_turns<const P: usize>(all: [f64; P], to: *mut f64) {
        unsafe { to.cast::<[f64; P]>().write(all) }
    }
    #[inline(always)]
    unsafe fn load_pairs(from: *const f64) -> [f64; 2] {
        unsafe { from.cast::<[f64; 2]>().read() }
    }
}

#[cfg(target_arch = "x86_64")]
pub use wide::Four;

#[cfg(target_arch = "x86_64")]
mod wide {
    use super::Lanes;
    use std::arch::x86_64::*;

    /// Four numbers in an AVX register. Only the functions chosen after
    /// asking the processor for AVX2 and FMA use it.
    #[derive(Clone, Copy)]
    pub struct Four(__m256d);

    // SAFETY, of every block here: the processor has AVX2 and FMA (see
    // `Four`), and whoever calls gives the room each function asks for.
    impl Lanes for Four {
        const WIDTH: usize = 4;
        #[inline(always)]
        fn all(v: f64) -> Four {
            Four(unsafe { _mm256_set1_pd(v) })
        }
        #[inline(always)]
        unsafe fn load(from: *const f64) -> Four {
            Four(unsafe { _mm256_loadu_pd(from) })
        }
        #[inline(always)]
        unsafe fn store(self, to: *mut f64) {
            unsafe { _mm256_storeu_pd(to, self.0) }
        }
        #[inline(always)]
        fn add(self, o: Four) -> Four {
            Four(unsafe { _mm256_add_pd(self.0, o.0) })
        }
        #[inline(always)]
        fn sub(self, o: Four) -> Four {
            Four(unsafe { _mm256_sub_pd(self.0, o.0) })
        }
        #[inline(always)]
        fn mul(self, o: Four) -> Four {
            Four(unsafe { _mm256_mul_pd(self.0, o.0) })
        }
        #[inline(always)]
        fn mul_add(self, b: Four, c: Four) -> Four {
            Four(unsafe { _mm256_fmadd_pd(self.0, b.0, c.0) })
        }
        #[inline(always)]
        fn mul_sub(self, b: Four, c: Four) -> Four {
            Four(unsafe { _mm256_fmsub_pd(self.0, b.0, c.0) })
        }
        #[inline(always)]
        fn neg(self) -> Four {
            Four(unsafe { _mm256_xor_pd(self.0, _mm256_set1_pd(-0.0)) })
        }
        #[inline(always)]
        fn reversed(self) -> Four {
            Four(unsafe { _mm256_permute4x64_pd::<0b00_01_10_11>(self.0) })
        }
        #[inline(always)]
        unsafe fn store_by_turns<const P: usize>(all: [Four; P], to: *mut f64) {
            if P == 4 {
                unsafe {
                    let (a, b, c, d) = (all[0].0, all[1].0, all[2].0, all[3].0);
                    let (ab, more_ab) = (_mm256_unpacklo_pd(a, b), _mm256_unpackhi_pd(a, b));
                    let (cd, more_cd) = (_mm256_unpacklo_pd(c, d), _mm256_unpackhi_pd(c, d));
                    let p = to;
                    _mm256_storeu_pd(p, _mm256_permute2f128_pd::<0x20>(ab, cd));
                    _mm256_storeu_pd(p.add(4), _mm256_permute2f128_pd::<0x20>(more_ab, more_cd));
                    _mm256_storeu_pd(p.add(8), _mm256_permute2f128_pd::<0x31>(ab, cd));
                    _mm256_storeu_pd(p.add(12), _mm256_permute2f128_pd::<0x31>(more_ab, more_cd));
                }
            } else if P == 2 {
                unsafe {
                    let (low, high) = (_mm256_unpacklo_pd(all[0].0, all[1].0), _mm256_unpackhi_pd(all[0].0, all[1].0));
                    let p = to;
                    _mm256_storeu_pd(p, _mm256_permute2f128_pd::<0x20>(low, high));
                    _mm256_storeu_pd(p.add(4), _mm256_permute2f128_pd::<0x31>(low, high));
                }
            } else {
                for (j, v) in all.into_iter().enumerate() {
                    let mut one = [0.0; 4];
                    unsafe {
                        v.store(one.as_mut_ptr());
                        (0..4).for_each(|i| *to.add(P * i + j) = one[i]);
                    }
                }
            }
        }
        #[inline(always)]
        unsafe fn load_pairs(from: *const f64) -> [Four; 2] {
            unsafe {
                let (a, b) = (_mm256_loadu_pd(from), _mm256_loadu_pd(from.add(4)));
                let (low, high) = (_mm256_permute2f128_pd::<0x20>(a, b), _mm256_permute2f128_pd::<0x31>(a, b));
                [Four(_mm256_unpacklo_pd(low, high)), Four(_mm256_unpackhi_pd(low, high))]
            }
        }
    }
}

/// `WIDTH` complex numbers.
#[derive(Clone, Copy)]
pub struct Many<L> {
    pub re: L,
    pub im: L,
}

impl<L: Lanes> Many<L> {
    #[inline(always)]
    /// # Safety
    /// Both hold `WIDTH` numbers.
    pub unsafe fn load(re: *const f64, im: *const f64) -> Self {
        unsafe { Many { re: L::load(re), im: L::load(im) } }
    }
    #[inline(always)]
    pub fn all(re: f64, im: f64) -> Self {
        Many { re: L::all(re), im: L::all(im) }
    }
    #[inline(always)]
    /// # Safety
    /// Both have room for `WIDTH` numbers.
    pub unsafe fn store(self, re: *mut f64, im: *mut f64) {
        unsafe {
            self.re.store(re);
            self.im.store(im);
        }
    }
    #[inline(always)]
    pub fn add(self, o: Self) -> Self {
        Many { re: self.re.add(o.re), im: self.im.add(o.im) }
    }
    #[inline(always)]
    pub fn sub(self, o: Self) -> Self {
        Many { re: self.re.sub(o.re), im: self.im.sub(o.im) }
    }
    #[inline(always)]
    pub fn mul(self, w: Self) -> Self {
        Many { re: self.re.mul_sub(w.re, self.im.mul(w.im)), im: self.re.mul_add(w.im, self.im.mul(w.re)) }
    }
    #[inline(always)]
    pub fn scale(self, k: f64) -> Self {
        let k = L::all(k);
        Many { re: self.re.mul(k), im: self.im.mul(k) }
    }
    /// Times -i.
    #[inline(always)]
    pub fn quarter(self) -> Self {
        Many { re: self.im, im: self.re.neg() }
    }
    #[inline(always)]
    pub fn conj(self) -> Self {
        Many { re: self.re, im: self.im.neg() }
    }
    #[inline(always)]
    pub fn reversed(self) -> Self {
        Many { re: self.re.reversed(), im: self.im.reversed() }
    }
}

/// Defines a function twice, for one number at a time and for four, and
/// calls the one the processor can run. In its body, `L` is the type.
macro_rules! for_lanes {
    ($(#[$doc:meta])* $vis:vis fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        $vis fn $name($($arg: $ty),*) {
            #[inline(always)]
            fn here<L: $crate::lanes::Lanes>($($arg: $ty),*) $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2,fma")]
                fn wide($($arg: $ty),*) { here::<$crate::lanes::Four>($($arg),*) }
                if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
                    // SAFETY: the processor has both.
                    return unsafe { wide($($arg),*) };
                }
            }
            here::<f64>($($arg),*)
        }
    };
}
pub(crate) use for_lanes;

for_lanes! {
    /// The numbers at even places and those at odd ones.
    pub fn part(all: &[f64], even: &mut [f64], odd: &mut [f64]) {
        let n = even.len();
        assert!(odd.len() == n && all.len() == 2 * n);
        let mut k = 0;
        while k + L::WIDTH <= n {
            // SAFETY: k + WIDTH is within the lengths just checked.
            unsafe {
                let [a, b] = L::load_pairs(all.as_ptr().add(2 * k));
                a.store(even.as_mut_ptr().add(k));
                b.store(odd.as_mut_ptr().add(k));
            }
            k += L::WIDTH;
        }
        for k in k..n {
            (even[k], odd[k]) = (all[2 * k], all[2 * k + 1]);
        }
    }
}

for_lanes! {
    /// The way back of `part`.
    pub fn join(even: &[f64], odd: &[f64], all: &mut [f64]) {
        let n = even.len();
        assert!(odd.len() == n && all.len() == 2 * n);
        let mut k = 0;
        while k + L::WIDTH <= n {
            // SAFETY: k + WIDTH is within the lengths just checked.
            unsafe {
                let pair = [L::load(even.as_ptr().add(k)), L::load(odd.as_ptr().add(k))];
                L::store_by_turns(pair, all.as_mut_ptr().add(2 * k));
            }
            k += L::WIDTH;
        }
        for k in k..n {
            (all[2 * k], all[2 * k + 1]) = (even[k], odd[k]);
        }
    }
}
