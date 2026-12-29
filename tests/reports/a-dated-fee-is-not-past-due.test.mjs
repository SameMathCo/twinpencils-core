// A dated fee (fees[], or one that lateFeeRule charges) is owed outside the bills and is not part of what is past due.
// That holds while the last bill is as large as planned. When it had become smaller (an extra payment, an interest credit, an early payoff), the overdue
// bill takes the fee in: up to its planned amount it counts as past due. After an early payoff even the interest that the payoff saved is past due again,
// and lateFeeRule then charges a late fee on a loan that is paid off.
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360: bills of $888.49 on the first of each month, the last one on January 1, 2027.
// The last part is about the bill that takes the fee: on MONTHLY_ON_BALANCE it was too small when a skipped month had put its interest at the end of the loan.
// All loans made up.  Run:  node --test a-dated-fee-is-not-past-due.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'], LAST = '2027-01-01';
const byDay = (l) => [...l].sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : a.effectiveDate > b.effectiveDate ? 1 : 0));
/** The first `n` bills paid on time. */
const onTime = (n, amountCents = 88_849) => Array.from({ length: n }, (_, i) => ({ id: `P${i + 1}`, effectiveDate: `2026-${String(i + 2).padStart(2, '0')}-01`, amountCents }));
const extra = (effectiveDate) => ({ id: 'EXTRA', effectiveDate, amountCents: 5_000, applyTo: ['PRINCIPAL'] });
const fee = (effectiveDate, amountCents = 2_500, kind = 'OTHER') => ({ id: `F${effectiveDate}`, effectiveDate, amountCents, kind });
const interest = (effectiveDate, amountCents) => ({ id: `I${effectiveDate}`, effectiveDate, amountCents });
const LATE_FEE = { graceDays: 10, applyToLoan: true, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 } };
const LOAN = (billingModel, { deposits = onTime(11), ...more } = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits: byDay(deposits), ...more });
const DATED = ['deposits', 'fees', 'interestAdjustments'];
/** The loan with only what has happened by `day`. */
const known = (loan, day) => ({ ...loan, snapshotDate: day, ...Object.fromEntries(DATED.filter((k) => loan[k]).map((k) => [k, loan[k].filter((x) => x.effectiveDate <= day)])) });
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
const said = (loan, day) => { const r = run(loan, day); return `${day}: owed ${usd(r.summary.payoffQuoteCents)}, past due ${usd(r.summary.totalPastDueCents)}, ${r.highlights.daysPastDue} days`; };
const pastDue = (loan, day) => said(loan, day).replace(/owed \S+, /, '');
const bills = (loan, day) => run(loan, day).bills.filter((b) => b.remainingDueCents > 0).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`);
const failed = (loan, day) => { const c = tp.certifyServicingLoan(known(loan, day)); return c.status === 'CERTIFIED' ? '' : c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '); };
const certified = (loan, day) => assert.equal(failed(loan, day), '', day);
/** What is owed and left over once every listed bill is paid: overdue ones on `day`, later ones on their due dates. */
function afterTheList(loan, day) {
  const open = run(loan, day).bills.filter((b) => b.remainingDueCents > 0), due = open.filter((b) => b.dueDate <= day).reduce((a, b) => a + b.remainingDueCents, 0);
  const pay = [...(due ? [{ id: 'DUE', effectiveDate: day, amountCents: due }] : []), ...open.filter((b) => b.dueDate > day).map((b) => ({ id: `B${b.dueDate}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }))];
  const s = run({ ...known(loan, day), deposits: [...known(loan, day).deposits, ...pay] }, pay.at(-1).effectiveDate).summary;
  return `${usd(s.payoffQuoteCents)} owed, ${usd(s.unallocatedOverpaymentCents)} over`;
}
const OWN_FEE = { perTermFees: [{ period: 12, feeCents: 2_500, label: 'Monthly fee' }], feesCountTowardDelinquency: true };
const PAYOFF = 88_553; // what is owed on December 21, 2026 after eleven payments: $888.47 less ten days of interest, $2.94
const PAID_OFF = [...onTime(11), { id: 'PAYOFF', effectiveDate: '2026-12-21', amountCents: PAYOFF }];

const EXTRA_AND_LATE = {
  DAILY_SIMPLE_INTEREST: ['2027-01-11: owed $838.91, past due $838.91, 10 days', '2027-01-12: owed $864.18, past due $839.18, 11 days', '2027-02-15: owed $873.29, past due $848.29, 45 days'],
  MONTHLY_ON_BALANCE: ['2027-01-11: owed $838.67, past due $838.67, 10 days', '2027-01-12: owed $863.94, past due $838.94, 11 days', '2027-02-15: owed $873.05, past due $848.05, 45 days'],
  AMORTIZED: ['2027-01-11: owed $841.24, past due $841.24, 10 days', '2027-01-12: owed $866.51, past due $841.51, 11 days', '2027-02-15: owed $875.64, past due $850.64, 45 days'],
};
for (const model of MODELS) {
  test(`${model}: $50.00 extra in August, the last bill is not paid: its late fee of January 12 is owed but not past due`, () => {
    const loan = LOAN(model, { deposits: [...onTime(11), extra('2026-08-15')], lateFeeRule: LATE_FEE });
    assert.deepEqual(['2027-01-11', '2027-01-12', '2027-02-15'].map((day) => said(loan, day)), EXTRA_AND_LATE[model]);
    for (const day of ['2027-01-11', '2027-01-12', '2027-02-15']) certified(loan, day);
  });
  test(`${model}: a fee never changes what is past due: an extra payment, an interest credit, a payoff that was $10.00 short`, () => {
    const wrong = [];
    for (const [name, more] of [['$50.00 extra', { deposits: [...onTime(11), extra('2026-08-15')] }], ['$20.00 of interest credited', { interestAdjustments: [interest('2027-01-05', -2_000)] }],
      ['$50.00 of interest credited', { interestAdjustments: [interest('2027-01-05', -5_000)] }], ['$10.00 short of the payoff on December 21', { deposits: [...onTime(11), { id: 'SHORT', effectiveDate: '2026-12-21', amountCents: PAYOFF - 1_000 }] }],
      ["$50.00 extra, and a fee of the last bill itself that counts", { deposits: [...onTime(11), extra('2026-08-15')], ...OWN_FEE }]]) {
      for (const cents of [500, 2_500, 10_000]) for (const day of ['2027-01-12', '2027-01-31', '2027-03-15']) {
        const without = LOAN(model, more), loan = LOAN(model, { ...more, fees: [fee('2027-01-12', cents)] });
        if (pastDue(loan, day) !== pastDue(without, day)) wrong.push(`${name}, fee ${usd(cents)}, ${pastDue(loan, day)}; without the fee ${pastDue(without, day)}`);
        if (failed(loan, day)) wrong.push(`${name}, fee ${usd(cents)}, ${day}: ${failed(loan, day)}`);
      }
    }
    assert.deepEqual(wrong, []);
  });
  test(`${model}: bills that end in October (agreed payment $1,200.00), $50.00 extra in May, the last one is not paid: the late fee goes on the next bill`, () => {
    const without = LOAN(model, { contractPaymentCents: 120_000, deposits: [...onTime(8, 120_000), extra('2026-05-15')] });
    for (const loan of [{ ...without, lateFeeRule: LATE_FEE }, { ...without, fees: [fee('2026-10-12', 2_500, 'LATE')] }]) {
      for (const day of ['2026-10-12', '2026-10-20', '2026-11-01', '2026-11-15']) {
        assert.equal(pastDue(loan, day), pastDue(without, day)); assert.equal(bills(loan, day).length, 2, day); assert.equal(afterTheList(loan, day), '$0.00 owed, $0.00 over', day); certified(loan, day);
      }
      if (model !== 'MONTHLY_ON_BALANCE') assert.equal(bills(loan, '2026-10-12')[1], '2026-11-01 $25.16'); // $25.00 and 19 days of interest
    }
  });
  test(`${model}: paid off on December 21, then a fee of $25.00: nothing is past due, on the last due date the bill asks for all $25.00`, () => {
    for (const feeDay of ['2026-12-28', '2027-01-01', '2027-01-12']) {
      const loan = LOAN(model, { deposits: PAID_OFF, fees: [fee(feeDay)] });
      for (const day of ['2026-12-28', '2026-12-31', '2027-01-01', '2027-01-02', '2027-01-12', '2027-02-15'].filter((d) => d >= feeDay)) {
        assert.equal(said(loan, day), `${day}: owed $25.00, past due $0.00, 0 days`); assert.deepEqual(bills(loan, day), day <= LAST ? [`${LAST} $25.00`] : [], `${day}, fee of ${feeDay}`); certified(loan, day);
      }
    }
  });
  test(`${model}: paid off on December 21, a returned-payment fee of $25.00 stays open: the paid-off loan gets no late fee`, () => {
    for (const calculation of [{ mode: 'FLAT_CENTS', flatCents: 2_500 }, { mode: 'PERCENT_OF_INSTALLMENT', rateBps: 500 }]) {
      const loan = LOAN(model, { deposits: PAID_OFF, fees: [fee('2026-12-28', 2_500, 'RETURNED_PAYMENT')], lateFeeRule: { ...LATE_FEE, calculation } });
      for (const day of ['2027-01-11', '2027-01-12', '2027-02-15']) { assert.equal(said(loan, day), `${day}: owed $25.00, past due $0.00, 0 days`, calculation.mode); certified(loan, day); }
    }
  });
  test(`${model}: paid off on December 21, a fee on December 28, handed over on December 30: the next run doesn't call the fee past due either`, () => {
    const loan = LOAN(model, { deposits: PAID_OFF, fees: [fee('2026-12-28')] }), day = '2026-12-30', opening = JSON.parse(JSON.stringify(run(loan, day).closingSnapshot));
    const next = LOAN(model, { startDate: day, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, deposits: [], opening });
    for (const later of ['2027-01-02', '2027-02-15']) for (const l of [loan, next]) assert.equal(said(l, later), `${later}: owed $25.00, past due $0.00, 0 days`);
  });
}
test('AMORTIZED: paid off on December 21, $13.00 of interest added on December 28: the last bill asks for $13.00, then $13.00 is past due, as on the other two models', () => {
  for (const model of MODELS) for (const fees of [[], [fee('2026-12-28')]]) {
    const loan = LOAN(model, { deposits: PAID_OFF, interestAdjustments: [interest('2026-12-28', 1_300)], fees }), owed = fees.length ? '$38.00' : '$13.00';
    for (const day of ['2026-12-28', LAST]) { assert.equal(said(loan, day), `${day}: owed ${owed}, past due $0.00, 0 days`, model); assert.deepEqual(bills(loan, day), [`${LAST} ${owed}`], `${model} ${day}`); certified(loan, day); }
    for (const [day, days] of [['2027-01-02', 1], ['2027-02-15', 45]]) { assert.equal(said(loan, day), `${day}: owed ${owed}, past due $13.00, ${days} days`, model); assert.deepEqual(bills(loan, day), [`${LAST} $13.00`], `${model} ${day}`); certified(loan, day); }
  }
});
test('AMORTIZED: bills that end in October (agreed payment $1,200.00), paid off on September 21 with $891.68, $13.00 of interest added on September 28: a bill asks for the $13.00 until it is paid', () => {
  const loan = LOAN('AMORTIZED', { contractPaymentCents: 120_000, deposits: [...onTime(8, 120_000), { id: 'PAYOFF', effectiveDate: '2026-09-21', amountCents: 89_168 }], interestAdjustments: [interest('2026-09-28', 1_300)] });
  assert.equal(said(loan, '2026-09-21'), '2026-09-21: owed $0.00, past due $0.00, 0 days');
  for (const [day, due, pastDueThen] of [['2026-10-01', '2026-10-01', 'past due $0.00, 0 days'], ['2026-10-02', '2026-11-01', 'past due $0.00, 0 days'], ['2026-12-31', LAST, 'past due $0.00, 0 days'], [LAST, LAST, 'past due $0.00, 0 days'],
    ['2027-01-02', LAST, 'past due $13.00, 1 days'], ['2027-02-15', LAST, 'past due $13.00, 45 days']]) {
    assert.equal(said(loan, day), `${day}: owed $13.00, ${pastDueThen}`); assert.deepEqual(bills(loan, day), [`${due} $13.00`], day); certified(loan, day);
  }
});
test('MONTHLY_ON_BALANCE: April is skipped with its interest at the end, the last bills are not paid: the next bill asks for all that the overdue ones do not hold, with and without a fee', () => {
  const day = '2026-11-15', paidIn = ['02', '03', '05', '06', '07', '08', '09', '10'];
  for (const [n, next, withFee] of [[6, '$50.24', '$75.24'], [7, '$21.43', '$46.43'], [8, '$4.13', '$29.13']]) for (const fees of [[], [fee('2026-11-12', 2_500, 'LATE')]]) {
    const loan = LOAN('MONTHLY_ON_BALANCE', { contractPaymentCents: 120_000, changes: [{ id: 'S', type: 'SKIP', effectiveDate: '2026-03-10', dueDate: '2026-04-01', interest: 'AT_END' }],
      deposits: paidIn.slice(0, n).map((m) => ({ id: `P${m}`, effectiveDate: `2026-${m}-01`, amountCents: 120_000 })), fees });
    assert.equal(bills(loan, day).at(-1), `2026-12-01 ${fees.length ? withFee : next}`, `${n} bills paid`); assert.equal(afterTheList(loan, day), '$0.00 owed, $0.00 over', `${n} bills paid`); certified(loan, day);
  }
});
test('after an early payoff: what is owed, what the last bill asks until it is due and what is past due then, for 29 pairs of a fee and added interest', () => {
  const wrong = [];
  for (const model of MODELS) for (const cents of [0, 100, 294, 500, 2_500, 10_000]) for (const added of [0, 100, 294, 1_300, 5_000]) for (const from of ['2026-12-22', '2026-12-28', LAST]) {
    if (!cents && !added) continue;
    const loan = LOAN(model, { deposits: PAID_OFF, ...(cents && { fees: [fee(from, cents)] }), ...(added && { interestAdjustments: [interest(from, added)] }) });
    for (const day of ['2026-12-31', LAST, '2027-01-02', '2027-02-15']) {
      if (day < from) continue;
      const due = day > LAST ? added : 0, right = `${day}: owed ${usd(cents + added)}, past due ${usd(due)}, ${due ? (Date.parse(day) - Date.parse(LAST)) / 864e5 : 0} days`, listed = day > LAST ? added : cents + added;
      const got = said(loan, day), list = bills(loan, day), want = listed ? [`${LAST} ${usd(listed)}`] : [];
      if (got !== right || list.join() !== want.join()) wrong.push(`${model}, fee ${usd(cents)} and interest ${usd(added)} on ${from}: ${got}, bills ${list.join(', ') || 'none'}; right ${right}, ${want.join() || 'none'}`);
    }
  }
  assert.equal(wrong.length, 0, `${wrong.length} wrong, for example:\n${wrong.slice(0, 6).join('\n')}`);
});

// These pass on 0.24.0 already and have to stay as they are.
for (const model of MODELS) test(`${model}: the last bill as planned and not paid: the late fee is not past due`, () => {
  const loan = LOAN(model, { lateFeeRule: LATE_FEE }), { lateFeeRule, ...without } = loan;
  for (const day of ['2027-01-11', '2027-01-12', '2027-02-15']) { assert.equal(pastDue(loan, day), pastDue(without, day)); certified(loan, day); }
});
for (const model of MODELS) test(`${model}: with feesCountTowardDelinquency a fee of the last bill itself (perTermFees) is past due with that bill`, () => {
  const loan = LOAN(model, { deposits: [...onTime(11), { id: 'P12', effectiveDate: LAST, amountCents: 88_847, applyTo: ['INTEREST', 'PRINCIPAL'] }], ...OWN_FEE });
  assert.equal(said(loan, '2027-01-12'), '2027-01-12: owed $25.00, past due $25.00, 11 days'); certified(loan, '2027-01-12');
});
for (const model of MODELS) test(`${model}: a late fee in the middle of the term is on the next bill, not past due`, () => {
  const loan = LOAN(model, { deposits: onTime(5), lateFeeRule: LATE_FEE }), { lateFeeRule, ...without } = loan;
  assert.equal(usd(run(loan, '2026-07-20').summary.unpaidFeesCents), '$25.00'); assert.equal(pastDue(loan, '2026-07-20'), pastDue(without, '2026-07-20')); certified(loan, '2026-07-20');
});
for (const model of MODELS) test(`${model}: the last bill paid on its due date, then a fee: nothing is past due`, () => {
  const loan = LOAN(model, { deposits: [...onTime(11), { id: 'P12', effectiveDate: LAST, amountCents: 88_847 }], fees: [fee('2027-01-12')] });
  assert.equal(said(loan, '2027-02-15'), '2027-02-15: owed $25.00, past due $0.00, 0 days'); assert.deepEqual(bills(loan, '2027-02-15'), []); certified(loan, '2027-02-15');
});
