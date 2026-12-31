// delinquencyThresholdPctBps: 9000 (a bill that is 90% paid counts as paid) and a hand-over: days late and past due as in one run.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, THIRTY_360, FIFO, ROUND_HALF_UP. Paid: $750.69 on February 2,
// $600.00 on March 1, $349.16 on April 3, $800.00 on May 8, together $2,499.85. Seen on May 20.
//   February and March take 2 x 888.49 = 1,776.98, so April has 722.87 of 888.49. That is 81.4%, not 90%: April is late, 49 days.
//   Past due: 165.62 for April and 888.49 for May = $1,054.11
// On April 15 the loan is handed over. That day March has 811.36 of 888.49, 91.3%. It counts as paid, but 77.13 are still open.
//
// All loans made up.  Run:  node --test the-90-percent-rule-after-a-hand-over.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', delinquencyThresholdPctBps: 9_000, ...more,
});
const deposits = (paid) => paid.map(([effectiveDate, amountCents]) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents }));
const run = (loan, paid, snapshotDate) => tp.evaluateServicingLoan({ ...loan, deposits: deposits(paid), snapshotDate });
const handedOver = (loan, paid, days, snapshotDate) => {
  let opening, from = '';
  for (const day of days) {
    opening = run({ ...loan, ...(opening && { opening }) }, paid.filter(([d]) => d > from && d <= day), day).closingSnapshot;
    from = day;
  }
  return run({ ...loan, opening }, paid.filter(([d]) => d > from), snapshotDate);
};
const late = (r) => `${r.highlights.daysPastDue} days, ${usd(r.summary.totalPastDueCents)}`;
const FOUR = [['2026-02-02', 75_069], ['2026-03-01', 60_000], ['2026-04-03', 34_916], ['2026-05-08', 80_000]];
const DAY = '2026-05-20';

test('handed over on April 15: April is 49 days late and $1,054.11 are past due, as by hand', () => {
  for (const model of MODELS) {
    assert.equal(late(run(LOAN(model), FOUR, DAY)), '49 days, 1054.11', `${model}, one run`);
    assert.equal(late(handedOver(LOAN(model), FOUR, ['2026-04-15'], DAY)), '49 days, 1054.11', `${model}, handed over`);
  }
});

test('the other direction: a bill that needs less than what is open is not late for longer after the hand-over', () => {
  // 9 payments of $1,167.40 from 2025-10-01. $1,100.00 on November 5 (94.2% of November), $400.00 on December 4, $700.00 on January 6
  const loan = LOAN('MONTHLY_ON_BALANCE', { startDate: '2025-10-01', termMonths: 9, contractPaymentCents: undefined });
  const paid = [['2025-11-05', 110_000], ['2025-12-04', 40_000], ['2026-01-06', 70_000]];
  const one = late(run(loan, paid, '2026-01-10'));
  assert.equal(one, '9 days, 1167.40');
  assert.equal(late(handedOver(loan, paid, ['2025-12-14'], '2026-01-10')), one);
});

test('any day, once or twice: the same days late and the same past due as in one run', () => {
  const payers = [
    FOUR,
    [['2026-02-01', 82_000], ['2026-03-01', 70_000]],
    [['2026-02-01', 80_000], ['2026-03-01', 88_849], ['2026-04-02', 80_000], ['2026-05-03', 85_000]],
    [['2026-02-01', 88_849], ['2026-03-01', 60_000], ['2026-03-20', 22_000], ['2026-04-01', 80_000]],
  ];
  for (const model of MODELS) {
    for (const paid of payers) {
      for (const days of [['2026-02-15'], ['2026-03-15'], ['2026-03-25'], ['2026-04-15'], ['2026-05-10'], ['2026-03-15', '2026-04-15'], ['2026-02-15', '2026-05-10']]) {
        for (const day of ['2026-04-20', DAY]) {
          if (days.at(-1) >= day) continue;
          const upTo = paid.filter(([d]) => d <= day);
          assert.equal(late(handedOver(LOAN(model), upTo, days, day)), late(run(LOAN(model), upTo, day)), `${model}, paid ${JSON.stringify(upTo)}, handed over ${days}, seen ${day}`);
        }
      }
    }
  }
});

test('the certificate accepts the loan after the hand-over', () => {
  for (const model of MODELS) {
    const opening = run(LOAN(model), FOUR.slice(0, 3), '2026-04-15').closingSnapshot;
    const c = tp.certifyServicingLoan({ ...LOAN(model), opening, deposits: deposits(FOUR.slice(3)), snapshotDate: DAY });
    assert.deepEqual(c.invariants.filter((i) => !i.passed).map((i) => i.id), [], model);
  }
});

test('control: without the 90% rule', () => {
  for (const model of MODELS) {
    const loan = LOAN(model, { delinquencyThresholdPctBps: undefined });
    for (const day of ['2026-02-15', '2026-03-15', '2026-04-15', '2026-05-10']) assert.equal(late(handedOver(loan, FOUR, [day], DAY)), late(run(loan, FOUR, DAY)), `${model}, ${day}`);
  }
});
