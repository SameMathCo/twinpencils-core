//! Minimal exact arbitrary-precision non-negative integer for deterministic financial rationals.
//! Zero external dependencies; guarantees bit-exact PMT exponentiation `(120000 + bps)^n`.

use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigUint {
    /// Little-endian base 2^32 limbs (no trailing zeros; zero is empty vec).
    limbs: Vec<u32>,
}

impl BigUint {
    pub fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    pub fn from_u64(mut v: u64) -> Self {
        let mut limbs = Vec::new();
        while v > 0 {
            limbs.push((v & 0xffff_ffff) as u32);
            v >>= 32;
        }
        Self { limbs }
    }

    pub fn from_u128(mut v: u128) -> Self {
        let mut limbs = Vec::new();
        while v > 0 {
            limbs.push((v & 0xffff_ffff) as u32);
            v >>= 32;
        }
        Self { limbs }
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_odd(&self) -> bool {
        self.limbs.first().map(|l| (l & 1) == 1).unwrap_or(false)
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    pub fn to_u128(&self) -> Option<u128> {
        if self.limbs.len() > 4 {
            return None;
        }
        let mut out = 0u128;
        for (i, &limb) in self.limbs.iter().enumerate() {
            out |= (limb as u128) << (32 * i);
        }
        Some(out)
    }

    pub fn to_i64(&self) -> Option<i64> {
        self.to_u128().and_then(|v| i64::try_from(v).ok())
    }

    pub fn add(&self, rhs: &Self) -> Self {
        let n = self.limbs.len().max(rhs.limbs.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u64;
        for i in 0..n {
            let a = *self.limbs.get(i).unwrap_or(&0) as u64;
            let b = *rhs.limbs.get(i).unwrap_or(&0) as u64;
            let sum = a + b + carry;
            out.push((sum & 0xffff_ffff) as u32);
            carry = sum >> 32;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        let mut res = Self { limbs: out };
        res.normalize();
        res
    }

    pub fn sub(&self, rhs: &Self) -> Self {
        assert!(self >= rhs, "BigUint::sub underflow: self < rhs");
        let mut out = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i64;
        for (i, &limb) in self.limbs.iter().enumerate() {
            let a = limb as i64;
            let b = *rhs.limbs.get(i).unwrap_or(&0) as i64;
            let mut diff = a - b - borrow;
            if diff < 0 {
                diff += 1i64 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(diff as u32);
        }
        let mut res = Self { limbs: out };
        res.normalize();
        res
    }

    pub fn mul(&self, rhs: &Self) -> Self {
        if self.is_zero() || rhs.is_zero() {
            return Self::zero();
        }
        let mut out = vec![0u32; self.limbs.len() + rhs.limbs.len()];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &b) in rhs.limbs.iter().enumerate() {
                let prod = (a as u64) * (b as u64) + (out[i + j] as u64) + carry;
                out[i + j] = (prod & 0xffff_ffff) as u32;
                carry = prod >> 32;
            }
            if carry > 0 {
                out[i + rhs.limbs.len()] = carry as u32;
            }
        }
        let mut res = Self { limbs: out };
        res.normalize();
        res
    }

    pub fn pow(&self, mut exp: u32) -> Self {
        let mut result = Self::from_u64(1);
        let mut base = self.clone();
        while exp > 0 {
            if (exp & 1) == 1 {
                result = result.mul(&base);
            }
            exp >>= 1;
            if exp > 0 {
                base = base.mul(&base);
            }
        }
        result
    }

    fn shl1(&mut self) {
        let mut carry = 0u32;
        for limb in &mut self.limbs {
            let next_carry = *limb >> 31;
            *limb = (*limb << 1) | carry;
            carry = next_carry;
        }
        if carry > 0 {
            self.limbs.push(carry);
        }
    }

    fn set_bit(&mut self, bit: usize) {
        let idx = bit / 32;
        let offset = bit % 32;
        if self.limbs.len() <= idx {
            self.limbs.resize(idx + 1, 0);
        }
        self.limbs[idx] |= 1u32 << offset;
    }

    fn bit(&self, bit: usize) -> bool {
        let idx = bit / 32;
        let offset = bit % 32;
        self.limbs.get(idx).map(|l| ((l >> offset) & 1) == 1).unwrap_or(false)
    }

    fn bit_len(&self) -> usize {
        match self.limbs.last() {
            None => 0,
            Some(&top) => (self.limbs.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
        }
    }

    /// Binary long division: returns `(quotient, remainder)`.
    pub fn div_rem(&self, divisor: &Self) -> (Self, Self) {
        assert!(!divisor.is_zero(), "division by zero");
        if self < divisor {
            return (Self::zero(), self.clone());
        }
        let mut q = Self::zero();
        let mut r = Self::zero();
        for bit in (0..self.bit_len()).rev() {
            r.shl1();
            if self.bit(bit) {
                if r.limbs.is_empty() {
                    r.limbs.push(1);
                } else {
                    r.limbs[0] |= 1;
                }
            }
            if &r >= divisor {
                r = r.sub(divisor);
                q.set_bit(bit);
            }
        }
        q.normalize();
        r.normalize();
        (q, r)
    }
}

impl PartialOrd for BigUint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigUint {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.limbs.len().cmp(&other.limbs.len()) {
            Ordering::Equal => {
                for (a, b) in self.limbs.iter().rev().zip(other.limbs.iter().rev()) {
                    match a.cmp(b) {
                        Ordering::Equal => continue,
                        ord => return ord,
                    }
                }
                Ordering::Equal
            }
            ord => ord,
        }
    }
}

/// Exact HALF_EVEN rounding for non-negative `numerator / denominator`.
pub fn half_even_big(numerator: &BigUint, denominator: &BigUint) -> BigUint {
    let (whole, rem) = numerator.div_rem(denominator);
    let twice = rem.add(&rem);
    match twice.cmp(denominator) {
        Ordering::Greater => whole.add(&BigUint::from_u64(1)),
        Ordering::Equal if whole.is_odd() => whole.add(&BigUint::from_u64(1)),
        _ => whole,
    }
}
