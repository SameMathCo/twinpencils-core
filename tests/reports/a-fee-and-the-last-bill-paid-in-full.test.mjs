// AMORTIZED: the borrower pays the last bill in full while an older fee is still owed. The fee takes its part of the payment first, as it should.
// Then the bill counts as not paid, the fee's amount is past due from the next day on, and lateFeeRule charges a new late fee for that bill.
// On every earlier bill, and on DAILY_SIMPLE_INTEREST and MONTHLY_ON_BALANCE, the bill is paid and the next one asks for what is still owed (#48, rule L-2).
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, agreed payment $1,200.00: nine bills, the last one on October 1 ($894.63).
// The borrower pays all nine on their due dates. On September 15 there is a fee of $25.00 for a returned payment.
// All loans made up.  Run:  node --test a-fee-and-the-last-bill-paid-in-full.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'], LAST = '2026-10-01';
const RULE = { graceDays: 10, applyToLoan: true, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 } };
const fee = (effectiveDate, amountCents = 2_500, kind = 'RETURNED_PAYMENT') => ({ id: `F${effectiveDate}`, effectiveDate, amountCents, kind });
const FIRST_EIGHT = ['02', '03', '04', '05', '06', '07', '08', '09'].map((m) => ({ id: `P${m}`, effectiveDate: `2026-${m}-01`, amountCents: 120_000 }));
/** The loan with the first eight bills paid on time and `amountCents` paid on `effectiveDate`. */
const LOAN = (billingModel, { effectiveDate = LAST, amountCents = 89_463, fees = [fee('2026-09-15')], deposits = [], ...more } = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
  billingModel, convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', contractPaymentCents: 120_000, fees, deposits: [...FIRST_EIGHT, { id: 'LAST', effectiveDate, amountCents }, ...deposits], ...more });
const known = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter((d) => d.effectiveDate <= day) });
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
/** Payoff, past due, days past due and the late fees the rule charges, as text. */
const looks = (loan, days) => days.map((day) => {
  const r = run(loan, day), late = (r.lateFees ?? []).filter((f) => f.chargedFeeCents > 0).map((f) => `, late fee ${usd(f.chargedFeeCents)} for ${f.dueDate}`).join('');
  return `${day}: owed ${usd(r.summary.payoffQuoteCents)}, past due ${usd(r.summary.totalPastDueCents)}, ${r.highlights.daysPastDue} days${late}`;
});
const bills = (loan, day) => run(loan, day).bills.filter((b) => b.dueDate >= LAST && b.totalDueCents > 0).map((b) => `${b.dueDate} ${b.status} ${usd(b.remainingDueCents)}`);
function certified(loan, day) {
  const c = tp.certifyServicingLoan(known(loan, day));
  assert.equal(c.status, 'CERTIFIED', `${day}: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
}
const DAYS = ['2026-10-01', '2026-10-02', '2026-10-12', '2026-11-01', '2026-11-15'];
const RIGHT = ['2026-10-01: owed $25.00, past due $0.00, 0 days', '2026-10-02: owed $25.01, past due $0.00, 0 days', '2026-10-12: owed $25.09, past due $0.00, 0 days',
  '2026-11-01: owed $25.25, past due $0.00, 0 days', '2026-11-15: owed $25.37, past due $0.00, 0 days'];

for (const [name, more] of [['without a late fee rule', {}], ['with a late fee rule', { lateFeeRule: RULE }]]) {
  test(`AMORTIZED, ${name}: the last bill paid on its due date is paid, and the fee's $25.00 is not past due`, () => {
    const loan = LOAN('AMORTIZED', more);
    assert.deepEqual(looks(loan, DAYS), RIGHT);
    for (const day of DAYS.slice(0, 4)) assert.deepEqual(bills(loan, day), [`${LAST} PAID $0.00`, `2026-11-01 ${day === '2026-11-01' ? 'OPEN' : 'UPCOMING'} $25.25`], day);
    assert.deepEqual(bills(loan, '2026-11-15'), [`${LAST} PAID $0.00`, '2026-12-01 UPCOMING $25.50']); // as on the other two models, the rest moves on to the next due date
    for (const day of DAYS) certified(loan, day);
  });
  test(`AMORTIZED, ${name}: paying the November bill as listed closes the loan`, () => {
    const loan = LOAN('AMORTIZED', { ...more, deposits: [{ id: 'NOV', effectiveDate: '2026-11-01', amountCents: run(LOAN('AMORTIZED', more), '2026-10-12').bills.find((b) => b.dueDate === '2026-11-01').remainingDueCents }] });
    assert.deepEqual(looks(loan, ['2026-11-15', '2027-01-15']), ['2026-11-15: owed $0.00, past due $0.00, 0 days', '2027-01-15: owed $0.00, past due $0.00, 0 days']); certified(loan, '2026-11-15');
  });
}
test('AMORTIZED: September was $10.00 short and got a late fee, on October 1 both bills are paid in full: only the late fee is still owed, and nothing is past due', () => {
  const loan = LOAN('AMORTIZED', { lateFeeRule: RULE, fees: [], amountCents: 90_463 });
  loan.deposits = loan.deposits.map((d) => (d.id === 'P09' ? { ...d, amountCents: 119_000 } : d));
  const september = ', late fee $25.00 for 2026-09-01';
  assert.deepEqual(looks(loan, ['2026-10-01', '2026-10-02', '2026-10-12', '2026-11-01']), RIGHT.slice(0, 4).map((x) => x + september));
  for (const day of ['2026-10-01', '2026-10-02', '2026-10-12', '2026-11-01']) certified(loan, day);
});
test('AMORTIZED: the last bill paid in full 79 days late, with its late fee still owed: nothing is past due after that', () => {
  const loan = LOAN('AMORTIZED', { effectiveDate: '2026-12-19', fees: [fee('2026-10-12', 2_500, 'LATE')] });
  assert.deepEqual(looks(loan, ['2026-12-19', '2026-12-31']), ['2026-12-19: owed $25.00, past due $0.00, 0 days', '2026-12-31: owed $25.09, past due $0.00, 0 days']);
  assert.deepEqual(bills(loan, '2026-12-19'), [`${LAST} PAID $0.00`, '2027-01-01 UPCOMING $25.10']); certified(loan, '2026-12-19'); certified(loan, '2026-12-31');
});
test('AMORTIZED: one cent short of the last bill leaves one cent past due, not $25.01', () => {
  const loan = LOAN('AMORTIZED', { amountCents: 89_462 });
  assert.deepEqual(looks(loan, ['2026-10-02', '2026-10-12']), ['2026-10-02: owed $25.02, past due $0.01, 1 days', '2026-10-12: owed $25.10, past due $0.01, 11 days']);
});
test('AMORTIZED: a loan handed over on October 5 says the same as the loan in one run', () => {
  const loan = LOAN('AMORTIZED'), opening = JSON.parse(JSON.stringify(run(loan, '2026-10-05').closingSnapshot));
  const next = { ...loan, startDate: '2026-10-05', principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, fees: [], deposits: [], opening };
  assert.deepEqual(looks(next, ['2026-10-12', '2026-11-01']), RIGHT.slice(2, 4)); assert.deepEqual(looks(loan, ['2026-10-12', '2026-11-01']), RIGHT.slice(2, 4));
});
test('the three models agree on past due, days, the last bill and the late fees, for 18 fees and five days of payment', () => {
  const wrong = [];
  for (const cents of [100, 1_500, 2_500, 5_000, 10_000, 25_000]) for (const kind of ['RETURNED_PAYMENT', 'LATE', 'OTHER']) for (const effectiveDate of ['2026-10-01', '2026-10-05', '2026-10-15', '2026-11-03', '2026-12-19']) {
    const said = MODELS.map((model) => {
      const r = run(LOAN(model, { effectiveDate, amountCents: 89_463, fees: [fee('2026-09-15', cents, kind)], lateFeeRule: { ...RULE, graceDays: 90 } }), '2026-12-31'), b = r.bills.find((x) => x.dueDate === LAST);
      return `${b.status}, ${r.highlights.daysPastDue > 60 ? 'late since October' : 'not late for October'}`;
    });
    if (new Set(said).size > 1) wrong.push(`${usd(cents)} ${kind}, paid on ${effectiveDate}: ${said.join(' / ')}`);
  }
  assert.deepEqual(wrong, []);
});

// These pass on 0.24.0 already and have to stay as they are.
for (const model of MODELS.slice(0, 2)) test(`${model}: the last bill paid on its due date is paid, and the fee's $25.00 is not past due`, () => {
  assert.deepEqual(looks(LOAN(model), DAYS), RIGHT); assert.deepEqual(bills(LOAN(model), '2026-10-12'), [`${LAST} PAID $0.00`, '2026-11-01 UPCOMING $25.25']); certified(LOAN(model), '2026-10-12');
});
for (const model of MODELS) test(`${model}: with the fee paid too, or without a fee, the last bill closes the loan`, () => {
  for (const loan of [LOAN(model, { amountCents: 91_963 }), LOAN(model, { fees: [] })]) { assert.deepEqual(looks(loan, ['2026-10-01', '2026-11-15']), ['2026-10-01: owed $0.00, past due $0.00, 0 days', '2026-11-15: owed $0.00, past due $0.00, 0 days']); certified(loan, '2026-11-15'); }
});
for (const model of MODELS) test(`${model}: a last bill that is $10.00 short, without a fee, is late for $10.00 and gets its late fee`, () => {
  const loan = LOAN(model, { fees: [], amountCents: 88_463, lateFeeRule: RULE }), r = run(loan, '2026-10-12');
  assert.equal(usd(r.lateFees.find((f) => f.dueDate === LAST).unpaidDueCents), '$10.00'); assert.equal(r.highlights.daysPastDue, 11);
});
for (const model of MODELS) test(`${model}: a bill in the middle paid on its due date is paid although a fee is owed`, () => {
  const loan = LOAN(model, { fees: [fee('2026-05-15')], lateFeeRule: RULE }), r = run(loan, '2026-06-20');
  assert.equal(r.bills.find((b) => b.dueDate === '2026-06-01').status, 'PAID'); assert.equal(usd(r.summary.totalPastDueCents), '$0.00'); assert.deepEqual(r.lateFees.filter((f) => f.chargedFeeCents > 0), []);
});
