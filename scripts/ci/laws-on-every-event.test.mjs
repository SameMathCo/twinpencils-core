// Every law on every event: random made-up loans, each with ONE event, all three models.
// Run:  SEED=20261225 N=20 node --test laws-on-every-event.test.mjs      (no SEED: today's date, so every day tests other loans)
//       LAW=3 EVENT='late fee'    only that rule, only that event (the same loans as in the full run)
//       OLD=/path/to/index.mjs    also compares every loan with that release: each line it prints needs a reason in the changelog
import test from 'node:test';
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';
const pkgSpec = process.env.TWINPENCILS_PKG
  ? pathToFileURL(process.env.TWINPENCILS_PKG).href
  : '@samemathco/twinpencils-core';
const tp = await import(pkgSpec);
await tp.init();
const old = process.env.OLD ? await import(pathToFileURL(process.env.OLD)) : null;
await old?.init();

const SEED = Number(process.env.SEED ?? new Date().toISOString().slice(0, 10).replaceAll('-', ''));
const N = Number(process.env.N ?? 20); // loans per event and model
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const CONVENTIONS = ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_365', 'ACTUAL_360'];

// ---- random numbers that can be repeated -------------------------------------------------------------------------------
let state = 1;
const seed = text => { state = 2166136261; for (const c of `${SEED} ${text}`) state = Math.imul(state ^ c.charCodeAt(0), 16777619) >>> 0; };
const rnd = n => { state = (state + 0x6d2b79f5) >>> 0; let t = state; t = Math.imul(t ^ (t >>> 15), t | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) % n; };
const between = (a, b) => a + rnd(b - a + 1), pick = list => list[rnd(list.length)];
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);

// ---- the events: `d` are the due dates, `p` is the payment. A new option or change gets one line here. -----------------
const change = (type, day, more) => ({ changes: [{ type, id: 'c', effectiveDate: day, ...more }] });
const EVENTS = {
  'none': () => ({}),
  'interest added': d => ({ interestAdjustments: [{ id: 'a', effectiveDate: plus(d[between(1, 3)], between(1, 20)), amountCents: between(5, 200) * 100 }] }),
  'interest credit': d => ({ interestAdjustments: [{ id: 'a', effectiveDate: plus(d[between(1, 3)], between(1, 20)), amountCents: -between(5, 200) * 100 }] }),
  'credit to principal': d => ({ interestAdjustmentCreditToPrincipal: true, interestAdjustments: [{ id: 'a', effectiveDate: plus(d[between(1, 3)], between(1, 20)), amountCents: -between(50, 800) * 100 }] }),
  'advance': d => ({ balanceModifications: [{ id: 'b', effectiveDate: plus(d[between(1, 3)], between(0, 20)), amountCents: between(50, 500) * 100 }] }),
  'extra principal': d => ({ deposits: [{ id: 'x', effectiveDate: plus(d[between(1, 3)], between(1, 20)), amountCents: between(50, 800) * 100, applyTo: ['PRINCIPAL'] }] }),
  'a bill paid ahead': (d, p) => ({ deposits: [{ id: 'x', effectiveDate: d[between(1, 3)], amountCents: p }] }),
  'rate change, KEEP': d => change('RATE', plus(d[2], between(0, 20)), { annualRatePct: between(5, 20), payment: 'KEEP' }),
  'rate change, RECALCULATE': d => change('RATE', plus(d[2], between(0, 20)), { annualRatePct: between(5, 20), payment: 'RECALCULATE' }),
  'rate change, later firstDueDate': d => change('RATE', plus(d[2], between(0, 20)), { annualRatePct: between(5, 20), payment: 'RECALCULATE', firstDueDate: d[4] }),
  'skip, AT_END': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'AT_END' }),
  'skip, NEXT_BILL': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'NEXT_BILL' }),
  'skip, NEXT_PAYMENTS': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'NEXT_PAYMENTS' }),
  'skip, WAIVED': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'WAIVED' }),
  'due date moved': d => change('DUE_DATE', plus(d[2], 1), { dueDate: d[3], newDueDate: plus(d[3], 10) }),
  'lower payment, 3 bills': (d, p) => change('PAYMENT', plus(d[1], 1), { paymentCents: Math.round(p * 0.7), firstDueDate: d[2], lastDueDate: d[4] }),
  'more payments': d => change('TERM', plus(d[2], 1), { addPayments: between(1, 6), payment: 'RECALCULATE' }),
  'principal forgiven': d => change('FORGIVE', plus(d[2], between(0, 20)), { principalCents: between(50, 400) * 100 }),
  'forgive remaining': d => change('FORGIVE', plus(d[2], between(0, 20)), { forgiveRemaining: true }),
  'interest stopped': d => ({ changes: [{ type: 'ACCRUAL_SUSPEND', id: 's', effectiveDate: plus(d[2], between(1, 9)) }, { type: 'ACCRUAL_RESUME', id: 'r', effectiveDate: plus(d[3], between(1, 9)) }] }),
  'new agreement, payment': (d, p) => change('MODIFY', plus(d[2], between(0, 20)), { firstDueDate: d[3], paymentCents: Math.round(p * 0.8), payments: 14 }),
  'new agreement, rate': d => change('MODIFY', plus(d[2], between(0, 20)), { firstDueDate: d[3], annualRatePct: between(3, 12), payments: 10 }),
  'new agreement, starts later': d => change('MODIFY', plus(d[2], between(0, 20)), { firstDueDate: plus(d[3], 10), payments: 10 }),
  'new agreement, interest kept': d => change('MODIFY', plus(d[2], between(1, 20)), { firstDueDate: d[3], payments: 10, unpaidInterest: 'KEEP' }),
  'new agreement, interest forgiven': d => change('MODIFY', plus(d[2], between(1, 20)), { firstDueDate: d[3], payments: 10, unpaidInterest: 'FORGIVE' }),
  'new agreement, interest to principal': d => change('MODIFY', plus(d[2], between(1, 20)), { firstDueDate: d[3], payments: 10, unpaidInterest: 'ADD_TO_PRINCIPAL' }),
  'every two weeks from then on': d => change('FREQUENCY', plus(d[2], between(0, 20)), { paymentFrequency: 'BI_WEEKLY', firstDueDate: d[3] }),
  'twice a month from then on': d => change('FREQUENCY', plus(d[2], between(0, 20)), { paymentFrequency: 'SEMI_MONTHLY', firstDueDate: d[3] }),
  'interest to principal': d => change('ADD_TO_PRINCIPAL', plus(d[2], between(1, 20)), { interestCents: 'ALL' }),
  'principal set aside': d => change('SET_ASIDE', plus(d[2], between(0, 20)), { principalCents: between(5, 100) * 1000 }),
  'late fee': d => ({ fees: [{ id: 'f', effectiveDate: plus(d[between(1, 3)], 15), amountCents: 1500, kind: 'LATE' }] }),
  'interest-only months': () => ({ interestOnlyPeriods: 3 }),
  'regularPaymentsCountFrom DUE_DATE': (_d, _p, model) => (model === 'MONTHLY_ON_BALANCE' ? { regularPaymentsCountFrom: 'DUE_DATE' } : {}),
};

// ---- one random loan with that event -----------------------------------------------------------------------------------
const seen = (loan, day) => tp.evaluateServicingLoan({ ...loan, snapshotDate: day });
const byDay = list => [...list].sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : 1));

function randomLoan(billingModel, event) {
  const startDate = plus('2025-01-01', rnd(365));
  const plain = {
    id: 'L', name: 'L', startDate, principalCents: between(20, 300) * 10000, annualRatePct: between(600, 2400) / 100, termMonths: pick([9, 12, 15]),
    billingModel, convention: pick(CONVENTIONS), roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
  };
  const plan = seen(plain, startDate), payment = plan.summary.regularPaymentCents, due = plan.bills.map(b => b.dueDate);
  const { deposits = [], ...more } = EVENTS[event](due, payment, billingModel);
  return { loan: { ...plain, ...(!more.interestOnlyPeriods && { contractPaymentCents: payment }), ...more }, due, extra: deposits };
}

// The borrower pays what each bill asks, on its due date, up to `until`. Past due the day after is noted.
function payAsAsked({ loan, extra }, until = '9999-12-31') {
  const paid = [...extra], late = [];
  const now = day => seen({ ...loan, deposits: byDay(paid.filter(p => p.effectiveDate <= day)) }, day);
  let day = loan.startDate, report = now(day);
  for (let k = 0; k < 60; k++) {
    const next = report.bills.find(b => b.dueDate > day);
    if (!next || next.dueDate > until) break;
    day = next.dueDate;
    const asks = now(day).bills.find(b => b.dueDate === day)?.remainingDueCents ?? 0;
    if (asks > 0) paid.push({ id: `P${k}`, effectiveDate: day, amountCents: asks });
    report = now(plus(day, 1));
    if (report.summary.totalPastDueCents > 0) late.push(`${usd(report.summary.totalPastDueCents)} past due after the ${day} bill`);
  }
  return { deposits: byDay(paid), late, left: report.summary.payoffQuoteCents };
}

const facts = (r, day) => ({
  payoff: r.summary.payoffQuoteCents, principal: r.summary.remainingPrincipalCents, pastDue: r.summary.totalPastDueCents, daysLate: r.highlights.daysPastDue,
  nextBill: r.bills.find(b => b.dueDate > day && b.remainingDueCents > 0)?.totalDueCents ?? 0, lastPayment: r.summary.projectedFinalPaymentCents ?? 0,
});
// `cents` of rounding are allowed on amounts, and a little more on the last payment, which collects the cents of all bills before it.
const differs = (a, b, keys, cents = 2) => keys.filter(k => Math.abs(a[k] - b[k]) > (k === 'daysLate' ? 0 : k === 'lastPayment' ? 15 : cents))
  .map(k => (k === 'daysLate' ? `${a[k]} days late instead of ${b[k]}` : `${k} ${usd(a[k])} instead of ${usd(b[k])}`));

// ---- the laws: each returns what is wrong, or nothing ------------------------------------------------------------------
const LAWS = {
  'Who pays every bill as asked, on its due date, is never late, and the loan ends at $0.00': x => {
    const { late, left } = payAsAsked(x);
    return [...late.slice(0, 1), ...(left !== 0 ? [`${usd(left)} still owed after the last bill`] : [])];
  },
  'A loan handed over in the middle of a month goes on as in one piece': x => {
    const handOver = plus(x.due[between(2, 4)], between(0, 27)), day = plus(handOver, between(1, 70));
    const whole = { ...x.loan, deposits: payAsAsked(x, day).deposits };
    const opening = seen(whole, handOver).closingSnapshot;
    const after = Object.fromEntries(['deposits', 'changes', 'interestAdjustments', 'balanceModifications', 'fees'].filter(k => whole[k]).map(k => [k, whole[k].filter(e => e.effectiveDate > handOver)]));
    // The snapshot carries what is left of the interest-only months, and the payment as it is now.
    const { interestOnlyPeriods, ...rest } = whole, second = { ...rest, ...after, startDate: handOver, opening };
    if (whole.contractPaymentCents) second.contractPaymentCents = opening.regularPaymentCents;
    const switched = (whole.changes ?? []).find(c => c.type === 'FREQUENCY' && c.effectiveDate <= handOver);
    if (switched) second.paymentFrequency = switched.paymentFrequency;
    return differs(facts(seen(second, day), day), facts(seen(whole, day), day), ['payoff', 'principal', 'pastDue', 'daysLate', 'nextBill', 'lastPayment']).map(t => `${t} (handed over ${handOver}, seen ${day})`);
  },
  'A second payment that goes back in full leaves nothing behind': x => {
    // MONTHLY counts a month as one twelfth, and by days once a refund splits it. Only MONTHLY + 30/360 equals 1/12.
    if (x.loan.billingModel === 'MONTHLY_ON_BALANCE' && (!x.loan.convention.startsWith('THIRTY') || x.loan.changes?.[0]?.type === 'DUE_DATE' || x.loan.changes?.[0]?.type === 'FREQUENCY')) return [];
    const paidOn = x.due[between(1, 4)], backOn = plus(paidOn, between(1, 12)), day = plus(backOn, between(0, 45));
    const without = payAsAsked(x, day).deposits, bill = without.find(p => p.effectiveDate === paidOn && p.id[0] === 'P');
    if (!bill) return [];
    const twice = { ...bill, id: 'again' }, back = [{ id: 'R', effectiveDate: backOn, amountCents: bill.amountCents }];
    const onFirst = rnd(2) === 0; // the bank may book it on either of the two
    const withIt = byDay(without.map(p => (p === bill && onFirst ? { ...p, refunds: back } : p)).concat(onFirst ? twice : { ...twice, refunds: back }));
    const a = facts(seen({ ...x.loan, deposits: withIt }, day), day), b = facts(seen({ ...x.loan, deposits: without }, day), day);
    return [...differs(a, b, ['pastDue', 'daysLate']), ...(a.payoff > b.payoff + 2 ? differs(a, b, ['payoff']) : [])].map(t => `${t} (paid twice ${paidOn}, back ${backOn}, seen ${day})`);
  },
  'Paying $1.00 more never raises what is owed': x => {
    // MONTHLY takes a payment in the 15 days before a due date as one for that bill, with the whole month's interest. That's its rule, so it is off here.
    const loan = { ...x.loan, ...(x.loan.billingModel === 'MONTHLY_ON_BALANCE' && { earlyPaymentWindowDays: 0 }) };
    const on = plus(x.due[between(0, 4)], between(0, 30)), day = plus(on, between(0, 40)), deposits = payAsAsked({ ...x, loan }, day).deposits;
    const without = seen({ ...loan, deposits }, day), more = seen({ ...loan, deposits: byDay([...deposits, { id: 'dollar', effectiveDate: on, amountCents: 100 }]) }, day);
    const up = more.summary.payoffQuoteCents - without.summary.payoffQuoteCents;
    return up > 1 ? [`$1.00 paid on ${on} raises the payoff on ${day} by ${usd(up)}`] : [];
  },
  'Without a payment the payoff goes up by a day of interest a day: it never falls and never jumps': x => {
    if (x.loan.changes?.[0]?.interest === 'WAIVED' || x.loan.changes?.[0]?.unpaidInterest === 'FORGIVE' || x.loan.changes?.[0]?.forgiveRemaining) return []; // here interest/balance is forgiven
    const from = plus(x.due[between(1, 3)], between(-5, 5)), deposits = payAsAsked(x, from).deposits, wrong = [];
    // Money that is added or taken off on a day by the event itself.
    const booked = day => [...(x.loan.interestAdjustments ?? []), ...(x.loan.balanceModifications ?? []), ...(x.loan.fees ?? [])].filter(e => e.effectiveDate === day).reduce((s, e) => s + e.amountCents, 0)
      - (x.loan.changes ?? []).filter(c => c.type === 'FORGIVE' && c.effectiveDate === day).reduce((s, c) => s + c.principalCents, 0) - x.extra.filter(p => p.effectiveDate === day).reduce((s, p) => s + p.amountCents, 0);
    const monthly = x.loan.billingModel === 'MONTHLY_ON_BALANCE', rate = Math.max(x.loan.annualRatePct, ...(x.loan.changes ?? []).map(c => c.annualRatePct ?? 0));
    let beforeRep = seen({ ...x.loan, deposits: byDay([...deposits, ...x.extra.filter(p => !deposits.includes(p))].filter(p => p.effectiveDate <= from)) }, from);
    let before = beforeRep.summary;
    for (let k = 1; k <= 45; k++) {
      const day = plus(from, k), nowRep = seen({ ...x.loan, deposits: byDay([...deposits, ...x.extra.filter(p => !deposits.includes(p))].filter(p => p.effectiveDate <= day)) }, day), now = nowRep.summary;
      const nextOpen = x.loan.billingModel === 'AMORTIZED'
        ? (beforeRep.bills.find(b => b.dueDate >= day)?.openingBalanceCents ?? 0)
        : 0;
      const dayOfInterest = Math.max(before.remainingPrincipalCents, nextOpen) * rate / 100 / 360, up = now.payoffQuoteCents - before.payoffQuoteCents - booked(day);
      // 30/360 counts February 28 to March 1 as three days. MONTHLY counts days up to the due date and then one twelfth of a year, up to 3.4 days more or 0.6 days less.
      const least = monthly ? -Math.ceil(dayOfInterest) - 2 : -2, most = Math.ceil(dayOfInterest * (monthly ? 5 : 3)) + 2;
      if ((up < least || up > most) && !(monthly && booked(day))) wrong.push(`payoff ${usd(before.payoffQuoteCents)} on ${plus(day, -1)} and ${usd(now.payoffQuoteCents)} on ${day}`);
      beforeRep = nowRep;
      before = now;
    }
    return wrong.slice(0, 2);
  },
  'The certificate passes': x => {
    const day = plus(x.due[between(0, 6)], between(0, 30));
    const c = tp.certifyServicingLoan({ ...x.loan, snapshotDate: day, deposits: payAsAsked(x, day).deposits });
    return c.status === 'CERTIFIED' ? [] : [c.invariants.filter(i => !i.passed).map(i => i.id).join(', ')];
  },
};
if (old) LAWS['The same numbers as in the release before'] = x => {
  const day = plus(x.due[between(1, 6)], between(0, 30)), deposits = payAsAsked(x, day).deposits;
  const loan = { ...x.loan, snapshotDate: day, deposits };
  return differs(facts(tp.evaluateServicingLoan(loan), day), facts(old.evaluateServicingLoan(loan), day), ['payoff', 'principal', 'pastDue', 'daysLate', 'nextBill', 'lastPayment'], 0).map(t => `${t} (seen ${day})`);
};

// ---- the choices of an option: on the same loans, each has to give other numbers than the next ---------------------------
const OPTIONS = {
  'SKIP.interest': [['NEXT_PAYMENTS', 'NEXT_BILL', 'AT_END', 'WAIVED'], (d, p, interest) => change('SKIP', plus(d[2], 5), { dueDate: d[3], interest })],
  'RATE.payment': [['KEEP', 'RECALCULATE', 'REDUCE_BY_INTEREST_SAVED'], (d, p, payment) => change('RATE', plus(d[2], 5), { annualRatePct: 3, payment })],
  'TERM.payment': [['KEEP', 'RECALCULATE'], (d, p, payment) => change('TERM', plus(d[2], 5), { addPayments: 4, payment })],
  'MODIFY.unpaidInterest': [['KEEP', 'ADD_TO_PRINCIPAL', 'FORGIVE'], (d, p, unpaidInterest) => change('MODIFY', plus(d[2], 10), { firstDueDate: d[3], payments: 10, unpaidInterest })],
  'interestAdjustmentCreditToPrincipal': [[false, true], (d, p, on) => ({ interestAdjustmentCreditToPrincipal: on, interestAdjustments: [{ id: 'a', effectiveDate: plus(d[2], 10), amountCents: -50000 }] })],
};

// ---- run ----------------------------------------------------------------------------------------------------------------
const found = {}, refused = {};
for (const event of Object.keys(EVENTS).filter(e => !process.env.EVENT || e === process.env.EVENT)) for (const model of MODELS) {
  const cell = `${event} | ${model}`;
  for (let i = 0; i < N; i++) {
    let x;
    seed(`${cell} ${i}`);
    try { x = randomLoan(model, event); } catch (e) { (refused[cell] ??= { n: 0, first: String(e.message ?? e) }).n++; continue; }
    for (const [k, [law, broken]] of Object.entries(LAWS).entries()) {
      if (process.env.LAW && !process.env.LAW.includes(k + 1)) continue;
      let wrong;
      seed(`${cell} ${i} ${k}`);
      try { wrong = broken(x); } catch (e) { wrong = [`refused: ${String(e.message ?? e).slice(0, 120)}`]; }
      if (wrong.length) { const f = ((found[law] ??= {})[cell] ??= { n: 0 }); f.n++; f.first ??= { wrong: wrong.join('; '), loan: x.loan, extra: x.extra }; }
    }
  }
}

for (const law of Object.keys(LAWS)) {
  test(law, () => {
    const rows = Object.entries(found[law] ?? {}).map(([cell, f]) => `  ${cell}: ${f.n} of ${N}. First: ${f.first.wrong}\n    ${JSON.stringify({ ...f.first.loan, ...(f.first.extra.length ? { extra: f.first.extra } : {}) })}`);
    assert.equal(rows.length, 0, `SEED=${SEED} N=${N}\n${rows.join('\n')}`);
  });
}
test('Every choice of an option changes something, in every model', () => {
  const same = [];
  if (!process.env.LAW && !process.env.EVENT) for (const [option, [choices, event]] of Object.entries(OPTIONS)) for (const model of MODELS) {
    const seenAs = choices.map(choice => Array.from({ length: Math.min(N, 10) }, (_, i) => {
      seed(`${option} ${model} ${i}`);
      EVENTS[option] = (d, p) => event(d, p, choice);
      const x = randomLoan(model, option);
      return [x.due[4], plus(x.due[4], 12), x.due[7]].map(day => facts(seen({ ...x.loan, deposits: payAsAsked(x, x.due[2]).deposits }, day), day));
    }));
    for (let a = 0; a < choices.length; a++) for (let b = a + 1; b < choices.length; b++) if (JSON.stringify(seenAs[a]) === JSON.stringify(seenAs[b])) same.push(`${option}: ${choices[a]} and ${choices[b]} give the same numbers in ${model}`);
  }
  assert.deepEqual(same, []);
});
test('No loan is refused', () => assert.deepEqual(refused, {}, `SEED=${SEED} N=${N}`));
