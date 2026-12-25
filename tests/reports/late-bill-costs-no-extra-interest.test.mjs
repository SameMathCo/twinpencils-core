// "Each monthly payment will be applied as of its scheduled due date": a late bill costs a late fee, but no extra interest.
// Extra principal still lowers the interest from the next month on. No model does both today.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st.
// The option is called regularPaymentsCountFrom: 'DUE_DATE' here. Please pick the name you like and change this one line:
const OPTION = { billingModel: 'MONTHLY_ON_BALANCE', regularPaymentsCountFrom: 'DUE_DATE' };
// Run: node --test late-bill-costs-no-extra-interest.test.mjs
// REFERENCE=1 works the right numbers out with today's library: every bill dated on its due date, plus the bills that are still open.
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const TERMS = { id: 'L', name: 'L', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const LOAN = { ...TERMS, startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849 };
const near = (got, right, what) => assert.ok(Math.abs(got - right) <= 1, `${what}: ${usd(got)}, right is ${usd(right)}`);

// bills: { due date: day it is paid, or null }. extra: principal on top, [[day, cents]].
function seen(loan, bills, extra, snapshotDate) {
  const deposits = (onTime) => [
    ...Object.entries(bills).filter(([due]) => due <= snapshotDate).filter(([, paid]) => onTime || (paid && paid <= snapshotDate)).map(([due, paid]) => ({ id: due, effectiveDate: onTime ? due : paid, amountCents: loan.contractPaymentCents })),
    ...extra.filter(([day]) => day <= snapshotDate).map(([day, amountCents]) => ({ id: 'X' + day, effectiveDate: day, amountCents, applyTo: ['PRINCIPAL'] })),
  ];
  if (!process.env.REFERENCE) {
    const s = tp.evaluateServicingLoan({ ...loan, ...OPTION, snapshotDate, deposits: deposits(false) }).summary;
    return { payoff: s.payoffQuoteCents, interest: s.totalPaidInterestCents };
  }
  const r = tp.evaluateServicingLoan({ ...loan, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate, deposits: deposits(true) });
  const open = Object.entries(bills).filter(([due, paid]) => due <= snapshotDate && !(paid && paid <= snapshotDate)).map(([due]) => r.bills.find(b => b.dueDate === due));
  return { payoff: r.summary.payoffQuoteCents + open.length * loan.contractPaymentCents, interest: r.summary.totalPaidInterestCents - open.reduce((sum, b) => sum + b.paidInterestCents, 0) };
}
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01'];
const paid = (late = {}) => Object.fromEntries(DUE.map(d => [d, d in late ? late[d] : d]));
const EXTRA = [['2026-03-01', 100000]];

test("April's bill is paid a month late: the same interest as on time", () => {
  const r = seen(LOAN, paid({ '2026-04-01': '2026-05-01' }), [], '2026-07-01');
  near(r.interest, 48014, 'interest paid by July 1'); // 100.00 + 92.12 + 84.15 + 76.11 + 67.98 + 59.78
  near(r.payoff, 514920, 'payoff on July 1');
});
test("April's and May's bills are paid on June 1: the same interest as on time", () => {
  const r = seen(LOAN, paid({ '2026-04-01': '2026-06-01', '2026-05-01': '2026-06-01' }), [], '2026-07-01');
  near(r.interest, 48014, 'interest paid by July 1');
  near(r.payoff, 514920, 'payoff on July 1');
});
test('$1,000.00 of extra principal on March 1 lowers the interest from March on', () => {
  const r = seen(LOAN, paid(), EXTRA, '2026-07-01');
  near(r.interest, 43954, 'interest paid by July 1'); // 100.00 + 92.12 + 74.15 + 66.01 + 57.78 + 49.48
  near(r.payoff, 410860, 'payoff on July 1');
});
test("both: $1,000.00 extra on March 1, and April's bill is paid a month late", () => {
  const r = seen(LOAN, paid({ '2026-04-01': '2026-05-01' }), EXTRA, '2026-07-01');
  near(r.interest, 43954, 'interest paid by July 1');
  near(r.payoff, 410860, 'payoff on July 1');
});
test("while April's bill is open, the borrower owes that bill more than somebody who paid it, and nothing else", () => {
  for (const [day, right] of [['2026-04-20', 765900 + 88849], ['2026-05-20', 684148 + 88849]]) near(seen(LOAN, paid({ '2026-04-01': null }), [], day).payoff, right, `payoff on ${day}`);
  // April 20: 7,610.80 + 19 days (48.20) = 7,659.00. May 20: 6,798.42 + 19 days (43.06) = 6,841.48. Both plus 888.49
});

// Random loans: bills paid up to 70 days late, extra principal in between. Once every bill is paid, the loan owes the same as if they were on time.
let state = 20261224;
const rnd = n => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n; };
test('200 random loans: late bills cost no interest, extra principal still saves some', () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const loan = { ...TERMS, startDate: plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0'), principalCents: (20 + rnd(280)) * 10000, annualRatePct: (600 + rnd(1800)) / 100, termMonths: [12, 18, 24][rnd(3)] };
    const plan = tp.evaluateServicingLoan({ ...loan, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate: loan.startDate });
    loan.contractPaymentCents = plan.summary.regularPaymentCents;
    const due = plan.bills.slice(0, 8).map(b => b.dueDate);
    let last = '';
    const late = Object.fromEntries(due.map((d, k) => { const on = k > 5 ? due[7] : rnd(3) ? d : plus(d, 1 + rnd(70)); last = [on > last ? on : last, due[7]].sort()[0]; return [d, last]; }));
    const extra = rnd(2) ? [[due[1 + rnd(3)], (50 + rnd(500)) * 100]] : [], day = due[7];
    const onTime = tp.evaluateServicingLoan({ ...loan, billingModel: 'MONTHLY_ON_BALANCE', snapshotDate: day, deposits: [...due.map(d => ({ id: d, effectiveDate: d, amountCents: loan.contractPaymentCents })), ...extra.map(([on, amountCents]) => ({ id: 'X', effectiveDate: on, amountCents, applyTo: ['PRINCIPAL'] }))] }).summary.payoffQuoteCents;
    const got = seen(loan, late, extra, day).payoff;
    if (Math.abs(got - onTime) > 1) wrong.push(`${usd(loan.principalCents)} at ${loan.annualRatePct}% from ${loan.startDate}: payoff on ${day} ${usd(got)}, right is ${usd(onTime)}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200, for example ${wrong[0]}`);
});
