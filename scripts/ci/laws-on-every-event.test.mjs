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
const CONVENTIONS = ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_365', 'ACTUAL_360', 'ACTUAL_ACTUAL_ICMA'];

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
  'temporary rate, RECALCULATE': d => change('RATE', plus(d[2], between(0, 15)), { annualRatePct: 6, until: d[5], payment: 'RECALCULATE' }),
  'skip, AT_END': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'AT_END' }),
  'skip, NEXT_BILL': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'NEXT_BILL' }),
  'skip, NEXT_PAYMENTS': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'NEXT_PAYMENTS' }),
  'skip, WAIVED': d => change('SKIP', plus(d[3], -5), { dueDate: d[3], interest: 'WAIVED' }),
  'skip with extra money': (d, p) => ({
    changes: [{ type: 'SKIP', id: 'sk', effectiveDate: plus(d[2], -5), dueDate: d[3], interest: pick(['NEXT_PAYMENTS', 'NEXT_BILL', 'AT_END', 'WAIVED']) }],
    deposits: [{ id: 'ex', effectiveDate: plus(d[2], between(2, 12)), amountCents: pick([50000, p, Math.round(p * 1.5)]) }],
  }),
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
  'new agreement, then another change': d => {
    const mod = { type: 'MODIFY', id: 'm1', effectiveDate: plus(d[2], between(5, 12)), firstDueDate: d[3], payments: 10 };
    const laterDay = plus(mod.effectiveDate, between(2, 6));
    const pickLater = pick([
      [{ type: 'RATE', id: 'c2', effectiveDate: laterDay, annualRatePct: between(3, 15), payment: 'KEEP' }],
      [{ type: 'RATE', id: 'c2', effectiveDate: laterDay, annualRatePct: between(3, 15), payment: 'RECALCULATE' }],
      [{ type: 'FORGIVE', id: 'c2', effectiveDate: laterDay, principalCents: between(50, 400) * 100 }],
      [{ type: 'ACCRUAL_SUSPEND', id: 's', effectiveDate: laterDay }, { type: 'ACCRUAL_RESUME', id: 'r', effectiveDate: plus(laterDay, between(5, 10)) }],
      [{ type: 'FREQUENCY', id: 'c2', effectiveDate: laterDay, paymentFrequency: 'SEMI_MONTHLY', firstDueDate: d[3] }],
      [{ type: 'SKIP', id: 'c2', effectiveDate: laterDay, dueDate: d[3], interest: 'AT_END' }],
      [{ type: 'SKIP', id: 'c2', effectiveDate: laterDay, dueDate: d[3], interest: 'WAIVED' }],
      [{ type: 'DUE_DATE', id: 'c2', effectiveDate: laterDay, dueDate: d[3], newDueDate: plus(d[3], 10) }],
      [{ type: 'PAYMENT', id: 'c2', effectiveDate: laterDay, paymentCents: 50000, firstDueDate: d[3], lastDueDate: d[4] }],
      [{ type: 'TERM', id: 'c2', effectiveDate: laterDay, addPayments: 3, payment: 'RECALCULATE' }],
    ]);
    return { changes: [mod, ...pickLater] };
  },
  'every two weeks from then on': d => change('FREQUENCY', plus(d[2], between(0, 20)), { paymentFrequency: 'BI_WEEKLY', firstDueDate: d[3] }),
  'twice a month from then on': d => change('FREQUENCY', plus(d[2], between(0, 20)), { paymentFrequency: 'SEMI_MONTHLY', firstDueDate: d[3] }),
  'interest to principal': d => change('ADD_TO_PRINCIPAL', plus(d[2], between(1, 20)), { interestCents: 'ALL' }),
  'principal set aside': d => change('SET_ASIDE', plus(d[2], between(0, 20)), { principalCents: between(5, 100) * 1000 }),
  'late fee': d => ({ fees: [{ id: 'f', effectiveDate: plus(d[between(1, 3)], 15), amountCents: 1500, kind: 'LATE' }] }),
  'interest-only months': () => ({ interestOnlyPeriods: 3 }),
  'regularPaymentsCountFrom DUE_DATE': (_d, _p, model) => (model === 'MONTHLY_ON_BALANCE' ? { regularPaymentsCountFrom: 'DUE_DATE' } : {}),
  'creditUnusedDaysOnPayoff SAME_DAY (#326)': (_d, _p, model) => (model === 'MONTHLY_ON_BALANCE' ? { partialMonths: { extraPrincipal: 'BY_DAYS' }, creditUnusedDaysOnPayoff: 'SAME_DAY' } : {}),
  'advance without contractPaymentCents': d => ({ omitContractPayment: true, balanceModifications: [{ id: 'b', effectiveDate: plus(d[between(1, 3)], between(0, 20)), amountCents: between(50, 500) * 100 }] }),
  'skip with per-term fees': d => ({
    perTermFees: d.map((_, i) => ({ period: i + 1, feeCents: 500, label: 'Fee' })),
    changes: [{ id: 'sk', type: 'SKIP', effectiveDate: plus(d[2], -5), dueDate: d[3], interest: 'NEXT_PAYMENTS' }],
  }),
  'extra principal then rate change': d => ({
    deposits: [{ id: 'xp', effectiveDate: plus(d[1], between(2, 15)), amountCents: between(50, 400) * 100, applyTo: ['PRINCIPAL'] }],
    changes: [{ id: 'rc', type: 'RATE', effectiveDate: d[2], annualRatePct: between(5, 16), payment: 'RECALCULATE' }],
  }),
  'skip then rate or term change': d => ({
    changes: [
      { id: 'sk', type: 'SKIP', effectiveDate: plus(d[2], -5), dueDate: d[3], interest: 'NEXT_BILL' },
      pick([
        { id: 'rc', type: 'RATE', effectiveDate: plus(d[2], between(10, 20)), annualRatePct: between(4, 15), payment: 'RECALCULATE' },
        { id: 'tc', type: 'TERM', effectiveDate: plus(d[2], between(10, 20)), addPayments: between(1, 4), payment: 'RECALCULATE' },
      ]),
    ],
  }),
  'due date moved for later bill': d => change('DUE_DATE', plus(d[2], 1), { dueDate: d[4], newDueDate: plus(d[4], 12) }),
  'planned payment and rate overrides': (d, p) => ({
    paymentOverrides: [{ period: 2, paymentCents: Math.round(p * 0.9), plannedAtOrigination: true }],
    rateOverrides: [{ effectiveDate: plus(d[2], 10), annualRatePct: between(6, 16), plannedAtOrigination: true }],
  }),
  'weekly MOB multi-bill window': (_d, _p, model) => (model === 'MONTHLY_ON_BALANCE' ? {
    paymentFrequency: 'WEEKLY',
    termMonths: 26,
    contractPaymentCents: 39_671,
    earlyPaymentWindowDays: 14,
  } : {}),
  'weekly or bi-weekly 30/360 (#237)': (_d, _p, model) => (model === 'MONTHLY_ON_BALANCE' ? {
    paymentFrequency: pick(['WEEKLY', 'BI_WEEKLY']),
    convention: pick(['THIRTY_360', 'THIRTY_360_US']),
    omitContractPayment: true,
  } : {}),
  '90% rule consecutive payments (#236)': () => ({
    delinquencyThresholdPctBps: 9000,
    lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 }, applyToLoan: true },
  }),
  'extra payment then modify or forgive': d => ({
    deposits: [{ id: 'ep', effectiveDate: plus(d[1], between(5, 18)), amountCents: 50000 }],
    changes: [pick([
      { id: 'md', type: 'MODIFY', effectiveDate: plus(d[2], between(10, 20)), firstDueDate: d[4], payments: 9 },
      { id: 'fg', type: 'FORGIVE', effectiveDate: plus(d[2], between(10, 20)), principalCents: 100000 },
    ])],
  }),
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
  const { deposits = [], omitContractPayment = false, ...more } = EVENTS[event](due, payment, billingModel);
  return { loan: { ...plain, ...(!more.interestOnlyPeriods && !omitContractPayment && { contractPaymentCents: payment }), ...more }, due, extra: deposits };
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
    const wholeRep = seen(whole, handOver);
    const opening = wholeRep.closingSnapshot;
    const after = Object.fromEntries(['deposits', 'changes', 'interestAdjustments', 'balanceModifications', 'fees', 'rateOverrides'].filter(k => whole[k]).map(k => [k, whole[k].filter(e => e.effectiveDate > handOver)]));
    // The snapshot carries what is left of the interest-only months, and the payment as it is now.
    const { interestOnlyPeriods, ...rest } = whole, second = { ...rest, ...after, startDate: handOver, opening };
    if (whole.perTermFees) {
      const keptBills = wholeRep.bills.filter(b => b.dueDate > handOver || b.remainingDueCents > 0);
      second.perTermFees = keptBills
        .flatMap((b, i) => whole.perTermFees.filter(f => f.period === b.billNo).map(f => ({ ...f, period: i + 1 })))
        .filter(f => f.feeCents > 0);
    }
    if (whole.paymentOverrides) {
      const keptBills = wholeRep.bills.filter(b => b.dueDate > handOver || b.remainingDueCents > 0);
      second.paymentOverrides = keptBills
        .flatMap((b, i) => whole.paymentOverrides.filter(p => p.period === b.billNo).map(p => ({ ...p, period: i + 1 })));
    }
    if (whole.contractPaymentCents) second.contractPaymentCents = opening.regularPaymentCents;
    const switched = (whole.changes ?? []).find(c => c.type === 'FREQUENCY' && c.effectiveDate <= handOver);
    if (switched) second.paymentFrequency = switched.paymentFrequency;
    return differs(facts(seen(second, day), day), facts(seen(whole, day), day), ['payoff', 'principal', 'pastDue', 'daysLate', 'nextBill', 'lastPayment']).map(t => `${t} (handed over ${handOver}, seen ${day})`);
  },
  'A second payment that goes back in full leaves nothing behind': x => {
    // MONTHLY counts a month as one twelfth, and splits whole periods by day share (#211, #237).
    if (x.loan.billingModel === 'MONTHLY_ON_BALANCE' && x.loan.changes?.[0]?.type === 'DUE_DATE') return [];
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
    if (x.loan.changes?.[0]?.unpaidInterest === 'FORGIVE' || x.loan.changes?.[0]?.forgiveRemaining) return []; // here balance/interest is forgiven
    const from = plus(x.due[between(1, 3)], between(-5, 5)), deposits = payAsAsked(x, from).deposits, wrong = [];
    // Money that is added or taken off on a day by the event itself.
    const booked = (day, rep) => [...(x.loan.interestAdjustments ?? []), ...(x.loan.balanceModifications ?? []), ...(x.loan.fees ?? [])].filter(e => e.effectiveDate === day).reduce((s, e) => s + e.amountCents, 0)
      + (rep?.bills ?? []).filter(b => b.dueDate === day).reduce((s, b) => s + Math.max(0, b.scheduledFeesCents - b.paidFeesCents), 0)
      + (x.loan.lateFeeRule?.applyToLoan ? (rep?.lateFees ?? []).filter(f => f.feeDate === day).reduce((s, f) => s + f.chargedFeeCents, 0) : 0)
      - (x.loan.changes ?? []).filter(c => c.type === 'FORGIVE' && c.effectiveDate === day).reduce((s, c) => s + c.principalCents, 0) - x.extra.filter(p => p.effectiveDate === day).reduce((s, p) => s + p.amountCents, 0);
    const waivedAgreed = day => (x.loan.changes ?? []).some(c => c.type === 'SKIP' && c.interest === 'WAIVED' && c.effectiveDate === day);
    const monthly = x.loan.billingModel === 'MONTHLY_ON_BALANCE', rate = Math.max(x.loan.annualRatePct, ...(x.loan.changes ?? []).map(c => c.annualRatePct ?? 0), ...(x.loan.rateOverrides ?? []).map(r => r.annualRatePct ?? (r.annualRateBps != null ? r.annualRateBps / 100 : 0)));
    let beforeRep = seen({ ...x.loan, deposits: byDay([...deposits, ...x.extra.filter(p => !deposits.includes(p))].filter(p => p.effectiveDate <= from)) }, from);
    let before = beforeRep.summary;
    for (let k = 1; k <= 45; k++) {
      const day = plus(from, k), nowRep = seen({ ...x.loan, deposits: byDay([...deposits, ...x.extra.filter(p => !deposits.includes(p))].filter(p => p.effectiveDate <= day)) }, day), now = nowRep.summary;
      const nextOpen = x.loan.billingModel === 'AMORTIZED'
        ? (beforeRep.bills.find(b => b.dueDate >= day)?.openingBalanceCents ?? 0)
        : 0;
      const bookedToday = booked(day, nowRep);
      const dayOfInterest = Math.max(before.remainingPrincipalCents, nextOpen) * rate / 100 / 360, up = now.payoffQuoteCents - before.payoffQuoteCents - bookedToday;
      // 30/360 counts February 28 to March 1 as three days. MONTHLY counts days up to the due date and then one twelfth of a year, up to 3.4 days more or 0.6 days less.
      const least = waivedAgreed(day) ? -Infinity : (monthly ? -Math.ceil(dayOfInterest) - 2 : -2), most = Math.ceil(dayOfInterest * (monthly ? 5 : 3)) + 2;
      if ((up < least || up > most) && !(monthly && bookedToday)) wrong.push(`payoff ${usd(before.payoffQuoteCents)} on ${plus(day, -1)} and ${usd(now.payoffQuoteCents)} on ${day}`);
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
  'A bill that is paid on its due date takes the interest it showed': x => {
    const chs = x.loan.changes ?? [];
    if (
      (x.loan.interestAdjustments ?? []).length > 0
      || (x.loan.balanceModifications ?? []).length > 0
      || (x.loan.fees ?? []).length > 0
      || (x.extra ?? []).length > 0
      || x.loan.regularPaymentsCountFrom === 'DUE_DATE'
      || chs.some(c => ['SKIP', 'FORGIVE', 'SET_ASIDE', 'ADD_TO_PRINCIPAL', 'DUE_DATE'].includes(c.type))
    ) return [];
    const lastEv = chs.reduce((m, c) => (c.effectiveDate > m ? c.effectiveDate : m), x.loan.startDate);
    const startDay = plus(lastEv, 1);
    const deposits = payAsAsked(x, startDay).deposits;
    const loan = { ...x.loan, deposits: [...deposits] };
    const shown = seen(loan, startDay).bills.filter(b => b.dueDate > startDay).slice(0, 6);
    const wrong = [];
    for (const b of shown) {
      const before = seen(loan, b.dueDate);
      const dueBill = before.bills.find(bb => bb.dueDate === b.dueDate);
      if (!dueBill || dueBill.remainingDueCents <= 0) continue;
      loan.deposits.push({ id: `S${b.billNo}`, effectiveDate: b.dueDate, amountCents: dueBill.remainingDueCents });
      const took = seen(loan, b.dueDate).summary.totalPaidInterestCents - before.summary.totalPaidInterestCents;
      if (Math.abs(took - b.scheduledInterestCents) > 2) {
        wrong.push(`bill ${b.dueDate} showed ${usd(b.scheduledInterestCents)} but took ${usd(took)}`);
      }
    }
    return wrong.slice(0, 2);
  },
  'If every bill is paid on its due date, AMORTIZED and DAILY_SIMPLE_INTEREST cost the same': x => {
    if (x.loan.billingModel !== 'AMORTIZED') return [];
    const chs = x.loan.changes ?? [];
    if (
      (x.loan.interestAdjustments ?? []).length > 0
      || (x.loan.balanceModifications ?? []).length > 0
      || (x.loan.fees ?? []).length > 0
      || (x.extra ?? []).length > 0
      || x.loan.interestOnlyPeriods > 0
      || chs.some(c => ['SKIP', 'DUE_DATE', 'PAYMENT', 'TERM', 'SET_ASIDE', 'ADD_TO_PRINCIPAL'].includes(c.type) || c.forgiveRemaining)
    ) return [];
    const total = billingModel => {
      const loan = { ...x.loan, billingModel, deposits: [] };
      for (let day = loan.startDate, k = 0; k < 60; k++) {
        const next = seen(loan, day).bills.find(b => b.dueDate > day && b.remainingDueCents > 0);
        if (!next) break;
        day = next.dueDate;
        const asks = seen(loan, day).bills.find(b => b.dueDate === day)?.remainingDueCents ?? 0;
        if (asks > 0) loan.deposits.push({ id: `Q${k}`, effectiveDate: day, amountCents: asks });
      }
      return loan.deposits.reduce((s, d) => s + d.amountCents, 0);
    };
    const amortTotal = total('AMORTIZED');
    const dsiTotal = total('DAILY_SIMPLE_INTEREST');
    return Math.abs(amortTotal - dsiTotal) > 5
      ? [`AMORTIZED ${usd(amortTotal)} vs DAILY_SIMPLE_INTEREST ${usd(dsiTotal)}`]
      : [];
  },
  'On the day a payment goes back, the payoff rises by what goes back': x => {
    if (x.loan.billingModel === 'AMORTIZED') return [];
    if ((x.loan.fees ?? []).length > 0 || x.loan.earlyInstallments === 'ON_DUE_DATE') return [];
    const chs = x.loan.changes ?? [];
    if (chs.some(c => c.forgiveRemaining || c.type === 'CANCEL')) return [];
    if (
      x.loan.billingModel === 'MONTHLY_ON_BALANCE'
      && chs.some(c => c.type === 'DUE_DATE' || (c.type === 'MODIFY' && x.loan.convention !== 'THIRTY_360'))
    ) return [];
    const law9Loan = x.loan.billingModel === 'MONTHLY_ON_BALANCE' ? { ...x.loan, earlyPaymentWindowDays: 0 } : x.loan;
    const paidOn = x.due[between(1, 3)], backOn = plus(paidOn, between(1, 65));
    if (x.loan.billingModel === 'MONTHLY_ON_BALANCE' && x.loan.interestAdjustmentCreditToPrincipal && (x.loan.interestAdjustments ?? []).some(a => a.effectiveDate === backOn)) return [];
    const without = payAsAsked({ ...x, loan: law9Loan }, backOn).deposits, bill = without.find(p => p.effectiveDate === paidOn && p.id[0] === 'P');
    if (!bill) return [];
    const backAmt = rnd(2) === 0 ? bill.amountCents : Math.max(100, Math.round(bill.amountCents * 0.4));
    const twice = { ...bill, id: 'again' }, back = [{ id: 'R', effectiveDate: backOn, amountCents: backAmt }];
    const withIt = byDay([...without, twice]);
    const withBack = byDay([...without, { ...twice, refunds: back }]);
    const kept = seen({ ...law9Loan, deposits: withIt }, backOn);
    const given = seen({ ...law9Loan, deposits: withBack }, backOn);
    if (kept.highlights.isPaidInFull || kept.summary.unallocatedOverpaymentCents > 0 || given.summary.unallocatedOverpaymentCents > 0) return [];
    const skipDropped = r => r.warnings.some(w => w.code === 'SKIP_ALREADY_PAID');
    if (skipDropped(kept) !== skipDropped(given)) return [];
    const jump = given.summary.payoffQuoteCents - kept.summary.payoffQuoteCents;
    const forgivenDelta = given.summary.totalForgivenCents - kept.summary.totalForgivenCents;
    if (forgivenDelta !== 0) {
      // Issue #275: Under ADR 0011 + ADR 0002, a same-day MODIFY with unpaidInterest='FORGIVE'
      // forgives interest reinstated by the same-day refund.
      const hasSameDayModifyForgive = chs.some(
        c => c.type === 'MODIFY' && c.effectiveDate === backOn && c.unpaidInterest === 'FORGIVE'
      );
      if (!hasSameDayModifyForgive) {
        return [`${usd(backAmt)} back on ${backOn}: forgiveness changed by ${usd(forgivenDelta)} without same-day MODIFY FORGIVE`];
      }
      if (forgivenDelta < 0 || Math.abs(jump + forgivenDelta - backAmt) > 2) {
        return [`${usd(backAmt)} back on ${backOn}: payoff ${usd(kept.summary.payoffQuoteCents)} -> ${usd(given.summary.payoffQuoteCents)} (jump ${usd(jump)} + forgivenDelta ${usd(forgivenDelta)} = ${usd(jump + forgivenDelta)})`];
      }
      return [];
    }
    return Math.abs(jump - backAmt) > 2
      ? [`${usd(backAmt)} back on ${backOn}: payoff ${usd(kept.summary.payoffQuoteCents)} -> ${usd(given.summary.payoffQuoteCents)} (jump ${usd(jump)})`]
      : [];
  },
  'A change dated today never alters bills that were due and paid before it': x => {
    const chs = x.loan.changes ?? [];
    if (chs.length === 0) return [];
    const firstEff = chs.reduce((m, c) => (c.effectiveDate < m ? c.effectiveDate : m), chs[0].effectiveDate);
    if (firstEff <= x.due[0]) return [];
    const base = { ...x.loan };
    delete base.changes;
    const paidDeps = payAsAsked({ ...x, loan: base }, firstEff).deposits.filter(d => d.effectiveDate < firstEff);
    const beforeRep = seen({ ...base, deposits: paidDeps }, firstEff);
    const afterRep = seen({ ...x.loan, deposits: paidDeps }, firstEff);
    const wrong = [];
    for (const b of beforeRep.bills.filter(b => b.dueDate < firstEff)) {
      const a = afterRep.bills.find(r => r.billNo === b.billNo);
      if (!a || a.dueDate !== b.dueDate || a.scheduledInterestCents !== b.scheduledInterestCents || a.scheduledPrincipalCents !== b.scheduledPrincipalCents || a.totalDueCents !== b.totalDueCents) {
        wrong.push(`bill ${b.dueDate}: ${usd(b.scheduledInterestCents)}/${usd(b.scheduledPrincipalCents)} -> ${a ? `${usd(a.scheduledInterestCents)}/${usd(a.scheduledPrincipalCents)}` : 'missing'} (change eff ${firstEff})`);
      }
    }
    return wrong.slice(0, 2);
  },
  'Explicit waterfallScope PER_BILL fails closed on DSI and MOB': x => {
    if (x.loan.billingModel === 'AMORTIZED') return [];
    try {
      tp.evaluateServicingLoan({ ...x.loan, waterfallScope: 'PER_BILL' });
      return [`${x.loan.billingModel} accepted explicit PER_BILL`];
    } catch {
      return [];
    }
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
test('Moving a due date one day later around a month end never lowers that bill\'s interest', () => {
  const ALL_CONVENTIONS = ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_365', 'ACTUAL_360', 'ACTUAL_ACTUAL', 'ACTUAL_ACTUAL_ICMA', 'THIRTY_ACTUAL'];
  const WINDOWS = [
    { startYear: 2026, firstYear: 2027, month: '02', dates: ['2027-02-27', '2027-02-28', '2027-03-01'], allowDueDay31: true },
    { startYear: 2027, firstYear: 2028, month: '02', dates: ['2028-02-28', '2028-02-29', '2028-03-01'], allowDueDay31: true },
    { startYear: 2026, firstYear: 2027, month: '03', dates: ['2027-03-30', '2027-03-31', '2027-04-01'], allowDueDay31: false },
    { startYear: 2026, firstYear: 2027, month: '04', dates: ['2027-04-29', '2027-04-30', '2027-05-01'], allowDueDay31: false },
  ];
  const lastDay = (y, m) => new Date(Date.UTC(y, m, 0)).getUTCDate();
  const clampYmd = (y, m, d) => `${y}-${String(m).padStart(2, '0')}-${String(Math.min(d, lastDay(y, m))).padStart(2, '0')}`;
  const isFebEnd = (iso) => {
    const [y, m, d] = iso.split('-').map(Number);
    return m === 2 && d === lastDay(y, 2);
  };
  const wrong = [];
  for (const billingModel of MODELS) for (const convention of ALL_CONVENTIONS) for (const win of WINDOWS) {
    for (const dueDay of [1, 7, 15, 20, 28, 29, 30, 31]) {
      const mNum = Number(win.month);
      const isLateDueDay = dueDay >= 28;
      // For due days 28..=31, move the prior month's bill across the month-end window.
      const targetM = isLateDueDay ? mNum - 1 : mNum;
      const startDate = targetM === 1 ? clampYmd(win.startYear, 11, dueDay) : clampYmd(win.startYear, 12, dueDay);
      const firstDueDate = targetM === 1 ? clampYmd(win.startYear, 12, dueDay) : clampYmd(win.firstYear, 1, dueDay);
      const targetDueDate = clampYmd(win.firstYear, targetM, dueDay);
      const effDate = firstDueDate;
      const extraDueDays = win.allowDueDay31 && dueDay < 28 ? [undefined, 31] : [undefined];
      for (const chDueDay of extraDueDays) {
        let prev = -1;
        let prevDate = '';
        for (const newDueDate of win.dates) {
          if (newDueDate <= effDate || newDueDate <= targetDueDate) continue;
          const effChDueDay = chDueDay === 31 && isFebEnd(newDueDate) ? 31 : undefined;
          const loan = {
            id: 'ME', name: 'ME', startDate, firstDueDate, snapshotDate: newDueDate,
            principalCents: 1000000, annualRatePct: 12, termMonths: 24, interestOnlyPeriods: 23,
            billingModel, convention, roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
            ...(billingModel === 'MONTHLY_ON_BALANCE' && { partialMonths: 'BY_DAYS' }),
            changes: [{ type: 'DUE_DATE', id: 'c', effectiveDate: effDate, dueDate: targetDueDate, newDueDate, ...(effChDueDay ? { dueDay: effChDueDay } : {}) }],
          };
          const rep = tp.evaluateServicingLoan(loan);
          const bill = rep.bills.find(b => b.dueDate === newDueDate);
          if (!bill) { wrong.push(`${billingModel} ${convention} d=${dueDay} chDueDay=${effChDueDay} -> ${newDueDate}: bill missing`); continue; }
          const cost = bill.scheduledInterestCents;
          if (prev >= 0 && cost < prev) {
            wrong.push(`${billingModel} ${convention} d=${dueDay} chDueDay=${effChDueDay}: ${prevDate} ${usd(prev)} > ${newDueDate} ${usd(cost)}`);
          }
          const cert = tp.certifyServicingLoan(loan);
          if (cert.status !== 'CERTIFIED') {
            wrong.push(`${billingModel} ${convention} d=${dueDay} chDueDay=${effChDueDay} -> ${newDueDate}: cert ${cert.invariants.filter(i => !i.passed).map(i => i.id).join(',')}`);
          }
          prev = cost;
          prevDate = newDueDate;
        }
      }
    }
  }
  assert.deepEqual(wrong, []);
});

test('Under the 90% rule, two consecutive 90% payments stay current with zero late fee (#236)', () => {
  const wrong = [];
  for (const billingModel of MODELS) {
    const base = {
      id: 'L90', name: 'L90', startDate: '2027-01-01', firstDueDate: '2027-02-01',
      principalCents: 100000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
      delinquencyThresholdPctBps: 9000,
      lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 }, applyToLoan: true },
    };
    const b1 = seen({ ...base, snapshotDate: '2027-02-01', deposits: [] }, '2027-02-01').bills[0].totalDueCents;
    const p1 = Math.ceil(b1 * 0.9);
    const r1 = seen({ ...base, deposits: [{ id: 'd1', effectiveDate: '2027-02-01', amountCents: p1 }] }, '2027-03-01');
    const b2 = r1.bills[1].totalDueCents;
    const p2 = Math.ceil(b2 * 0.9);
    const r2 = seen({
      ...base,
      deposits: [
        { id: 'd1', effectiveDate: '2027-02-01', amountCents: p1 },
        { id: 'd2', effectiveDate: '2027-03-01', amountCents: p2 },
      ],
    }, '2027-03-20');
    if (r2.highlights.daysPastDue !== 0 || r2.summary.totalPastDueCents !== 0 || r2.lateFees.length !== 0) {
      wrong.push(`${billingModel}: dpd=${r2.highlights.daysPastDue}, pd=${r2.summary.totalPastDueCents}, fees=${r2.lateFees.length}`);
    }
    const cert = tp.certifyServicingLoan({
      ...base,
      snapshotDate: '2027-03-20',
      deposits: [
        { id: 'd1', effectiveDate: '2027-02-01', amountCents: p1 },
        { id: 'd2', effectiveDate: '2027-03-01', amountCents: p2 },
      ],
    });
    if (cert.status !== 'CERTIFIED') {
      wrong.push(`${billingModel}: cert failed ${cert.invariants.filter(i => !i.passed).map(i => i.id).join(',')}`);
    }
  }
  assert.deepEqual(wrong, []);
});

test('calculateDatedApr matches explicit MONTHLY across every start day of 2027 for 2 and 3 payments (#235)', () => {
  const addMonthsClamped = (iso, delta) => {
    const [y, m, d] = iso.split('-').map(Number);
    const total = y * 12 + (m - 1) + delta;
    const ny = Math.floor(total / 12);
    const nm = (total % 12) + 1;
    const maxD = new Date(Date.UTC(ny, nm, 0)).getUTCDate();
    return `${ny}-${String(nm).padStart(2, '0')}-${String(Math.min(d, maxD)).padStart(2, '0')}`;
  };
  const wrong = [];
  for (let day = 0; day < 365; day++) {
    const adv = plus('2027-01-01', day);
    for (const count of [2, 3]) {
      const payments = Array.from({ length: count }, (_, i) => ({
        date: addMonthsClamped(adv, i + 1),
        amountCents: Math.round(104000 / count),
      }));
      const inferred = tp.calculateDatedApr({ advances: [{ date: adv, amountCents: 100000 }], payments });
      const explicit = tp.calculateDatedApr({ advances: [{ date: adv, amountCents: 100000 }], payments, unitPeriod: 'MONTHLY' });
      if (inferred.periodsPerYear !== 12 || inferred.annualPercentageRatePct !== explicit.annualPercentageRatePct) {
        wrong.push(`${adv} (${count} pmts): inferred ppy=${inferred.periodsPerYear} apr=${inferred.annualPercentageRatePct} vs explicit apr=${explicit.annualPercentageRatePct}`);
      }
    }
  }
  assert.deepEqual(wrong, []);
});

test('After maturity with nothing paid, days past due rise by 1/day (or stay 0 within tolerance) and maturedBalanceCents tracks payoff (#240, #241)', () => {
  const wrong = [];
  const tols = [
    { label: 'none', opts: {} },
    { label: '$5', opts: { delinquencyThresholdCents: 500 } },
    { label: '80%', opts: { delinquencyThresholdPctBps: 8000 } },
    { label: '90%', opts: { delinquencyThresholdPctBps: 9000 } },
    { label: '95%', opts: { delinquencyThresholdPctBps: 9500 } },
  ];
  for (const billingModel of MODELS) {
    for (const tol of tols) {
      const base = {
        id: 'PM', name: 'PM', startDate: '2027-01-01', firstDueDate: '2027-02-01',
        principalCents: 100000, annualRatePct: 12, termMonths: 12, billingModel,
        convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
        ...tol.opts,
      };
      const sched = seen({ ...base, snapshotDate: '2027-02-01', deposits: [] }, '2027-02-01');
      const pmt = sched.summary.regularPaymentCents;
      const frac = tol.opts.delinquencyThresholdPctBps ? tol.opts.delinquencyThresholdPctBps / 10000 : 1;
      const deposits = sched.bills.map((b, i) => ({
        id: `d${String(i).padStart(2, '0')}`,
        effectiveDate: b.dueDate,
        amountCents: tol.label === '$5' ? (i < 11 ? pmt : Math.max(0, b.totalDueCents - 490)) : Math.ceil(b.totalDueCents * frac),
      }));
      const lastDue = sched.bills[sched.bills.length - 1].dueDate; // 2028-01-01
      let prevDpd = null;
      for (let off = -40; off <= 100; off++) {
        const snap = plus(lastDue, off);
        const rep = seen({ ...base, deposits: deposits.filter(d => d.effectiveDate <= snap) }, snap);
        const dpd = rep.highlights.daysPastDue;
        const wantMat = (!rep.highlights.isPaidInFull && !rep.highlights.isCanceled && rep.summary.payoffQuoteCents > 0 && lastDue < snap)
          ? rep.summary.payoffQuoteCents
          : 0;
        if (rep.highlights.maturedBalanceCents !== wantMat) {
          wrong.push(`${billingModel} ${tol.label} ${snap}: maturedBalanceCents=${rep.highlights.maturedBalanceCents} != ${wantMat}`);
          break;
        }
        if (off > 0 && prevDpd !== null) {
          if (!(dpd === prevDpd + 1 || (dpd === 0 && prevDpd === 0))) {
            wrong.push(`${billingModel} ${tol.label} ${snap}: dpd jumped ${prevDpd} -> ${dpd}`);
            break;
          }
        }
        prevDpd = dpd;
      }
      const after = seen({ ...base, deposits }, plus(lastDue, 31));
      const lastBill = after.bills[after.bills.length - 1];
      const tolLimit = tol.opts.delinquencyThresholdPctBps
        ? Math.floor(lastBill.totalDueCents * (10000 - tol.opts.delinquencyThresholdPctBps) / 10000)
        : (tol.opts.delinquencyThresholdCents ?? 0);
      if (after.summary.remainingPrincipalCents > tolLimit && after.highlights.daysPastDue === 0) {
        wrong.push(`${billingModel} ${tol.label}: owed ${after.summary.remainingPrincipalCents} > tol ${tolLimit} after maturity yet dpd=0`);
      }
    }
  }
  // #243, #244, #245, #246: early-ending schedule maturityDate, zero-tolerance past-due & post-maturity refund-above-extra.
  for (const billingModel of MODELS) {
    const base = {
      id: 'EE', name: 'EE', startDate: '2027-01-01', firstDueDate: '2027-02-01',
      principalCents: 100000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
      paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13000 })),
    };
    const paid8 = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01']
      .map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 13000 }));
    const r = seen({ ...base, deposits: paid8 }, '2028-01-15');
    if (r.summary.maturityDate !== '2028-01-01') {
      wrong.push(`${billingModel} early-ending: maturityDate=${r.summary.maturityDate} != 2028-01-01`);
    }
    const last = r.bills[r.bills.length - 1];
    if (last.remainingDueCents > 0 && (last.daysPastDue !== 14 || r.summary.totalPastDueCents !== r.summary.payoffQuoteCents)) {
      wrong.push(`${billingModel} early-ending #246: last dpd=${last.daysPastDue}, pd=${r.summary.totalPastDueCents}, po=${r.summary.payoffQuoteCents}`);
    }
    const cert = tp.certifyServicingLoan({ ...base, snapshotDate: '2028-01-15', deposits: paid8 });
    if (cert.status !== 'CERTIFIED' || cert.closureChecked !== true) {
      wrong.push(`${billingModel} early-ending: cert=${cert.status}, closureChecked=${cert.closureChecked}`);
    }
    // #244: post-maturity refund 20¢ above extra keeps bills exact and advances DPD by 1/day from refund date.
    const po = seen({ ...base, deposits: paid8 }, '2028-02-15');
    const payAmt = po.summary.payoffQuoteCents + 10000;
    const paidOff = [...paid8, { id: 'PAY', effectiveDate: '2028-02-15', amountCents: payAmt,
      refunds: [{ id: 'RF', effectiveDate: '2028-03-16', amountCents: 10020 }] }];
    const refRep = seen({ ...base, deposits: paidOff }, '2028-06-30');
    if (refRep.bills.some(b => b.totalDueCents - b.totalPaidCents !== b.remainingDueCents)) {
      wrong.push(`${billingModel} #244 refund: bill arithmetic mismatch`);
    }
    if (refRep.highlights.daysPastDue !== 106) {
      wrong.push(`${billingModel} #244 refund: expected dpd=106, got ${refRep.highlights.daysPastDue}`);
    }
  }
  assert.deepEqual(wrong, []);
});

test('$1.00-inside-payment and same-day split match on DSI, AMORTIZED, and MOB BY_DAYS (#241/#243)', () => {
  const wrong = [];
  const configs = [
    { billingModel: 'DAILY_SIMPLE_INTEREST', extra: {} },
    { billingModel: 'AMORTIZED', extra: {} },
    { billingModel: 'MONTHLY_ON_BALANCE', extra: { partialMonths: 'BY_DAYS' } },
  ];
  for (const cfg of configs) {
    const base = {
      id: 'SP', name: 'SP', startDate: '2027-01-01', firstDueDate: '2027-02-01',
      principalCents: 100000, annualRatePct: 12, termMonths: 12, billingModel: cfg.billingModel,
      convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
      ...cfg.extra,
    };
    const one = seen({ ...base, deposits: [{ id: 'A', effectiveDate: '2027-02-01', amountCents: 20000 }] }, '2027-03-01');
    const two = seen({ ...base, deposits: [
      { id: 'A', effectiveDate: '2027-02-01', amountCents: 100 },
      { id: 'B', effectiveDate: '2027-02-01', amountCents: 19900 },
    ] }, '2027-03-01');
    if (one.summary.payoffQuoteCents !== two.summary.payoffQuoteCents) {
      wrong.push(`${cfg.billingModel}: 1-pay po=${one.summary.payoffQuoteCents} != split po=${two.summary.payoffQuoteCents}`);
    }
    const less = seen({ ...base, deposits: [{ id: 'A', effectiveDate: '2027-02-01', amountCents: 19900 }] }, '2027-03-01');
    if (one.summary.payoffQuoteCents >= less.summary.payoffQuoteCents) {
      wrong.push(`${cfg.billingModel}: $1.00 more raised payoff (${one.summary.payoffQuoteCents} >= ${less.summary.payoffQuoteCents})`);
    }
  }
  assert.deepEqual(wrong, []);
});

test('Zero-tolerance early-ending schedule keeps past-due bill delinquent with late fee (#246)', () => {
  const wrong = [];
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const base = {
      id: 'Z246', name: 'Z246', startDate: '2027-01-01', firstDueDate: '2027-02-01',
      principalCents: 100000, annualRatePct: 12, termMonths: 12, billingModel,
      convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
      paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13000 })),
      lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 } },
      deposits: ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01']
        .map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 13000 })),
    };
    const rep = seen(base, '2028-01-15');
    const last = rep.bills[rep.bills.length - 1];
    const fee = rep.lateFees.find(f => f.dueDate === '2028-01-01');
    if (last.status !== 'PAST_DUE' || last.daysPastDue !== 14 || rep.summary.totalPastDueCents !== rep.summary.payoffQuoteCents || fee?.expectedFeeCents !== 1500) {
      wrong.push(`${billingModel}: status=${last.status}, dpd=${last.daysPastDue}, pd=${rep.summary.totalPastDueCents}, po=${rep.summary.payoffQuoteCents}, fee=${fee?.expectedFeeCents}`);
    }
  }
  assert.deepEqual(wrong, []);
});

test('Semi-monthly ICMA MONTHLY_ON_BALANCE BY_DAYS obeys Law 4 ($1 payment lowers payoff, #262)', () => {
  const base = {
    id: 'SM262', name: 'SM262', principalCents: 1000000, annualRatePct: 12, startDate: '2025-05-23',
    snapshotDate: '2025-06-08', termMonths: 12, convention: 'ACTUAL_ACTUAL_ICMA',
    roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', paymentFrequency: 'SEMI_MONTHLY',
    dueDays: [8, 23], billingModel: 'MONTHLY_ON_BALANCE', earlyPaymentWindowDays: 0, partialMonths: 'BY_DAYS',
  };
  const noPay = tp.evaluateServicingLoan({ ...base, deposits: [] }).summary.payoffQuoteCents;
  const wrong = [];
  for (let d = 1; d <= 15; d++) {
    const effectiveDate = 23 + d <= 31
      ? `2025-05-${String(23 + d).padStart(2, '0')}`
      : `2025-06-${String(23 + d - 31).padStart(2, '0')}`;
    const paid = tp.evaluateServicingLoan({ ...base, deposits: [{ id: 'p', effectiveDate, amountCents: 100 }] }).summary.payoffQuoteCents;
    if (paid >= noPay) wrong.push(`${effectiveDate}: paid=${paid} >= noPay=${noPay}`);
  }
  assert.deepEqual(wrong, []);
});

test('Issue #275: same-day MODIFY FORGIVE + refund conserves payoff + forgiveness; controls jump strictly by refund', () => {
  const back = '2026-02-04';
  const cases = [
    [1200, back, 'FORGIVE', [100000, 100], [100000, 1100]],
    [1200, back, 'KEEP', null, null],
    [1200, '2026-02-03', 'FORGIVE', null, null],
    [1200, '2026-02-05', 'FORGIVE', null, null],
    [0, back, 'FORGIVE', null, null],
  ];
  for (const [rate, date, unpaidInterest, expKept, expGiven] of cases) {
    const [kept, given] = [false, true].map(returned => {
      const x = {
        id: 'A', name: 'A', startDate: '2026-01-01', snapshotDate: back,
        principalCents: 100000, annualRateBps: rate, termMonths: 12,
        billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'THIRTY_360',
        roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
        deposits: [{
          id: 'p', effectiveDate: '2026-02-01', amountCents: 1000,
          refunds: returned ? [{ id: 'r', effectiveDate: back, amountCents: 1000, mode: 'CASH_REFUND' }] : [],
        }],
        changes: [{ type: 'MODIFY', id: 'm', effectiveDate: date, firstDueDate: '2026-03-01', payments: 11, unpaidInterest }],
      };
      const s = tp.evaluateServicingLoan(x).summary;
      return [s.payoffQuoteCents, s.totalForgivenCents];
    });
    const jump = given[0] - kept[0];
    const forgivenDelta = given[1] - kept[1];
    if (expKept && expGiven) {
      assert.deepEqual(kept, expKept);
      assert.deepEqual(given, expGiven);
      assert.equal(jump + forgivenDelta, 1000);
    } else {
      assert.equal(forgivenDelta, 0, `${rate}/${date}/${unpaidInterest}: unexpected forgivenDelta=${forgivenDelta}`);
      assert.equal(jump, 1000, `${rate}/${date}/${unpaidInterest}: unexpected jump=${jump}`);
    }
  }
});
