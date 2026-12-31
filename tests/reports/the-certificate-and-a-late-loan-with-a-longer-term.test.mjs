// The certificate refuses loans whose report is right.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, THIRTY_360, FIFO, ROUND_HALF_UP.
// First loan: MONTHLY_ON_BALANCE, regularPaymentsCountFrom 'DUE_DATE' (paying late costs no extra interest). February is paid on
// time, March is missed. On March 15 two more payments are agreed (TERM, RECALCULATE).
//
// All loans made up.  Run:  node --test the-certificate-and-a-late-loan-with-a-longer-term.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const REGULAR = 88_849;
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', ...more,
});
const at = (loan, paid, snapshotDate) => ({ ...loan, deposits: paid.filter(([d]) => d <= snapshotDate).map(([effectiveDate, amountCents], i) => ({ id: `P${i + 1}`, effectiveDate, amountCents })), snapshotDate });
// payoff and what the certificate says about it
const look = (loan, paid, day) => {
  const input = at(loan, paid, day), c = tp.certifyServicingLoan(input);
  return `${usd(tp.evaluateServicingLoan(input).summary.payoffQuoteCents)} ${c.status} ${c.invariants.filter((i) => !i.passed).map((i) => i.id).join(' ')}`.trim();
};
const longer = (effectiveDate, more = {}) => ({ changes: [{ id: 'C', type: 'TERM', effectiveDate, addPayments: 2, payment: 'RECALCULATE', ...more }] });
const DUE = (more) => LOAN('MONTHLY_ON_BALANCE', { regularPaymentsCountFrom: 'DUE_DATE', ...more });

test("one bill missed, then a longer term: the payoff of March 18 is $9,351.32, and it is certified", () => {
  // principal after February 1; February on it; 17 days of March on what is left once the March bill's principal ($796.37) is taken off
  const payoff = 9_211.51 + 92.12 + Math.round((9_211.51 - 796.37) * 0.01 * 17 / 30 * 100) / 100;
  assert.equal(payoff.toFixed(2), '9351.32');
  assert.equal(look(DUE(longer('2026-03-15')), [['2026-02-01', REGULAR]], '2026-03-18'), '9351.32 CERTIFIED');
});

test('none, one or two bills paid before a longer term is agreed: certified on every later day', () => {
  for (const paid of [[], [['2026-02-01', REGULAR]], [['2026-02-01', REGULAR], ['2026-03-01', REGULAR]]]) {
    for (const agreed of ['2026-02-15', '2026-03-15', '2026-04-15', '2026-05-15']) {
      for (const day of ['2026-05-18', '2026-06-01', '2026-06-20']) {
        for (const addPayments of [1, 2, 12]) {
          const c = tp.certifyServicingLoan(at(DUE(longer(agreed, { addPayments })), paid, day));
          assert.equal(c.status, 'CERTIFIED', `${paid.length} paid, +${addPayments} agreed ${agreed}, seen ${day}: ${c.invariants.filter((i) => !i.passed).map((i) => i.detail).join('; ')}`);
        }
      }
    }
  }
});

test('MONTHLY_ON_BALANCE, a $5.00 fee in the March bill, which was paid before it opened', () => {
  // February 1, March's bill on February 5, April's bill on April 9 with the fee on top, May's bill on April 20:
  // 1% of $7,605.99 = $76.06 of interest, the other $812.43 are principal
  assert.equal((7_605.99 - (888.49 - 76.06)).toFixed(2), '6793.56');
  const loan = LOAN('MONTHLY_ON_BALANCE', { perTermFees: [{ period: 2, feeCents: 500, label: 'Fee' }] });
  const paid = [['2026-02-01', REGULAR], ['2026-02-05', REGULAR], ['2026-04-09', REGULAR], ['2026-04-20', REGULAR]];
  assert.equal(look(loan, paid, '2026-04-09'), '7626.27 CERTIFIED');
  assert.equal(look(loan, paid, '2026-04-20'), '6793.56 CERTIFIED');
});

test('the March bill has the fee and is missed, a re-age without moving it to the end drops it: certified after the next payments', () => {
  for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const loan = LOAN(model, { contractPaymentCents: REGULAR, perTermFees: [{ period: 2, feeCents: 500, label: 'Fee' }], changes: [{ id: 'C', type: 'RE_AGE', effectiveDate: '2026-04-15', moveMissedToEnd: false }] });
    for (const day of ['2026-04-28', '2026-05-01', '2026-05-20', '2026-06-20']) {
      const c = tp.certifyServicingLoan(at(loan, [['2026-02-01', REGULAR], ['2026-05-01', REGULAR], ['2026-06-01', REGULAR]], day));
      assert.equal(c.status, 'CERTIFIED', `${model}, ${day}: ${c.invariants.filter((i) => !i.passed).map((i) => i.detail).join('; ')}`);
    }
  }
});

test('AMORTIZED, three interest-only months, the fee is in the third bill: the fee stands under the payment that paid it', () => {
  const loan = LOAN('AMORTIZED', { interestOnlyPeriods: 3, perTermFees: [{ period: 3, feeCents: 500, label: 'Fee' }] });
  const paid = [['2026-02-03', 110_000], ['2026-03-04', 20_000]], input = at(loan, paid, '2026-04-10');
  const bill = tp.evaluateServicingLoan(input).bills[2];
  assert.equal(usd(bill.payments.reduce((s, p) => s + p.allocatedFeesCents, 0)), usd(bill.paidFeesCents));
  assert.equal(usd(bill.payments.reduce((s, p) => s + p.allocatedInterestCents, 0)), usd(bill.paidInterestCents));
  assert.equal(tp.certifyServicingLoan(input).status, 'CERTIFIED');
});

test('two interest-only months with a fee larger than the bill: certified when the fee is paid with the bill, or two bills at once', () => {
  // $2,500.00, $30.00 in every bill, the first two bills are $25.00 of interest
  const perTermFees = Array.from({ length: 12 }, (_, k) => ({ period: k + 1, feeCents: 3_000, label: 'Fee' }));
  for (const [model, more] of [['DAILY_SIMPLE_INTEREST', {}], ['MONTHLY_ON_BALANCE', {}], ['MONTHLY_ON_BALANCE', { regularPaymentsCountFrom: 'DUE_DATE' }]]) {
    const loan = LOAN(model, { principalCents: 250_000, interestOnlyPeriods: 2, perTermFees, ...more });
    const dates = tp.evaluateServicingLoan(at(loan, [], '2026-01-01')).bills.map((b) => b.dueDate);
    for (const twoBills of [false, true]) {
      const paid = [];
      for (const [k, day] of dates.slice(0, 6).entries()) {
        const r = tp.evaluateServicingLoan(at(loan, paid, day)), until = twoBills ? dates[k + 1] : day;
        const due = r.bills.filter((b) => b.dueDate <= until).reduce((s, b) => s + b.remainingDueCents, 0) + (twoBills ? 0 : r.summary.unpaidFeesCents);
        if ((!twoBills || k % 2 === 0) && due > 0) paid.push([day, due]);
        const c = tp.certifyServicingLoan(at(loan, paid, day));
        assert.equal(c.status, 'CERTIFIED', `${model} ${JSON.stringify(more)}, ${twoBills ? 'two bills at once' : 'bill and fee'}, ${day}: ${c.invariants.filter((i) => !i.passed).map((i) => i.detail).join('; ')}`);
      }
    }
  }
});

test("control: the payment stays (KEEP), 'RECEIVED', daily interest, or nothing is past due", () => {
  const paid = [['2026-02-01', REGULAR]];
  assert.equal(look(DUE(longer('2026-03-15', { payment: 'KEEP' })), paid, '2026-03-18').split(' ')[1], 'CERTIFIED');
  for (const model of ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST', 'AMORTIZED']) assert.equal(look(LOAN(model, longer('2026-03-15')), paid, '2026-03-18').split(' ')[1], 'CERTIFIED', model);
  assert.equal(look(DUE(longer('2026-03-15')), [...paid, ['2026-03-01', REGULAR]], '2026-03-18').split(' ')[1], 'CERTIFIED');
});
