// monthEndTotals in the month a loan is given up: FORGIVE with forgiveRemaining, or MODIFY that forgives the unpaid interest.
// Guide, page 15: forgivenCents is what was "given up with FORGIVE", and chargedCents in principal is what was added to the balance.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. $888.49 paid on February 1, March 1 and April 1.
// On April 16 the borrower owes $7,610.80 of principal and $38.05 of interest ($7,610.80 x 12% x 15 / 360).
//
// All loans made up.  Run:  node --test the-month-end-of-a-loan-that-was-forgiven.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = (billingModel, more = {}) => ({
  id: billingModel, name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel, convention: 'THIRTY_360',
  allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', snapshotDate: '2026-04-30',
  deposits: ['2026-02-01', '2026-03-01', '2026-04-01'].map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 88_849 })), ...more,
});
const REST = (more = {}) => ({ changes: [{ type: 'FORGIVE', id: 'F', effectiveDate: '2026-04-16', forgiveRemaining: true, ...more }] });
const month = (loan, from = '2026-04-01', through = '2026-04-30') => tp.monthEndTotals({ loan, from, through });
const row = (a) => `charged ${usd(a.chargedCents)}, paid ${usd(a.paidCents)}, forgiven ${usd(a.forgivenCents)}`;

test('the rest is forgiven on April 16: $7,610.80 of principal and $38.05 of interest are forgiven, nothing is charged to the principal', () => {
  for (const model of MODELS) {
    const loan = LOAN(model, REST()), m = month(loan);
    assert.equal(row(m.principal.activity), 'charged 0.00, paid 804.34, forgiven 7610.80', `${model}, principal`);
    // $2.80 for March 31 to April 1, $38.05 for April 1 to April 16
    assert.equal(row(m.interest.activity), 'charged 40.85, paid 84.15, forgiven 38.05', `${model}, interest`);
    assert.equal(usd(m.principal.activity.forgivenCents + m.interest.activity.forgivenCents), usd(tp.evaluateServicingLoan(loan).summary.totalForgivenCents), `${model}, as in the report`);
  }
});

test('the totals of three such loans', () => {
  const m = tp.monthEndPortfolioTotals({ loans: MODELS.map((model) => LOAN(model, REST())), from: '2026-04-01', through: '2026-04-30' });
  assert.equal(row(m.principal.activity), 'charged 0.00, paid 2413.02, forgiven 22832.40');
});

test('agreed on March 20, entered on April 3: a correction of March, not business of April', () => {
  // on March 20 the borrower owed $8,415.14 and 19 days of interest, $53.30
  for (const model of MODELS) {
    const loan = LOAN(model, REST({ effectiveDate: '2026-03-20', enteredDate: '2026-04-03' }));
    loan.deposits = loan.deposits.slice(0, 2);
    const m = month(loan);
    assert.equal(`${model}, principal ${row(m.principal.corrections)}`, `${model}, principal charged 0.00, paid 0.00, forgiven 8415.14`);
    assert.equal(`${model}, interest forgiven ${usd(m.interest.corrections.forgivenCents)}`, `${model}, interest forgiven 53.30`);
    assert.equal(usd(m.principal.activity.forgivenCents), '0.00', `${model}, April`);
  }
});

test('a new agreement on April 16 forgives the unpaid interest', () => {
  for (const model of MODELS) {
    const loan = LOAN(model, { changes: [{ type: 'MODIFY', id: 'M', effectiveDate: '2026-04-16', firstDueDate: '2026-05-01', payments: 12, unpaidInterest: 'FORGIVE' }] });
    const m = month(loan);
    assert.equal(`${model}, interest forgiven ${usd(m.interest.activity.forgivenCents)}`, `${model}, interest forgiven 38.05`);
    assert.equal(row(m.principal.activity), 'charged 0.00, paid 804.34, forgiven 0.00', `${model}, principal`);
  }
});

test('control: a part is forgiven, or a small rest is written off', () => {
  for (const model of MODELS) {
    const part = month(LOAN(model, { changes: [{ type: 'FORGIVE', id: 'F', effectiveDate: '2026-04-16', principalCents: 100_000, interestCents: 1_000 }] }));
    assert.equal(row(part.principal.activity), 'charged 0.00, paid 804.34, forgiven 1000.00', model);
    assert.equal(usd(part.interest.activity.forgivenCents), '10.00', model);
    const bills = tp.evaluateServicingLoan({ ...LOAN(model), deposits: [], snapshotDate: '2026-01-01' }).bills;
    const deposits = bills.map((b, i) => ({ id: `P${i}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents - (i === 11 ? 300 : 0) }));
    const small = month(LOAN(model, { deposits, smallBalanceCents: 499 }), '2027-01-01', '2027-01-31');
    assert.equal(usd(small.principal.activity.forgivenCents), '3.00', model);
  }
});

test('control: every month adds up, opening + charged - paid - forgiven - waived + corrected = closing', () => {
  for (const model of MODELS) {
    const m = month(LOAN(model, { ...REST(), fees: [{ id: 'X', effectiveDate: '2026-04-05', amountCents: 2_500, label: 'letter' }] }));
    for (const b of [m.principal, m.interest, m.fees]) {
      const { chargedCents, paidCents, forgivenCents, waivedCents, correctedCents } = b.activity;
      assert.equal(b.openingCents + b.corrections.netChangeCents + chargedCents - paidCents - forgivenCents - waivedCents + correctedCents, b.closingCents, model);
    }
    assert.equal(usd(m.fees.activity.forgivenCents), '25.00', model); // it goes with the rest, so it is given up with FORGIVE
  }
});
