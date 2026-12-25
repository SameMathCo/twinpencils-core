//! Pure Gregorian civil calendar math (`YYYY-MM-DD`) using Howard Hinnant's algorithms.
//! Zero timezone ambiguity, zero external dependencies, deterministic across native & WASM.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Ymd {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl Ymd {
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        if !(1..=12).contains(&month) {
            return None;
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub fn parse(iso: &str) -> Option<Self> {
        let bytes = iso.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        if !bytes[0..4].iter().all(|b| b.is_ascii_digit())
            || !bytes[5..7].iter().all(|b| b.is_ascii_digit())
            || !bytes[8..10].iter().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let year: i32 = iso[0..4].parse().ok()?;
        let month: u8 = iso[5..7].parse().ok()?;
        let day: u8 = iso[8..10].parse().ok()?;
        Self::new(year, month, day)
    }

    pub fn to_iso(self) -> String {
        if (0..=9999).contains(&self.year) && self.month <= 99 && self.day <= 99 {
            let y = self.year as u32;
            let m = self.month;
            let d = self.day;
            let mut s = String::with_capacity(10);
            s.push((b'0' + ((y / 1000) % 10) as u8) as char);
            s.push((b'0' + ((y / 100) % 10) as u8) as char);
            s.push((b'0' + ((y / 10) % 10) as u8) as char);
            s.push((b'0' + (y % 10) as u8) as char);
            s.push('-');
            s.push((b'0' + (m / 10)) as char);
            s.push((b'0' + (m % 10)) as char);
            s.push('-');
            s.push((b'0' + (d / 10)) as char);
            s.push((b'0' + (d % 10)) as char);
            return s;
        }
        #[cfg(kani)]
        {
            String::new()
        }
        #[cfg(not(kani))]
        {
            format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
        }
    }

    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    pub fn to_epoch_days(self) -> i64 {
        let y = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = (y - era * 400) as u64;
        let m = self.month as u64;
        let d = self.day as u64;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe as i64 - 719_468
    }

    /// Checked civil date from days since 1970-01-01 (Howard Hinnant's `civil_from_days`).
    /// Returns `None` if `z` would overflow intermediate `i64` arithmetic or `i32` year bounds.
    pub fn try_from_epoch_days(z: i64) -> Option<Self> {
        let z = z.checked_add(719_468)?;
        let era = if z >= 0 {
            z / 146_097
        } else {
            z.checked_sub(146_096)? / 146_097
        };
        let doe = (z.checked_sub(era.checked_mul(146_097)?)?) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64).checked_add(era.checked_mul(400)?)?;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year_i64 = y.checked_add(if m <= 2 { 1 } else { 0 })?;
        let year = i32::try_from(year_i64).ok()?;
        Some(Self {
            year,
            month: m as u8,
            day: d as u8,
        })
    }

    /// Civil date from days since 1970-01-01 (Howard Hinnant's `civil_from_days`).
    /// Panics instead of silently wrapping on out-of-range epoch days; prefer `try_from_epoch_days`.
    pub fn from_epoch_days(z: i64) -> Self {
        Self::try_from_epoch_days(z).expect("Ymd::from_epoch_days overflow")
    }

    pub fn add_days(self, days: i64) -> Self {
        Self::from_epoch_days(self.to_epoch_days() + days)
    }

    pub fn days_between(self, other: Self) -> i64 {
        other.to_epoch_days() - self.to_epoch_days()
    }

    pub fn is_end_of_month(self) -> bool {
        self.day == days_in_month(self.year, self.month)
    }

    pub fn is_end_of_february(self) -> bool {
        self.month == 2 && self.is_end_of_month()
    }

    /// Checked month addition returning `None` if the resulting year overflows `i32`.
    pub fn try_add_months(self, months: i32, anchor_day: Option<u8>) -> Option<Self> {
        let total = (self.year as i64)
            .checked_mul(12)?
            .checked_add(self.month as i64 - 1)?
            .checked_add(months as i64)?;
        let new_year = i32::try_from(total.div_euclid(12)).ok()?;
        let new_month = (total.rem_euclid(12) + 1) as u8;
        let target_day = anchor_day.unwrap_or(self.day);
        let clamped_day = target_day.min(days_in_month(new_year, new_month));
        Some(Self {
            year: new_year,
            month: new_month,
            day: clamped_day,
        })
    }

    /// Add `months` preserving an optional explicit `anchor_day` without hijacking
    /// non-EOM dates (e.g., Jan 28 -> Feb 28 -> Mar 28, NOT Mar 31).
    /// Panics instead of silently wrapping on `i32` year overflow; prefer `try_add_months`.
    pub fn add_months(self, months: i32, anchor_day: Option<u8>) -> Self {
        self.try_add_months(months, anchor_day)
            .expect("Ymd::add_months year overflow")
    }

    /// Checked whole months between `self` and `other`, honoring EOM-to-EOM (e.g., Jan 31 -> Feb 28 = 1).
    /// Returns `None` if the month delta overflows `i32`.
    pub fn try_months_between(self, other: Self) -> Option<i32> {
        let mut months = (other.year as i64)
            .checked_sub(self.year as i64)?
            .checked_mul(12)?
            .checked_add(other.month as i64 - self.month as i64)?;
        if months > 0 && other.day < self.day && !other.is_end_of_month() {
            months = months.checked_sub(1)?;
        } else if months < 0 && other.day > self.day && !self.is_end_of_month() {
            months = months.checked_add(1)?;
        }
        i32::try_from(months).ok()
    }

    /// Whole months between `self` and `other`, honoring EOM-to-EOM (e.g., Jan 31 -> Feb 28 = 1).
    /// Panics instead of silently wrapping on `i32` overflow; prefer `try_months_between`.
    pub fn months_between(self, other: Self) -> i32 {
        self.try_months_between(other)
            .expect("Ymd::months_between overflow")
    }

    /// ISO day of week: 0 = Sunday, 1 = Monday, ..., 6 = Saturday.
    pub fn weekday_sun0(self) -> u8 {
        // 1970-01-01 was Thursday (4)
        (self.to_epoch_days() + 4).rem_euclid(7) as u8
    }

    pub fn is_weekend(self) -> bool {
        let w = self.weekday_sun0();
        w == 0 || w == 6
    }

    /// Federal Reserve Bank holiday schedule (https://www.federalreserve.gov/aboutthefed/k8.htm):
    /// - Holidays falling on Sunday are observed the following Monday.
    /// - For holidays falling on Saturday, Federal Reserve Banks remain OPEN the preceding Friday.
    /// - Historical effective years honored: MLK Day (`year >= 1986`), Juneteenth (`year >= 2021`).
    pub fn is_us_federal_reserve_holiday(self) -> bool {
        let y = self.year;
        let observed_sun_only = |m: u8, d: u8| -> Ymd {
            let dt = Ymd::new(y, m, d).unwrap();
            match dt.weekday_sun0() {
                0 => dt.add_days(1), // Sun -> Mon (Sat stays Sat; Fed Banks stay OPEN on Fri)
                _ => dt,
            }
        };
        let nth_weekday = |m: u8, weekday: u8, n: u8| -> Ymd {
            let first = Ymd::new(y, m, 1).unwrap();
            let offset = (weekday as i64 - first.weekday_sun0() as i64).rem_euclid(7);
            first.add_days(offset + 7 * (n as i64 - 1))
        };
        let last_weekday = |m: u8, weekday: u8| -> Ymd {
            let last = Ymd::new(y, m, days_in_month(y, m)).unwrap();
            let offset = (last.weekday_sun0() as i64 - weekday as i64).rem_euclid(7);
            last.add_days(-offset)
        };

        let mut fixed = vec![
            observed_sun_only(1, 1),   // New Year's Day
            observed_sun_only(7, 4),   // Independence Day
            observed_sun_only(11, 11), // Veterans Day
            observed_sun_only(12, 25), // Christmas Day
        ];
        if y >= 2021 {
            fixed.push(observed_sun_only(6, 19)); // Juneteenth (enacted 2021)
        }
        if fixed.contains(&self) {
            return true;
        }
        let mut floating = vec![
            nth_weekday(2, 1, 3),  // Presidents' Day (3rd Mon Feb)
            last_weekday(5, 1),    // Memorial Day (last Mon May)
            nth_weekday(9, 1, 1),  // Labor Day (1st Mon Sep)
            nth_weekday(10, 1, 2), // Columbus / Indigenous Peoples' Day (2nd Mon Oct)
            nth_weekday(11, 4, 4), // Thanksgiving (4th Thu Nov)
        ];
        if y >= 1986 {
            floating.push(nth_weekday(1, 1, 3)); // MLK Day (enacted 1986)
        }
        floating.contains(&self)
    }

    /// US Federal Office (OPM) holiday schedule: Saturday holidays close the preceding Friday,
    /// Sunday holidays close the following Monday. Historical start years honored (MLK >= 1986, Juneteenth >= 2021).
    pub fn is_us_federal_office_holiday(self) -> bool {
        let y = self.year;
        let observed = |m: u8, d: u8| -> Ymd {
            let dt = Ymd::new(y, m, d).unwrap();
            match dt.weekday_sun0() {
                6 => dt.add_days(-1), // Sat -> Fri
                0 => dt.add_days(1),  // Sun -> Mon
                _ => dt,
            }
        };
        let nth_weekday = |m: u8, weekday: u8, n: u8| -> Ymd {
            let first = Ymd::new(y, m, 1).unwrap();
            let offset = (weekday as i64 - first.weekday_sun0() as i64).rem_euclid(7);
            first.add_days(offset + 7 * (n as i64 - 1))
        };
        let last_weekday = |m: u8, weekday: u8| -> Ymd {
            let last = Ymd::new(y, m, days_in_month(y, m)).unwrap();
            let offset = (last.weekday_sun0() as i64 - weekday as i64).rem_euclid(7);
            last.add_days(-offset)
        };

        let mut fixed = vec![
            observed(1, 1),   // New Year's Day
            observed(7, 4),   // Independence Day
            observed(11, 11), // Veterans Day
            observed(12, 25), // Christmas Day
        ];
        if y >= 2021 {
            fixed.push(observed(6, 19)); // Juneteenth
        }
        if fixed.contains(&self) {
            return true;
        }
        // Dec 31 observing next year's New Year's Day when Jan 1 is Saturday
        if self.month == 12
            && self.day == 31
            && y.checked_add(1)
                .and_then(|ny| Ymd::new(ny, 1, 1))
                .is_some_and(|d| d.weekday_sun0() == 6)
        {
            return true;
        }
        let mut floating = vec![
            nth_weekday(2, 1, 3),
            last_weekday(5, 1),
            nth_weekday(9, 1, 1),
            nth_weekday(10, 1, 2),
            nth_weekday(11, 4, 4),
        ];
        if y >= 1986 {
            floating.push(nth_weekday(1, 1, 3));
        }
        floating.contains(&self)
    }

    /// Banking / ACH holiday check (uses Federal Reserve Bank calendar).
    pub fn is_us_federal_holiday(self) -> bool {
        self.is_us_federal_reserve_holiday()
    }

    pub fn is_business_day(self, custom_holidays: &[Ymd]) -> bool {
        !self.is_weekend() && !self.is_us_federal_holiday() && !custom_holidays.contains(&self)
    }

    pub fn next_business_day(self, custom_holidays: &[Ymd]) -> Self {
        let mut cursor = self.add_days(1);
        while !cursor.is_business_day(custom_holidays) {
            cursor = cursor.add_days(1);
        }
        cursor
    }

    pub fn same_or_next_business_day(self, custom_holidays: &[Ymd]) -> Self {
        let mut cursor = self;
        while !cursor.is_business_day(custom_holidays) {
            cursor = cursor.add_days(1);
        }
        cursor
    }
}

impl fmt::Display for Ymd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_year(year: i32) -> i64 {
    if is_leap_year(year) { 366 } else { 365 }
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap_year(year) { 29 } else { 28 },
        _ => 0,
    }
}
