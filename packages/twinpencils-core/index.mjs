// ESM WebAssembly wrapper for `twinpencils-wasm` (verified in Node.js 24 and Chrome/Web Workers;
// targets Node.js 20+ and standard ESM/WebAssembly hosts — Node 20/22, Deno, Bun, and edge runtimes unverified).
// Zero runtime dependencies. All financial calculations execute inside the compiled Rust/WASM kernel.

import wasmInit, {
  initSync as wasmInitSync,
  core_version,
  calculate_fixed_monthly_json,
  calculate_loan_schedule_json,
  validate_transaction_log_json,
  verify_loan_json,
  verify_portfolio_json,
  explain_loan_differences_json,
  explain_portfolio_differences_json,
  replay_fee_ledger_json,
  compare_fee_ledger_json,
  compare_calendars_json,
  compare_rounding_modes_json,
  simulate_rounding_lifecycle_json,
  infer_rounding_policy_json,
  evaluate_payment_timing_json,
  infer_payment_timing_json,
  check_calendar_additivity_json,
  calculate_payoff_quote_json,
  replay_dsi_loan_json,
  evaluate_dsi_three_view_json,
  evaluate_servicing_loan_json,
  evaluate_servicing_portfolio_json,
  generate_payoff_schedule_json,
  certify_servicing_loan_json,
  compare_interest_methods_json,
  month_end_totals_json,
  month_end_portfolio_totals_json,
  split_between_owners_json,
  find_modification_terms_json,
  calculate_dated_apr_json,
  calculate_period_interest_json,
  calculate_precomputed_rebate_json,
  analyze_respa_escrow_json,
  evaluate_pmi_schedule_json,
  evaluate_arm_schedule_json,
  evaluate_buydown_schedule_json,
  certify_mortgage_servicing_json,
  evaluate_revolving_cycle_json,
  evaluate_heloc_schedule_json,
  certify_revolving_account_json,
  evaluate_credit_facility_json,
  evaluate_mca_factor_loan_json,
  evaluate_lease_schedule_json,
} from './wasm/twinpencils_wasm.js';

export const FEE_LEDGER_VERSION = 'fee-ledger.v1';
export const FIXED_MONTHLY_VERSION = 'fixed-monthly.v1';
export const TRANSACTION_LOG_VERSION = 'transaction-log.v1';
export const VALIDATION_RESULT_VERSION = 'validation-result.v1';
export const PROOF_CERTIFICATE_VERSION = 'proof-certificate.v1';

const wasmUrl = new URL('./wasm/twinpencils_wasm_bg.wasm', import.meta.url);
let ready = false;
let initPromise;

export function isCoreReady() {
  return ready;
}

/**
 * Initialize the WASM kernel asynchronously.
 * - In browsers and Web Workers (or other non-`file:` ESM hosts): fetches and instantiates `./wasm/twinpencils_wasm_bg.wasm` (or custom `moduleOrPath`).
 * - In Node.js: reads the bundled `.wasm` file from disk via `node:fs/promises`.
 */
export async function init(moduleOrPath) {
  if (ready) return;
  if (!initPromise) {
    initPromise = (async () => {
      if (moduleOrPath !== undefined) {
        await wasmInit({ module_or_path: moduleOrPath });
      } else if (wasmUrl.protocol === 'file:') {
        const fsModule = 'node:fs/promises';
        const { readFile } = await import(/* @vite-ignore */ fsModule);
        const bytes = await readFile(wasmUrl);
        wasmInitSync({ module: bytes });
      } else {
        await wasmInit({ module_or_path: wasmUrl });
      }
      ready = true;
    })().catch((err) => {
      initPromise = undefined;
      throw err;
    });
  }
  return initPromise;
}

/**
 * Synchronously initialize the WASM kernel from raw bytes or a compiled WebAssembly.Module.
 */
export function initSync(module) {
  if (ready) return;
  wasmInitSync({ module });
  ready = true;
}

/** Auto-bootstrap synchronously when Node.js `process.getBuiltinModule` is available (Node 20.16+ / 22+); no-op in browsers and older Node 20. */
function tryInitSyncInNode() {
  if (ready) return;
  if (wasmUrl.protocol !== 'file:') return;
  const loader = globalThis.process?.getBuiltinModule;
  if (typeof loader === 'function') {
    const fs = loader('node:fs');
    if (fs?.readFileSync) {
      wasmInitSync({ module: fs.readFileSync(wasmUrl) });
      ready = true;
    }
  }
}

tryInitSyncInNode();

function assertReady() {
  if (!ready) {
    tryInitSyncInNode();
  }
  if (!ready) {
    throw new Error('TwinPencils WASM core is not initialized. Call `await init()` or `initSync(bytes)` first.');
  }
}

function assertPositionalString(val, name, fnSig) {
  if (typeof val !== 'string') {
    throw new TypeError(`${fnSig}: expected string for \`${name}\`, got ${val === null ? 'null' : typeof val}`);
  }
}

function assertPositionalNumber(val, name, fnSig) {
  if (typeof val !== 'number') {
    throw new TypeError(`${fnSig}: expected number for \`${name}\`, got ${val === null ? 'null' : typeof val}`);
  }
}

export function coreVersion() {
  assertReady();
  return core_version();
}

export function calculateFixedMonthly(request) {
  assertReady();
  return JSON.parse(calculate_fixed_monthly_json(JSON.stringify(request)));
}

export function calculateLoanSchedule(startDate, principalCents, annualRateBps, termMonths, annualRatePct) {
  assertReady();
  const sig = 'calculateLoanSchedule(startDate, principalCents, annualRateBps, termMonths, annualRatePct?)';
  assertPositionalString(startDate, 'startDate', sig);
  assertPositionalNumber(principalCents, 'principalCents', sig);
  assertPositionalNumber(annualRateBps, 'annualRateBps', sig);
  assertPositionalNumber(termMonths, 'termMonths', sig);
  if (annualRatePct !== undefined) assertPositionalNumber(annualRatePct, 'annualRatePct', sig);
  return JSON.parse(calculate_loan_schedule_json(startDate, principalCents, annualRateBps, termMonths, annualRatePct));
}

export function validateTransactionLog(log, catalog) {
  assertReady();
  return JSON.parse(validate_transaction_log_json(JSON.stringify(log), JSON.stringify(catalog)));
}

export function verifyLoan(loanCase, asOf) {
  assertReady();
  assertPositionalString(asOf, 'asOf', 'verifyLoan(loanCase, asOf)');
  return JSON.parse(verify_loan_json(JSON.stringify(loanCase), asOf));
}

export function verifyPortfolio(cases, asOf) {
  assertReady();
  assertPositionalString(asOf, 'asOf', 'verifyPortfolio(cases, asOf)');
  return JSON.parse(verify_portfolio_json(JSON.stringify(cases), asOf));
}

export function explainLoanDifferences(loanCase, asOf) {
  assertReady();
  assertPositionalString(asOf, 'asOf', 'explainLoanDifferences(loanCase, asOf)');
  return JSON.parse(explain_loan_differences_json(JSON.stringify(loanCase), asOf));
}

export function explainPortfolioDifferences(cases, asOf) {
  assertReady();
  assertPositionalString(asOf, 'asOf', 'explainPortfolioDifferences(cases, asOf)');
  return JSON.parse(explain_portfolio_differences_json(JSON.stringify(cases), asOf));
}

export function replayFeeLedger(input) {
  assertReady();
  return JSON.parse(replay_fee_ledger_json(JSON.stringify(input)));
}

export function compareFeeLedger(result, statement) {
  assertReady();
  return JSON.parse(
    compare_fee_ledger_json(JSON.stringify(result), statement ? JSON.stringify(statement) : undefined),
  );
}

export function compareCalendars(
  startDate,
  endDate,
  principalCents,
  annualRateBps,
  roundingMode = 'ROUND_HALF_EVEN',
  annualRatePct,
) {
  assertReady();
  const sig = 'compareCalendars(startDate, endDate, principalCents, annualRateBps, roundingMode?, annualRatePct?)';
  assertPositionalString(startDate, 'startDate', sig);
  assertPositionalString(endDate, 'endDate', sig);
  assertPositionalNumber(principalCents, 'principalCents', sig);
  assertPositionalNumber(annualRateBps, 'annualRateBps', sig);
  assertPositionalString(roundingMode, 'roundingMode', sig);
  if (annualRatePct !== undefined) assertPositionalNumber(annualRatePct, 'annualRatePct', sig);
  return JSON.parse(
    compare_calendars_json(startDate, endDate, principalCents, annualRateBps, JSON.stringify(roundingMode), annualRatePct),
  );
}

export function compareRoundingModes(inputDecimal, decimals) {
  assertReady();
  const sig = 'compareRoundingModes(inputDecimal, decimals)';
  assertPositionalString(inputDecimal, 'inputDecimal', sig);
  assertPositionalNumber(decimals, 'decimals', sig);
  return JSON.parse(compare_rounding_modes_json(inputDecimal, decimals));
}

export function simulateRoundingLifecycle(input) {
  assertReady();
  return JSON.parse(simulate_rounding_lifecycle_json(JSON.stringify(input)));
}

export function inferRoundingPolicy(
  principalCents,
  annualRateBps,
  termMonths,
  observedInterestCents,
  annualRatePct,
  contractPaymentCents,
) {
  assertReady();
  const sig = 'inferRoundingPolicy(principalCents, annualRateBps, termMonths, observedInterestCents, annualRatePct?, contractPaymentCents?)';
  assertPositionalNumber(principalCents, 'principalCents', sig);
  assertPositionalNumber(annualRateBps, 'annualRateBps', sig);
  assertPositionalNumber(termMonths, 'termMonths', sig);
  if (!Array.isArray(observedInterestCents)) {
    throw new TypeError(`${sig}: expected number[] for \`observedInterestCents\``);
  }
  if (annualRatePct !== undefined) assertPositionalNumber(annualRatePct, 'annualRatePct', sig);
  if (contractPaymentCents !== undefined) assertPositionalNumber(contractPaymentCents, 'contractPaymentCents', sig);
  return JSON.parse(
    infer_rounding_policy_json(
      principalCents,
      annualRateBps,
      termMonths,
      JSON.stringify(observedInterestCents),
      annualRatePct,
      contractPaymentCents,
    ),
  );
}

export function evaluatePaymentTiming(input) {
  assertReady();
  return JSON.parse(evaluate_payment_timing_json(JSON.stringify(input)));
}

export function inferPaymentTiming(input, observedInterestCents) {
  assertReady();
  assertPositionalNumber(observedInterestCents, 'observedInterestCents', 'inferPaymentTiming(input, observedInterestCents)');
  return JSON.parse(infer_payment_timing_json(JSON.stringify(input), observedInterestCents));
}

export function checkCalendarAdditivity(startDate, midDate, endDate) {
  assertReady();
  const sig = 'checkCalendarAdditivity(startDate, midDate, endDate)';
  assertPositionalString(startDate, 'startDate', sig);
  assertPositionalString(midDate, 'midDate', sig);
  assertPositionalString(endDate, 'endDate', sig);
  return JSON.parse(check_calendar_additivity_json(startDate, midDate, endDate));
}

export function calculatePayoffQuote(
  principalCents,
  annualRateBps,
  lastPaymentDate,
  payoffDate,
  convention,
  roundingMode,
  unpaidFeesCents = 0,
  annualRatePct,
) {
  assertReady();
  const sig = 'calculatePayoffQuote(principalCents, annualRateBps, lastPaymentDate, payoffDate, convention, roundingMode, unpaidFeesCents?, annualRatePct?)';
  assertPositionalNumber(principalCents, 'principalCents', sig);
  assertPositionalNumber(annualRateBps, 'annualRateBps', sig);
  assertPositionalString(lastPaymentDate, 'lastPaymentDate', sig);
  assertPositionalString(payoffDate, 'payoffDate', sig);
  assertPositionalString(convention, 'convention', sig);
  assertPositionalString(roundingMode, 'roundingMode', sig);
  assertPositionalNumber(unpaidFeesCents, 'unpaidFeesCents', sig);
  if (annualRatePct !== undefined) assertPositionalNumber(annualRatePct, 'annualRatePct', sig);
  return JSON.parse(
    calculate_payoff_quote_json(
      principalCents,
      annualRateBps,
      lastPaymentDate,
      payoffDate,
      JSON.stringify(convention),
      JSON.stringify(roundingMode),
      unpaidFeesCents,
      annualRatePct,
    ),
  );
}

export function replayDsiLoan(input) {
  assertReady();
  return JSON.parse(replay_dsi_loan_json(JSON.stringify(input)));
}

export function evaluateDsiThreeView(input) {
  assertReady();
  return JSON.parse(evaluate_dsi_three_view_json(JSON.stringify(input)));
}

export function evaluateServicingLoan(input) {
  assertReady();
  return JSON.parse(evaluate_servicing_loan_json(JSON.stringify(input)));
}

export function evaluateServicingPortfolio(inputs, options) {
  assertReady();
  return JSON.parse(
    evaluate_servicing_portfolio_json(
      JSON.stringify(inputs),
      options !== undefined ? JSON.stringify(options) : undefined,
    ),
  );
}

export function generatePayoffSchedule(input, fromDate, throughDate) {
  assertReady();
  const sig = 'generatePayoffSchedule(input, fromDate, throughDate)';
  assertPositionalString(fromDate, 'fromDate', sig);
  assertPositionalString(throughDate, 'throughDate', sig);
  return JSON.parse(generate_payoff_schedule_json(JSON.stringify(input), fromDate, throughDate));
}

export function certifyServicingLoan(input) {
  assertReady();
  return JSON.parse(certify_servicing_loan_json(JSON.stringify(input)));
}

export function compareInterestMethods(input) {
  assertReady();
  return JSON.parse(compare_interest_methods_json(JSON.stringify(input)));
}

export function monthEndTotals(input) {
  assertReady();
  return JSON.parse(month_end_totals_json(JSON.stringify(input)));
}

export function monthEndPortfolioTotals(input) {
  assertReady();
  return JSON.parse(month_end_portfolio_totals_json(JSON.stringify(input)));
}

export function splitBetweenOwners(input) {
  assertReady();
  return JSON.parse(split_between_owners_json(JSON.stringify(input)));
}

export function findModificationTerms(input) {
  assertReady();
  return JSON.parse(find_modification_terms_json(JSON.stringify(input)));
}

export function calculateDatedApr(input) {
  assertReady();
  return JSON.parse(calculate_dated_apr_json(JSON.stringify(input)));
}

export function calculatePeriodInterest(input) {
  assertReady();
  return JSON.parse(calculate_period_interest_json(JSON.stringify(input)));
}

export function calculatePrecomputedRebate(input) {
  assertReady();
  return JSON.parse(calculate_precomputed_rebate_json(JSON.stringify(input)));
}

export function analyzeRespaEscrow(input) {
  assertReady();
  return JSON.parse(analyze_respa_escrow_json(JSON.stringify(input)));
}

export function evaluatePmiSchedule(input) {
  assertReady();
  return JSON.parse(evaluate_pmi_schedule_json(JSON.stringify(input)));
}

export function evaluateArmSchedule(input) {
  assertReady();
  return JSON.parse(evaluate_arm_schedule_json(JSON.stringify(input)));
}

export function evaluateBuydownSchedule(input) {
  assertReady();
  return JSON.parse(evaluate_buydown_schedule_json(JSON.stringify(input)));
}

export function certifyMortgageServicing(input) {
  assertReady();
  return JSON.parse(certify_mortgage_servicing_json(JSON.stringify(input)));
}

export function evaluateRevolvingCycle(input) {
  assertReady();
  return JSON.parse(evaluate_revolving_cycle_json(JSON.stringify(input)));
}

export function evaluateHelocSchedule(input) {
  assertReady();
  return JSON.parse(evaluate_heloc_schedule_json(JSON.stringify(input)));
}

export function certifyRevolvingAccount(input) {
  assertReady();
  return JSON.parse(certify_revolving_account_json(JSON.stringify(input)));
}

export function evaluateCreditFacility(input) {
  assertReady();
  return JSON.parse(evaluate_credit_facility_json(JSON.stringify(input)));
}

export function evaluateMcaFactorLoan(input) {
  assertReady();
  return JSON.parse(evaluate_mca_factor_loan_json(JSON.stringify(input)));
}

export function evaluateLeaseSchedule(input) {
  assertReady();
  return JSON.parse(evaluate_lease_schedule_json(JSON.stringify(input)));
}

export const BUILT_IN_FEE_CATALOG = Object.freeze([
  {
    code: 'LATE_FEE',
    label: 'Late payment fee',
    category: 'DELINQUENCY',
    policy: 'PERMIT',
    calculation: { mode: 'PERCENT_OF_INSTALLMENT', rateBps: 500, minCents: 1500, maxCents: 2500 },
    graceDays: 10,
    maxOccurrencesPerPeriod: 1,
    antiPyramiding: true,
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: '5% of installment ($15 min, $25 max) after 10-day grace period; anti-pyramiding enforced.',
  },
  {
    code: 'ACH_FEE',
    label: 'ACH / pay-to-pay convenience fee',
    category: 'PAYMENT_CHANNEL',
    policy: 'PROHIBIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 0, maxCents: 0 },
    exemptChannels: ['ACH_AUTOPAY', 'PORTAL_FREE'],
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Prohibited by default unless explicitly permitted on non-exempt channels.',
  },
  {
    code: 'NSF_FEE',
    label: 'NSF / returned payment fee',
    category: 'RETURNED_PAYMENT',
    policy: 'PERMIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 2500, maxCents: 2500 },
    maxOccurrencesPerPeriod: 1,
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Flat $25 returned item fee; capped at 1 per billing cycle.',
  },
  {
    code: 'ORIGINATION_FEE',
    label: 'Origination / closing fee',
    category: 'ORIGINATION',
    policy: 'PERMIT',
    calculation: { mode: 'PERCENT_OF_PRINCIPAL', rateBps: 200, maxCents: 50000 },
    maxOccurrencesLifetime: 1,
    capitalizesToPrincipal: true,
    accruesInterest: true,
    description: 'Up to 2% of principal ($500 cap), once at origination; capitalizes to principal.',
  },
  {
    code: 'SERVICING_FEE',
    label: 'Monthly account servicing fee',
    category: 'SERVICING',
    policy: 'PERMIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 500, maxCents: 500 },
    maxOccurrencesPerPeriod: 1,
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Flat $5 monthly account maintenance fee when contractually authorized.',
  },
  {
    code: 'PAPER_STATEMENT_FEE',
    label: 'Paper statement fee',
    category: 'SERVICING',
    policy: 'PERMIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 200, maxCents: 200 },
    maxOccurrencesPerPeriod: 1,
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Flat $2 monthly paper statement fee.',
  },
  {
    code: 'MODIFICATION_FEE',
    label: 'Loan modification / recast fee',
    category: 'MODIFICATION',
    policy: 'PERMIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 10000, maxCents: 10000 },
    maxOccurrencesLifetime: 2,
    capitalizesToPrincipal: true,
    accruesInterest: true,
    description: 'Capitalized modification fee; enters principal and accrues contract interest if unpaid.',
  },
  {
    code: 'DEFERRAL_FEE',
    label: 'Deferral / skip-a-pay extension fee',
    category: 'MODIFICATION',
    policy: 'PERMIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 3500, maxCents: 3500 },
    maxOccurrencesPerPeriod: 1,
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Flat $35 extension/deferral processing fee.',
  },
  {
    code: 'PREPAYMENT_FEE',
    label: 'Prepayment penalty',
    category: 'PAYOFF',
    policy: 'PROHIBIT',
    calculation: { mode: 'PERCENT_OF_PRINCIPAL', rateBps: 200, maxCents: 50000 },
    maxOccurrencesLifetime: 1,
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Prohibited on standard consumer installment profiles by default.',
  },
  {
    code: 'PAYOFF_QUOTE_FEE',
    label: 'Payoff quote / fax fee',
    category: 'PAYOFF',
    policy: 'PROHIBIT',
    calculation: { mode: 'FLAT_CENTS', flatCents: 0, maxCents: 0 },
    capitalizesToPrincipal: false,
    accruesInterest: false,
    description: 'Prohibited by default.',
  },
  {
    code: 'COLLECTION_FEE',
    label: 'Collection / third-party default fee',
    category: 'DEFAULT',
    policy: 'PERMIT',
    calculation: { mode: 'PERCENT_OF_PRINCIPAL', rateBps: 1000, maxCents: 25000 },
    capitalizesToPrincipal: true,
    accruesInterest: true,
    description: 'Capped third-party collection/default advance; capitalizes to recoverable balance.',
  },
]);

export function mergeFeeRules(overrides = []) {
  const byCode = new Map();
  for (const r of BUILT_IN_FEE_CATALOG) byCode.set(r.code, structuredClone(r));
  for (const r of overrides) byCode.set(r.code, structuredClone(r));
  return [...byCode.values()];
}
