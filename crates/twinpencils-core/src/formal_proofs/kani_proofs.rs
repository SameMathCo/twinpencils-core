use super::*;
use crate::calendar::days_30e_360;
use crate::rounding::{round_rational, RoundingMode};

fn assert_rounding_bracket(mode: RoundingMode) {
    let num: i16 = kani::any();
    let den: u8 = kani::any();
    kani::assume((-128..=128).contains(&num));
    kani::assume((1..=32).contains(&den));

    let floor_v = round_rational(num as i128, den as i128, RoundingMode::RoundFloor);
    let ceil_v = round_rational(num as i128, den as i128, RoundingMode::RoundCeil);
    assert!(ceil_v >= floor_v);
    assert!(ceil_v - floor_v <= 1);

    let r = round_rational(num as i128, den as i128, mode);
    assert!(r >= floor_v && r <= ceil_v);
}

#[kani::proof]
fn kani_prove_rounding_directed_modes() {
    assert_rounding_bracket(RoundingMode::RoundUp);
    assert_rounding_bracket(RoundingMode::RoundDown);
    assert_rounding_bracket(RoundingMode::RoundCeil);
    assert_rounding_bracket(RoundingMode::RoundFloor);
}

#[kani::proof]
fn kani_prove_rounding_half_modes() {
    assert_rounding_bracket(RoundingMode::RoundHalfUp);
    assert_rounding_bracket(RoundingMode::RoundHalfDown);
    assert_rounding_bracket(RoundingMode::RoundHalfEven);
    assert_rounding_bracket(RoundingMode::RoundHalfOdd);
}

#[kani::proof]
fn kani_prove_rounding_half_directed_and_parity_modes() {
    assert_rounding_bracket(RoundingMode::RoundHalfCeil);
    assert_rounding_bracket(RoundingMode::RoundHalfFloor);
    assert_rounding_bracket(RoundingMode::RoundToEven);
    assert_rounding_bracket(RoundingMode::RoundToOdd);
}

#[kani::proof]
fn kani_prove_30e360_interval_additivity() {
    let y1: i32 = kani::any();
    let y2: i32 = kani::any();
    let y3: i32 = kani::any();
    let m1: u8 = kani::any();
    let m2: u8 = kani::any();
    let m3: u8 = kani::any();
    let day1: u8 = kani::any();
    let day2: u8 = kani::any();
    let day3: u8 = kani::any();
    kani::assume((2024..=2025).contains(&y1) && (2024..=2025).contains(&y2) && (2024..=2025).contains(&y3));
    kani::assume((1..=12).contains(&m1) && (1..=12).contains(&m2) && (1..=12).contains(&m3));
    kani::assume((1..=31).contains(&day1) && (1..=31).contains(&day2) && (1..=31).contains(&day3));
    let (Some(d1), Some(d2), Some(d3)) = (Ymd::new(y1, m1, day1), Ymd::new(y2, m2, day2), Ymd::new(y3, m3, day3)) else {
        return;
    };
    kani::assume(d1 <= d2 && d2 <= d3);
    assert_eq!(days_30e_360(d1, d2) + days_30e_360(d2, d3), days_30e_360(d1, d3));
}

#[kani::proof]
#[kani::unwind(4)]
fn kani_prove_fixed_monthly_principal_conservation() {
    let principal: i64 = kani::any();
    let bps: i64 = kani::any();
    kani::assume((100..=1_000).contains(&principal));
    kani::assume((0..=1200).contains(&bps));

    let start = Ymd::new(2025, 1, 1).unwrap();
    assert!(verify_fixed_schedule_conservation(start, principal, bps, 1));
    assert!(verify_fixed_schedule_conservation(start, principal, bps, 2));
}
