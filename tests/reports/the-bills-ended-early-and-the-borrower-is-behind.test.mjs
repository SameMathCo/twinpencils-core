// AMORTIZED, the agreed payment is above the level one: the bills end before the term does. The borrower stops paying, so all principal is on overdue bills,
// and those bear no interest until the last due date (ADR 0016). What is added after the last bill bears interest from its own day, and nothing else does.
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, $1,200.00 a month: nine bills (February 1 to October 1), then $0.00 until January 1, 2027.
// Five bills are paid on time. Past due from October 1 on: $4,494.63, of it $4,388.90 principal and $105.73 interest.
// All loans made up.  Run:  node --test the-bills-ended-early-and-the-borrower-is-behind.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const DATED = ['deposits', 'changes', 'fees', 'balanceModifications', 'interestAdjustments'];
const LOAN = (more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 120_000, billingModel: 'AMORTIZED', convention: 'THIRTY_360',
  allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits: [2, 3, 4, 5, 6].map((m) => ({ id: `P${m}`, effectiveDate: `2026-0${m}-01`, amountCents: 120_000 })), ...more });
/** The loan as it is known on `day`. */
const known = (loan, day) => ({ ...loan, snapshotDate: day, ...Object.fromEntries(DATED.filter((k) => loan[k]).map((k) => [k, loan[k].filter((e) => e.effectiveDate <= day)])) });
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
const owed = (loan, day) => usd(run(loan, day).summary.payoffQuoteCents);
function certified(loan, day) {
  const c = tp.certifyServicingLoan(known(loan, day));
  assert.equal(c.status, 'CERTIFIED', `${day}: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
}
/** Every open bill paid as it is listed on `day`: the overdue ones that day in one payment, each later one on its due date. */
function paidAsListed(loan, day) {
  const bills = run(loan, day).bills.filter((b) => b.remainingDueCents > 0), late = bills.filter((b) => b.dueDate <= day).reduce((sum, b) => sum + b.remainingDueCents, 0), later = bills.filter((b) => b.dueDate > day);
  const deposits = [...loan.deposits, ...(late ? [{ id: 'LATE', effectiveDate: day, amountCents: late }] : []), ...later.map((b, i) => ({ id: `N${i}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }))];
  const s = run({ ...loan, deposits }, later.at(-1)?.dueDate ?? day).summary;
  return `${usd(s.payoffQuoteCents)} owed, ${usd(s.unallocatedOverpaymentCents)} left over`;
}

const DAYS = ['2026-10-14', '2026-10-31', '2026-11-01', '2026-11-30', '2026-12-01', '2026-12-31'];
const change = (c) => ({ changes: [{ id: 'C', effectiveDate: '2026-10-15', ...c }] });
const CASES = [
  // From October 15 on nothing is overdue, so all $4,388.90 bears interest from that day: $23.41 for the 16 days until November 1.
  ['RE_AGE on October 15', change({ type: 'RE_AGE' }), ['$4494.63', '$4516.57', '$4518.04', '$4549.09', '$4550.16', '$4569.92']],
  ['RE_AGE on October 15, moveMissedToEnd: false', change({ type: 'RE_AGE', moveMissedToEnd: false }), ['$4494.63', '$4516.57', '$4518.04', '$4549.09', '$4550.16', '$4569.92']],
  // $100.00 for 16 days: $0.53. From November 1 on that bill is overdue like the others.
  ['an advance of $100.00 on October 15', { balanceModifications: [{ id: 'B', effectiveDate: '2026-10-15', amountCents: 10_000 }] }, ['$4494.63', '$4595.13', '$4595.16', '$4595.16', '$4595.16', '$4595.16']],
  ['an advance of $100.00 on November 1', { balanceModifications: [{ id: 'B', effectiveDate: '2026-11-01', amountCents: 10_000 }] }, ['$4494.63', '$4494.63', '$4594.63', '$4595.60', '$4595.63', '$4595.63']],
  ['$100.00 of interest added in April', { interestAdjustments: [{ id: 'A', effectiveDate: '2026-04-15', amountCents: 10_000 }] }, Array(6).fill('$4594.63')],
  ['SET_ASIDE of $500.00 on October 15', change({ type: 'SET_ASIDE', principalCents: 50_000 }), Array(6).fill('$4494.63')],
  ['FORGIVE of $500.00 on October 15', change({ type: 'FORGIVE', principalCents: 50_000 }), ['$4494.63', ...Array(5).fill('$3994.63')]],
  // $105.73 of interest becomes principal and bears interest from October 15 on: $0.56 until November 1.
  ['ADD_TO_PRINCIPAL of all interest on October 15', change({ type: 'ADD_TO_PRINCIPAL', interestCents: 'ALL' }), ['$4494.63', '$4495.16', '$4495.19', '$4495.19', '$4495.19', '$4495.19']],
];
for (const [name, more, want] of CASES) {
  test(`${name}: payoff on six days from October 14 to December 31, each of them certified`, () => {
    const loan = LOAN(more); assert.deepEqual(DAYS.map((d) => owed(loan, d)), want); for (const d of DAYS) certified(loan, d);
  });
  test(`${name}: paying the listed bills closes the loan, seen on the same days`, () => { const loan = LOAN(more); for (const d of DAYS) assert.equal(paidAsListed(loan, d), '$0.00 owed, $0.00 left over', d); });
}

test('a payment change to a higher amount ends the bills early too: $18,400.00 at 29.99%, RE_AGE on November 12', () => {
  const loan = LOAN({ startDate: '2025-01-05', principalCents: 1_840_000, annualRatePct: 29.99, contractPaymentCents: 170_399, deposits: ['2025-02-05', '2025-03-05'].map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 170_399 })),
    changes: [{ type: 'PAYMENT', id: 'C1', effectiveDate: '2025-03-06', paymentCents: 255_599, firstDueDate: '2025-04-05' }, { type: 'RE_AGE', id: 'C2', effectiveDate: '2025-11-12' }] });
  // All principal bears interest from November 12 on: 23 days at 29.99% until December 5, $304.28.
  const before = run(loan, '2025-11-11'), r = run(loan, '2025-12-05'), left = before.summary.remainingPrincipalCents;
  assert.equal(usd(r.summary.payoffQuoteCents), usd(before.summary.payoffQuoteCents + Math.round(left * 0.2999 * 23 / 360)));
  assert.equal(usd(r.summary.payoffQuoteCents), '$17781.53'); certified(loan, '2025-12-05');
});

/** Interest on `cents` from day `a` to day `b`, 30/360, half up, in one stretch. */
const d360 = (a, b) => { const [y, m, d] = a.split('-').map(Number), [Y, M, D] = b.split('-').map(Number); return (Y - y) * 360 + (M - m) * 30 + Math.min(D, 30) - Math.min(d, 30); };
const interest = (cents, rate, a, b) => (b <= a ? 0 : Math.floor(cents * rate * d360(a, b) / 36_000 + 0.5));
for (const rate of [6, 12, 24]) for (const paid of [3, 5, 7]) test(`${rate}%, $1,250.00 a month, ${paid} bills paid: an advance or added interest after the last bill costs interest on that amount until the next due date, nothing more`, () => {
  const base = LOAN({ annualRatePct: rate, contractPaymentCents: 125_000, deposits: [2, 3, 4, 5, 6, 7, 8].slice(0, paid).map((m) => ({ id: `P${m}`, effectiveDate: `2026-0${m}-01`, amountCents: 125_000 })) });
  const was = run(base, '2026-10-04').summary.payoffQuoteCents, due = run(base, '2026-10-04').summary.remainingPrincipalCents, unpaidInterest = was - due;
  for (const on of ['2026-10-05', '2026-10-20', '2026-11-01', '2026-11-17', '2026-12-10']) {
    const next = ['2026-11-01', '2026-12-01', '2027-01-01'].find((d) => d > on);
    for (const [what, more, added, bears] of [['advance', { balanceModifications: [{ id: 'B', effectiveDate: on, amountCents: 25_000 }] }, 25_000, 25_000],
      ['ADD_TO_PRINCIPAL', { changes: [{ type: 'ADD_TO_PRINCIPAL', id: 'C', effectiveDate: on, interestCents: 'ALL' }] }, 0, unpaidInterest]]) for (const day of ['2026-10-31', '2026-11-01', '2026-11-30', '2026-12-01', '2026-12-31']) {
      if (day < on) continue;
      assert.equal(owed({ ...base, ...more }, day), usd(was + added + interest(bears, rate, on, day < next ? day : next)), `${what} on ${on}, seen on ${day}`);
    }
  }
});

// The payoff is right here. The certificate counted interest on principal that a fee had pushed off the overdue bills, and refused it.
test('a late fee of $100.00 paid in June, the last bill missed: $994.63 on every day from October 31 to January 1, certified', () => {
  const loan = LOAN({ fees: [{ id: 'F', effectiveDate: '2026-06-12', amountCents: 10_000, kind: 'LATE' }],
    deposits: ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-20', '2026-07-01', '2026-08-01', '2026-09-01'].map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 120_000 })) });
  for (const day of ['2026-10-31', '2026-11-01', '2026-11-02', '2026-12-01', '2026-12-02', '2027-01-01']) { assert.equal(owed(loan, day), '$994.63', day); certified(loan, day); }
});
test('a fee of $100.00 that is not paid: $4,594.63 from October 2 to December 31, and the certificate counts the same', () => {
  const loan = LOAN({ fees: [{ id: 'F', effectiveDate: '2026-08-15', amountCents: 10_000, kind: 'LATE' }] });
  for (const day of DAYS) {
    assert.equal(owed(loan, day), '$4594.63', day);
    assert.doesNotMatch(tp.certifyServicingLoan(known(loan, day)).invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '), /payoff\/overpayment mismatch/, day);
  }
});

// These pass on 0.24.0 too and have to stay as they are.
test('nothing is added: $4,494.63 is owed on every day until the last due date', () => { for (const d of DAYS) { assert.equal(owed(LOAN(), d), '$4494.63'); certified(LOAN(), d); } });
test('a write-down of $100.00 on October 15, and an interest credit of $10.00', () => {
  for (const d of DAYS.slice(1)) {
    assert.equal(owed(LOAN({ balanceModifications: [{ id: 'B', effectiveDate: '2026-10-15', amountCents: -10_000 }] }), d), '$4394.63');
    assert.equal(owed(LOAN({ interestAdjustments: [{ id: 'A', effectiveDate: '2026-10-15', amountCents: -1_000 }] }), d), '$4484.63');
  }
});
test('a longer term after the last bill was paid early: the $50.00 that two late fees pushed off bears interest on its new bill, certified', () => {
  const loan = LOAN({ termMonths: 4, contractPaymentCents: 256_281, fees: ['2026-02-12', '2026-03-12'].map((effectiveDate, i) => ({ id: `F${i}`, effectiveDate, amountCents: 2_500, kind: 'LATE' })),
    deposits: ['2026-02-01', '2026-03-20', '2026-04-01', '2026-04-21'].map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: i < 3 ? 256_281 : 256_280 })), changes: [{ type: 'TERM', id: 'C', effectiveDate: '2026-04-25', addPayments: 2, payment: 'KEEP' }] });
  for (const [day, want] of [['2026-05-01', '$50.01'], ['2026-05-02', '$50.03'], ['2026-05-12', '$50.19'], ['2026-05-31', '$50.49'], ['2026-06-01', '$50.51']]) { assert.equal(owed(loan, day), want, day); certified(loan, day); }
});
test('a level payment, bills to the end: RE_AGE on October 15 charges the re-aged principal from that day', () => {
  const loan = LOAN({ contractPaymentCents: undefined, deposits: LOAN().deposits.map((d) => ({ ...d, amountCents: 88_849 })), ...change({ type: 'RE_AGE' }) });
  delete loan.contractPaymentCents;
  const november = run(loan, '2026-10-31').bills.find((b) => b.dueDate === '2026-11-01');
  assert.equal(usd(november.scheduledInterestCents), '$44.07'); // $26.13 for the month on what wasn't due yet, $17.94 for 16 days on what was missed
});
