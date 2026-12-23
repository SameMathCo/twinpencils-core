//! All 18 single-advance examples printed in Federal Reserve Regulation Z, Appendix J (c)(1) to (c)(6)
//! (12 CFR Part 1026, Appendix J), verified against their exact published APRs (#27).

use twinpencils_core::date::Ymd;
use twinpencils_core::tila::{generate_tila_disclosure_dated, TilaPaymentRow};

fn d(s: &str) -> Ymd {
    Ymd::parse(s).unwrap()
}

/// `n` equal payments: `m` months or `days` days apart, starting on `first`.
fn every(first: &str, n: i32, m: i32, days: i64, cents: i64) -> Vec<(Ymd, i64)> {
    let f = d(first);
    (0..n)
        .map(|k| {
            (
                if m > 0 {
                    f.add_months(k * m, Some(f.day))
                } else {
                    f.add_days(k as i64 * days)
                },
                cents,
            )
        })
        .collect()
}

fn ends(mut p: Vec<(Ymd, i64)>, first: i64, last: i64) -> Vec<(Ymd, i64)> {
    let n = p.len();
    p[0].1 = first;
    p[n - 1].1 = last;
    p
}

#[test]
fn appendix_j_all_18_published_single_advance_examples() {
    let semi: Vec<_> = every("1978-03-01", 12, 1, 0, 21_917)
        .into_iter()
        .flat_map(|(a, c)| [(a, c), (Ymd::new(a.year, a.month, 16).unwrap(), c)])
        .collect();
    let skipped: Vec<_> = [
        ("1978-02-20", 9),
        ("1978-11-13", 6),
        ("1979-05-14", 6),
        ("1979-11-12", 3),
    ]
    .iter()
    .flat_map(|&(s, n)| every(s, n, 0, 28, 10_000))
    .collect();
    let mut singles = every("1978-09-15", 3, 1, 0, 100_000);
    singles.push((d("1979-03-15"), 200_000));
    singles.extend(every("1979-09-15", 3, 1, 0, 75_000));
    singles.push((d("1980-02-01"), 100_000));
    let by_year = [
        29181, 30018, 30878, 31761, 32665, 33592, 34542, 35515, 36512, 37533, 38576, 38542, 38503,
        38462, 38417, 38367, 38313, 38254, 38190, 38120, 38043, 37960, 37868, 37769, 37660, 37542,
        37413, 37272, 37118, 36950,
    ];
    let mortgage: Vec<_> = every("1978-06-01", 360, 1, 0, 0)
        .into_iter()
        .enumerate()
        .map(|(k, (a, _))| (a, by_year[k / 12]))
        .collect();
    let one = |s: &str, c: i64| vec![(d(s), c)];

    type PublishedCase<'a> = (&'a str, &'a str, i64, Vec<(Ymd, i64)>, f64, f64);
    let cases: Vec<PublishedCase<'_>> = vec![
        ("(c)(1)(i)", "1978-01-10", 500_000, every("1978-02-10", 24, 1, 0, 23_000), 12.0, 9.69),
        ("(c)(1)(ii)", "1978-02-10", 600_000, every("1978-04-01", 36, 1, 0, 20_000), 12.0, 11.82),
        ("(c)(1)(iii)", "1978-02-23", 500_000, semi, 24.0, 10.34),
        ("(c)(1)(iv)", "1978-05-23", 1_000_000, every("1978-10-01", 40, 3, 0, 38_500), 4.0, 8.97),
        ("(c)(1)(v)", "1978-03-20", 50_000, every("1978-04-21", 30, 0, 7, 1_760), 52.0, 14.96),
        ("(c)(2)(i)", "1978-01-10", 500_000, ends(every("1978-02-10", 24, 1, 0, 23_000), 25_000, 23_000), 12.0, 10.08),
        ("(c)(2)(ii)", "1978-03-18", 40_000, ends(every("1978-04-20", 12, 0, 28, 3_831), 3_950, 3_831), 13.0, 28.50),
        ("(c)(3)(i)", "1978-01-10", 500_000, ends(every("1978-02-10", 24, 1, 0, 23_000), 23_000, 28_000), 12.0, 10.50),
        ("(c)(3)(ii)", "1978-04-03", 20_000, ends(every("1978-04-11", 20, 0, 14, 950), 950, 3_000), 26.0, 12.22),
        ("(c)(4)(i)", "1978-01-10", 500_000, ends(every("1978-02-10", 24, 1, 0, 23_000), 25_000, 28_000), 12.0, 10.90),
        ("(c)(4)(ii)", "1978-01-10", 800_000, ends(every("1978-03-01", 20, 2, 0, 46_500), 44_936, 20_000), 6.0, 7.30),
        ("(c)(5)(i)", "1978-01-03", 100_000, one("1978-09-15", 108_000), 365.0 / 255.0, 11.45),
        ("(c)(5)(ii)", "1978-07-15", 100_000, one("1979-01-15", 104_400), 2.0, 8.80),
        ("(c)(5)(iii)", "1978-07-17", 100_000, one("1980-01-17", 113_519), 1.0, 8.76),
        ("(c)(5)(iv)", "1978-01-03", 100_000, one("1980-01-03", 124_000), 1.0, 11.36),
        ("(c)(6)(i)", "1978-01-25", 213_500, skipped, 13.0, 12.00),
        ("(c)(6)(ii)", "1978-03-03", 735_000, singles, 12.0, 10.22),
        ("(c)(6)(iii)", "1978-04-10", 3_968_856, mortgage, 12.0, 9.80),
    ];

    let mut wrong = Vec::new();
    for (name, start, amount, pays, per_year, published) in cases {
        let rows: Vec<TilaPaymentRow> = pays
            .iter()
            .enumerate()
            .map(|(k, (a, c))| TilaPaymentRow {
                payment_number: k as u32 + 1,
                payment_date: a.to_iso(),
                payment_amount_cents: *c,
                principal_cents: 0,
                interest_cents: 0,
                fees_cents: 0,
                balance_cents: 0,
            })
            .collect();
        let got = generate_tila_disclosure_dated(d(start), amount, 0, rows, per_year)
            .unwrap()
            .annual_percentage_rate_pct;
        if ((got * 100.0).round() / 100.0 - published).abs() > 0.001 {
            wrong.push(format!("{name}: published {published:.2}%, got {got:.4}%"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn appendix_j_issue_27_month_end_and_february_vectors() {
    // Issue #27 Table 1: 30%, starts 2026-12-03, 6 payments at month end -> 29.5083%
    let mk = |dates: &[&str], amts: &[i64]| -> Vec<TilaPaymentRow> {
        dates
            .iter()
            .zip(amts.iter())
            .enumerate()
            .map(|(k, (dt, &c))| TilaPaymentRow {
                payment_number: k as u32 + 1,
                payment_date: (*dt).into(),
                payment_amount_cents: c,
                principal_cents: 0,
                interest_cents: 0,
                fees_cents: 0,
                balance_cents: 0,
            })
            .collect()
    };
    let r = generate_tila_disclosure_dated(
        d("2026-12-03"),
        1_000_000,
        0,
        mk(
            &["2027-01-31", "2027-02-28", "2027-03-31", "2027-04-30", "2027-05-31", "2027-06-30"],
            &[181_550, 181_550, 181_550, 181_550, 181_550, 206_515],
        ),
        12.0,
    )
    .unwrap();
    assert!(
        (r.annual_percentage_rate_pct - 29.5083).abs() <= 0.001,
        "Expected 29.5083%, got {:.4}%",
        r.annual_percentage_rate_pct
    );
}
