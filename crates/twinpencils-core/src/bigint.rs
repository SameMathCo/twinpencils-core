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

    #[cfg(test)]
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

    #[cfg(test)]
    fn set_bit(&mut self, bit: usize) {
        let idx = bit / 32;
        let offset = bit % 32;
        if self.limbs.len() <= idx {
            self.limbs.resize(idx + 1, 0);
        }
        self.limbs[idx] |= 1u32 << offset;
    }

    #[cfg(test)]
    fn bit(&self, bit: usize) -> bool {
        let idx = bit / 32;
        let offset = bit % 32;
        self.limbs.get(idx).map(|l| ((l >> offset) & 1) == 1).unwrap_or(false)
    }

    #[cfg(test)]
    fn bit_len(&self) -> usize {
        match self.limbs.last() {
            None => 0,
            Some(&top) => (self.limbs.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
        }
    }

    #[cfg(test)]
    fn div_rem_bit_ref(&self, divisor: &Self) -> (Self, Self) {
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

    /// Word-level division (base 2^32 Knuth Algorithm D with single-limb fast path):
    /// returns `(quotient, remainder)`.
    pub fn div_rem(&self, divisor: &Self) -> (Self, Self) {
        assert!(!divisor.is_zero(), "division by zero");
        if self < divisor {
            return (Self::zero(), self.clone());
        }
        let n = divisor.limbs.len();
        if n == 1 {
            let d = divisor.limbs[0] as u64;
            let mut q = vec![0u32; self.limbs.len()];
            let mut rem = 0u64;
            for i in (0..self.limbs.len()).rev() {
                let cur = (rem << 32) | (self.limbs[i] as u64);
                q[i] = (cur / d) as u32;
                rem = cur % d;
            }
            let mut q_out = Self { limbs: q };
            let mut r_out = if rem == 0 {
                Self::zero()
            } else {
                Self {
                    limbs: vec![rem as u32],
                }
            };
            q_out.normalize();
            r_out.normalize();
            return (q_out, r_out);
        }

        let m = self.limbs.len() - n;
        let s = divisor.limbs[n - 1].leading_zeros();

        let mut v = vec![0u32; n];
        if s == 0 {
            v.copy_from_slice(&divisor.limbs);
        } else {
            let mut carry = 0u32;
            for (dst, &src) in v.iter_mut().zip(divisor.limbs.iter()) {
                *dst = (src << s) | carry;
                carry = src >> (32 - s);
            }
        }

        let mut u = vec![0u32; m + n + 1];
        if s == 0 {
            u[..self.limbs.len()].copy_from_slice(&self.limbs);
        } else {
            let mut carry = 0u32;
            for (dst, &src) in u[..self.limbs.len()].iter_mut().zip(self.limbs.iter()) {
                *dst = (src << s) | carry;
                carry = src >> (32 - s);
            }
            u[self.limbs.len()] = carry;
        }

        let v1 = v[n - 1] as u64;
        let v2 = v[n - 2] as u128;
        let mut q = vec![0u32; m + 1];
        for j in (0..=m).rev() {
            let top = ((u[j + n] as u64) << 32) | (u[j + n - 1] as u64);
            let mut qhat = top / v1;
            let mut rhat = top % v1;
            let u_j2 = u[j + n - 2] as u128;
            while qhat >= (1u64 << 32) || (qhat as u128) * v2 > ((rhat as u128) << 32) | u_j2 {
                qhat -= 1;
                rhat += v1;
                if rhat >= (1u64 << 32) {
                    break;
                }
            }

            let mut borrow = 0i64;
            for (i, &vi) in v.iter().enumerate() {
                let p = qhat * (vi as u64);
                let sub = (u[j + i] as i64) - ((p & 0xffff_ffff) as i64) - borrow;
                u[j + i] = sub as u32;
                borrow = ((p >> 32) as i64) - (sub >> 32);
            }
            let diff_top = (u[j + n] as i64) - borrow;
            u[j + n] = diff_top as u32;
            if diff_top < 0 {
                qhat -= 1;
                let mut carry = 0u64;
                for (i, &vi) in v.iter().enumerate() {
                    let sum = (u[j + i] as u64) + (vi as u64) + carry;
                    u[j + i] = sum as u32;
                    carry = sum >> 32;
                }
                u[j + n] = u[j + n].wrapping_add(carry as u32);
            }
            q[j] = qhat as u32;
        }

        let mut r = vec![0u32; n];
        if s == 0 {
            r.copy_from_slice(&u[..n]);
        } else {
            for i in 0..n {
                let next = if i + 1 < n { u[i + 1] } else { 0 };
                r[i] = (u[i] >> s) | (next << (32 - s));
            }
        }
        let mut q_out = Self { limbs: q };
        let mut r_out = Self { limbs: r };
        q_out.normalize();
        r_out.normalize();
        (q_out, r_out)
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

#[cfg(test)]
mod tests {
    use super::BigUint;

    fn check(a: &BigUint, b: &BigUint) {
        let (q, r) = a.div_rem(b);
        let (qr, rr) = a.div_rem_bit_ref(b);
        assert_eq!(q, qr, "q mismatch for {:?} / {:?}", a.limbs, b.limbs);
        assert_eq!(r, rr, "r mismatch for {:?} / {:?}", a.limbs, b.limbs);
        assert_eq!(&q.mul(b).add(&r), a);
        assert!(&r < b);
    }

    #[test]
    fn div_rem_knuth_d_edges_and_randomized() {
        // Single-limb, zero, equal, qhat == 2^32, and Knuth Algorithm D add-back vector
        check(&BigUint::zero(), &BigUint::from_u64(1));
        check(&BigUint::from_u64(7), &BigUint::from_u64(7));
        check(&BigUint::from_u64(5), &BigUint::from_u64(9));
        check(&BigUint::from_u128(u128::MAX), &BigUint::from_u64(u32::MAX as u64));
        check(
            &BigUint { limbs: vec![0, 0, 0x8000_0000] },
            &BigUint { limbs: vec![1, 0x8000_0000] },
        );
        check(
            &BigUint { limbs: vec![u32::MAX, u32::MAX, u32::MAX, 0x7fff_ffff] },
            &BigUint { limbs: vec![u32::MAX, 0x8000_0000] },
        );
        // 480-month PMT-scale rational
        let base = BigUint::from_u64(1_200_000 + 1199).pow(480);
        let num = base.mul(&BigUint::from_u64(10_000_000));
        let den = base.sub(&BigUint::from_u64(1_200_000).pow(480));
        check(&num, &den);

        // 2,000 deterministic randomized pairs covering 1..=6 limbs
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next_u64 = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed
        };
        for _ in 0..2000 {
            let nl = (next_u64() % 6 + 1) as usize;
            let dl = (next_u64() % 5 + 1) as usize;
            let mut a_limbs = Vec::with_capacity(nl);
            for _ in 0..nl {
                let r = next_u64();
                a_limbs.push(if r & 7 == 0 { u32::MAX } else if r & 7 == 1 { 0 } else { r as u32 });
            }
            let mut d_limbs = Vec::with_capacity(dl);
            for i in 0..dl {
                let r = next_u64();
                let mut limb = if r & 7 == 0 { u32::MAX } else if r & 7 == 1 { 0x8000_0000 } else { r as u32 };
                if i == dl - 1 && limb == 0 {
                    limb = 1;
                }
                d_limbs.push(limb);
            }
            let mut a = BigUint { limbs: a_limbs };
            let mut d = BigUint { limbs: d_limbs };
            a.normalize();
            d.normalize();
            if d.is_zero() {
                d = BigUint::from_u64(1);
            }
            check(&a, &d);
        }
    }
}
