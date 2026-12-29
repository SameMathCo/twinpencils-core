// AMORTIZED with interest-only months, handed over after money was paid ahead.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, AMORTIZED, THIRTY_360, FIFO, ROUND_HALF_UP,
// the first 6 months interest-only. The bill of February 1 ($100.00) is paid on its due date.
// Then one more payment, the loan is handed over the next day (closingSnapshot -> opening),
// and nothing else happens. The next run has to owe what one run owes, on every day.
//
// All loans made up.  Run:  node --test a-hand-over-with-interest-only-months.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const clone = (x) => JSON.parse(JSON.stringify(x));
const LOAN = (more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12,
  billingModel: 'AMORTIZED', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  interestOnlyPeriods: 6, deposits: [], ...more,
});
const paid = (...list) => list.map(([effectiveDate, amountCents, applyTo], i) => ({ id: `P${i}`, effectiveDate, amountCents, ...(applyTo ? { applyTo } : {}) }));
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const owed = (loan, day) => run(loan, day).summary.payoffQuoteCents;
const certified = (loan, day) => tp.certifyServicingLoan({ ...loan, snapshotDate: day }).status;
// The integration guide's recipe: no interestOnlyPeriods (the snapshot carries what is left), only what comes after the day.
const handedOver = (loan, day) => {
  const opening = clone(run(loan, day).closingSnapshot);
  const { interestOnlyPeriods, ...rest } = loan;
  return {
    ...rest, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft,
    contractPaymentCents: opening.regularPaymentCents, deposits: loan.deposits.filter((d) => d.effectiveDate > day),
  };
};
const DAYS = ['2026-02-23', '2026-03-01', '2026-04-01', '2026-08-01', '2027-01-01'];
const apart = (loan, day, days = DAYS) => {
  const next = handedOver(loan, day);
  return days.filter((d) => d > day).map((d) => [d, usd(owed(loan, d)), usd(owed(next, d))]).filter(([, a, b]) => a !== b);
};

test('$5,000.00 paid on February 21, handed over February 22: the next run owes what one run owes', () => {
  const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-21', 500000]) });
  const next = handedOver(loan, '2026-02-22');
  const one = DAYS.map((d) => usd(owed(loan, d)));
  assert.deepEqual(one, ['5070.50', '5085.84', '5143.35', '5415.88', '5668.79']);
  assert.deepEqual(DAYS.map((d) => usd(owed(next, d))), one);
});

test('the snapshot hands over the principal the bills still hold: $5,566.96, not $5,751.08', () => {
  const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-21', 500000]) });
  const report = run(loan, '2026-02-22');
  const onBills = 1000000 - report.bills.reduce((sum, b) => sum + b.paidPrincipalCents, 0);
  assert.equal(usd(onBills), '5566.96');
  assert.equal(usd(report.closingSnapshot.principalCents), '5566.96');
});

test('smaller payments too: $1,000.00 and $2,000.00 on February 21', () => {
  for (const [cents, feb23] of [[100000, '9073.07'], [200000, '8072.40']]) {
    const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-21', cents]) });
    assert.equal(usd(owed(loan, '2026-02-23')), feb23);
    assert.deepEqual(apart(loan, '2026-02-22'), [], `$${usd(cents)}`);
  }
});

test('$2,000.00 of extra principal on February 10: the interest-only bills after the hand-over stay $80.00', () => {
  const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-10', 200000, ['PRINCIPAL']]) });
  const next = handedOver(loan, '2026-02-20');
  const io = (l) => run(l, '2026-02-21').bills.filter((b) => b.dueDate >= '2026-04-01' && b.dueDate <= '2026-07-01').map((b) => usd(b.totalDueCents));
  assert.deepEqual(io(loan), ['80.00', '80.00', '80.00', '80.00']);
  assert.deepEqual(io(next), io(loan));
  assert.deepEqual(['2026-07-01', '2026-08-01', '2026-12-01'].map((d) => usd(owed(next, d))), ['8406.00', '8506.00', '8741.83']);
});

test('after the last due date one run counts interest on the principal its bills still hold', () => {
  const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-21', 500000]) });
  assert.deepEqual(['2027-01-31', '2027-03-01'].map((d) => usd(owed(loan, d))), ['5722.60', '5780.13']);
  const next = handedOver(loan, '2026-02-22');
  assert.deepEqual(['2027-01-31', '2027-03-01'].map((d) => usd(owed(next, d))), ['5722.60', '5780.13']);
});

test('a small grid: 2, 4 or 6 interest-only months, money paid ahead into a regular bill, every day the same', () => {
  const wrong = [];
  for (const io of [2, 4, 6]) {
    const bills = run(LOAN({ interestOnlyPeriods: io }), '2026-01-01').bills;
    for (const [whole, part] of [[1, 0.5], [io, 0.5], [io, 0.9], [io + 1, 0.3]]) {
      let cents = 0;
      for (let k = 1; k <= whole; k++) cents += bills[k].totalDueCents;
      cents += Math.round(bills[whole + 1].totalDueCents * part);
      const loan = LOAN({ interestOnlyPeriods: io, deposits: paid(['2026-02-01', bills[0].totalDueCents], ['2026-02-21', cents]) });
      for (const [day, a, b] of apart(loan, '2026-02-22', ['2026-02-23', '2026-05-01', '2026-09-15', '2027-01-01', '2027-02-01'])) wrong.push(`IO ${io}, $${usd(cents)}: ${day} one run ${a}, next run ${b}`);
    }
  }
  assert.deepEqual(wrong, []);
});

// These pass on 0.24.0 already and have to stay as they are.

test('the same payments in the other two models: both runs agree', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const loan = LOAN({ billingModel, deposits: paid(['2026-02-01', 10000], ['2026-02-21', 500000]) });
    assert.deepEqual(apart(loan, '2026-02-22'), [], billingModel);
  }
});

test('money paid ahead that stays inside the interest-only months: both runs agree', () => {
  const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-21', 30000]) });
  assert.deepEqual(apart(loan, '2026-02-22'), []);
});

test('every look is certified, one run and next run, also after the last due date', () => {
  const loan = LOAN({ deposits: paid(['2026-02-01', 10000], ['2026-02-21', 500000]) });
  const next = handedOver(loan, '2026-02-22');
  for (const d of [...DAYS, '2027-01-31', '2027-03-01']) {
    assert.equal(certified(loan, d), 'CERTIFIED', `one run ${d}`);
    assert.equal(certified(next, d), 'CERTIFIED', `next run ${d}`);
  }
});
