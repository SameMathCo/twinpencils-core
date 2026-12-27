// Running list 10: small items in the closed-end functions of 0.17.0 (ADR 0012). One test or more per item; all loans made up.
// Run:  node --test running-list-10.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const P = 1000000; // $10,000.00 at 12% for calculatePeriodInterest
const period = more => tp.calculatePeriodInterest({ principalCents: P, annualRateBps: 1200, roundingMode: 'ROUND_HALF_UP', ...more });
// $1,000.00 at 12% for 12 months: $88.85 a month, $1,066.20 in all, so $66.20 of precomputed interest.
const REBATE = { method: 'ACTUARIAL', principalCents: 100000, totalPrecomputedInterestCents: 6620, totalMonths: 12, elapsedMonths: 3, roundingMode: 'ROUND_HALF_UP' };

// 1. ACTUARIAL rebate without a rate rebates everything.
test('1. ACTUARIAL needs the rate the interest was figured at: without one it is refused (or worked out from the loan), not a 100% rebate', () => {
  assert.equal(tp.calculatePrecomputedRebate({ ...REBATE, annualRateBps: 1200 }).unearnedRebateCents, 3857); // 66.20 - 27.63 earned in 3 months
  let got; try { got = tp.calculatePrecomputedRebate(REBATE).unearnedRebateCents; } catch { got = 'refused'; }
  // 0.17.0: rebate $66.20, earned $0.00. Refusing is one fix; working the rate out of $66.20 over 12 months is another.
  assert.ok(got === 'refused' || Math.abs(got - 3857) <= 1, `rebate ${got} of 6620 (want refused, or about $38.57 with the rate worked out from the loan)`);
});

// 2. ACTUARIAL with a rate that does not fit the loan.
test('2. a rate that does not give the precomputed interest is flagged: 18% would make $100.16, not $66.20', () => {
  const w = r => { try { return tp.calculatePrecomputedRebate({ ...REBATE, annualRateBps: r }).warnings; } catch (e) { return [`refused: ${e.message}`]; } }; // a warning or a refusal
  assert.ok(w(1800).length > 0, '18%: rebate $24.67 and no warning');
  assert.ok(w(600).length > 0, '6%: rebate $52.42 and no warning');
  assert.deepEqual(w(1200), []); // the right rate: no warning
});

// 3. Odd days placed before or after the full months always cost 1/30 of a month, whatever the convention.
// docs/STANDARDS.md M-2 (38 Ill. Adm. Code 110.80(c)): "one month's interest for each calendar month and 1/30th of a month's
// interest for each day in a fraction of a month or, alternatively, 1/365th of the agreed annual rate for each day actually elapsed".
// January 10 to March 1, 2027: New York, 22 days then 1 month; Minnesota, 1 month then 19 days.
test('3. BEFORE_FULL_MONTHS and AFTER_FULL_MONTHS with ACTUAL_365: a day is 1/365 of the year, or the pair is refused', () => {
  const both = convention => ['BEFORE_FULL_MONTHS', 'AFTER_FULL_MONTHS'].map(oddDaysPlacement => {
    try { return period({ startDate: '2027-01-10', endDate: '2027-03-01', oddDaysPlacement, convention }).interestCents; } catch { return 'refused'; }
  });
  assert.deepEqual(both('THIRTY_360'), [17333, 16333]); // keep: $100.00 + 22/30 of $100.00, $100.00 + 19/30 of $100.00
  const got = both('ACTUAL_365');
  assert.ok(got[0] === 'refused' || got[0] === 17233, `New York: ${got[0]} (want $100.00 + 22/365 of $1,200.00 = $172.33)`); // 0.17.0: $173.33, echoing ACTUAL_365
  assert.ok(got[1] === 'refused' || got[1] === 16247, `Minnesota: ${got[1]} (want $100.00 + 19/365 of $1,200.00 = $162.47)`); // 0.17.0: $163.33
});

// 4. DAILY compounding over ACTUAL_ACTUAL uses the length of the start year for every day.
test('4. DAILY compounding, ACTUAL_ACTUAL, December 1, 2027 to March 1, 2028: 31 days of 2027 at 12%/365, 60 days of 2028 at 12%/366', () => {
  const want = Math.round(P * ((1 + 0.12 / 365) ** 31 * (1 + 0.12 / 366) ** 60 - 1)); // $303.09
  assert.equal(want, 30309);
  assert.equal(period({ startDate: '2027-12-01', endDate: '2028-03-01', convention: 'ACTUAL_ACTUAL', interestCompounding: 'DAILY' }).interestCents, want); // 0.17.0: $303.65 (91 days at 12%/365)
});
test('4. keep: DAILY compounding, ACTUAL_365, January 1 to July 1, 2027: $613.03', () => {
  assert.equal(period({ startDate: '2027-01-01', endDate: '2027-07-01', convention: 'ACTUAL_365', interestCompounding: 'DAILY' }).interestCents, 61303);
});

// 5. ignoreLeapDay is accepted with THIRTY_ACTUAL and does nothing (leapDaysIgnored 0, the year still 366 days).
test('5. THIRTY_ACTUAL, February 2028, ignoreLeapDay: the year counts 365 days, or the pair is refused', () => {
  const plain = period({ startDate: '2028-02-01', endDate: '2028-03-01', convention: 'THIRTY_ACTUAL' });
  assert.equal(plain.interestCents, 9836); // keep: 30/366 of $1,200.00
  let r;
  try { r = period({ startDate: '2028-02-01', endDate: '2028-03-01', convention: 'THIRTY_ACTUAL', ignoreLeapDay: true }); } catch { return; }
  assert.equal(r.interestCents, 9863); // 30/365 of $1,200.00; 0.17.0: $98.36 with leapDaysIgnored 0
  assert.equal(r.leapDaysIgnored, 1);
});
