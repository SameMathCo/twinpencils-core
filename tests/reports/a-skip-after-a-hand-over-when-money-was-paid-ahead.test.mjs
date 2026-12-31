// A loan is handed over. After that the borrower and the servicer agree to skip the May 1 bill (SKIP). Money for that bill had
// already come in. The loan after the hand-over has to show the numbers of the same loan in one run.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP, $888.49 a month. The bills of February and
// March are paid on time, the skip is agreed on April 26. Principal left: 8,415.14 on March 1, 7,610.80 on April 1. By hand:
//
// 1. DAILY_SIMPLE_INTEREST, $888.49 on April 4 and on April 19: the May bill is paid before the skip, so nothing is skipped.
//      April 4: 33 days on 8,415.14 = 92.57 of interest, 795.92 of principal, 7,619.22 left
//      April 19: 15 days = 38.10 of interest, 850.39 of principal, 6,768.83 left
//      May 15: 26 days = 58.66, payoff $6,827.49
// 2. MONTHLY_ON_BALANCE, April paid on time, $500.00 on April 19, the interest of April is waived: all $500.00 are principal.
//      April 28: 7,610.80 - 500.00 = $7,110.80. May 10: 9 days on that = 21.33, payoff $7,132.13, nothing is past due
// 3. The same loan with regularPaymentsCountFrom 'DUE_DATE' and interest 'NEXT_BILL': the month's 76.11 stay, 423.89 are principal,
//      7,186.91 left. May 10: 9 days on all of it = 21.56, payoff $7,208.47
//
// All loans made up.  Run:  node --test a-skip-after-a-hand-over-when-money-was-paid-ahead.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const B = 88_849;
const pay = (...list) => list.map(([effectiveDate, amountCents]) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents }));
const LOAN = (interest, deposits, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits,
  changes: [{ id: 'S', type: 'SKIP', effectiveDate: '2026-04-26', dueDate: '2026-05-01', interest }], ...more,
});
const DAILY = { billingModel: 'DAILY_SIMPLE_INTEREST' };
const upTo = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter((d) => d.effectiveDate <= day), changes: loan.changes.filter((c) => c.effectiveDate <= day) });
const see = (loan, day) => tp.evaluateServicingLoan(upTo(loan, day));
// the hand-over: closingSnapshot -> opening, and only what happens after that day
const handOver = (loan, days) =>
  days.reduce((l, day) => ({ ...l, opening: see(l, day).closingSnapshot, deposits: l.deposits.filter((d) => d.effectiveDate > day), changes: l.changes.filter((c) => c.effectiveDate > day) }), loan);
const nextBill = (r, day) => r.bills.find((b) => b.dueDate > day && b.remainingDueCents > 0)?.remainingDueCents ?? 0;
const numbers = (loan, day) => {
  const r = see(loan, day);
  return `payoff ${usd(r.summary.payoffQuoteCents)}, past due ${usd(r.summary.totalPastDueCents)} for ${r.highlights.daysPastDue} days, next bill ${usd(nextBill(r, day))}`;
};

const FEB_TO_APR = [['2026-02-01', B], ['2026-03-01', B], ['2026-04-01', B]];
const AHEAD = (cents) => pay(...FEB_TO_APR, ['2026-04-19', cents]);
const MAY_PAID = pay(['2026-02-01', B], ['2026-03-01', B], ['2026-04-04', B], ['2026-04-19', B]);

test('daily interest, the May bill was paid in full before the skip: payoff $6,827.49', () => {
  const loan = LOAN('WAIVED', MAY_PAID, DAILY);
  const [one, next] = [see(loan, '2026-05-15'), see(handOver(loan, ['2026-04-10']), '2026-05-15')];
  assert.equal(usd(one.summary.payoffQuoteCents), '6827.49');
  assert.equal(usd(next.summary.payoffQuoteCents), '6827.49');
  assert.ok(next.warnings.some((w) => w.code === 'SKIP_ALREADY_PAID'));
});

test('MONTHLY_ON_BALANCE with BY_DAYS, $500.00 of the May bill paid: the skip counts, nothing is past due', () => {
  const loan = LOAN('WAIVED', AHEAD(50_000), { partialMonths: 'BY_DAYS' });
  assert.equal(numbers(handOver(loan, ['2026-04-24']), '2026-05-10'), numbers(loan, '2026-05-10'));
  assert.match(numbers(loan, '2026-05-10'), /past due 0\.00 for 0 days/);
});

test('MONTHLY_ON_BALANCE, $500.00 paid ahead, the month is waived: $7,110.80 on April 28, $7,132.13 on May 10', () => {
  const loan = LOAN('WAIVED', AHEAD(50_000));
  for (const [day, payoff] of [['2026-04-28', '7110.80'], ['2026-05-10', '7132.13']]) {
    assert.equal(usd(see(loan, day).summary.payoffQuoteCents), payoff, day);
    assert.equal(usd(see(handOver(loan, ['2026-04-24']), day).summary.payoffQuoteCents), payoff, `${day}, after the hand-over`);
  }
});

test('MONTHLY_ON_BALANCE, only $20.00 paid ahead: the unpaid rest of the waived month is waived too, $7,590.80', () => {
  const loan = LOAN('WAIVED', AHEAD(2_000));
  assert.equal(usd(see(loan, '2026-04-28').summary.payoffQuoteCents), '7590.80');
  assert.equal(usd(see(handOver(loan, ['2026-04-24']), '2026-04-28').summary.payoffQuoteCents), '7590.80');
});

test("MONTHLY_ON_BALANCE with 'DUE_DATE': the open rest of the skipped bill still costs interest, $7,208.47", () => {
  const loan = LOAN('NEXT_BILL', AHEAD(50_000), { regularPaymentsCountFrom: 'DUE_DATE' });
  assert.equal(usd(see(loan, '2026-05-10').summary.payoffQuoteCents), '7208.47');
  assert.equal(usd(see(handOver(loan, ['2026-04-24']), '2026-05-10').summary.payoffQuoteCents), '7208.47');
});

const SETTINGS = {
  'as it comes': {}, BY_DAYS: { partialMonths: 'BY_DAYS' }, DUE_DATE: { regularPaymentsCountFrom: 'DUE_DATE' },
  'DUE_DATE and BY_DAYS': { regularPaymentsCountFrom: 'DUE_DATE', partialMonths: 'BY_DAYS' },
};
const BORROWERS = {
  '$20.00 ahead': AHEAD(2_000), '$500.00 ahead': AHEAD(50_000), '$888.49 ahead': AHEAD(B), '$1,200.00 ahead': AHEAD(120_000),
  'April late, $500.00 ahead': pay(['2026-02-01', B], ['2026-03-01', B], ['2026-04-09', B], ['2026-04-19', 50_000]),
  'April missed, $1,088.49 on April 19': pay(['2026-02-01', B], ['2026-03-01', B], ['2026-04-19', B + 20_000]),
};
for (const [setting, more] of Object.entries(SETTINGS)) {
  test(`MONTHLY_ON_BALANCE, ${setting}: six borrowers, four kinds of skip, one or two hand-overs`, () => {
    const wrong = [];
    for (const interest of ['WAIVED', 'AT_END', 'NEXT_BILL', 'NEXT_PAYMENTS']) {
      for (const [who, deposits] of Object.entries(BORROWERS)) {
        const loan = LOAN(interest, deposits, more);
        for (const days of [['2026-04-10'], ['2026-04-22'], ['2026-04-12', '2026-04-20']]) {
          const next = handOver(loan, days);
          for (const day of ['2026-04-27', '2026-05-10', '2026-06-10']) {
            const [a, b] = [numbers(loan, day), numbers(next, day)];
            if (a !== b) wrong.push(`${interest}, ${who}, handed over ${days}, ${day}: ${b}, one run: ${a}`);
          }
          const c = tp.certifyServicingLoan(upTo(next, '2026-05-10'));
          if (c.status !== 'CERTIFIED') wrong.push(`${interest}, ${who}, handed over ${days}: ${c.status}`);
        }
      }
    }
    assert.deepEqual(wrong.slice(0, 3), [], `${wrong.length} of 288 are wrong, the first three`);
  });
}

test('control: daily interest, the May bill still open: the three days of April go back, payoff $7,646.32', () => {
  const loan = LOAN('WAIVED', pay(['2026-02-01', B], ['2026-03-01', B], ['2026-04-04', B]), DAILY);
  assert.equal(numbers(handOver(loan, ['2026-04-10']), '2026-05-15'), numbers(loan, '2026-05-15'));
  assert.equal(usd(see(loan, '2026-05-15').summary.payoffQuoteCents), '7646.32');
});

test('control: a bill that was paid in full before the hand-over is not skipped, all three models', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
    for (const interest of ['WAIVED', 'AT_END']) {
      const loan = LOAN(interest, MAY_PAID, { billingModel });
      const next = handOver(loan, ['2026-04-22']);
      assert.equal(numbers(next, '2026-05-15'), numbers(loan, '2026-05-15'), `${billingModel}, ${interest}`);
      assert.ok(see(next, '2026-05-15').warnings.some((w) => w.code === 'SKIP_ALREADY_PAID'), `${billingModel}, ${interest}`);
    }
  }
});

test('control: AMORTIZED, the same six borrowers', () => {
  for (const interest of ['WAIVED', 'AT_END', 'NEXT_BILL', 'NEXT_PAYMENTS']) {
    for (const [who, deposits] of Object.entries(BORROWERS)) {
      const loan = LOAN(interest, deposits, { billingModel: 'AMORTIZED' });
      for (const days of [['2026-04-10'], ['2026-04-22'], ['2026-04-12', '2026-04-20']]) {
        assert.equal(numbers(handOver(loan, days), '2026-05-10'), numbers(loan, '2026-05-10'), `${interest}, ${who}, handed over ${days}`);
      }
    }
  }
});
