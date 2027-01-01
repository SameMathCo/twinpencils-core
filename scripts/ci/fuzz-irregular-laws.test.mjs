// Irregular-payer metamorphic fuzz suite: missed, partial, late, paid-ahead, refunded,
// custom-waterfall, post-maturity, and hand-over loans across all three billing models.
//
// Run:
//   SEED=20261229 N=40 TWINPENCILS_PKG=./dist/unpacked/npm-core/index.mjs node --test scripts/ci/fuzz-irregular-laws.test.mjs
//   LAW=I1 SEED=20261229 N=60 ...     run only one law family (I1..I12)
//   OLD=/path/to/prev/index.mjs ...   also compare every generated loan against the previous release
import test from 'node:test';
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

const pkgSpec = process.env.TWINPENCILS_PKG
  ? pathToFileURL(process.env.TWINPENCILS_PKG).href
  : '@samemathco/twinpencils-core';
const tp = await import(pkgSpec);
await tp.init();

const old = process.env.OLD ? await import(pathToFileURL(process.env.OLD).href) : null;
await old?.init();

const SEED = Number(process.env.SEED ?? new Date().toISOString().slice(0, 10).replaceAll('-', ''));
const N = Number(process.env.N ?? 40);
const ONLY_LAW = process.env.LAW ? process.env.LAW.toUpperCase() : null;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const CONVENTIONS = ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_365', 'ACTUAL_360', 'ACTUAL_ACTUAL_ICMA'];
const ROUNDING_RULES = ['PER_PAYMENT', 'WITHIN_BILLING_PERIOD', 'KEEP_FRACTION'];
const PARTIAL_MODES = ['WHOLE', 'BY_DAYS'];
const DATED = ['deposits', 'changes', 'fees', 'balanceModifications', 'interestAdjustments'];

// Deterministic PRNG (FNV-1a seed + mulberry32).
let rngState = 1;
const reseed = (label) => {
  rngState = 2166136261;
  for (const ch of `${SEED} ${label}`) rngState = Math.imul(rngState ^ ch.charCodeAt(0), 16777619) >>> 0;
};
const rnd = (n) => {
  rngState = (rngState + 0x6d2b79f5) >>> 0;
  let t = rngState;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) % n;
};
const between = (a, b) => a + rnd(b - a + 1);
const pick = (arr) => arr[rnd(arr.length)];
const plusDays = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const plusMonths = (day, months, days = 0) => {
  const [y, m, d] = day.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1 + months, d + days)).toISOString().slice(0, 10);
};
const usd = (c) => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);

const oldDiffs = [];
function compareOld(law, label, loan) {
  if (!old) return;
  try {
    const a = tp.evaluateServicingLoan(loan);
    const b = old.evaluateServicingLoan(loan);
    const fields = [
      ['payoff', a.summary.payoffQuoteCents, b.summary.payoffQuoteCents],
      ['pastDue', a.summary.totalPastDueCents, b.summary.totalPastDueCents],
      ['dpd', a.highlights.daysPastDue, b.highlights.daysPastDue],
      ['unpaidFees', a.closingSnapshot.unpaidFeesCents, b.closingSnapshot.unpaidFeesCents],
      ['laterBills', a.bills.filter((x) => x.dueDate > loan.snapshotDate).map((x) => x.totalDueCents).join(','),
        b.bills.filter((x) => x.dueDate > loan.snapshotDate).map((x) => x.totalDueCents).join(',')],
    ];
    const diffs = fields.filter(([, x, y]) => x !== y);
    if (diffs.length) {
      oldDiffs.push(`${law} ${label}: ${diffs.map(([k, x, y]) => `${k} ${y}->${x}`).join(' | ')}`);
    }
  } catch (e) {
    oldDiffs.push(`${law} ${label}: ERROR ${e.message}`);
  }
}

function asKnownRun(loan, day) {
  const input = { ...loan, snapshotDate: day };
  for (const k of DATED) if (loan[k]) input[k] = loan[k].filter((e) => e.effectiveDate <= day);
  input.deposits = (input.deposits ?? []).map(({ refunds = [], ...d }) => {
    const known = refunds.filter((r) => r.effectiveDate <= day);
    return known.length ? { ...d, refunds: known } : d;
  });
  return input;
}

function handedOver(loan, handoffDay) {
  const opening = JSON.parse(JSON.stringify(tp.evaluateServicingLoan(asKnownRun(loan, handoffDay)).closingSnapshot));
  const next = {
    ...loan,
    startDate: handoffDay,
    opening,
    principalCents: opening.principalCents,
    termMonths: opening.paymentsLeft,
  };
  for (const k of DATED) if (loan[k]) next[k] = loan[k].filter((e) => e.effectiveDate > handoffDay);
  return next;
}

function certOk(input, label) {
  const c = tp.certifyServicingLoan(input);
  if (c.status !== 'CERTIFIED') {
    const why = c.invariants.filter((x) => !x.passed).map((x) => `${x.id}: ${x.detail}`).join(' | ');
    return `${label}: ${c.status} (${why})`;
  }
  return null;
}

function baseLoan(model, more = {}) {
  return {
    id: 'FUZZ',
    name: 'FUZZ',
    startDate: '2026-01-01',
    principalCents: between(3, 25) * 100_000,
    annualRatePct: pick([0, 6, 9.99, 12, 18, 24]),
    termMonths: pick([12, 15, 18, 24]),
    billingModel: model,
    convention: pick(CONVENTIONS),
    allocationStrategy: 'FIFO',
    roundingMode: pick(['ROUND_HALF_UP', 'ROUND_HALF_EVEN']),
    deposits: [],
    ...more,
  };
}

function scheduledDates(loan) {
  const rep = tp.evaluateServicingLoan({ ...loan, snapshotDate: loan.startDate });
  return {
    dueDates: rep.bills.map((b) => b.dueDate),
    pmt: rep.bills[0]?.totalDueCents ?? 0,
  };
}

const skipLaw = (id) => ONLY_LAW && ONLY_LAW !== id;

test(`I1. Same-day recalc payment sweep ($0, $0.01, half, due, >due, extra principal) [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I1')) return;
  reseed('I1');
  const failures = [];
  const changeKinds = [
    (day, d) => ({ changes: [{ id: 'C', type: 'RATE', effectiveDate: day, annualRatePct: pick([6, 18, 24]), payment: 'RECALCULATE' }] }),
    (day) => ({ changes: [{ id: 'C', type: 'RATE', effectiveDate: day, annualRatePct: pick([6, 18]), payment: 'REDUCE_BY_INTEREST_SAVED' }] }),
    (day) => ({ changes: [{ id: 'C', type: 'TERM', effectiveDate: day, addPayments: between(2, 4), payment: 'RECALCULATE' }] }),
    (day, d) => ({
      changes: [
        { id: 'A', type: 'ADD_TO_PRINCIPAL', effectiveDate: day, interestCents: 'ALL' },
        { id: 'C', type: 'TERM', effectiveDate: day, addPayments: 3, payment: 'RECALCULATE' },
      ],
    }),
    (day, d) => {
      const nextDue = d.find((x) => x > day);
      return nextDue
        ? { changes: [{ id: 'C', type: 'MODIFY', effectiveDate: day, firstDueDate: nextDue, payments: 12, annualRatePct: 9, pastDueBills: 'KEEP', unpaidInterest: 'KEEP' }] }
        : { changes: [{ id: 'C', type: 'RATE', effectiveDate: day, annualRatePct: 18, payment: 'RECALCULATE' }] };
    },
    (day) => ({ changes: [{ id: 'C', type: 'RE_AGE', effectiveDate: day, moveMissedToEnd: false }] }),
  ];

  for (let i = 0; i < N; i += 1) {
    const model = MODELS[i % MODELS.length];
    const order = pick([
      { allocationStrategy: 'FIFO' },
      { allocationStrategy: 'LIFO' },
      { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'FEES', 'PRINCIPAL'] },
      { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['PRINCIPAL', 'INTEREST', 'FEES'] },
    ]);
    const extraOpts = model === 'MONTHLY_ON_BALANCE' ? { partialMonths: pick(PARTIAL_MODES) } : {};
    const seedLoan = baseLoan(model, {
      annualRatePct: pick([6, 12, 18, 24]),
      ...order,
      ...extraOpts,
    });
    const { dueDates, pmt } = scheduledDates(seedLoan);
    if (dueDates.length < 10) continue;
    const paidCount = between(2, 5);
    const missCount = between(1, 2);
    const changeBillIdx = Math.min(paidCount + missCount - 1, dueDates.length - 4);
    const onDueDay = (model === 'DAILY_SIMPLE_INTEREST' && i % 3 === 0) || rnd(4) === 0;
    const day = onDueDay ? dueDates[changeBillIdx] : plusDays(dueDates[changeBillIdx], between(5, 18));
    const deposits = dueDates.slice(0, paidCount).map((effectiveDate, k) => ({ id: `P${k + 1}`, effectiveDate, amountCents: pmt }));
    const openExtras = pick([
      {},
      { interestAdjustments: [{ id: 'I', effectiveDate: plusDays(day, -5), amountCents: 300 }] },
      { interestAdjustments: [{ id: 'I', effectiveDate: plusDays(day, -5), amountCents: -1_000 }] },
      { fees: [{ id: 'F', effectiveDate: plusDays(day, -5), amountCents: 2_500, kind: 'OTHER' }] },
    ]);
    const changeObj = pick(changeKinds)(day, dueDates);
    const loan = { ...seedLoan, deposits, ...openExtras, ...changeObj, snapshotDate: day };
    const baseEval = tp.evaluateServicingLoan(loan);
    const dueNow = baseEval.bills.filter((b) => b.dueDate <= day).reduce((s, b) => s + b.remainingDueCents, 0);
    if (dueNow <= 2) continue;
    const kind = changeObj.changes.map((c) => c.type).join('+');
    const isPrincipalFirst = order.allocationStrategy === 'CUSTOM_ORDER' && order.customWaterfall[0] === 'PRINCIPAL';
    const hasOpenFee = Boolean(openExtras.fees);
    const label = `I1#${i}(${model},${order.allocationStrategy},${kind},${extraOpts.partialMonths ?? '-'},day=${day},due=${usd(dueNow)})`;

    const variants = [
      ['0', []],
      ['1c', [{ id: 'Q', effectiveDate: day, amountCents: 1 }]],
      ['half', [{ id: 'Q', effectiveDate: day, amountCents: Math.round(dueNow / 2) }]],
      ['all', [{ id: 'Q', effectiveDate: day, amountCents: dueNow }]],
      ['over', [{ id: 'Q', effectiveDate: day, amountCents: dueNow + 10_000 }]],
      ['extra', [
        { id: 'Q', effectiveDate: day, amountCents: dueNow },
        { id: 'X', effectiveDate: day, amountCents: 10_000, applyTo: ['PRINCIPAL'] },
      ]],
    ];

    const laterOf = [];
    for (const [vName, extraDeps] of variants) {
      const input = { ...loan, deposits: [...deposits, ...extraDeps] };
      const r = tp.evaluateServicingLoan(input);
      const cerr = certOk(input, `${label}[${vName}]`);
      if (cerr) failures.push(cerr);
      laterOf.push([vName, r.bills.filter((b) => b.dueDate > day).map((b) => b.totalDueCents).join(',')]);
      if (vName === '0' || vName === 'all') compareOld('I1', `${label}[${vName}]`, input);
    }

    // First 4 variants (0, 1c, half, all) must produce identical later bills for RATE/TERM/ADD_TO_PRINCIPAL/MODIFY(KEEP)
    // Skip principal-first + REDUCE_BY_INTEREST_SAVED and open-dated-fee cases only if documented; track strictly first!
    const checksInvariance = kind !== 'RE_AGE'
      && !(isPrincipalFirst && changeObj.changes.some((c) => c.payment === 'REDUCE_BY_INTEREST_SAVED'))
      && !(hasOpenFee && order.allocationStrategy === 'CUSTOM_ORDER' && order.customWaterfall[0] === 'INTEREST')
      && !(model === 'AMORTIZED' && kind === 'MODIFY' && (hasOpenFee || Boolean(openExtras.interestAdjustments)));
    if (checksInvariance) {
      const ref = laterOf[0][1];
      for (const [vName, got] of laterOf.slice(1, 4)) {
        if (got !== ref) {
          failures.push(`${label}[${vName}] moved later bills: ${got} != ${ref}`);
          break;
        }
      }
      // $100.00 more than all that is due: all new bills share it (ADR 0011). If the last bill alone gets it, the new payment is too high.
      const [all, over, extra] = laterOf.slice(3).map(([, later]) => Number(later.split(',').at(-1)));
      const lastBillTakesIt = loan.customWaterfall?.[0] === 'PRINCIPAL' || changeObj.changes.some((c) => c.payment === 'REDUCE_BY_INTEREST_SAVED'); // there it is meant to
      if (!lastBillTakesIt && all - Math.min(over, extra) > 5_000) failures.push(`${label} $100.00 more than due: the last bill falls from ${usd(all)} to ${usd(Math.min(over, extra))}`);
    }
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I2. Rule L-1 (90%) non-interference with refunds, LIFO, CUSTOM_ORDER, EQUAL_DISTRIBUTION [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I2')) return;
  reseed('I2');
  const failures = [];
  const eqDiffs = [];
  const totalLoans = Math.max(N, 60);
  for (let i = 0; i < totalLoans; i += 1) {
    const startDate = `2026-0${between(1, 6)}-${String(between(1, 28)).padStart(2, '0')}`;
    const strategy = pick(['FIFO', 'LIFO', 'CUSTOM_ORDER', 'EQUAL_DISTRIBUTION']);
    const more = strategy === 'CUSTOM_ORDER'
      ? { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: pick([['FEES', 'INTEREST', 'PRINCIPAL'], ['INTEREST', 'FEES', 'PRINCIPAL'], ['INTEREST', 'PRINCIPAL', 'FEES']]) }
      : { allocationStrategy: strategy };
    const base = baseLoan(strategy === 'EQUAL_DISTRIBUTION' ? 'AMORTIZED' : pick(MODELS), { startDate, convention: pick(['THIRTY_360', 'ACTUAL_365', 'ACTUAL_ACTUAL_ICMA']), ...more });
    const { pmt } = scheduledDates(base);
    if (pmt <= 0) continue;
    const months = between(4, 7);
    const deposits = [];
    for (let k = 1; k <= months; k += 1) {
      const q = rnd(100);
      if (q < 22) continue;
      const day = plusMonths(startDate, k, rnd(4) === 0 ? between(1, 20) : 0);
      const amountCents = q < 35 ? Math.round(pmt / 2) : q < 43 ? 2 * pmt : pmt;
      deposits.push({ id: `P${k}`, effectiveDate: day, amountCents });
    }
    const snapshotDate = plusMonths(startDate, months, 26);
    if (deposits.length > 0 && rnd(2) === 0) {
      const target = pick(deposits);
      const rDay = plusDays(target.effectiveDate, between(1, 18));
      if (rDay <= snapshotDate) {
        const rAmt = rnd(10) < 6 ? target.amountCents : Math.round(target.amountCents / 2);
        target.refunds = [{ id: 'R', effectiveDate: rDay, amountCents: rAmt }];
      }
    }
    const loan = { ...base, deposits: deposits.filter((d) => d.effectiveDate <= snapshotDate), snapshotDate };
    const label = `I2#${i}(${base.billingModel},${strategy})`;
    const withRule = { ...loan, delinquencyThresholdPctBps: 9000 };
    const a = tp.evaluateServicingLoan(withRule);
    const b = tp.evaluateServicingLoan(loan);
    const cerr = certOk(withRule, label);
    if (cerr) failures.push(cerr);
    compareOld('I2', label, withRule);
    const fmt = (r) => `${r.summary.totalPastDueCents}/${r.highlights.daysPastDue}/${r.bills.filter((x) => x.daysPastDue > 0).map((x) => `${x.dueDate}:${x.daysPastDue}`).join(',')}`;
    if (fmt(a) !== fmt(b)) {
      if (strategy === 'EQUAL_DISTRIBUTION') {
        eqDiffs.push(`${label}: rule=${fmt(a)} vs plain=${fmt(b)}`);
        for (const rb of a.bills) {
          if (rb.totalDueCents > 0 && rb.daysPastDue === 0) {
            const pb = b.bills.find((x) => x.billNo === rb.billNo);
            if (pb && pb.daysPastDue > 0 && BigInt(rb.totalPaidCents) * 10000n < BigInt(rb.totalDueCents) * 9000n) {
              failures.push(`${label}: EQUAL_DISTRIBUTION 90% rule cleared ${rb.dueDate} with paid=${rb.totalPaidCents} < 90% of ${rb.totalDueCents}`);
            }
          }
        }
      } else {
        const legitThreshold = a.bills.some((rb) => {
          const pb = b.bills.find((x) => x.billNo === rb.billNo);
          return pb && pb.daysPastDue > 0 && rb.daysPastDue === 0
            && BigInt(rb.totalPaidCents) * 10000n >= BigInt(rb.totalDueCents) * 9000n;
        });
        if (!legitThreshold) {
          failures.push(`${label}: rule=${fmt(a)} vs plain=${fmt(b)}`);
        }
      }
    }
  }
  if (eqDiffs.length > 0) {
    console.log(`[I2 EQUAL_DISTRIBUTION info] ${eqDiffs.length} diff(s), first: ${eqDiffs[0]}`);
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I3. Fee-free waterfall invariance & cross-model fee order parity [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I3')) return;
  reseed('I3');
  const failures = [];
  const orders = [
    { allocationStrategy: 'FIFO' },
    { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['FEES', 'INTEREST', 'PRINCIPAL'] },
    { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'FEES', 'PRINCIPAL'] },
    { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES'] },
  ];
  for (let i = 0; i < N; i += 1) {
    const model = MODELS[i % MODELS.length];
    const base = baseLoan(model, {
      annualRatePct: pick([6, 9.99, 12, 18, 24]),
      ...(model === 'MONTHLY_ON_BALANCE' ? { partialMonths: pick(PARTIAL_MODES) } : {}),
    });
    const { dueDates, pmt } = scheduledDates(base);
    if (dueDates.length < 6) continue;
    const payDay = plusDays(dueDates[between(0, 2)], between(1, 20));
    const amountCents = Math.max(100, Math.round(pmt * (0.5 + rnd(200) / 100)));
    const deposits = [{ id: 'P1', effectiveDate: payDay, amountCents }];
    const payoffs = [];
    for (const ord of orders) {
      const input = { ...base, ...ord, deposits, snapshotDate: payDay };
      const r = tp.evaluateServicingLoan(input);
      const cerr = certOk(input, `I3#${i}(${model},${ord.customWaterfall?.join(',') ?? 'FIFO'})`);
      if (cerr) failures.push(cerr);
      payoffs.push(r.summary.payoffQuoteCents);
      if (ord.customWaterfall?.[1] === 'FEES') compareOld('I3', `I3#${i}(${model},IFP)`, input);
    }
    if (new Set(payoffs).size !== 1) {
      failures.push(`I3#${i}(${model},${base.convention},${payDay},${usd(amountCents)}): payoffs=${payoffs.join('/')}`);
    }
  }
  // Cross-model fee parity for IFP (pays dated fee) and IPF (leaves dated fee until principal is paid).
  for (let i = 0; i < Math.min(N, 20); i += 1) {
    const fee = [{ id: 'F', effectiveDate: '2026-01-20', amountCents: 2_500, kind: 'OTHER' }];
    const common = {
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      convention: 'THIRTY_360',
      roundingMode: 'ROUND_HALF_UP',
      fees: fee,
      deposits: [{ id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 + 2_500 }],
      snapshotDate: '2026-02-01',
    };
    const ifpFees = MODELS.map((m) => tp.evaluateServicingLoan({ ...common, id: m, name: m, billingModel: m, allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'FEES', 'PRINCIPAL'] }).closingSnapshot.unpaidFeesCents);
    const ipfFees = MODELS.map((m) => tp.evaluateServicingLoan({ ...common, id: m, name: m, billingModel: m, allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES'] }).closingSnapshot.unpaidFeesCents);
    if (ifpFees.some((f) => f !== 0)) failures.push(`I3 fee parity IFP: ${ifpFees.join('/')}`);
    if (ipfFees.some((f) => f !== 2_500)) failures.push(`I3 fee parity IPF: ${ipfFees.join('/')}`);
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I4. Same-day split-payment equivalence across models and waterfalls [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I4')) return;
  reseed('I4');
  const failures = [];
  for (let i = 0; i < N; i += 1) {
    const model = MODELS[i % MODELS.length];
    const ord = pick([
      { allocationStrategy: 'FIFO' },
      { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['FEES', 'INTEREST', 'PRINCIPAL'] },
      { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'FEES', 'PRINCIPAL'] },
      { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES'] },
    ]);
    const base = baseLoan(model, {
      annualRatePct: pick([6, 12, 18]),
      ...ord,
      ...(model === 'MONTHLY_ON_BALANCE' ? { partialMonths: pick(PARTIAL_MODES) } : {}),
    });
    const { dueDates, pmt } = scheduledDates(base);
    if (dueDates.length < 6) continue;
    const payDay = plusDays(dueDates[between(0, 2)], between(1, 22));
    const aAmt = pmt;
    const bAmt = between(100, pmt);
    const one = { ...base, deposits: [{ id: 'P1', effectiveDate: payDay, amountCents: aAmt + bAmt }], snapshotDate: payDay };
    const two = { ...base, deposits: [{ id: 'P1', effectiveDate: payDay, amountCents: aAmt }, { id: 'P2', effectiveDate: payDay, amountCents: bAmt }], snapshotDate: payDay };
    const r1 = tp.evaluateServicingLoan(one);
    const r2 = tp.evaluateServicingLoan(two);
    const cerr = certOk(one, `I4#${i}(${model},one)`);
    if (cerr) failures.push(cerr);
    compareOld('I4', `I4#${i}(${model})`, one);
    if (r1.summary.payoffQuoteCents !== r2.summary.payoffQuoteCents) {
      failures.push(`I4#${i}(${model},${ord.customWaterfall?.join(',') ?? 'FIFO'},${payDay}): one=${usd(r1.summary.payoffQuoteCents)} vs two=${usd(r2.summary.payoffQuoteCents)}`);
    }
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I5. Bill interest line cap, WITHIN_BILLING_PERIOD mid-month rate, TERM(KEEP) [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I5')) return;
  reseed('I5');
  const failures = [];
  for (let i = 0; i < N; i += 1) {
    const model = MODELS[i % MODELS.length];
    const base = baseLoan(model, {
      annualRatePct: pick([6, 9.99, 12, 18]),
      ...(model === 'DAILY_SIMPLE_INTEREST' ? { interestRoundingRule: pick(ROUNDING_RULES) } : {}),
      ...(model === 'MONTHLY_ON_BALANCE' ? { partialMonths: pick(PARTIAL_MODES) } : {}),
    });
    const { dueDates, pmt } = scheduledDates(base);
    if (dueDates.length < 10) continue;
    const paid = dueDates.slice(0, between(1, 5)).map((effectiveDate, k) => ({ id: `P${k + 1}`, effectiveDate, amountCents: pmt }));
    const lateDay = plusDays(dueDates[paid.length] ?? dueDates[0], between(5, 20));
    const dep = [...paid, { id: 'L', effectiveDate: lateDay, amountCents: pmt + between(100, Math.max(200, pmt)) }];
    const changes = [];
    if (rnd(2) === 0) {
      changes.push({ id: 'RC', type: 'RATE', effectiveDate: plusDays(dueDates[paid.length] ?? dueDates[0], between(2, 24)), annualRatePct: pick([5, 8, 15, 20]), payment: pick(['KEEP', 'RECALCULATE']) });
    }
    const input = { ...base, deposits: dep.filter((d) => d.effectiveDate <= lateDay), changes: changes.filter((c) => c.effectiveDate <= lateDay), snapshotDate: lateDay };
    const r = tp.evaluateServicingLoan(input);
    const cerr = certOk(input, `I5#${i}(${model},${base.interestRoundingRule ?? '-'})`);
    if (cerr) failures.push(cerr);
    compareOld('I5', `I5#${i}(${model})`, input);
    if (model === 'AMORTIZED') {
      const lastIdx = r.bills.length - 1;
      for (let k = 0; k < lastIdx; k += 1) {
        const b = r.bills[k];
        if (b.paidInterestCents > b.scheduledInterestCents) {
          failures.push(`I5#${i}(${model}) ${b.dueDate}: paidInt=${usd(b.paidInterestCents)} > schedInt=${usd(b.scheduledInterestCents)}`);
          break;
        }
      }
    } else if (model === 'MONTHLY_ON_BALANCE') {
      const byNo = new Map(r.bills.map((b) => [b.billNo, b]));
      for (const t of r.depositTraces) {
        if (!t.active || !t.appliedAsOfSnapshot || t.billAllocations.length === 0) continue;
        const touched = t.billAllocations.map((a) => byNo.get(a.billNo)).filter(Boolean);
        const schedSum = touched.reduce((s, b) => s + b.scheduledInterestCents, 0);
        if (t.allocatedInterestCents <= schedSum) {
          const bad = touched.find((b) => b.paidInterestCents > b.scheduledInterestCents);
          if (bad) {
            failures.push(`I5#${i}(${model}) ${bad.dueDate}: paidInt=${usd(bad.paidInterestCents)} > schedInt=${usd(bad.scheduledInterestCents)}`);
            break;
          }
        } else {
          const bad = touched.slice(0, -1).find((b) => b.paidInterestCents > b.scheduledInterestCents);
          if (bad) {
            failures.push(`I5#${i}(${model}) earlier ${bad.dueDate}: paidInt=${usd(bad.paidInterestCents)} > schedInt=${usd(bad.scheduledInterestCents)}`);
            break;
          }
        }
      }
    }
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I6. Irregular-payer handoff continuity (refund, late fee, ADD_TO_PRINCIPAL, MODIFY+advance, SET_ASIDE+RATE+TERM, post-maturity) [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I6')) return;
  reseed('I6');
  const failures = [];
  const scenarios = ['refund-ahead', 'manual-late-fee', 'add-to-prin', 'modify-advance', 'set-aside-rate-term', 'post-maturity-advance', 'term-keep-behind'];
  for (let i = 0; i < Math.max(N, 50); i += 1) {
    const model = MODELS[i % MODELS.length];
    const scen = scenarios[i % scenarios.length];
    const base = {
      id: `I6_${i}`,
      name: `I6_${i}`,
      startDate: '2026-01-01',
      principalCents: 1_000_000,
      annualRatePct: 12,
      termMonths: 12,
      billingModel: model,
      convention: pick(['THIRTY_360', 'ACTUAL_365']),
      allocationStrategy: 'FIFO',
      roundingMode: 'ROUND_HALF_UP',
      deposits: [],
    };
    const { dueDates, pmt } = scheduledDates(base);
    const paid = (n, amt = pmt) => dueDates.slice(0, n).map((effectiveDate, k) => ({ id: `P${k + 1}`, effectiveDate, amountCents: amt }));
    let loan = base;
    let handoffDay = '2026-05-15';
    let checkDays = ['2026-05-15', '2026-07-01'];

    if (scen === 'refund-ahead') {
      loan = { ...base, deposits: [{ id: 'A', effectiveDate: dueDates[0], amountCents: pmt * 3 + Math.round(pmt / 2), refunds: [{ id: 'R', effectiveDate: plusDays(dueDates[1], 4), amountCents: pmt }] }, { id: 'B', effectiveDate: dueDates[1], amountCents: pmt }] };
      handoffDay = plusDays(dueDates[1], 7);
      checkDays = [handoffDay, dueDates[3], dueDates[5]];
    } else if (scen === 'manual-late-fee') {
      loan = { ...base, deposits: paid(2), lateFeeRule: { graceDays: 10, applyToLoan: true, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 } }, fees: [{ id: 'F', effectiveDate: plusDays(dueDates[2], 4), amountCents: 2_500, kind: 'LATE' }] };
      handoffDay = plusDays(dueDates[2], 5);
      checkDays = [plusDays(dueDates[2], 29)];
    } else if (scen === 'add-to-prin') {
      loan = { ...base, deposits: [...paid(4), { id: 'Z', effectiveDate: plusDays(dueDates[5], 19), amountCents: pmt }], changes: [{ id: 'C', type: 'ADD_TO_PRINCIPAL', effectiveDate: plusDays(dueDates[5], 9), interestCents: 'ALL' }] };
      handoffDay = plusDays(dueDates[5], 14);
      checkDays = [plusDays(dueDates[5], 19), dueDates[6]];
    } else if (scen === 'modify-advance') {
      const mDay = plusDays(dueDates[3], 10);
      loan = { ...base, deposits: paid(2), balanceModifications: [{ id: 'ADV', effectiveDate: plusDays(dueDates[4], 5), amountCents: between(100, 400) * 100 }], changes: [{ id: 'M', type: 'MODIFY', effectiveDate: mDay, firstDueDate: dueDates[4], payments: 10, annualRatePct: 9, pastDueBills: 'KEEP', unpaidInterest: 'KEEP' }] };
      handoffDay = plusDays(mDay, 3);
      checkDays = [plusDays(dueDates[4], 15), dueDates[6]];
    } else if (scen === 'set-aside-rate-term') {
      const sDay = plusDays(dueDates[3], 8);
      loan = {
        ...base,
        deposits: paid(3),
        changes: [
          { id: 'SA', type: 'SET_ASIDE', effectiveDate: sDay, principalCents: 100_000 },
          { id: 'R', type: 'RATE', effectiveDate: plusDays(sDay, 12), annualRatePct: 15, payment: 'RECALCULATE' },
          { id: 'T', type: 'TERM', effectiveDate: plusDays(sDay, 20), addPayments: 3, payment: 'RECALCULATE' },
        ],
      };
      handoffDay = plusDays(sDay, 5);
      checkDays = [plusDays(sDay, 25), dueDates[6]];
    } else if (scen === 'post-maturity-advance') {
      const lastDue = dueDates[dueDates.length - 1];
      loan = { ...base, deposits: paid(dueDates.length - 2), balanceModifications: [{ id: 'ADV', effectiveDate: plusDays(lastDue, 9), amountCents: 10_000 }] };
      handoffDay = plusDays(lastDue, 14);
      checkDays = [plusDays(lastDue, 45)];
    } else {
      loan = { ...base, deposits: paid(4), changes: [{ id: 'T', type: 'TERM', effectiveDate: '2026-10-15', addPayments: 3, payment: 'KEEP' }] };
      handoffDay = '2026-10-10';
      checkDays = ['2026-10-15', '2027-02-02'];
    }

    const next = handedOver(loan, handoffDay);
    for (const day of checkDays) {
      const oneIn = asKnownRun(loan, day);
      const nextIn = asKnownRun(next, day);
      const a = tp.evaluateServicingLoan(oneIn);
      const b = tp.evaluateServicingLoan(nextIn);
      const label = `I6#${i}(${model},${scen},h=${handoffDay},d=${day})`;
      const cerrA = certOk(oneIn, `${label}[one]`);
      const cerrB = certOk(nextIn, `${label}[next]`);
      if (cerrA) failures.push(cerrA);
      if (cerrB) failures.push(cerrB);
      compareOld('I6', label, oneIn);
      if (a.summary.payoffQuoteCents !== b.summary.payoffQuoteCents
        || a.summary.totalPastDueCents !== b.summary.totalPastDueCents
        || a.highlights.daysPastDue !== b.highlights.daysPastDue) {
        failures.push(
          `${label}: one=(payoff=${usd(a.summary.payoffQuoteCents)},pd=${usd(a.summary.totalPastDueCents)},dpd=${a.highlights.daysPastDue}) ` +
          `next=(payoff=${usd(b.summary.payoffQuoteCents)},pd=${usd(b.summary.totalPastDueCents)},dpd=${b.highlights.daysPastDue})`,
        );
      }
    }
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I7. #327 laws: DUE_DATE==RECEIVED on-time, payoff-1c, split last bill, billRemainingAfter walk, pre-due<=on-due, small-bal closed, held/IO/SAME_DAY handoff [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I7')) return;
  reseed('I7');
  const failures = [];
  for (let i = 0; i < N; i++) {
    const conv = pick(['THIRTY_360', 'ACTUAL_365', 'ACTUAL_360']);
    const base = baseLoan('MONTHLY_ON_BALANCE', {
      convention: conv,
      termMonths: pick([6, 9, 12]),
      annualRatePct: pick([6, 12, 18]),
    });
    const { dueDates, pmt } = scheduledDates(base);
    const k = between(1, Math.min(4, dueDates.length - 2));
    const onTime = dueDates.slice(0, k).map((d, j) => ({ id: `P${j}`, effectiveDate: d, amountCents: pmt }));

    // (a) When every bill is paid on its due date, RECEIVED and DUE_DATE match to the cent.
    const rcv = tp.evaluateServicingLoan({ ...base, snapshotDate: dueDates[k - 1], deposits: onTime, regularPaymentsCountFrom: 'RECEIVED' });
    const dd = tp.evaluateServicingLoan({ ...base, snapshotDate: dueDates[k - 1], deposits: onTime, regularPaymentsCountFrom: 'DUE_DATE' });
    if (rcv.summary.payoffQuoteCents !== dd.summary.payoffQuoteCents) {
      failures.push(`I7a#${i}: RECEIVED=${rcv.summary.payoffQuoteCents} != DUE_DATE=${dd.summary.payoffQuoteCents}`);
    }

    // (b) billRemainingAfterCents walk across every bill.
    for (const [label, rep] of [['rcv', rcv], ['dd', dd]]) {
      const paidByBill = new Map();
      for (const tr of rep.depositTraces) {
        for (const ba of tr.billAllocations ?? []) {
          const bill = rep.bills.find((b) => b.billNo === ba.billNo);
          if (!bill || ba.billRemainingAfterCents == null) continue;
          const prev = paidByBill.get(ba.billNo) ?? 0;
          const next = prev + ba.totalCents;
          paidByBill.set(ba.billNo, next);
          if (ba.billRemainingAfterCents !== bill.totalDueCents - next && !bill.reopened) {
            failures.push(`I7b#${i}(${label},b=${ba.billNo}): after=${ba.billRemainingAfterCents} != ${bill.totalDueCents - next}`);
          }
        }
      }
    }

    // (c) Payoff minus 1 cent leaves 1 cent (under SAME_DAY).
    const sameDayBase = { ...base, partialMonths: { extraPrincipal: 'BY_DAYS' }, creditUnusedDaysOnPayoff: 'SAME_DAY' };
    const snap = plusDays(dueDates[k - 1], between(1, 15));
    const q = tp.evaluateServicingLoan({ ...sameDayBase, snapshotDate: snap, deposits: onTime }).summary.payoffQuoteCents;
    if (q > 500) {
      const minus1 = tp.evaluateServicingLoan({
        ...sameDayBase,
        snapshotDate: snap,
        deposits: [...onTime, { id: 'Q', effectiveDate: snap, amountCents: q - 1 }],
      });
      if (minus1.summary.payoffQuoteCents - minus1.summary.unallocatedOverpaymentCents !== 1) {
        failures.push(`I7c#${i}: payoff-1 left ${minus1.summary.payoffQuoteCents - minus1.summary.unallocatedOverpaymentCents}c`);
      }
      const half = Math.floor(q / 2);
      const split = tp.evaluateServicingLoan({
        ...sameDayBase,
        snapshotDate: snap,
        deposits: [...onTime, { id: 'H1', effectiveDate: snap, amountCents: half }, { id: 'H2', effectiveDate: snap, amountCents: q - half }],
      });
      if (split.summary.payoffQuoteCents - split.summary.unallocatedOverpaymentCents !== 0) {
        failures.push(`I7c-split#${i}: split payoff left ${split.summary.payoffQuoteCents - split.summary.unallocatedOverpaymentCents}c`);
      }
      // #339: forward cash refund after split same-day payoff quotes exact refund principal.
      if (i % 4 === 0 && q - half > 500) {
        const rfAmt = Math.min(50_000, q - half - 100);
        const rfDate = plusDays(snap, 5);
        if (dueDates[k] && rfDate < dueDates[k]) {
          const rfIn = {
            ...sameDayBase,
            snapshotDate: rfDate,
            deposits: [
              ...onTime,
              { id: 'H1', effectiveDate: snap, amountCents: half },
              {
                id: 'H2',
                effectiveDate: snap,
                amountCents: q - half,
                refunds: [{ id: 'R1', effectiveDate: rfDate, amountCents: rfAmt }],
              },
            ],
          };
          const rfRep = tp.evaluateServicingLoan(rfIn);
          if (rfRep.summary.payoffQuoteCents !== rfAmt) {
            failures.push(`I7c-refund#${i}: expected ${rfAmt}c after split payoff+refund, got ${rfRep.summary.payoffQuoteCents}c`);
          }
          const crf = certOk(rfIn, `I7c-refund#${i}`);
          if (crf) failures.push(crf);
        }
      }
    }

    // (d) Pre-due payoff <= on-due payoff for BI_WEEKLY THIRTY_360 BY_DAYS.
    if (i % 5 === 0) {
      const bw = baseLoan('MONTHLY_ON_BALANCE', {
        startDate: plusDays('2026-11-01', rnd(90)),
        paymentFrequency: 'BI_WEEKLY',
        convention: 'THIRTY_360',
        partialMonths: 'BY_DAYS',
        termMonths: 12,
      });
      const bwInfo = scheduledDates(bw);
      const idx = Math.min(4, bwInfo.dueDates.length - 1);
      const bwPaid = bwInfo.dueDates.slice(0, idx).map((d, j) => ({ id: `B${j}`, effectiveDate: d, amountCents: bwInfo.pmt }));
      const onDue = tp.evaluateServicingLoan({ ...bw, snapshotDate: bwInfo.dueDates[idx], deposits: bwPaid }).summary.payoffQuoteCents;
      const preDue = tp.evaluateServicingLoan({ ...bw, snapshotDate: plusDays(bwInfo.dueDates[idx], -1), deposits: bwPaid }).summary.payoffQuoteCents;
      if (preDue > onDue) {
        failures.push(`I7d#${i}: preDue=${preDue} > onDue=${onDue} on ${bwInfo.dueDates[idx]}`);
      }
    }

    // (e) Split early last bill matches one early payment.
    const lastBill = rcv.bills.at(-1);
    const prevAll = rcv.bills.slice(0, -1).map((b) => ({ id: `E${b.billNo}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents }));
    const e1 = plusDays(lastBill.dueDate, -10);
    const e2 = plusDays(lastBill.dueDate, -5);
    const p1 = Math.floor(lastBill.totalDueCents * 0.3);
    const p2 = Math.floor(lastBill.totalDueCents * 0.25);
    const twoIn = { ...base, snapshotDate: lastBill.dueDate, deposits: [...prevAll, { id: 'LP1', effectiveDate: e1, amountCents: p1 }, { id: 'LP2', effectiveDate: e2, amountCents: p2 }] };
    const two = tp.evaluateServicingLoan(twoIn);
    if (two.summary.payoffQuoteCents !== lastBill.totalDueCents - p1 - p2) {
      failures.push(`I7e#${i}: split last bill owed ${two.summary.payoffQuoteCents} != ${lastBill.totalDueCents - p1 - p2}`);
    }
    const ce = certOk(twoIn, `I7e#${i}`);
    if (ce) failures.push(ce);

    // (f) Small-balance write-off stays closed a month later, even after an extra $0.01 receipt (#338).
    if (i % 4 === 0) {
      const sbModel = MODELS[Math.floor(i / 4) % MODELS.length];
      const sbBase = { ...base, billingModel: sbModel, smallBalanceCents: 100 };
      const sbRcv = tp.evaluateServicingLoan({ ...sbBase, snapshotDate: dueDates[k - 1], deposits: onTime });
      const sbLast = sbRcv.bills.at(-1);
      const allShort = sbRcv.bills.map((b, j) => ({
        id: `S${j}`,
        effectiveDate: b.dueDate,
        amountCents: j + 1 === sbRcv.bills.length ? Math.max(0, b.totalDueCents - 50) : b.totalDueCents,
      }));
      const atMat = tp.evaluateServicingLoan({ ...sbBase, snapshotDate: sbLast.dueDate, deposits: allShort });
      const later = tp.evaluateServicingLoan({ ...sbBase, snapshotDate: plusDays(sbLast.dueDate, 30), deposits: allShort });
      const extraIn = {
        ...sbBase,
        snapshotDate: plusDays(sbLast.dueDate, 30),
        deposits: [...allShort, { id: 'EXTRA1C', effectiveDate: plusDays(sbLast.dueDate, 30), amountCents: 1 }],
      };
      const withExtra = tp.evaluateServicingLoan(extraIn);
      if (atMat.highlights.isPaidInFull && (!later.highlights.isPaidInFull || later.summary.payoffQuoteCents !== 0)) {
        failures.push(`I7f#${i}(${sbModel}): closed small-balance loan reopened (${later.summary.payoffQuoteCents}c)`);
      }
      if (atMat.highlights.isPaidInFull && (!withExtra.highlights.isPaidInFull || withExtra.summary.payoffQuoteCents !== 0 || withExtra.highlights.daysPastDue !== 0)) {
        failures.push(`I7f-extra#${i}(${sbModel}): extra $0.01 reopened closed small-balance loan (po=${withExtra.summary.payoffQuoteCents}c, dpd=${withExtra.highlights.daysPastDue})`);
      }
      if (atMat.highlights.isPaidInFull) {
        const csb = certOk(extraIn, `I7f-extra#${i}(${sbModel})`);
        if (csb) failures.push(csb);
      }
    }

    // (g) Hand-over with held early payment preserves payoff and heldEarlyPaymentsCents.
    if (i % 4 === 1) {
      const heldLoan = { ...base, earlyInstallments: 'ON_DUE_DATE', deposits: [...onTime, { id: 'HELD', effectiveDate: plusDays(dueDates[k], -10), amountCents: pmt }] };
      const hd = plusDays(dueDates[k], -5);
      const oneH = tp.evaluateServicingLoan(asKnownRun(heldLoan, dueDates[k]));
      const nextH = tp.evaluateServicingLoan(asKnownRun(handedOver(heldLoan, hd), dueDates[k]));
      if (oneH.summary.payoffQuoteCents !== nextH.summary.payoffQuoteCents) {
        failures.push(`I7g#${i}: held handoff payoff ${oneH.summary.payoffQuoteCents} != ${nextH.summary.payoffQuoteCents}`);
      }
    }
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

// ---- I8 to I10: any borrower. Each bill is paid on time, late, short, early, early in part, twice or not at all ------------
const sorted = (list) => [...list].sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : a.effectiveDate > b.effectiveDate ? 1 : 0));
const anyBorrower = (dueDates, pmt) => dueDates.flatMap((due, k) => {
  const how = pick([[0, 1], [0, 1], [between(1, 40), 1], [between(0, 8), between(30, 99) / 100], [-between(1, 20), 1], [-between(1, 20), between(5, 99) / 100], [0, 2], null]);
  return how ? [{ id: `P${k}`, effectiveDate: plusDays(due, how[0]), amountCents: Math.round(pmt * how[1]) }] : [];
});
const paysShort = (dueDates, pmt) => dueDates.map((due, k) => ({ id: `P${k}`, effectiveDate: plusDays(due, between(0, 8)), amountCents: Math.round((pmt * between(50, 110)) / 100) }));
const feesInTheBills = (d) => ({
  perTermFees: d.map((_, k) => ({ period: k + 1, feeCents: 500, label: 'Fee' })).filter((_, k) => k % 5 !== 4),
  lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true },
});
// One line for each thing that can be agreed. `d` are the due dates, `p` the payment.
const AGREED = {
  nothing: () => ({}),
  '90% rule': () => ({ delinquencyThresholdPctBps: 9000 }),
  'temporary rate': (d) => ({ changes: [{ id: 'C', type: 'RATE', effectiveDate: plusDays(d[2], between(0, 15)), annualRatePct: 6, until: d[5], payment: 'RECALCULATE' }] }),
  'later rate': (d) => ({ changes: [{ id: 'C', type: 'RATE', effectiveDate: plusDays(d[4], between(0, 20)), annualRatePct: between(5, 20), payment: 'RECALCULATE' }] }),
  skip: (d) => ({ changes: [{ id: 'C', type: 'SKIP', effectiveDate: plusDays(d[3], -between(1, 7)), dueDate: d[3], interest: pick(['NEXT_BILL', 'NEXT_PAYMENTS', 'WAIVED']) }] }),
  'due date moved': (d) => ({ changes: [{ id: 'C', type: 'DUE_DATE', effectiveDate: plusDays(d[3], -5), dueDate: d[3], newDueDate: plusDays(d[3], between(1, 12)) }] }),
  're-age and a payment': (d, p) => {
    const day = plusDays(d[2], between(1, 20));
    return { changes: [{ id: 'C', type: 'RE_AGE', effectiveDate: day }], deposits: [{ id: 'SAME', effectiveDate: day, amountCents: between(1, 3) * 10_000 }] };
  },
  'new agreement and a payment': (d, p) => {
    const day = plusDays(d[2], between(1, 20));
    return { changes: [{ id: 'C', type: 'MODIFY', effectiveDate: day, firstDueDate: d[3], payments: 10, annualRatePct: between(4, 12) }], deposits: [{ id: 'SAME', effectiveDate: day, amountCents: between(1, 3) * 10_000 }] };
  },
  'more payments': (d) => ({ changes: [{ id: 'C', type: 'TERM', effectiveDate: plusDays(d[3], between(1, 25)), addPayments: between(1, 6), payment: 'RECALCULATE' }] }),
  'fees in the bills': (d) => feesInTheBills(d),
  'fees and a re-age': (d) => ({ ...feesInTheBills(d), changes: [{ id: 'C', type: 'RE_AGE', effectiveDate: plusDays(d[2], between(1, 25)), moveMissedToEnd: rnd(2) === 1 }] }),
  'fees and a new agreement': (d) => ({ ...feesInTheBills(d), changes: [{ id: 'C', type: 'MODIFY', effectiveDate: plusDays(d[2], between(1, 20)), firstDueDate: d[3], payments: 10, unpaidInterest: 'ADD_TO_PRINCIPAL', pastDueBills: 'CLEAR' }] }),
};
function anyLoan(i) {
  const model = MODELS[i % 3], what = Object.keys(AGREED)[Math.floor(i / 3) % Object.keys(AGREED).length];
  const base = baseLoan(model, { annualRatePct: between(600, 2_400) / 100, termMonths: pick([12, 15]), ...(model === 'MONTHLY_ON_BALANCE' && { regularPaymentsCountFrom: pick(['RECEIVED', 'DUE_DATE']), partialMonths: pick(PARTIAL_MODES) }) });
  const { dueDates, pmt } = scheduledDates(base), { deposits = [], ...agreed } = AGREED[what](dueDates, pmt);
  const borrower = what === '90% rule' ? paysShort : anyBorrower;
  return { loan: { ...base, ...agreed, deposits: sorted([...borrower(dueDates, pmt), ...deposits]) }, dueDates, pmt, label: `(${model},${what})#${i}` };
}
const lawOnAnyLoan = (id, name, wrong, times = 4) => test(`${id}. Any borrower: ${name} [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw(id)) return;
  const failures = [];
  for (let i = 0; i < N * times; i += 1) {
    reseed(`${id} ${i}`);
    const x = anyLoan(i), w = wrong(x);
    if (w) failures.push(`${id}${x.label}: ${w}`);
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

lawOnAnyLoan('I8', 'a loan handed over once or twice goes on as in one piece, with the same bills', ({ loan: made, dueDates, pmt }) => {
  if (made.perTermFees) return null; // the periods would have to be counted again
  if (made.convention === 'ACTUAL_ACTUAL_ICMA' && made.changes?.some((c) => c.type === 'DUE_DATE')) return null; // a moved due date changes what the days before the hand-over cost
  const agreed = made.changes?.[0].effectiveDate; // half of the hand-overs come shortly before the agreement
  const first = agreed && rnd(2) ? plusDays(agreed, -between(1, 7)) : plusDays(dueDates[between(0, 4)], between(0, 27)), second = plusDays(first, between(1, 50)), day = plusDays(second, between(1, 60));
  // Half of the borrowers pay on time, and some money more just before the hand-over: it belongs to the next bill.
  const onTime = [...dueDates.map((due, k) => ({ id: `P${k}`, effectiveDate: due, amountCents: pmt })), { id: 'AHEAD', effectiveDate: plusDays(first, -between(0, 5)), amountCents: between(20, 1_200) * 100 }];
  const loan = rnd(2) ? made : { ...made, deposits: sorted([...onTime, ...made.deposits.filter((d) => d.id === 'SAME')]) };
  const facts = (l) => {
    const r = tp.evaluateServicingLoan(asKnownRun(l, day));
    const toCome = r.bills.filter((b) => b.dueDate > day && b.remainingDueCents > 0).map((b) => b.remainingDueCents);
    return { payoff: r.summary.payoffQuoteCents, pastDue: r.summary.totalPastDueCents, daysLate: r.highlights.daysPastDue, nextBill: toCome[0] ?? 0, lastBill: toCome.at(-1) ?? 0 };
  };
  const one = facts(loan), once = handedOver(loan, first), twice = handedOver(once, second);
  const firstDueAfter = (h) => dueDates.find((d) => d > h);
  const prePlannedPaidAhead = (h, open) => (open.paidAheadCents > 0 || (open.nextDueDate && firstDueAfter(h) && open.nextDueDate > firstDueAfter(h))) && loan.changes?.some((c) => c.payment === 'RECALCULATE' && c.effectiveDate > h);
  if (prePlannedPaidAhead(first, once.opening) || prePlannedPaidAhead(second, twice.opening)) return null; // setup.rs pre-plans known RECALCULATE bills across all models (#105/#359)
  for (const [times, l] of [['once', once], ['twice', twice]]) {
    const got = facts(l), bad = Object.keys(one).filter((k) => Math.abs(got[k] - one[k]) > (k === 'daysLate' ? 0 : 2));
    if (bad.length) return `handed over ${times} (${first}, ${second}), seen ${day}: ${bad.map((k) => `${k} ${got[k]} for ${one[k]}`).join(', ')}`;
  }
  return null;
}, 12);

lawOnAnyLoan('I9', 'who pays the listed bills to the cent owes nothing at the end', ({ loan, dueDates }) => {
  const day = plusDays(dueDates[between(0, 6)], between(0, 30)), known = asKnownRun(loan, day), r = tp.evaluateServicingLoan(known);
  const pays = r.bills.filter((b) => b.remainingDueCents > 0).map((b) => ({ id: `L${b.billNo}`, effectiveDate: b.dueDate > day ? b.dueDate : day, amountCents: b.remainingDueCents }));
  if (!pays.length) return null;
  const end = tp.evaluateServicingLoan({ ...known, snapshotDate: pays.at(-1).effectiveDate, deposits: [...known.deposits, ...pays] }).summary;
  return Math.max(end.payoffQuoteCents, end.unallocatedOverpaymentCents) > 100 ? `list of ${day} paid: ${usd(end.payoffQuoteCents)} left, ${usd(end.unallocatedOverpaymentCents)} too much` : null;
});

lawOnAnyLoan('I10', 'without money the payoff goes up by a few days of interest a day at most, and the certificate passes', ({ loan, dueDates }) => {
  const from = plusDays(dueDates[between(2, 5)], between(0, 5)), moved = (day) => [...loan.deposits, ...(loan.changes ?? [])].some((e) => e.effectiveDate === day);
  const at = (day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter((d) => d.effectiveDate <= day) });
  const rate = Math.max(loan.annualRatePct, ...(loan.changes ?? []).map((c) => c.annualRatePct ?? 0));
  const owed = (payoff) => (loan.billingModel === 'AMORTIZED' ? loan.principalCents : payoff); // its interest runs on the scheduled balance, also for money paid ahead
  for (let k = 1, before = tp.evaluateServicingLoan(at(from)).summary.payoffQuoteCents; k <= 31; k += 1) {
    const day = plusDays(from, k), now = tp.evaluateServicingLoan(at(day)).summary.payoffQuoteCents, most = Math.ceil((owed(before) * rate * 5) / 36_000) + 2;
    if (!moved(day) && !loan.perTermFees && now - before > most) return `payoff ${usd(before)} on ${plusDays(day, -1)}, ${usd(now)} on ${day}`;
    before = now;
  }
  return certOk(at(plusDays(from, 31)), plusDays(from, 31));
});

test(`I11. A part of a late payment goes back: principal and interest are those of the rest alone (decision 0001) [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I11')) return;
  const failures = [];
  for (let i = 0; i < N; i += 1) {
    reseed(`I11 ${i}`);
    const base = baseLoan(MODELS[i % 3], { annualRatePct: pick([6, 12, 18, 24]) }), { dueDates, pmt } = scheduledDates(base);
    const missed = between(1, 4), paidOn = plusDays(dueDates[missed - 1], between(0, 25)), backOn = plusDays(paidOn, between(1, 12));
    const amountCents = pmt * missed + pick([0, between(1, 95) * Math.round(pmt / 100)]), back = between(100, amountCents - 100); // some also pay a part of the next bill
    if (backOn >= dueDates[missed]) continue;
    const facts = (more) => {
      const r = tp.evaluateServicingLoan({ ...base, snapshotDate: backOn, deposits: [{ id: 'P', effectiveDate: paidOn, ...more }] });
      return { principal: r.summary.remainingPrincipalCents, 'interest paid': r.bills.reduce((sum, b) => sum + b.paidInterestCents, 0) };
    };
    const got = facts({ amountCents, refunds: [{ id: 'R', effectiveDate: backOn, amountCents: back }] }), want = facts({ amountCents: amountCents - back });
    const bad = Object.keys(want).filter((k) => Math.abs(got[k] - want[k]) > 2);
    if (bad.length) failures.push(`I11#${i}(${base.billingModel}): ${usd(back)} of ${usd(amountCents)} go back on ${backOn}: ${bad.map((k) => `${k} ${usd(got[k])} for ${usd(want[k])}`).join(', ')}`);
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test(`I12. A rate that starts later leaves today's payoff alone [SEED=${SEED}, N=${N}]`, () => {
  if (skipLaw('I12')) return;
  const failures = [];
  for (let i = 0; i < N * 3; i += 1) {
    reseed(`I12 ${i}`);
    const base = baseLoan(MODELS[i % 3], { annualRatePct: between(600, 2_400) / 100 }), { dueDates, pmt } = scheduledDates(base);
    const day = plusDays(dueDates[between(1, 6)], between(0, 27)), deposits = anyBorrower(dueDates, pmt).filter((d) => d.effectiveDate <= day);
    if (rnd(2)) deposits.push({ id: 'X', effectiveDate: plusDays(day, -between(0, 20)), amountCents: between(5, 30) * 10_000, applyTo: ['PRINCIPAL'] });
    const change = { id: 'C', type: 'RATE', effectiveDate: plusDays(day, between(1, 25)), annualRatePct: between(5, 20), payment: pick(['RECALCULATE', 'KEEP']) };
    const [without, withIt] = [[], [change]].map((changes) => tp.evaluateServicingLoan({ ...base, deposits, changes, snapshotDate: day }).summary.payoffQuoteCents);
    if (without !== withIt) failures.push(`I12#${i}(${base.billingModel}): payoff on ${day} ${usd(withIt)} with a rate from ${change.effectiveDate}, ${usd(without)} without`);
  }
  assert.equal(failures.length, 0, `${failures.length} failure(s):\n${failures.slice(0, 12).join('\n')}`);
});

test.after(() => {
  if (old) {
    console.log(`[OLD diff summary] ${oldDiffs.length} differing case(s)`);
    for (const line of oldDiffs.slice(0, 40)) console.log(`  OLD-DIFF: ${line}`);
  }
});
