// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, twelve payments of $888.49 (the last one $888.47).
// CALCULATION_SPEC line 158 and docs/INTEGRATION_GUIDE.md: `closingSnapshot` can be the `opening` of the next run on any day, so the same
// loan in one run and handed over to a new run has to say the same.
// 0.23.0 makes the list of unpaid bills in the snapshot a second time, from the bills the forecast has changed. That list goes wrong in five ways:
//   A. `AMORTIZED` with money set aside: the money set aside is owed twice.
//   B. `AMORTIZED` after principal paid early or forgiven: the interest since the last due date is owed twice.
//   C. A late fee: the unpaid bill has neither principal nor interest any more, and the next payment doesn't pay it.
//   D. A hand-over on a due date at the end of the agreed payments: today's bill asks for all that is owed, not for its own amount.
//   E. Principal paid early and the last bill missed: the bill stays at what was owed on the day of the hand-over.
// These five are right on 0.22.0.
//   F. Only money set aside is left and a bill is unpaid: 0.22.0 refuses the next run, on 0.23.0 `AMORTIZED` owes the money twice.
// All loans made up.  Run:  node --test a-late-loan-handed-over.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'], DAILY = MODELS.slice(0, 2);
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, deposits: [], ...more });
const paid = (days, amountCents = 88_849) => days.map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents }));
const SET_ASIDE = [{ type: 'SET_ASIDE', id: 'ASIDE', effectiveDate: '2026-06-10', principalCents: 50_000 }];
const FORGIVE = [{ type: 'FORGIVE', id: 'GIVEN', effectiveDate: '2027-01-20', principalCents: 5_000 }];
const EXTRA = { id: 'EXTRA', effectiveDate: '2026-06-10', amountCents: 5_000, applyTo: ['PRINCIPAL'] };
const FEE = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true };

/** The same loan handed over to a new run on `day`, as docs/INTEGRATION_GUIDE.md says. */
function handedOver(loan, day) {
  const s = tp.evaluateServicingLoan({ ...loan, snapshotDate: day }).closingSnapshot;
  const { changes, balanceModifications, ...terms } = loan, after = (x) => x.effectiveDate > day;
  return { ...terms, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, paymentFrequency: s.paymentFrequency,
    contractPaymentCents: s.regularPaymentCents, deposits: loan.deposits.filter(after), ...(changes ? { changes: changes.filter(after) } : {}) };
}
function seen(loan, snapshotDate) {
  const input = { ...loan, snapshotDate }, r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input, r);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
  return `${usd(r.summary.payoffQuoteCents)} owed, ${usd(r.summary.totalPastDueCents)} past due, ${r.highlights.daysPastDue} days late`;
}
const is = (actual, expected, what) => assert.equal(actual, expected, `${what}: ${actual} instead of ${expected}`);
/** One run and the hand-over must say the same on every one of these days. */
function same(loan, hands, days) {
  for (const hand of hands) for (const d of days) if (d >= hand) is(seen(handedOver(loan, hand), d), seen(loan, d), `handed over ${hand}, seen ${d}`);
}
/** What the snapshot's unpaid bills list. */
function parts(loan, day) {
  const r = tp.evaluateServicingLoan({ ...loan, snapshotDate: day }), s = r.closingSnapshot, sum = (k) => s.unpaidBills.reduce((t, b) => t + (b[k] ?? 0), 0);
  return { principal: sum('remainingPrincipalCents'), interest: sum('remainingInterestCents'), total: sum('remainingCents') };
}

// A. $500.00 set aside on June 10, the bill of January 1, 2027 is missed: February 1 owes $350.49 of principal, the $500.00 and $7.00 of interest.
for (const m of MODELS) {
  test(`A ${m}: $500.00 set aside, the last bill missed, handed over in 2027`, () => {
    same(LOAN(m, { changes: SET_ASIDE, deposits: paid(DUE.slice(0, 11)) }), ['2027-01-02', '2027-02-01', '2027-03-15'], ['2027-02-01', '2027-03-15', '2027-06-01']);
  });
  test(`A ${m}: $500.00 set aside, the last three bills missed, handed over in 2027`, () => {
    same(LOAN(m, { changes: SET_ASIDE, deposits: paid(DUE.slice(0, 9)) }), ['2027-01-02', '2027-02-01', '2027-03-15'], ['2027-02-01', '2027-03-15', '2027-06-01']);
  });
}
test('A AMORTIZED: $857.49 owed on February 1, 2027, also after a hand-over', () => {
  const loan = LOAN('AMORTIZED', { changes: SET_ASIDE, deposits: paid(DUE.slice(0, 11)) });
  is(seen(loan, '2027-02-01'), '$857.49 owed, $853.99 past due, 31 days late', 'one run');
  is(seen(handedOver(loan, '2027-02-01'), '2027-02-01'), '$857.49 owed, $853.99 past due, 31 days late', 'handed over on February 1');
});

// B. $50.00 extra to principal on June 10, or $50.00 forgiven on January 20, 2027.
for (const m of MODELS) {
  test(`B ${m}: $50.00 extra to principal on June 10, the last three bills missed, handed over in 2027`, () => {
    same(LOAN(m, { deposits: [...paid(DUE.slice(0, 9)), EXTRA] }), ['2027-01-02', '2027-02-01', '2027-03-15'], ['2027-02-01', '2027-03-15', '2027-06-01']);
  });
  test(`B ${m}: the last bill missed, $50.00 forgiven on January 20, handed over after it`, () => {
    same(LOAN(m, { changes: FORGIVE, deposits: paid(DUE.slice(0, 11)) }), ['2027-01-20', '2027-02-01', '2027-03-15'], ['2027-02-01', '2027-03-15', '2027-06-01']);
  });
}
test('B AMORTIZED: $2,641.08 owed on February 1, 2027, also after a hand-over', () => {
  const loan = LOAN('AMORTIZED', { deposits: [...paid(DUE.slice(0, 9)), EXTRA] });
  is(seen(loan, '2027-02-01'), '$2641.08 owed, $2641.08 past due, 92 days late', 'one run');
  is(seen(handedOver(loan, '2027-02-01'), '2027-02-01'), '$2641.08 owed, $2641.08 past due, 92 days late', 'handed over on February 1');
});

// C. February is paid on the 16th, $13.49 short, and the lender charges a $15.00 late fee. On March 1 the borrower pays $901.98: March and the
// rest of February. Or the borrower pays $888.49 on February 19.
const SHORT = [{ id: 'FEB', effectiveDate: '2026-02-16', amountCents: 87_500 }];
const LATE_FEBRUARY = (m, next) => LOAN(m, { lateFeeRule: FEE, deposits: [...SHORT, next] });
const MARCH = { id: 'MAR', effectiveDate: '2026-03-01', amountCents: 90_198 }, EARLY = { id: 'MAR', effectiveDate: '2026-02-19', amountCents: 88_849 };
for (const m of MODELS) {
  test(`C ${m}: a late fee and $13.49 of February open, handed over, the rest paid on March 1`, () => {
    same(LATE_FEBRUARY(m, MARCH), ['2026-02-16', '2026-02-20'], ['2026-02-20', '2026-03-01', '2026-03-10', '2026-04-10']);
  });
  test(`C ${m}: a late fee and $13.49 of February open, handed over, $888.49 paid on February 19`, () => {
    same(LATE_FEBRUARY(m, EARLY), ['2026-02-16', '2026-02-18'], ['2026-02-20', '2026-03-01', '2026-03-10', '2026-04-10']);
  });
  test(`C ${m}: the $13.49 that is open on the bill of February is in its principal and interest`, () => {
    const p = parts(LATE_FEBRUARY(m, MARCH), '2026-02-20');
    is(`${usd(p.total)} open, ${usd(p.principal + p.interest)} in its parts`, '$13.49 open, $13.49 in its parts', 'unpaid bills on February 20');
  });
  test(`C ${m}: handed over on February 20, the borrower who paid the rest on March 1 is not late on March 10`, () => {
    const s = seen(handedOver(LATE_FEBRUARY(m, MARCH), '2026-02-20'), '2026-03-10');
    is(s.split(', ').slice(1).join(', '), '$0.00 past due, 0 days late', 'seen March 10');
  });
}

// D. The agreed payment is $888.49 for 24 months, so the last bill that asks for a regular payment is January 1, 2027. Behind it only the rest is asked,
// on the next due date to come. Every payment is 10 days late, so a few dollars of interest are left.
const TWO_YEARS = (m, days, more = []) => LOAN(m, { termMonths: 24, contractPaymentCents: 88_849, deposits: [...paid(days), ...more] });
const TEN_LATE = DUE.map((d) => `${d.slice(0, 8)}11`);
for (const m of MODELS) {
  test(`D ${m}: every payment 10 days late, handed over on the due date of the last regular bill`, () => {
    same(TWO_YEARS(m, TEN_LATE), ['2027-01-01'], ['2027-01-01', '2027-01-05', '2027-01-11', '2027-01-20', '2027-03-11', '2027-05-16']);
  });
  test(`D ${m}: the rest is asked on the next due date, handed over on that day`, () => {
    same(TWO_YEARS(m, TEN_LATE), ['2027-02-28', '2027-03-01', '2027-03-02'], ['2027-03-01', '2027-03-11', '2027-04-10']);
  });
  test(`D ${m}: the last three bills missed, handed over on a due date after them`, () => {
    same(TWO_YEARS(m, DUE.slice(0, 9)), ['2027-02-28', '2027-03-01', '2027-03-02'], ['2027-03-01', '2027-03-11', '2027-04-10']);
  });
}
for (const m of DAILY) {
  test(`D ${m}: who has paid all twelve bills is not late after the hand-over`, () => {
    for (const day of ['2027-01-01', '2027-03-01']) {
      const s = seen(handedOver(TWO_YEARS(m, TEN_LATE), day), '2027-03-11');
      is(s.split(', ').slice(1).join(', '), '$0.00 past due, 0 days late', `handed over on ${day}, seen March 11`);
    }
  });
}

// E. $50.00 extra to principal on June 10, the last regular bill missed. The bill still asks for $888.47, so what is past due grows with what is owed.
for (const m of MODELS) {
  test(`E ${m}: $50.00 extra to principal, the last regular bill missed, handed over after it`, () => {
    same(TWO_YEARS(m, DUE.slice(0, 11), [EXTRA]), ['2027-01-01', '2027-01-20', '2027-03-15'], ['2027-01-20', '2027-02-10', '2027-03-15', '2027-05-16']);
  });
  test(`E ${m}: the same with a late fee, 12 months`, () => {
    same(LOAN(m, { lateFeeRule: FEE, deposits: [...paid(DUE.slice(0, 11)), EXTRA] }), ['2027-01-01', '2027-01-20', '2027-03-15'], ['2027-01-20', '2027-02-10', '2027-03-15', '2027-05-16']);
  });
}

// F. $1,000.00 set aside on February 10, eleven bills paid, the last one missed: no principal is left, only $778.31 that was set aside.
const ONLY_ASIDE = (m) => LOAN(m, { changes: [{ type: 'SET_ASIDE', id: 'ASIDE', effectiveDate: '2026-02-10', principalCents: 100_000 }], deposits: paid(DUE.slice(0, 11)) });
for (const m of MODELS) {
  test(`F ${m}: only money set aside is left and the last bill is missed`, () => {
    same(ONLY_ASIDE(m), ['2026-12-20', '2027-01-01', '2027-01-20', '2027-03-15'], ['2027-01-20', '2027-02-10', '2027-03-15', '2027-05-16']);
    is(seen(handedOver(ONLY_ASIDE(m), '2027-01-20'), '2027-02-10'), '$778.31 owed, $778.31 past due, 40 days late', 'handed over on January 20');
  });
}
