// Copyright the elliottech/poseidon_crypto authors (Go original)
// Copyright 2026 apoman123 (Rust translation)
// SPDX-License-Identifier: Apache-2.0
//! Lighter's signing primitives: the Goldilocks field, its quintic
//! extension, the Poseidon2 hash, the ECgFp5 curve and Schnorr signatures.
//!
//! This file is a Rust port of `github.com/elliottech/poseidon_crypto`
//! v0.0.15 (Apache-2.0), the version the `lighter-sdk` 1.1.9 native signer
//! is built with; see `NOTICE` and `licenses/Apache-2.0-lighter.txt`. Changes from
//! the Go code: values are kept canonical (every field operation reduces
//! fully, which gives the same field elements as the Go code's lazy
//! reduction), scalar multiplication is a branch-free double-and-add over
//! the same complete addition formulas instead of a signed window, and
//! only what signing and verification need is ported.
//!
//! * Goldilocks: `p = 2^64 - 2^32 + 1`.
//! * GF(p^5) = GF(p)\[z\] / (z^5 - 3).
//! * Poseidon2 (Plonky3 parameters): width 12, rate 8, 8 full and 22
//!   partial rounds, S-box x^7; [`hash_to_quintic`] absorbs by overwriting
//!   the rate (no padding) and squeezes five elements.
//! * ECgFp5 (Pornin, <https://github.com/pornin/ecgfp5>): prime order
//!   `n ≈ 2^319`, points in `(x : z : u : t)` fractional coordinates, a
//!   point encodes as `w = t / u` (one canonical GF(p^5) element).
//! * Schnorr: `r = encode(k·G)`, `e = H(r ‖ m) mod n`, `s = k - e·sk`;
//!   the signature is `s ‖ e` (80 bytes, little endian). `k` is uniformly
//!   random, so signatures are randomized like the native signer's.

use std::ops::{Add, Mul, Neg, Sub};

use joseph_execution_core::error::{ErrorCode, ExecutionError};

/// The Goldilocks prime `2^64 - 2^32 + 1`.
pub const P: u64 = 0xffff_ffff_0000_0001;
/// `2^64 mod p` (`2^32 - 1`).
const EPSILON: u64 = 0xffff_ffff;
/// Generator of the 2^32-th roots of unity (square roots).
const POWER_OF_TWO_GENERATOR: u64 = 7_277_203_076_849_721_926;
/// Two-adicity of `p - 1`.
const TWO_ADICITY: u32 = 32;
/// Non-residue of the extension: `z^5 = W`.
const W: u64 = 3;
/// Fifth root of unity used by the Frobenius map.
const DTH_ROOT: u64 = 1_041_288_259_238_279_555;

/// An element of the Goldilocks field, always canonical (`< p`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Gl(u64);

impl Gl {
    /// Zero.
    pub const ZERO: Self = Self(0);
    /// One.
    pub const ONE: Self = Self(1);

    /// Returns `value mod p`.
    pub const fn new(value: u64) -> Self {
        if value >= P {
            Self(value - P)
        } else {
            Self(value)
        }
    }

    /// Returns the canonical value.
    pub const fn value(self) -> u64 {
        self.0
    }

    /// Whether the element is zero.
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Returns `self^2`.
    #[must_use]
    pub fn square(self) -> Self {
        self.mul(self)
    }

    /// Returns `self + self`.
    #[must_use]
    pub fn double(self) -> Self {
        self.add(self)
    }

    /// Reduces the 128-bit `x` modulo `p` (Go's `Reduce128Bit`, then a
    /// final canonical subtraction).
    fn reduce128(x: u128) -> Self {
        let lo = low(x);
        let hi = low(x >> 64);
        let hi_hi = hi >> 32;
        let hi_lo = hi & EPSILON;
        let (mut t0, borrow) = lo.overflowing_sub(hi_hi);
        if borrow {
            t0 = t0.wrapping_sub(EPSILON);
        }
        let t1 = hi_lo * EPSILON;
        let (sum, carry) = t0.overflowing_add(t1);
        Self::new(sum.wrapping_add(if carry { EPSILON } else { 0 }))
    }

    /// Returns `self^exponent`.
    #[must_use]
    pub fn pow(self, mut exponent: u64) -> Self {
        let mut base = self;
        let mut product = Self::ONE;
        while exponent > 0 {
            if exponent & 1 == 1 {
                product = product.mul(base);
            }
            base = base.square();
            exponent >>= 1;
        }
        product
    }

    /// Returns `self^(2^n)`.
    #[must_use]
    fn exp_power_of_2(self, n: u32) -> Self {
        let mut z = self;
        for _ in 0..n {
            z = z.square();
        }
        z
    }

    /// Returns `1 / self`, or zero for zero.
    #[must_use]
    pub fn inverse_or_zero(self) -> Self {
        self.pow(P - 2)
    }

    /// Returns a square root of `self` (Tonelli-Shanks), `None` for a
    /// non-residue (Go's `SqrtF`).
    pub fn sqrt(self) -> Option<Self> {
        if self.is_zero() {
            return Some(Self::ZERO);
        }
        if self.pow((P - 1) >> 1) != Self::ONE {
            return None;
        }
        let t = (P - 1) >> TWO_ADICITY;
        let mut z = Self(POWER_OF_TWO_GENERATOR);
        let mut w = self.pow((t - 1) / 2);
        let mut x = self.mul(w);
        let mut b = x.mul(w);
        let mut v = TWO_ADICITY;
        while b != Self::ONE {
            let mut k = 0;
            let mut b2k = b;
            while b2k != Self::ONE {
                b2k = b2k.square();
                k += 1;
            }
            w = z;
            for _ in 0..(v - k - 1) {
                w = w.square();
            }
            z = w.square();
            b = b.mul(z);
            x = x.mul(w);
            v = k;
        }
        Some(x)
    }
}

impl std::ops::Add for Gl {
    type Output = Self;

    /// Returns `self + rhs`.
    fn add(self, rhs: Self) -> Self {
        let sum = u128::from(self.0) + u128::from(rhs.0);
        let reduced = if sum >= u128::from(P) {
            sum - u128::from(P)
        } else {
            sum
        };
        Self(low(reduced))
    }
}

impl std::ops::Sub for Gl {
    type Output = Self;

    /// Returns `self - rhs`.
    fn sub(self, rhs: Self) -> Self {
        if self.0 >= rhs.0 {
            Self(self.0 - rhs.0)
        } else {
            Self(self.0.wrapping_sub(rhs.0).wrapping_add(P))
        }
    }
}

impl std::ops::Neg for Gl {
    type Output = Self;

    /// Returns `-self`.
    fn neg(self) -> Self {
        Self::ZERO.sub(self)
    }
}

impl std::ops::Mul for Gl {
    type Output = Self;

    /// Returns `self * rhs`.
    fn mul(self, rhs: Self) -> Self {
        Self::reduce128(u128::from(self.0) * u128::from(rhs.0))
    }
}

/// An element of GF(p^5), coefficients of `1, z, ..., z^4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fp5(pub [Gl; 5]);

impl Fp5 {
    /// Zero.
    pub const ZERO: Self = Self([Gl::ZERO; 5]);
    /// One.
    pub const ONE: Self = Self([Gl::ONE, Gl::ZERO, Gl::ZERO, Gl::ZERO, Gl::ZERO]);

    /// Returns the element of the constant `value`.
    pub const fn from_u64(value: u64) -> Self {
        Self([Gl::new(value), Gl::ZERO, Gl::ZERO, Gl::ZERO, Gl::ZERO])
    }

    /// Reads five little-endian limbs (Go's `FromCanonicalLittleEndianBytes`;
    /// limbs `>= p` are reduced).
    pub fn from_le_bytes(bytes: &[u8; 40]) -> Self {
        let mut limbs = [Gl::ZERO; 5];
        for (i, limb) in limbs.iter_mut().enumerate() {
            let mut word = [0u8; 8];
            word.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
            *limb = Gl::new(u64::from_le_bytes(word));
        }
        Self(limbs)
    }

    /// Returns the five canonical limbs in little endian.
    pub fn to_le_bytes(self) -> [u8; 40] {
        let mut out = [0u8; 40];
        for (i, limb) in self.0.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&limb.value().to_le_bytes());
        }
        out
    }

    /// Whether the element is zero.
    pub fn is_zero(self) -> bool {
        self.0.iter().all(|l| l.is_zero())
    }

    /// Returns `self + self`.
    #[must_use]
    pub fn double(self) -> Self {
        self.add(self)
    }

    /// Returns `self * scalar` for a base-field `scalar`.
    #[must_use]
    pub fn scale(self, scalar: Gl) -> Self {
        Self(std::array::from_fn(|i| self.0[i].mul(scalar)))
    }

    /// Returns `self^2`.
    #[must_use]
    pub fn square(self) -> Self {
        self.mul(self)
    }

    /// Returns `self^(2^n)`.
    #[must_use]
    fn exp_power_of_2(self, n: u32) -> Self {
        let mut z = self;
        for _ in 0..n {
            z = z.square();
        }
        z
    }

    /// Returns the `count`-th power of the Frobenius map of `self`.
    #[must_use]
    fn frobenius(self, count: usize) -> Self {
        let count = count % 5;
        if count == 0 {
            return self;
        }
        let mut z0 = Gl(DTH_ROOT);
        for _ in 1..count {
            z0 = z0.mul(Gl(DTH_ROOT));
        }
        let mut power = Gl::ONE;
        let mut out = [Gl::ZERO; 5];
        for (i, limb) in out.iter_mut().enumerate() {
            *limb = self.0[i].mul(power);
            power = power.mul(z0);
        }
        Self(out)
    }

    /// Returns `1 / self`, or zero for zero.
    #[must_use]
    pub fn inverse_or_zero(self) -> Self {
        if self.is_zero() {
            return Self::ZERO;
        }
        let d = self.frobenius(1);
        let e = d.mul(d.frobenius(1));
        let f = e.mul(e.frobenius(2));
        let a = self.0;
        let g = a[0].mul(f.0[0]).add(
            Gl(W).mul(
                a[1].mul(f.0[4])
                    .add(a[2].mul(f.0[3]))
                    .add(a[3].mul(f.0[2]))
                    .add(a[4].mul(f.0[1])),
            ),
        );
        f.scale(g.inverse_or_zero())
    }

    /// Returns the Legendre symbol of `self` as a field element (1, -1 or
    /// 0).
    fn legendre(self) -> Gl {
        let frob1 = self.frobenius(1);
        let frob2 = frob1.frobenius(1);
        let frob1_times_frob2 = frob1.mul(frob2);
        let frob2_frob1_times_frob2 = frob1_times_frob2.frobenius(2);
        let xr = self.mul(frob1_times_frob2).mul(frob2_frob1_times_frob2).0[0];
        let xr31 = xr.exp_power_of_2(31);
        let xr63 = xr31.exp_power_of_2(32);
        xr63.mul(xr31.inverse_or_zero())
    }

    /// Returns a square root of `self`, `None` for a non-residue.
    fn sqrt(self) -> Option<Self> {
        let v = self.exp_power_of_2(31);
        let d = self.mul(v.exp_power_of_2(32)).mul(v.inverse_or_zero());
        let e = d.mul(d.frobenius(2)).frobenius(1);
        let f = e.square();
        let x = self.0;
        let g = x[0].mul(f.0[0]).add(
            Gl(W).mul(
                x[1].mul(f.0[4])
                    .add(x[2].mul(f.0[3]))
                    .add(x[3].mul(f.0[2]))
                    .add(x[4].mul(f.0[1])),
            ),
        );
        let s = g.sqrt()?;
        Some(Self::from_u64(s.value()).mul(e.inverse_or_zero()))
    }

    /// Whether the "sign" of `self` is negative (Go's `Sgn0`).
    fn sgn0(self) -> bool {
        let mut sign = false;
        let mut zero = true;
        for limb in self.0 {
            let sign_i = limb.value() & 1 == 0;
            sign = sign || (zero && sign_i);
            zero = zero && limb.is_zero();
        }
        sign
    }

    /// Returns the canonical square root of `self` (Go's
    /// `CanonicalSqrt`).
    fn canonical_sqrt(self) -> Option<Self> {
        let root = self.sqrt()?;
        Some(if root.sgn0() { root.neg() } else { root })
    }
}

impl std::ops::Add for Fp5 {
    type Output = Self;

    /// Returns `self + rhs`.
    fn add(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i].add(rhs.0[i])))
    }
}

impl std::ops::Sub for Fp5 {
    type Output = Self;

    /// Returns `self - rhs`.
    fn sub(self, rhs: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i].sub(rhs.0[i])))
    }
}

impl std::ops::Neg for Fp5 {
    type Output = Self;

    /// Returns `-self`.
    fn neg(self) -> Self {
        Self(std::array::from_fn(|i| self.0[i].neg()))
    }
}

impl std::ops::Mul for Fp5 {
    type Output = Self;

    /// Returns `self * rhs` (`z^5 = 3`).
    fn mul(self, rhs: Self) -> Self {
        let a = self.0;
        let b = rhs.0;
        let w = Gl(W);
        let c0 = a[0].mul(b[0]).add(
            w.mul(
                a[1].mul(b[4])
                    .add(a[2].mul(b[3]))
                    .add(a[3].mul(b[2]))
                    .add(a[4].mul(b[1])),
            ),
        );
        let c1 = a[0]
            .mul(b[1])
            .add(a[1].mul(b[0]))
            .add(w.mul(a[2].mul(b[4]).add(a[3].mul(b[3])).add(a[4].mul(b[2]))));
        let c2 = a[0]
            .mul(b[2])
            .add(a[1].mul(b[1]))
            .add(a[2].mul(b[0]))
            .add(w.mul(a[3].mul(b[4]).add(a[4].mul(b[3]))));
        let c3 = a[0]
            .mul(b[3])
            .add(a[1].mul(b[2]))
            .add(a[2].mul(b[1]))
            .add(a[3].mul(b[0]))
            .add(w.mul(a[4].mul(b[4])));
        let c4 = a[0]
            .mul(b[4])
            .add(a[1].mul(b[3]))
            .add(a[2].mul(b[2]))
            .add(a[3].mul(b[1]))
            .add(a[4].mul(b[0]));
        Self([c0, c1, c2, c3, c4])
    }
}

/// Poseidon2 state width.
const WIDTH: usize = 12;
/// Poseidon2 rate.
const RATE: usize = 8;
/// Poseidon2 full rounds.
const ROUNDS_F: usize = 8;
/// Poseidon2 partial rounds.
const ROUNDS_P: usize = 22;

/// Round constants of the full rounds (Go's `EXTERNAL_CONSTANTS`).
const EXTERNAL_CONSTANTS: [[u64; WIDTH]; ROUNDS_F] = [
    [
        0xd70193d17ab3b7d6,
        0xa2c3662a78a9162b,
        0x7a9fda827556ad44,
        0xe8d5501818c99643,
        0x4c7a8fced4d5fd38,
        0x55ab38985c0c513d,
        0x28a17bd016210b0b,
        0x8f8277679ec32fa8,
        0x768b3c3d68a460e9,
        0x872a022eb559d941,
        0xd1316dd4b3b97973,
        0xa7b608e578321000,
    ],
    [
        0x3fa02c87b0bee026,
        0x7a38f0022e13c31e,
        0x00c054f3c5e8d20d,
        0x439f50f4bca7242f,
        0x4d0938aa57cd517f,
        0xb2e03ac5fb6b9a7d,
        0xe29d1f4237bedca8,
        0x05b7c844bc99b848,
        0x91cc0b73f34e17ed,
        0x876e4427694bd755,
        0x67002ae0725c612d,
        0x05351f20e0b6315f,
    ],
    [
        0x2e3b9ef5457eb60b,
        0xd9ac17618c3783dd,
        0x0807528ad8874bcf,
        0xc78d546a455d2a0e,
        0xf8b930c81e2481f0,
        0x712707d8dff3b041,
        0xdcb8c0aa0b9d34c3,
        0x9baddbdf2ee3a468,
        0x2dd16d50c5176c78,
        0x89eac5cfbc075cd3,
        0x2a741dea181587f3,
        0x1a4d6aa85a113d84,
    ],
    [
        0x4d736286a2387e34,
        0x8bad5dfc4fcb3ee3,
        0x84fbd03adb77c56a,
        0x8d5cdd1a23ec53a2,
        0x036f08f08fff28ec,
        0xb717a3f4dbdfb443,
        0x58a074b5509d645c,
        0xf92bf834e4b87718,
        0x1541c3a0baa5ac4b,
        0x22149e6783e67692,
        0x9be8b5d9e112476f,
        0x41e0969f62babb76,
    ],
    [
        0xbc585ad3b9443dbb,
        0xf28dd3206975cbb1,
        0xdd8815e53ca045e0,
        0xde82c416b9e701ba,
        0xc5cb875233afa025,
        0x7212697cd897ffa9,
        0x67844790aa63cfd7,
        0xdc0b9cfa97fe65c3,
        0xe8fe091869a82070,
        0x62902bb2e413c6d1,
        0x29f9f5001fb84f57,
        0xbe1014796ef5f8be,
    ],
    [
        0x71feb53e9bdba19c,
        0x251054f592ebb71c,
        0xe1a57643a4bb284b,
        0xa4ba6f87a45b739b,
        0x2c1fcade0b958c49,
        0xbbb424cda9a3e360,
        0x2ca647354c5f3f54,
        0xc9277b64d152e084,
        0xdbc9ac97445eff17,
        0x6f6cdf3198969f70,
        0x1de29d14fa76d8f1,
        0x73337458a8cc1d19,
    ],
    [
        0xb87e775e2fb3ab23,
        0xf166a1c7a565c80b,
        0xb24be06f426c747f,
        0xc281e8c49482ce00,
        0x51974c3b3b726c2d,
        0x87444cf8caf7d619,
        0x7c362f827a580ced,
        0x9567af14667647a0,
        0xcbf0473cbec54e37,
        0xe3209dedeff4f620,
        0xd43ad94e45a4c4ee,
        0x976981ee73f41768,
    ],
    [
        0xef707a224e207258,
        0x2fc779e10e6362ee,
        0x29b5ee60ad8c891f,
        0x96b37b39d8bfd667,
        0x877df68a8b22e733,
        0x5c41746f562c8d9f,
        0x0c9d76751052b71a,
        0xfb3465341bf1c087,
        0xa0d14dc614d15eb1,
        0xdc27d17136906fa6,
        0x482e163b05ec397f,
        0x0273a462992366ef,
    ],
];
/// Round constants of the partial rounds (Go's `INTERNAL_CONSTANTS`).
const INTERNAL_CONSTANTS: [u64; ROUNDS_P] = [
    0xa571418d95897b60,
    0x8f32676574fcf6d3,
    0x731102d4e3fb1bbe,
    0x0330f08328a82d2b,
    0x7f0449b6557f785d,
    0x62f06210658dcbcb,
    0xd5a98af9f89c458b,
    0x77ec69083a346385,
    0xef7ca48bbc27f890,
    0x53e9652f61eac532,
    0xa71c634abff4f0cc,
    0xb16f5f0d7e28ea29,
    0xc9dde31d0a003ab2,
    0x2ddadf9775902533,
    0xe4fa73fb16408b47,
    0x90242ebc00d2ee59,
    0xbb02dffd9f381982,
    0xdea328364c50907c,
    0x1395d3b924857cf8,
    0x7d3ead0d5aec04e6,
    0xc2f12be3fed74668,
    0x0ba3c338f8c3d285,
];
/// Diagonal `D` of the internal linear layer `x ↦ D·x + Σx` (Plonky3's
/// `MATRIX_DIAG_12_GOLDILOCKS`).
const MATRIX_DIAG: [u64; WIDTH] = [
    0xc3b6c08e23ba9300,
    0xd84b5de94a324fb6,
    0x0d0c371c5b35b84f,
    0x7964f570e7188037,
    0x5daf18bbd996604b,
    0x6743bc47b9595257,
    0x5528b9362c59bb70,
    0xac45e25b7127b68b,
    0xa2077d7dfbb606b5,
    0xf3faac6faee378ae,
    0x0c6388b51545e883,
    0xd27dbb6944917b60,
];

/// Applies the external linear layer (`circ(2·M4, M4, M4)`) to `state`.
fn external_linear_layer(state: &mut [Gl; WIDTH]) {
    for block in state.as_chunks_mut::<4>().0 {
        let t0 = block[0].add(block[1]);
        let t1 = block[2].add(block[3]);
        let t2 = t0.add(t1);
        let t3 = t2.add(block[1]);
        let t4 = t2.add(block[3]);
        let t5 = block[0].double();
        let t6 = block[2].double();
        block[0] = t3.add(t0);
        block[1] = t6.add(t3);
        block[2] = t1.add(t4);
        block[3] = t5.add(t4);
    }
    let mut sums = [Gl::ZERO; 4];
    for (k, sum) in sums.iter_mut().enumerate() {
        for j in (0..WIDTH).step_by(4) {
            *sum = sum.add(state[j + k]);
        }
    }
    for (i, limb) in state.iter_mut().enumerate() {
        *limb = limb.add(sums[i % 4]);
    }
}

/// Applies the internal linear layer (`D·x + Σx`) to `state`.
fn internal_linear_layer(state: &mut [Gl; WIDTH]) {
    let sum = state.iter().fold(Gl::ZERO, |acc, x| acc.add(*x));
    for (limb, diag) in state.iter_mut().zip(MATRIX_DIAG) {
        *limb = limb.mul(Gl::new(diag)).add(sum);
    }
}

/// Returns `x^7`.
fn sbox(x: Gl) -> Gl {
    let x2 = x.square();
    let x3 = x2.mul(x);
    x3.square().mul(x)
}

/// Applies one full round with `constants` to `state`.
fn full_round(state: &mut [Gl; WIDTH], constants: &[u64; WIDTH]) {
    for (limb, constant) in state.iter_mut().zip(constants) {
        *limb = sbox(limb.add(Gl::new(*constant)));
    }
    external_linear_layer(state);
}

/// Applies the Poseidon2 permutation to `state`.
pub fn permute(state: &mut [Gl; WIDTH]) {
    external_linear_layer(state);
    for round in EXTERNAL_CONSTANTS.iter().take(ROUNDS_F / 2) {
        full_round(state, round);
    }
    for constant in INTERNAL_CONSTANTS {
        state[0] = sbox(state[0].add(Gl::new(constant)));
        internal_linear_layer(state);
    }
    for round in EXTERNAL_CONSTANTS.iter().skip(ROUNDS_F / 2) {
        full_round(state, round);
    }
}

/// Hashes `input` to `outputs` elements: the sponge overwrites the rate
/// with each 8-element chunk and permutes, without padding (Go's
/// `HashNToMNoPad`).
pub fn hash_n_to_m_no_pad(input: &[Gl], outputs: usize) -> Vec<Gl> {
    let mut state = [Gl::ZERO; WIDTH];
    for chunk in input.chunks(RATE) {
        state[..chunk.len()].copy_from_slice(chunk);
        permute(&mut state);
    }
    let mut out = Vec::with_capacity(outputs);
    loop {
        for limb in state.iter().take(RATE) {
            out.push(*limb);
            if out.len() == outputs {
                return out;
            }
        }
        permute(&mut state);
    }
}

/// Hashes `input` to a GF(p^5) element (Go's `HashToQuinticExtension`).
pub fn hash_to_quintic(input: &[Gl]) -> Fp5 {
    let limbs = hash_n_to_m_no_pad(input, 5);
    Fp5(std::array::from_fn(|i| limbs[i]))
}

/// Converts `bytes` to field elements in 8-byte little-endian chunks, the
/// last one zero-padded (Go's `ArrayFromCanonicalLittleEndianBytes`).
///
/// # Errors
///
/// When a chunk is not a canonical field element (`>= p`).
pub fn elements_of_bytes(bytes: &[u8]) -> Result<Vec<Gl>, String> {
    bytes
        .chunks(8)
        .map(|chunk| {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            let value = u64::from_le_bytes(word);
            if value >= P {
                Err(format!(
                    "failed to convert bytes to field element. bytes: {word:?}"
                ))
            } else {
                Ok(Gl(value))
            }
        })
        .collect()
}

/// Order `n` of the ECgFp5 group, little-endian limbs.
const N: [u64; 5] = [
    0xE80F_D996_948B_FFE1,
    0xE888_5C39_D724_A09C,
    0x7FFF_FFE6_CFB8_0639,
    0x7FFF_FFF1_0000_0016,
    0x7FFF_FFFD_8000_0007,
];
/// `-1 / n mod 2^64` (Montgomery reduction).
const N0I: u64 = 0xD78B_EF72_057B_7BDF;
/// `2^640 mod n` (into Montgomery form).
const R2: [u64; 5] = [
    0xA010_01DC_E33D_C739,
    0x6C32_28D3_3F62_ACCF,
    0xD1D7_96CC_91CF_8525,
    0xAADF_FF5D_1574_C1D8,
    0x4ACA_13B2_8CA2_51F5,
];

/// Returns the 40 little-endian `bytes` as five limbs.
fn limbs_of(bytes: &[u8; 40]) -> [u64; 5] {
    std::array::from_fn(|i| {
        let mut word = [0u8; 8];
        word.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
        u64::from_le_bytes(word)
    })
}

/// Returns `a + b` over five limbs, dropping the final carry.
fn add_limbs(a: [u64; 5], b: [u64; 5]) -> [u64; 5] {
    let mut out = [0u64; 5];
    let mut carry = 0u128;
    for i in 0..5 {
        let sum = u128::from(a[i]) + u128::from(b[i]) + carry;
        out[i] = low(sum);
        carry = sum >> 64;
    }
    out
}

/// Returns `a - b` over five limbs and whether it borrowed.
fn sub_limbs(a: [u64; 5], b: [u64; 5]) -> ([u64; 5], bool) {
    let mut out = [0u64; 5];
    let mut borrow = false;
    for i in 0..5 {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(u64::from(borrow));
        out[i] = d2;
        borrow = b1 || b2;
    }
    (out, borrow)
}

/// Returns `a` when `pick_b` is false, else `b`, without branching on it.
fn select(pick_b: bool, a: [u64; 5], b: [u64; 5]) -> [u64; 5] {
    let mask = 0u64.wrapping_sub(u64::from(pick_b));
    std::array::from_fn(|i| a[i] ^ (mask & (a[i] ^ b[i])))
}

/// Returns the low 64 bits of `value`.
const fn low(value: u128) -> u64 {
    (value & 0xffff_ffff_ffff_ffff) as u64
}

/// A scalar modulo the group order `n`, always canonical.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Scalar([u64; 5]);

impl std::fmt::Debug for Scalar {
    /// Writes nothing secret (scalars are keys and nonces).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scalar(..)")
    }
}

impl Scalar {
    /// Zero.
    pub const ZERO: Self = Self([0; 5]);

    /// Returns the 320-bit little-endian `limbs` reduced modulo `n`.
    fn reduce(limbs: [u64; 5]) -> Self {
        // 2^320 < 3n, so two conditional subtractions reduce any input.
        let mut value = limbs;
        for _ in 0..2 {
            let (diff, borrow) = sub_limbs(value, N);
            value = select(!borrow, value, diff);
        }
        Self(value)
    }

    /// Reads 40 little-endian `bytes`, reducing modulo `n` (Go's
    /// `ScalarElementFromLittleEndianBytes`).
    pub fn from_le_bytes(bytes: &[u8; 40]) -> Self {
        Self::reduce(limbs_of(bytes))
    }

    /// Returns the 40 little-endian bytes.
    pub fn to_le_bytes(self) -> [u8; 40] {
        let mut out = [0u8; 40];
        for (i, limb) in self.0.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&limb.to_le_bytes());
        }
        out
    }

    /// Whether 40 little-endian `bytes` encode a value below `n`.
    pub fn is_canonical_bytes(bytes: &[u8; 40]) -> bool {
        sub_limbs(limbs_of(bytes), N).1
    }

    /// Returns the GF(p^5) element `e` read as a 320-bit integer modulo
    /// `n` (Go's `FromGfp5`).
    pub fn from_fp5(e: Fp5) -> Self {
        Self::reduce(std::array::from_fn(|i| e.0[i].value()))
    }

    /// Returns `self * rhs / 2^320 mod n` (Go's `MontyMul`).
    fn monty_mul(self, rhs: [u64; 5]) -> [u64; 5] {
        let s = self.0;
        let mut r = [0u64; 5];
        for m in rhs {
            let f = s[0].wrapping_mul(m).wrapping_add(r[0]).wrapping_mul(N0I);
            let mut cc1 = 0u64;
            let mut cc2 = 0u64;
            for j in 0..5 {
                let z = u128::from(s[j]) * u128::from(m) + u128::from(r[j]) + u128::from(cc1);
                cc1 = low(z >> 64);
                let z2 = u128::from(f) * u128::from(N[j]) + u128::from(low(z)) + u128::from(cc2);
                cc2 = low(z2 >> 64);
                if j > 0 {
                    r[j - 1] = low(z2);
                }
            }
            r[4] = cc1.wrapping_add(cc2);
        }
        let (reduced, borrow) = sub_limbs(r, N);
        select(borrow, reduced, r)
    }

    /// Returns bit `index` (little endian).
    fn bit(self, index: usize) -> bool {
        (self.0[index / 64] >> (index % 64)) & 1 == 1
    }

    /// Returns a uniformly random scalar in `[0, n)` from the operating
    /// system's generator (Go's `SampleScalar`).
    ///
    /// # Errors
    ///
    /// `INTERNAL` when the operating system has no randomness.
    pub fn random() -> Result<Self, ExecutionError> {
        loop {
            let mut bytes = [0u8; 40];
            getrandom::fill(&mut bytes).map_err(|_| {
                ExecutionError::new(ErrorCode::Internal, "no randomness for the Lighter signer")
            })?;
            // n < 2^319: keep 319 bits and reject values >= n.
            bytes[39] &= 0x7f;
            if Self::is_canonical_bytes(&bytes) {
                return Ok(Self::from_le_bytes(&bytes));
            }
        }
    }
}

impl std::ops::Add for Scalar {
    type Output = Self;

    /// Returns `self + rhs`.
    fn add(self, rhs: Self) -> Self {
        let sum = add_limbs(self.0, rhs.0);
        let (reduced, borrow) = sub_limbs(sum, N);
        Self(select(!borrow, sum, reduced))
    }
}

impl std::ops::Sub for Scalar {
    type Output = Self;

    /// Returns `self - rhs`.
    fn sub(self, rhs: Self) -> Self {
        let (diff, borrow) = sub_limbs(self.0, rhs.0);
        let wrapped = add_limbs(diff, N);
        Self(select(borrow, diff, wrapped))
    }
}

impl std::ops::Mul for Scalar {
    type Output = Self;

    /// Returns `self * rhs`.
    fn mul(self, rhs: Self) -> Self {
        Self(Self(self.monty_mul(R2)).monty_mul(rhs.0))
    }
}

/// `b / z` of the curve equation (`b = 263 z`).
const B1: u64 = 263;

/// Returns `k · b` as a GF(p^5) element.
const fn b_times(k: u64) -> Fp5 {
    Fp5([Gl::ZERO, Gl::new(k * B1), Gl::ZERO, Gl::ZERO, Gl::ZERO])
}

/// An ECgFp5 point in fractional `(x : z : u : t)` coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    /// `X`.
    x: Fp5,
    /// `Z`.
    z: Fp5,
    /// `U`.
    u: Fp5,
    /// `T`.
    t: Fp5,
}

impl Point {
    /// The neutral element.
    pub const NEUTRAL: Self = Self {
        x: Fp5::ZERO,
        z: Fp5::ONE,
        u: Fp5::ZERO,
        t: Fp5::ONE,
    };

    /// The conventional generator.
    pub const GENERATOR: Self = Self {
        x: Fp5([
            Gl::new(12_883_135_586_176_881_569),
            Gl::new(4_356_519_642_755_055_268),
            Gl::new(5_248_930_565_894_896_907),
            Gl::new(2_165_973_894_480_315_022),
            Gl::new(2_448_410_071_095_648_785),
        ]),
        z: Fp5::ONE,
        u: Fp5::ONE,
        t: Fp5::from_u64(4),
    };

    /// Whether `self` and `rhs` are the same group element.
    pub fn equals(&self, rhs: &Self) -> bool {
        self.u.mul(rhs.t) == rhs.u.mul(self.t)
    }

    /// Returns the canonical encoding `w = t / u` (zero for the neutral).
    pub fn encode(&self) -> Fp5 {
        self.t.mul(self.u.inverse_or_zero())
    }

    /// Decodes the encoding `w`; `None` when `w` encodes no point.
    pub fn decode(w: Fp5) -> Option<Self> {
        let e = w.square().sub(Fp5::from_u64(2));
        let delta = e.square().sub(b_times(4));
        let Some(r) = delta.canonical_sqrt() else {
            return w.is_zero().then_some(Self::NEUTRAL);
        };
        let half = Fp5::from_u64(2).inverse_or_zero();
        let x1 = e.add(r).mul(half);
        let x2 = e.sub(r).mul(half);
        let x = if x1.legendre() == Gl::ONE { x2 } else { x1 };
        Some(Self {
            x,
            z: Fp5::ONE,
            u: Fp5::ONE,
            t: w,
        })
    }

    /// Returns `self + rhs` (complete formulas, Go's `Add`).
    #[must_use]
    pub fn add(&self, rhs: &Self) -> Self {
        let b = b_times(1);
        let (x1, z1, u1, tt1) = (self.x, self.z, self.u, self.t);
        let (x2, z2, u2, tt2) = (rhs.x, rhs.z, rhs.u, rhs.t);
        let t1 = x1.mul(x2);
        let t2 = z1.mul(z2);
        let t3 = u1.mul(u2);
        let t4 = tt1.mul(tt2);
        let t5 = x1.add(z1).mul(x2.add(z2)).sub(t1.add(t2));
        let t6 = u1.add(tt1).mul(u2.add(tt2)).sub(t3.add(t4));
        let t7 = t1.add(t2.mul(b));
        let t8 = t4.mul(t7);
        let t9 = t3.mul(t5.mul(b_times(2)).add(t7.double()));
        let t10 = t4.add(t3.double()).mul(t5.add(t7));
        Self {
            x: t10.sub(t8).mul(b),
            z: t8.sub(t9),
            u: t6.mul(t2.mul(b).sub(t1)),
            t: t8.add(t9),
        }
    }

    /// Returns `2 · self` (Go's `SetDouble`).
    #[must_use]
    pub fn double(&self) -> Self {
        let (x, z, u, t) = (self.x, self.z, self.u, self.t);
        let t1 = z.mul(t);
        let t2 = t1.mul(t);
        let x1 = t2.square();
        let z1 = t1.mul(u);
        let t3 = u.square();
        let w1 = t2.sub(t3.mul(x.add(z).double()));
        let t4 = z1.square();
        let z_new = w1.square();
        Self {
            x: t4.mul(b_times(4)),
            z: z_new,
            u: w1.add(z1).square().sub(t4.add(z_new)),
            t: x1.double().sub(t4.mul(Fp5::from_u64(4)).add(z_new)),
        }
    }

    /// Returns `a` when `pick_b` is false, else `b`, without branching on
    /// it.
    fn select(pick_b: bool, a: &Self, b: &Self) -> Self {
        let mask = 0u64.wrapping_sub(u64::from(pick_b));
        let pick = |x: Fp5, y: Fp5| {
            Fp5(std::array::from_fn(|i| {
                Gl(x.0[i].value() ^ (mask & (x.0[i].value() ^ y.0[i].value())))
            }))
        };
        Self {
            x: pick(a.x, b.x),
            z: pick(a.z, b.z),
            u: pick(a.u, b.u),
            t: pick(a.t, b.t),
        }
    }

    /// Returns `scalar · self` (double-and-add over all 320 bits, adding
    /// at every step and selecting without branches).
    #[must_use]
    pub fn mul(&self, scalar: &Scalar) -> Self {
        let mut acc = Self::NEUTRAL;
        for index in (0..320).rev() {
            acc = acc.double();
            let sum = acc.add(self);
            acc = Self::select(scalar.bit(index), &acc, &sum);
        }
        acc
    }
}

/// Returns the public key (the encoding of `sk · G`) of the secret `sk`.
pub fn public_key(sk: &Scalar) -> Fp5 {
    Point::GENERATOR.mul(sk).encode()
}

/// Returns the challenge `H(r ‖ message) mod n`.
fn challenge(r: Fp5, message: Fp5) -> Scalar {
    let mut pre = [Gl::ZERO; 10];
    pre[..5].copy_from_slice(&r.0);
    pre[5..].copy_from_slice(&message.0);
    Scalar::from_fp5(hash_to_quintic(&pre))
}

/// Signs the hashed `message` with `sk` and the nonce `k`; returns
/// `s ‖ e` (Go's `SchnorrSignHashedMessage2`).
pub fn sign_with_nonce(message: Fp5, sk: &Scalar, k: &Scalar) -> [u8; 80] {
    let r = Point::GENERATOR.mul(k).encode();
    let e = challenge(r, message);
    let s = k.sub(e.mul(*sk));
    let mut out = [0u8; 80];
    out[..40].copy_from_slice(&s.to_le_bytes());
    out[40..].copy_from_slice(&e.to_le_bytes());
    out
}

/// Signs the hashed `message` with `sk` and a fresh random nonce (Go's
/// `SchnorrSignHashedMessage`).
///
/// # Errors
///
/// `INTERNAL` when the operating system has no randomness.
pub fn sign(message: Fp5, sk: &Scalar) -> Result<[u8; 80], ExecutionError> {
    Ok(sign_with_nonce(message, sk, &Scalar::random()?))
}

/// Splits `signature` into its `s` and `e` byte halves.
fn halves(signature: &[u8; 80]) -> ([u8; 40], [u8; 40]) {
    let mut s = [0u8; 40];
    let mut e = [0u8; 40];
    s.copy_from_slice(&signature[..40]);
    e.copy_from_slice(&signature[40..]);
    (s, e)
}

/// Whether `signature` (`s ‖ e`) signs the hashed `message` under the
/// encoded `public_key` (Go's `IsSchnorrSignatureValid`).
pub fn verify(public_key: Fp5, message: Fp5, signature: &[u8; 80]) -> bool {
    let (s_bytes, e_bytes) = halves(signature);
    if !Scalar::is_canonical_bytes(&s_bytes) || !Scalar::is_canonical_bytes(&e_bytes) {
        return false;
    }
    let Some(pk) = Point::decode(public_key) else {
        return false;
    };
    let s = Scalar::from_le_bytes(&s_bytes);
    let e = Scalar::from_le_bytes(&e_bytes);
    let rv = Point::GENERATOR.mul(&s).add(&pk.mul(&e)).encode();
    challenge(rv, message) == e
}

/// Recovers the nonce of `signature` made with `sk` (`k = s + e·sk`), so
/// tests can re-sign and compare signatures byte for byte.
pub fn recover_nonce(signature: &[u8; 80], sk: &Scalar) -> Scalar {
    let (s_bytes, e_bytes) = halves(signature);
    Scalar::from_le_bytes(&s_bytes).add(Scalar::from_le_bytes(&e_bytes).mul(*sk))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the scalar of the small integer `value`.
    fn small(value: u64) -> Scalar {
        let mut bytes = [0u8; 40];
        bytes[..8].copy_from_slice(&value.to_le_bytes());
        Scalar::from_le_bytes(&bytes)
    }

    /// Reduces, multiplies, inverts and takes roots in the base field.
    #[test]
    fn goldilocks_arithmetic() {
        assert_eq!(Gl::new(P), Gl::ZERO);
        assert_eq!(Gl::new(P - 1).add(Gl::new(2)), Gl::ONE);
        assert_eq!(Gl::ZERO.sub(Gl::ONE), Gl::new(P - 1));
        assert_eq!(Gl::new(P - 1).mul(Gl::new(P - 1)), Gl::ONE);
        let x = Gl::new(0x1234_5678_9abc_def0);
        assert_eq!(x.mul(x.inverse_or_zero()), Gl::ONE);
        let root = x.square().sqrt().expect("squares have roots");
        assert_eq!(root.square(), x.square());
    }

    /// Inverts and takes square roots in the extension.
    #[test]
    fn extension_arithmetic() {
        let a = Fp5([Gl::new(1), Gl::new(2), Gl::new(3), Gl::new(4), Gl::new(5)]);
        assert_eq!(a.mul(a.inverse_or_zero()), Fp5::ONE);
        let root = a.square().sqrt().expect("squares have roots");
        assert_eq!(root.square(), a.square());
        assert_eq!(Fp5::ZERO.inverse_or_zero(), Fp5::ZERO);
    }

    /// Adds, doubles, multiplies and round-trips points.
    #[test]
    fn group_law() {
        let g = Point::GENERATOR;
        assert!(g.add(&g).equals(&g.double()));
        assert!(g.add(&Point::NEUTRAL).equals(&g));
        assert!(g.mul(&small(3)).equals(&g.double().add(&g)));
        assert!(g.mul(&Scalar::ZERO).equals(&Point::NEUTRAL));
        let n_minus_one = Scalar::ZERO.sub(small(1));
        assert!(g.mul(&n_minus_one).add(&g).equals(&Point::NEUTRAL));
        let p = g.mul(&small(123_456_789));
        let decoded = Point::decode(p.encode()).expect("encodings decode");
        assert!(decoded.equals(&p));
        assert!(Point::decode(Fp5::ZERO).is_some_and(|n| n.equals(&Point::NEUTRAL)));
    }

    /// Reduces, adds, subtracts and multiplies scalars modulo `n`.
    #[test]
    fn scalar_arithmetic() {
        let all = Scalar::from_le_bytes(&[0xff; 40]);
        assert!(Scalar::is_canonical_bytes(&all.to_le_bytes()));
        let a = small(7);
        let b = small(5);
        assert_eq!(a.sub(b), small(2));
        assert_eq!(b.sub(a).add(small(2)), Scalar::ZERO);
        assert_eq!(a.mul(b), small(35));
        let minus_one = Scalar::ZERO.sub(small(1));
        assert_eq!(minus_one.mul(minus_one), small(1));
    }

    /// Signs and verifies; the nonce is recoverable with the key.
    #[test]
    fn schnorr_round_trip() {
        let sk = small(42);
        let pk = public_key(&sk);
        let message = Fp5::from_u64(99);
        let sig = sign(message, &sk).expect("the OS has randomness");
        assert!(verify(pk, message, &sig));
        assert!(!verify(pk, Fp5::from_u64(98), &sig));
        let k = recover_nonce(&sig, &sk);
        assert_eq!(sign_with_nonce(message, &sk, &k), sig);
    }
}
