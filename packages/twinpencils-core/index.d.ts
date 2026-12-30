// Complete standalone TypeScript declarations for `@samemathco/twinpencils-core` (WASM bridge).
// Zero external dependencies.
//
// Numeric bounds & JS precision:
// - Monetary cent inputs on general calculators are capped at MAX_MONETARY_CENTS = 100_000_000_000_000 ($1T);
//   strict v1 contracts retain narrower contract bounds.
// - All scalar numeric parameters reject NaN, ±Infinity, fractional floats, and u32 wrap/truncation.
// - Scaled micro-cent fields (`perDiemMicroCents`, `exactInterestMicroCents`) and extreme high-APR multi-decade
//   totals can exceed `Number.MAX_SAFE_INTEGER` (2^53 - 1) for multi-billion-dollar principals; use raw `./wasm`
//   JSON string exports with `BigInt` parsing when exact representation above 2^53 - 1 is required.

import type { InitInput, SyncInitInput } from './wasm/twinpencils_wasm.js';

export declare const FEE_LEDGER_VERSION: 'fee-ledger.v1';
export declare const FIXED_MONTHLY_VERSION: 'fixed-monthly.v1';
export declare const TRANSACTION_LOG_VERSION: 'transaction-log.v1';
export declare const VALIDATION_RESULT_VERSION: 'validation-result.v1';
export declare const PROOF_CERTIFICATE_VERSION: 'proof-certificate.v1';

// --- Core Enums ---

export type RoundingMode =
  | 'ROUND_UP'
  | 'ROUND_DOWN'
  | 'ROUND_CEIL'
  | 'ROUND_FLOOR'
  | 'ROUND_HALF_UP'
  | 'ROUND_HALF_DOWN'
  | 'ROUND_HALF_EVEN'
  | 'ROUND_HALF_ODD'
  | 'ROUND_HALF_CEIL'
  | 'ROUND_HALF_FLOOR'
  | 'ROUND_TO_EVEN'
  | 'ROUND_TO_ODD';

export type ResiduePolicy =
  | 'SWALLOWED'
  | 'FLUSH_AT_THRESHOLD'
  | 'FLUSH_AT_MATURITY'
  | 'COMPOUND_IN_BALANCE';

export type DayCountConvention =
  | 'ACTUAL_ACTUAL'
  | 'ACTUAL_ACTUAL_ICMA'
  | 'ACTUAL_360'
  | 'ACTUAL_365'
  | 'THIRTY_360'
  | 'THIRTY_360_US'
  | 'THIRTY_ACTUAL';

export type EffectiveDateRule =
  | 'SAME_DAY_ZEROTH_HOUR'
  | 'SAME_DAY_END_OF_DAY'
  | 'INTRADAY_PRO_RATA'
  | 'NEXT_CALENDAR_DAY'
  | 'NEXT_BUSINESS_DAY'
  | 'CUTOFF_TIME_ROLLOVER';

export type AccrualStartConvention =
  | 'DAY0_INCLUSIVE_HALF_OPEN'
  | 'DAY1_EXCLUSIVE_HALF_OPEN'
  | 'BOTH_ENDPOINTS_INCLUSIVE'
  | 'BOTH_ENDPOINTS_EXCLUSIVE';

export type BillingModel = 'AMORTIZED' | 'DAILY_SIMPLE_INTEREST' | 'MONTHLY_ON_BALANCE';
export type RegularPaymentCountRule = 'RECEIVED' | 'DUE_DATE';
export type AllocationStrategy = 'FIFO' | 'LIFO' | 'CUSTOM_ORDER' | 'EQUAL_DISTRIBUTION';
export type PaymentFrequency = 'MONTHLY' | 'SEMI_MONTHLY' | 'BI_WEEKLY' | 'WEEKLY';
export type DsiInterestRoundingRule = 'PER_PAYMENT' | 'WITHIN_BILLING_PERIOD' | 'KEEP_FRACTION';
/** Waterfall scope for `AMORTIZED` loans (`'PER_BILL'` default for `AMORTIZED`). `DAILY_SIMPLE_INTEREST` and `MONTHLY_ON_BALANCE` always collect accrued/overdue interest before principal (`'ALL_DUE_BILLS'`); passing `'PER_BILL'` on those models fails closed. */
export type WaterfallScope = 'PER_BILL' | 'ALL_DUE_BILLS';
export type EarlyInstallmentRule = 'ON_RECEIPT' | 'ON_DUE_DATE';
export type DepositExcessPolicy = 'NEXT_BILLS' | 'PRINCIPAL';
export type DatedFeeKind = 'LATE' | 'RETURNED_PAYMENT' | 'OTHER';
export type PartialMonthMode = 'WHOLE' | 'BY_DAYS';
export type PartialMonthRule =
  | 'WHOLE'
  | 'BY_DAYS'
  | {
      periodLength?: PartialMonthMode;
      extraPrincipal?: PartialMonthMode;
    };
export type SkipInterestRule = 'NEXT_PAYMENTS' | 'NEXT_BILL' | 'AT_END' | 'WAIVED';
export type RateChangePaymentRule = 'KEEP' | 'RECALCULATE' | 'REDUCE_BY_INTEREST_SAVED';
export type TermChangePaymentRule = 'KEEP' | 'RECALCULATE';
export type HolidayCalendar = 'FEDERAL_RESERVE' | 'FEDERAL_OFFICE_OPM';
export type AddToPrincipalAmount = 'ALL' | number;
export type SetAsideDueOn = 'LAST_BILL';
export type ModifyUnpaidInterestRule = 'KEEP' | 'ADD_TO_PRINCIPAL' | 'FORGIVE';
export type ModifyPastDueBillsRule = 'KEEP' | 'CLEAR';
export type ServicingReportSection =
  | 'SUMMARY'
  | 'HIGHLIGHTS'
  | 'TILA'
  | 'BILLS'
  | 'DEPOSIT_TRACES'
  | 'FEE_LEDGER'
  | 'INTEREST_ADJUSTMENTS'
  | 'ACCRUAL_LINES'
  | 'CLOSING_SNAPSHOT'
  | 'MARKDOWN'
  | 'LATE_FEES'
  | 'MODIFICATIONS'
  | 'WARNINGS'
  | 'AMOUNTS_ASKED';
export type LateFeeCalcMode = 'FLAT_CENTS' | 'PERCENT_OF_INSTALLMENT' | 'PERCENT_OF_UNPAID';

// --- fixed-monthly.v1 ---

export interface FixedMonthlyInput {
  readonly version: 'fixed-monthly.v1';
  readonly currency: 'USD';
  readonly dayCount: '30E/360';
  readonly rounding: 'HALF_EVEN';
  startDate: string;
  principalCents: number;
  annualRateBps: number;
  termMonths: number;
}

export interface FixedMonthlyPeriod {
  period: number;
  dueDate: string;
  openingCents: number;
  interestCents: number;
  principalCents: number;
  paymentCents: number;
  closingCents: number;
}

export interface FixedMonthlySchedule {
  version: 'fixed-monthly.v1';
  ok: true;
  currency: 'USD';
  regularPaymentCents: number;
  totalInterestCents: number;
  totalPaymentCents: number;
  schedule: FixedMonthlyPeriod[];
}

export type FixedMonthlyErrorCode =
  | 'INVALID_OBJECT'
  | 'REQUIRED'
  | 'UNSUPPORTED_VERSION'
  | 'UNKNOWN_FIELD'
  | 'UNSUPPORTED_VALUE'
  | 'INVALID_DATE'
  | 'INVALID_INTEGER'
  | 'OUT_OF_RANGE';

export interface FixedMonthlyError {
  version: 'fixed-monthly.v1';
  ok: false;
  error: { code: FixedMonthlyErrorCode; field: keyof FixedMonthlyInput | '$' };
}

// --- transaction-log.v1 & validation-result.v1 ---

export type TransactionLogFailureStatus =
  | 'INVALID_INPUT'
  | 'AMBIGUOUS'
  | 'RULE_VIOLATION'
  | 'UNSUPPORTED'
  | 'INDETERMINATE';

export interface TransactionLogRow extends FixedMonthlyPeriod {
  paymentId: string | null;
  annualRateBps: number;
}

export interface TransactionLogChange {
  eventId: string;
  effectiveDate: string;
  afterPeriod: number;
  fromBps: number;
  toBps: 0;
  remainingPrincipalCents: number;
  remainingMonths: number;
  regularPaymentCents: number;
}

export type TransactionLogResult =
  | {
      readonly version: 'validation-result.v1';
      readonly status: TransactionLogFailureStatus;
      readonly code: string;
      readonly at: number;
    }
  | {
      readonly version: 'validation-result.v1';
      readonly status: 'CALCULATED';
      readonly productId: string;
      readonly asOf: string;
      readonly currency: 'USD';
      readonly originalPaymentCents: number;
      readonly maturityDate: string;
      readonly asOfBalanceCents: number;
      readonly totalInterestCents: number;
      readonly totalPaymentCents: number;
      readonly change: TransactionLogChange | null;
      readonly schedule: TransactionLogRow[];
    };

// --- Portfolio Verify ---

export interface LoanPayment {
  id: string;
  date: string;
  amount: number;
  /** When true, applies the payment directly to principal across all 3 billing models (#63). */
  principalOnly?: boolean;
}

export interface Loan {
  id: string;
  loanAmount: number;
  /** Annual interest rate as a decimal fraction (e.g. `0.12` for 12%). Optional when `annualRatePct` is provided. */
  annualInterestRate?: number;
  /** Optional annual interest rate as a percentage (e.g. `12` for 12%, matching `ServicingLoanInput`). */
  annualRatePct?: number;
  term: number;
  startDate: string;
  payments: LoanPayment[];
  billingModel?: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): `'RECEIVED'` (default) or `'DUE_DATE'` (scheduled principal leaves interest basis on its due date). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  convention?: DayCountConvention;
  roundingMode?: RoundingMode;
  contractPaymentCents?: number;
  toleranceCents?: number;
  dueDay?: number;
  /** Optional first scheduled due date (`YYYY-MM-DD`, #62) for `WITHIN_BILLING_PERIOD` rounding. */
  firstDueDate?: string;
  /** Optional explicit ordered list of billing due dates (`YYYY-MM-DD`, #62). */
  dueDates?: string[];
  /** Optional per-period due-date overrides. `period` is 1-based; when `opening` is present, `period: 1` targets the first future bill (`nextDueDate`). Emits `UNUSED_DUE_DATE_OVERRIDE` if a period matches no bill. */
  dueDateOverrides?: ServicingDueDateOverride[];
  interestRoundingRule?: DsiInterestRoundingRule;
  rateChanges?: DsiRateSegment[];
  fees?: ServicingDatedFee[];
  earlyPaymentWindowDays?: number;
}

export type PostingField = 'interest' | 'fees' | 'principal' | 'balance';
export type Posting = Record<PostingField, number>;

export interface SeedEvidence {
  paymentId: string;
  field: 'interest' | 'fees';
  amount: number;
  reason: string;
}

export interface LoanCase {
  loan: Loan;
  reported: Record<string, Posting>;
  seed?: SeedEvidence;
}

/** Callers may supply cent fields (`*Cents`), dollar fields, or both when they agree after rounding to cents; conflicting aliases fail closed (#255). */
export interface ServicingPostedPayment {
  depositId: string;
  feesCents?: number;
  interestCents?: number;
  principalCents?: number;
  balanceCents?: number;
  fees?: number;
  interest?: number;
  principal?: number;
  balance?: number;
}

export interface ServicingVerifyCase {
  servicingLoan: ServicingLoanInput;
  posted: ServicingPostedPayment[];
  toleranceCents?: number;
  seed?: SeedEvidence;
}

export type VerifyCaseInput = LoanCase | ServicingVerifyCase;

export interface FieldComparison {
  field: PostingField;
  expected: number;
  reported: number;
  delta: number;
}

export interface VerifiedPaymentRow {
  id: string;
  date: string;
  amount: number;
  comparisons: FieldComparison[];
  changes: FieldComparison[];
}

export interface VerifiedLoan {
  coreVersion: string;
  loan: Loan;
  rows: VerifiedPaymentRow[];
  firstDifference?: VerifiedPaymentRow;
  seed?: SeedEvidence;
  endingBalance: FieldComparison;
  endingBalanceDelta: number;
}

export interface PortfolioLoanError {
  loanId: string;
  error: string;
}

export interface DashboardTotals {
  expected: number;
  reported: number;
  receipts: number;
  received: number;
  principal: number;
  interest: number;
  fees: number;
  history: { month: string; gap: number }[];
}

export interface PortfolioReport {
  coreVersion: string;
  asOf: string;
  checked: number;
  matched: number;
  largestDifference: number;
  results: VerifiedLoan[];
  errors: PortfolioLoanError[];
  flagged: number;
  affected: number;
  totals: DashboardTotals;
}

export interface DifferenceCause {
  code: string;
  detail: string;
  laterPaymentsExplained: number;
  laterPayments: number;
}

export interface ExplainedDifference {
  paymentId: string;
  date: string;
  field: PostingField;
  expectedCents: number;
  reportedCents: number;
  deltaCents: number;
  supportedSide: 'EXPECTED_CONTRACT' | 'INPUT_INCOMPLETE';
  causes: DifferenceCause[];
}

export interface LoanDifferenceExplanation {
  coreVersion: string;
  loanId: string;
  asOf: string;
  differences: ExplainedDifference[];
  endingBalanceDeltaCents: number;
  primaryCause?: string;
}

export interface PortfolioCauseGroup {
  code: string;
  loanCount: number;
  loanIds: string[];
  totalImpactCents: number;
}

export interface PortfolioExplanationReport {
  coreVersion: string;
  asOf: string;
  checked: number;
  loansWithDifferences: number;
  loans: LoanDifferenceExplanation[];
  causeGroups: PortfolioCauseGroup[];
  errors: PortfolioLoanError[];
}

// --- Fee Ledger (fee-ledger.v1) ---

export type FeeCategory =
  | 'DELINQUENCY'
  | 'PAYMENT_CHANNEL'
  | 'RETURNED_PAYMENT'
  | 'ORIGINATION'
  | 'SERVICING'
  | 'MODIFICATION'
  | 'PAYOFF'
  | 'DEFAULT'
  | 'CUSTOM';

export type PaymentChannel =
  | 'ACH_AUTOPAY'
  | 'ACH_ONE_TIME'
  | 'DEBIT_CARD'
  | 'PHONE_AGENT'
  | 'CHECK'
  | 'WIRE'
  | 'PORTAL_FREE';

export type WaterfallOrder =
  | 'INTEREST_FEES_PRINCIPAL'
  | 'FEES_INTEREST_PRINCIPAL'
  | 'INTEREST_PRINCIPAL_FEES';

export type FeeCalculationMode =
  | 'FLAT_CENTS'
  | 'PERCENT_OF_INSTALLMENT'
  | 'PERCENT_OF_PRINCIPAL'
  | 'TIERED_BY_BALANCE';

export interface FeeTier {
  upToBalanceCents: number | null;
  feeCents: number;
}

export interface FeeCalculationRule {
  mode: FeeCalculationMode;
  flatCents?: number;
  rateBps?: number;
  minCents?: number;
  maxCents?: number;
  tiers?: FeeTier[];
}

export interface FeeRuleDefinition {
  code: string;
  label: string;
  category: FeeCategory;
  policy: 'PERMIT' | 'PROHIBIT';
  calculation: FeeCalculationRule;
  graceDays?: number;
  maxOccurrencesPerPeriod?: number;
  maxOccurrencesLifetime?: number;
  antiPyramiding?: boolean;
  exemptChannels?: PaymentChannel[];
  capitalizesToPrincipal: boolean;
  accruesInterest: boolean;
  description?: string;
}

export interface FeeLedgerContract {
  startDate: string;
  principalCents: number;
  annualRateBps?: number;
  annualRatePct?: number;
  termMonths: number;
  waterfall: WaterfallOrder;
  feeRules: FeeRuleDefinition[];
}

export type FeeRefundMode = 'CASH_REFUND' | 'CREDIT_TO_PRINCIPAL' | 'BACKDATED_REVERSAL';
export type InterestAdjustReason =
  | 'FEE_REVERSAL_RETRO_INTEREST'
  | 'RATE_CORRECTION'
  | 'GOODWILL_CREDIT'
  | 'ACCRUAL_CORRECTION';

export type FeeLedgerEvent = {
  id: string;
  sequence: number;
  effectiveDate: string;
  period: number;
} & (
  | { type: 'payment'; amountCents: number; channel?: PaymentChannel }
  | { type: 'fee_assess'; feeCode: string; amountCents: number; channel?: PaymentChannel; reason?: string }
  | { type: 'fee_waive'; feeId: string; amountCents: number; reason?: string }
  | { type: 'fee_refund'; feeId: string; amountCents: number; mode: FeeRefundMode; reason?: string }
  | { type: 'interest_adjust'; amountCents: number; referenceFeeId?: string; reason: InterestAdjustReason }
);

export interface FeeLedgerInput {
  version: 'fee-ledger.v1';
  loanId: string;
  asOf: string;
  contract: FeeLedgerContract;
  events: FeeLedgerEvent[];
}

export interface FeeInstance {
  feeId: string;
  feeCode: string;
  label: string;
  category: FeeCategory;
  period: number;
  assessedDate: string;
  assessedCents: number;
  expectedCapCents: number;
  capitalizesToPrincipal: boolean;
  accruesInterest: boolean;
  paidCents: number;
  waivedCents: number;
  refundedCents: number;
  remainingUnpaidCents: number;
  reversedDate: string | null;
  refundMode: FeeRefundMode | null;
}

export interface FeeLedgerStep {
  sequence: number;
  eventId: string;
  effectiveDate: string;
  period: number;
  type: FeeLedgerEvent['type'];
  summary: string;
  openingPrincipalCents: number;
  accruedInterestCents: number;
  allocatedInterestCents: number;
  allocatedFeesCents: number;
  allocatedPrincipalCents: number;
  feeDeltaCents: number;
  interestAdjustCents: number;
  closingPrincipalCents: number;
  closingUnpaidFeesCents: number;
  siphonedPrincipalCents: number;
}

export interface RetroactiveInterestAudit {
  triggered: boolean;
  reversedFeeIds: string[];
  actualInterestBeforeAdjustCents: number;
  counterfactualInterestCents: number;
  phantomInterestCents: number;
  requiredInterestAdjustmentCents: number;
  postedInterestAdjustmentCents: number;
  unremediatedInterestDeltaCents: number;
  actualEndingPrincipalCents: number;
  counterfactualEndingPrincipalCents: number;
  endingBalanceDriftCents: number;
  fullyRemediated: boolean;
}

export type FeeFailureStatus = 'INVALID_INPUT' | 'RULE_VIOLATION' | 'UNSUPPORTED';

export type FeeFailureCode =
  | 'LOG_VERSION'
  | 'CONTRACT'
  | 'CUSTOM_RULE'
  | 'EVENT_ORDER'
  | 'EVENT_DATE'
  | 'DUPLICATE_ID'
  | 'UNKNOWN_FEE_CODE'
  | 'UNKNOWN_FEE_REF'
  | 'FEE_PROHIBITED'
  | 'EXEMPT_CHANNEL_FEE'
  | 'GRACE_PERIOD_ACTIVE'
  | 'PERIOD_LIMIT_EXCEEDED'
  | 'LIFETIME_LIMIT_EXCEEDED'
  | 'FEE_PYRAMIDING'
  | 'FEE_EXCEEDS_CAP'
  | 'WAIVER_EXCEEDS_UNPAID'
  | 'REFUND_EXCEEDS_PAID'
  | 'NEGATIVE_BALANCE';

export type FeeLedgerResult =
  | {
      version: 'fee-ledger.v1';
      status: FeeFailureStatus;
      code: FeeFailureCode;
      at: number;
      eventId?: string;
      feeCode?: string;
      message: string;
      expectedCapCents?: number;
      attemptedCents?: number;
    }
  | {
      version: 'fee-ledger.v1';
      status: 'CALCULATED';
      loanId: string;
      asOf: string;
      regularPaymentCents: number;
      waterfall: WaterfallOrder;
      steps: FeeLedgerStep[];
      fees: FeeInstance[];
      totals: {
        assessedFeesCents: number;
        paidFeesCents: number;
        waivedFeesCents: number;
        refundedFeesCents: number;
        unpaidFeesCents: number;
        accruedInterestCents: number;
        unpaidInterestCents: number;
        interestAdjustedCents: number;
        netInterestCents: number;
        principalPaidCents: number;
        endingPrincipalCents: number;
        unappliedCashCents: number;
      };
      retroactiveAudit: RetroactiveInterestAudit;
    };

export interface ServicerFeeStatement {
  source: string;
  reportedEndingPrincipalCents: number;
  reportedTotalInterestCents: number;
  reportedNetFeesCents: number;
  reportedInterestAdjustCents: number;
}

export interface FeeComparisonVerdict {
  status: 'CLEAN_MATCH' | 'RETRO_INTEREST_UNREMEDIATED' | 'SERVICER_DISCREPANCY' | 'POLICY_BLOCKED';
  headline: string;
  endingPrincipalDeltaCents: number | null;
  interestDeltaCents: number | null;
  netFeesDeltaCents: number | null;
  unremediatedInterestDeltaCents: number | null;
  findings: string[];
}

// --- Rounding, Calendar, Payoff, Timing, DSI, Servicing, Proofs ---

export interface RoundingComparisonRow {
  mode: RoundingMode;
  label: string;
  rounded: string;
  delta: string;
}

export interface RoundingComparisonReport {
  input: string;
  decimals: number;
  exactNumerator: string;
  exactDenominator: string;
  rows: RoundingComparisonRow[];
}

export interface RoundingSimulationInput {
  principalCents: number;
  annualRateBps?: number;
  annualRatePct?: number;
  termMonths: number;
  mode: RoundingMode;
  residuePolicy: ResiduePolicy;
  contractPaymentCents?: number;
}

export interface RoundingSimulationPeriod {
  period: number;
  openingCents: number;
  exactInterestMicroCents: number;
  billedInterestCents: number;
  flushedCents: number;
  residueMicroCents: number;
  principalCents: number;
  paymentCents: number;
  closingCents: number;
}

export interface RoundingSimulationReport {
  mode: RoundingMode;
  residuePolicy: ResiduePolicy;
  regularPaymentCents: number;
  totalInterestCents: number;
  totalFlushedCents: number;
  endingResidueMicroCents: number;
  periods: RoundingSimulationPeriod[];
}

export interface ForensicsCandidate {
  mode: RoundingMode;
  residuePolicy: ResiduePolicy;
  exactMatch: boolean;
  maxAbsDeltaCents: number;
  totalAbsDeltaCents: number;
}

export interface RoundingForensicsReport {
  observedInterestCents: number[];
  exactMatches: ForensicsCandidate[];
  closestCandidates: ForensicsCandidate[];
  diagnosis: string;
}

export interface CalendarComparisonRow {
  convention: DayCountConvention;
  label: string;
  days: number;
  basisDays: string;
  yearFractionDecimal: string;
  interestCents: number;
}

export interface CalendarComparisonReport {
  startDate: string;
  endDate: string;
  actualDays: number;
  monthsBetween: number;
  crossesLeapYear: boolean;
  principalCents: number;
  annualRateBps: number;
  roundingMode: RoundingMode;
  rows: CalendarComparisonRow[];
  anchorSchedulePreview: string[];
}

export interface AdditivityRow {
  convention: DayCountConvention;
  label: string;
  daysAb: number;
  daysBc: number;
  daysSum: number;
  daysAc: number;
  daysAdditive: boolean;
  fractionAdditive: boolean;
}

export interface CalendarAdditivityReport {
  startDate: string;
  midDate: string;
  endDate: string;
  rows: AdditivityRow[];
}

export interface PayoffQuoteReport {
  lastPaymentDate: string;
  payoffDate: string;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  accrualDays: number;
  principalCents: number;
  unpaidFeesCents: number;
  accruedInterestCents: number;
  perDiemMicroCents: number;
  totalPayoffCents: number;
}

export interface TimingEvaluationInput {
  originationDate: string;
  periodEndDate: string;
  paymentCapturedAt: string;
  principalCents: number;
  paymentAmountCents: number;
  annualRateBps?: number;
  annualRatePct?: number;
  cutoffHour: number;
  cutoffMinute: number;
  accrualStart: AccrualStartConvention;
  ledgerTzOffsetMinutes?: number;
  customHolidays?: string[];
  convention?: DayCountConvention;
  holidayCalendar?: HolidayCalendar;
}

export interface TimingRuleOutcome {
  rule: EffectiveDateRule;
  label: string;
  effectiveDate: string;
  intradayFractionPct: string;
  prePaymentDays: string;
  postPaymentDays: string;
  totalInterestCents: number;
  deltaVsZerothHourCents: number;
  notes: string;
}

export interface AccrualConventionRow {
  convention: AccrualStartConvention;
  label: string;
  totalDays: number;
  zerothHourInterestCents: number;
}

export interface TimingEvaluationReport {
  originationDate: string;
  periodEndDate: string;
  paymentCapturedAt: string;
  ledgerLocalTimestamp: string;
  timezoneShiftedDate: boolean;
  capturedDateIsBusinessDay: boolean;
  capturedDateIsHoliday: boolean;
  accrualStart: AccrualStartConvention;
  outcomes: TimingRuleOutcome[];
  conventionMatrix: AccrualConventionRow[];
}

export interface TimingForensicsCandidate {
  rule: EffectiveDateRule;
  label: string;
  effectiveDate: string;
  expectedInterestCents: number;
  deltaCents: number;
  exactMatch: boolean;
}

export interface TimingForensicsReport {
  observedInterestCents: number;
  exactMatches: TimingForensicsCandidate[];
  candidates: TimingForensicsCandidate[];
  diagnosis: string;
}

export interface AccrualStretchLine {
  fromDate: string;
  toDate: string;
  days: number;
  principalCents: number;
  annualRateBps: number;
  annualRatePct?: number;
  convention: DayCountConvention;
  interestCents: number;
  note?: string;
}

export interface DsiRateSegment {
  effectiveDate: string;
  annualRateBps?: number;
  annualRatePct?: number;
}

export interface DsiReceipt {
  id: string;
  date: string;
  amountCents: number;
  principalOnly?: boolean;
}

export interface DsiInput {
  startDate: string;
  principalCents: number;
  annualRateBps?: number;
  annualRatePct?: number;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  rateChanges?: DsiRateSegment[];
  payments: DsiReceipt[];
  asOf?: string;
  interestRoundingRule?: DsiInterestRoundingRule;
  dueDay?: number;
  /** Optional first scheduled due date (`YYYY-MM-DD`, #62). */
  firstDueDate?: string;
  /** Optional explicit ordered list of billing due dates (`YYYY-MM-DD`, #62). */
  dueDates?: string[];
  /** Optional per-period due-date overrides. `period` is 1-based; when `opening` is present, `period: 1` targets the first future bill (`nextDueDate`). Emits `UNUSED_DUE_DATE_OVERRIDE` if a period matches no bill. */
  dueDateOverrides?: ServicingDueDateOverride[];
  openingUnpaidInterestCents?: number;
}

export interface DsiStep {
  id: string;
  date: string;
  daysElapsed: number;
  openingPrincipalCents: number;
  openingUnpaidInterestCents: number;
  accruedInterestCents: number;
  paymentCents: number;
  appliedInterestCents: number;
  appliedPrincipalCents: number;
  closingUnpaidInterestCents: number;
  closingPrincipalCents: number;
  effectiveRateBps: number;
  shortfallCarried: boolean;
}

export interface DsiReport {
  startDate: string;
  asOf: string;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  totalAccruedInterestCents: number;
  totalPaidInterestCents: number;
  totalPaidPrincipalCents: number;
  endingUnpaidInterestCents: number;
  endingPrincipalCents: number;
  payoffAsOfCents: number;
  steps: DsiStep[];
}

export interface DsiReamortInput {
  startDate: string;
  asOfDate: string;
  principalCents: number;
  annualRateBps?: number;
  annualRatePct?: number;
  termMonths: number;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  rateChanges?: DsiRateSegment[];
  payments?: DsiReceipt[];
}

export interface DsiThreeViewRow {
  term: number;
  periodStart: string;
  dueDate: string;
  origStartBalanceCents: number;
  origInterestCents: number;
  origPrincipalCents: number;
  origPaymentCents: number;
  origEndBalanceCents: number;
  actualStartBalanceCents: number | null;
  actualInterestCents: number | null;
  actualPrincipalCents: number | null;
  actualEndBalanceCents: number | null;
  actualDsiDays: number | null;
  lastPaymentDate: string | null;
  reAmortizedStartBalanceCents: number;
  reAmortizedInterestCents: number;
  reAmortizedPrincipalCents: number;
  reAmortizedTotalPaymentCents: number;
  reAmortizedEndBalanceCents: number;
  reAmortizedDsiDays: number;
  /**
   * Daily interest accrual in true micro-cents (`1_000_000` µ¢ = `1` cent = `10^-8` USD),
   * rounded with `ROUND_HALF_EVEN`, using the period's active effective rate and leap-year-aware
   * basis (`366`/`365`) for `ACTUAL_ACTUAL`/`THIRTY_ACTUAL` (matching `PayoffQuoteReport.perDiemMicroCents`).
   * Can exceed `Number.MAX_SAFE_INTEGER` (`2^53 - 1`) for multi-billion-dollar balances at high rates.
   */
  reAmortizedPerDiemMicroCents: number;
  isCurrentActiveTerm: boolean;
  isDelinquent: boolean;
  termStatus: 'PAID' | 'PARTIAL' | 'DELINQUENT' | 'CURRENT' | 'FUTURE';
}

export interface DsiReamortReport {
  startDate: string;
  asOfDate: string;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  currentActiveTerm: number | null;
  delinquentTermCount: number;
  paidTermCount: number;
  endingUnpaidInterestCents: number;
  originalTotalInterestCents: number;
  reAmortizedTotalInterestCents: number;
  interestDeltaCents: number;
  rows: DsiThreeViewRow[];
}

export interface ServicingDueDateOverride {
  period: number;
  dueDate: string;
  reason?: string;
}

export interface ServicingRateOverride {
  effectiveDate: string;
  annualRateBps?: number;
  annualRatePct?: number;
  label?: string;
  enteredDate?: string;
  /** Bypass contract `rateFloorBps` (e.g., statutory SCRA or hardship cut). */
  ignoreFloor?: boolean;
  /** Bypass contract `rateCapBps`. */
  ignoreCap?: boolean;
  /** True when this rate step was disclosed at origination (included in `report.tila`, #211). */
  plannedAtOrigination?: boolean;
}

export interface ServicingPaymentOverride {
  period: number;
  paymentCents: number;
  reason?: string;
  /** True when this payment override was disclosed at origination (included in `report.tila`, #211). */
  plannedAtOrigination?: boolean;
}

export interface ServicingBalanceMod {
  id: string;
  effectiveDate: string;
  amountCents: number;
  reason?: string;
  enteredDate?: string;
  /** True when this positive advance was planned and disclosed at origination (included in Reg Z Appendix J multi-advance APR and `amountFinancedCents`). */
  plannedAtOrigination?: boolean;
}

export interface ServicingFeeItem {
  period: number;
  feeCents: number;
  label?: string;
  /** Explicit Regulation Z finance-charge classification for TILA disclosures (#139, #145). When omitted, non-late per-term fees are treated as finance charges and a warning is emitted. */
  financeCharge?: boolean;
  /** Optional fee classification avoiding label-substring heuristics (#145). */
  kind?: DatedFeeKind;
}

export interface ServicingInterestAdjustment {
  id: string;
  effectiveDate: string;
  amountCents: number;
  reason?: string;
  enteredDate?: string;
}

export interface ServicingInterestAdjustmentRecord {
  id: string;
  effectiveDate: string;
  amountCents: number;
  reason: string;
  appliedAsOfSnapshot: boolean;
}

export interface ServicingDatedFee {
  id: string;
  effectiveDate: string;
  amountCents: number;
  kind?: DatedFeeKind;
  label?: string;
  waivedDate?: string;
  waiveEnteredDate?: string;
  enteredDate?: string;
  /** Optional bill due date (`YYYY-MM-DD`) this fee belongs to, overriding date-window matching in `lateFeeRule` (#124). */
  billDueDate?: string;
}

export interface ServicingOpeningUnpaidBill {
  dueDate: string;
  remainingCents: number;
  remainingPrincipalCents?: number;
  remainingInterestCents?: number;
  /** The day the bill counts as late from, when that is after its due date (a refund reopened it, #158). */
  pastDueSince?: string;
  /** True when this bill was satisfied for delinquency/late-fee status under `delinquencyThresholdPctBps` (Rule `L-1`) prior to handoff (#236). */
  delinquencySatisfied?: boolean;
  /** Original scheduled `totalDueCents` before partial payment (or Rule `L-1` tolerance base for a woken `$0.00` maturity bill), preserved across handoffs (#259). */
  originalTotalDueCents?: number;
  /** Manual or auto `LATE` fee cents already charged for this bill before handoff (#319 Point 2). */
  chargedLateFeeCents?: number;
}

export interface ServicingOpeningSplitDelta {
  date: string;
  deltaCents: number;
}

export interface ServicingOpeningPrepaidPeriod {
  periodStart: string;
  dueDate: string;
  openingBalanceCents: number;
  paidInterestCents: number;
}

export interface ServicingOpeningState {
  asOf: string;
  principalCents: number;
  /** Signed unpaid interest in cents; may be negative when interest credit exceeds owed interest or when waiting skip interest is carried in full across a handoff with `paidAheadCents` (#193). */
  unpaidInterestCents?: number;
  accruedSinceDueDateCents?: number;
  interestChargedThrough?: string;
  /** Cash already applied to bills from `nextDueDate` onward. With a pending `SKIP`, holds all money on bills from the skipped bill onward (#193). */
  paidAheadCents?: number;
  unpaidFeesCents?: number;
  /** Past-due or partially paid open bills carried across the handoff boundary. */
  unpaidBills?: ServicingOpeningUnpaidBill[];
  /** Next upcoming scheduled due date (empty string `""` when `paymentsLeft === 0`, e.g. past maturity). With a pending `SKIP`, this is the skipped bill at the latest (#193). */
  nextDueDate?: string;
  /** Remaining scheduled payments. With a pending `SKIP` with `extendTerm: true`, omits the payment added at the end by that skip (#193). */
  paymentsLeft: number;
  currentAnnualRatePct?: number;
  permanentAnnualRatePct?: number;
  temporaryRateUntil?: string;
  accrualSuspended?: boolean;
  dueDay?: number;
  currentPeriodStart?: string;
  currentPeriodAnchorDay?: number;
  currentPeriodClamp31st?: boolean;
  /** Contractual scheduled principal balance at handoff (used to preserve the amortization curve across handoffs). */
  scheduledPrincipalCents?: number;
  accrualCarryExactNum?: string;
  accrualCarryExactDen?: string;
  accrualCarryBookedCents?: number;
  interestOnlyPeriodsLeft?: number;
  dueDays?: [number, number];
  setAsideCents?: number;
  /** Interest from a `SKIP` with `interest: 'NEXT_BILL'` waiting to be added to the next scheduled bill (#117). */
  nextBillDeferredInterestCents?: number;
  /** Interest from a `SKIP` with `interest: 'AT_END'` waiting to be added to the final scheduled bill (#117). */
  atEndDeferredInterestCents?: number;
  /** Mid-period balance split anchor date (`YYYY-MM-DD`) carried across `closingSnapshot -> opening` handoffs (#158). */
  currentPeriodSplitDate?: string;
  /** Pre-split accrued interest (`>= 0`, cents) through `currentPeriodSplitDate` for exact mid-month handoff (#158). */
  currentPeriodPreSplitInterestCents?: number;
  /** `MONTHLY_ON_BALANCE` (#216): pre-split accrued interest (`>= 0`, cents) through `currentPeriodSplitDate` under the whole-period day share (`segDays / (periodDays * periodsPerYear)`), emitted only when a split non-suspended whole period is handed off mid-period and it differs from `currentPeriodPreSplitInterestCents`. */
  currentPeriodPreSplitWholeShareInterestCents?: number;
  /** Principal earning interest from `currentPeriodSplitDate` forward on `AMORTIZED` mid-period handoffs (#158). */
  currentPeriodStubPrincipalCents?: number;
  /** `MONTHLY_ON_BALANCE` (#319 Point 3): exact dated mid-period balance split deltas inside the open billing period prior to `asOf`. */
  currentPeriodSplitDeltas?: ServicingOpeningSplitDelta[];
  /** Active regular payment as of `asOf` carried across `closingSnapshot -> opening` handoffs (#158). */
  regularPaymentCents?: number;
  /** Pure single-period scheduled interest of the first future bill when a mid-period balance/rate/modification change rebuilt it before handoff (all 3 billing models; #158, #193). */
  currentPeriodScheduledInterestCents?: number;
  /** `MONTHLY_ON_BALANCE` (#168): the rate the open month counts at when the contract rate changed inside that month. */
  currentPeriodAnnualRatePct?: number;
  /** `DAILY_SIMPLE_INTEREST` (#168): part of `unpaidInterestCents` earned since the last due date. */
  currentPeriodUnpaidInterestCents?: number;
  /** `AMORTIZED` (#168 Case 8): future bills fully paid ahead of their due date before handoff. */
  prepaidFuturePeriods?: ServicingOpeningPrepaidPeriod[];
  /** Changes agreed before the handoff for a bill after it (#169). Carries pending `SKIP`, `TERM`, `PAYMENT`, `RATE` (`RECALCULATE` with future `firstDueDate`), active temporary `RATE` (`until > asOf`), deferred permanent `RATE`, and `DUE_DATE` for bills strictly after `nextDueDate` (#195). With a pending `SKIP`, `nextDueDate` stops at the skipped bill at the latest, `paidAheadCents` holds all money from there on, `paymentsLeft` omits extending skips' end bills, and non-`TERM`-created pending skips stay active alongside pending `TERM`/`RATE` (#193). */
  pendingChanges?: ServicingChange[];
  /** `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'` (#178): billed principal already stepped out of the interest basis. */
  openBilledPrincipalCents?: number;
  addedInterestCents?: number;
  /** `MONTHLY_ON_BALANCE`: billing frequency of the open transition period when a `FREQUENCY` change took effect mid-period. */
  currentPeriodPaymentFrequency?: PaymentFrequency;
  /** Active payment frequency in force as of `asOf` (e.g. after a `FREQUENCY` change), carried across handoffs (#187). */
  paymentFrequency?: PaymentFrequency;
  /** `MONTHLY_ON_BALANCE`: true when the open transition period (e.g. after mid-month `MODIFY`/`FREQUENCY`) is billed by days without a whole-period cap. */
  currentPeriodForcedByDays?: boolean;
  /** The same loan on `asOf` without any late fee. The next run works out its late fees on it (`lateFeeRule.antiPyramiding`, #293). */
  withoutLateFees?: ServicingOpeningState;
}

export type ServicingChange =
  | {
      type: 'SKIP';
      id: string;
      effectiveDate: string;
      dueDate: string;
      interest?: SkipInterestRule;
      extendTerm?: boolean;
      enteredDate?: string;
    }
  | {
      type: 'DUE_DATE';
      id: string;
      effectiveDate: string;
      dueDate: string;
      newDueDate: string;
      /** Optional monthly due day (1..=31) to carry forward on subsequent months (e.g. `31` when `newDueDate` falls on `2026-02-28`). */
      dueDay?: number;
      enteredDate?: string;
    }
  | {
      type: 'PAYMENT';
      id: string;
      effectiveDate: string;
      paymentCents: number;
      firstDueDate: string;
      lastDueDate?: string;
      enteredDate?: string;
    }
  | {
      type: 'RATE';
      id: string;
      effectiveDate: string;
      annualRateBps?: number;
      annualRatePct?: number;
      until?: string;
      payment?: RateChangePaymentRule;
      firstDueDate?: string;
      /** Bypass contract `rateFloorBps` (e.g., statutory SCRA or hardship cut). */
      ignoreFloor?: boolean;
      /** Bypass contract `rateCapBps`. */
      ignoreCap?: boolean;
      enteredDate?: string;
    }
  | {
      type: 'TERM';
      id: string;
      effectiveDate: string;
      addPayments: number;
      payment?: TermChangePaymentRule;
      firstDueDate?: string;
      enteredDate?: string;
    }
  | {
      type: 'ACCRUAL_SUSPEND';
      id: string;
      effectiveDate: string;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'ACCRUAL_RESUME';
      id: string;
      effectiveDate: string;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'FORGIVE';
      id: string;
      effectiveDate: string;
      principalCents?: number;
      interestCents?: number;
      feesCents?: number;
      forgiveRemaining?: boolean;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'RE_AGE';
      id: string;
      effectiveDate: string;
      /** Whether missed bills move to new trailing bills at the end of the schedule. @default true */
      moveMissedToEnd?: boolean;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'CANCEL';
      id: string;
      effectiveDate: string;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'ADD_TO_PRINCIPAL';
      id: string;
      effectiveDate: string;
      interestCents: AddToPrincipalAmount;
      feesCents?: AddToPrincipalAmount;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'SET_ASIDE';
      id: string;
      effectiveDate: string;
      principalCents?: number;
      interestCents?: number;
      dueOn?: SetAsideDueOn;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'MODIFY';
      id: string;
      effectiveDate: string;
      firstDueDate: string;
      annualRateBps?: number;
      annualRatePct?: number;
      payments?: number;
      paymentCents?: number;
      unpaidInterest?: ModifyUnpaidInterestRule;
      pastDueBills?: ModifyPastDueBillsRule;
      setAsideCents?: number;
      /** Bypass contract `rateFloorBps` when `MODIFY` sets a rate. */
      ignoreFloor?: boolean;
      /** Bypass contract `rateCapBps` when `MODIFY` sets a rate. */
      ignoreCap?: boolean;
      reason?: string;
      enteredDate?: string;
    }
  | {
      type: 'FREQUENCY';
      id: string;
      effectiveDate: string;
      enteredDate?: string;
      paymentFrequency: PaymentFrequency;
      firstDueDate: string;
      dueDay?: number;
      dueDays?: [number, number];
      payments?: number;
      payment?: TermChangePaymentRule;
      paymentCents?: number;
      reason?: string;
    };

export interface ServicingWarning {
  code: string;
  id?: string;
  date?: string;
  message: string;
}

export interface ServicingLateFeeCalculation {
  mode?: LateFeeCalcMode;
  flatCents?: number;
  rateBps?: number;
  ratePct?: number;
  minCents?: number;
  maxCents?: number;
}

export interface ServicingLateFeeRule {
  graceDays: number;
  extendGraceToBusinessDay?: boolean;
  /** Holiday calendar used when `extendGraceToBusinessDay` is true (defaults to `'FEDERAL_RESERVE'`). */
  holidayCalendar?: HolidayCalendar;
  /** Optional custom holiday dates (`YYYY-MM-DD`) treated as non-business days when `extendGraceToBusinessDay` is true. */
  customHolidays?: string[];
  calculation: ServicingLateFeeCalculation;
  maxOccurrencesPerPeriod?: number;
  antiPyramiding?: boolean;
  applyToLoan?: boolean;
  assessOnSkipped?: boolean;
  assessWhileSuspended?: boolean;
}

export interface ServicingLateFeeCheck {
  billNo: number;
  dueDate: string;
  lastGraceDate: string;
  feeDate: string;
  unpaidDueCents: number;
  expectedFeeCents: number;
  chargedFeeCents: number;
  status: 'MATCHES' | 'MISSING' | 'TOO_HIGH' | 'NOT_DUE';
}

export interface ServicingAmountAsked {
  id?: string;
  date: string;
  dueDate?: string;
  amountCents: number;
}

export interface ServicingAmountAskedCheck {
  id?: string;
  date: string;
  dueDate?: string;
  askedCents: number;
  expectedCents: number;
  differenceCents: number;
  status: 'MATCHES' | 'TOO_LOW' | 'TOO_HIGH';
  cause?: 'LATE_FEE_COUNTED_ON_BILL' | string;
}

export interface ServicingModificationRecord {
  id: string;
  effectiveDate: string;
  firstDueDate: string;
  newPrincipalCents: number;
  setAsideCents: number;
  annualRatePct: number;
  paymentCents: number;
  payments: number;
  lastDueDate: string;
  lastPaymentCents: number;
  totalRemainingInterestCents: number;
}

export type RefundMode = 'CASH_REFUND' | 'BACKDATED_REVERSAL' | 'REVERSAL';

export type OriginationFeeRebateMethod = 'NONE' | 'PRO_RATA_TIME' | 'RULE_OF_78';

export interface ServicingRefund {
  id: string;
  effectiveDate: string;
  amountCents: number;
  reason?: string;
  enteredDate?: string;
  /** Forward-dated `'CASH_REFUND'` (default) vs `'BACKDATED_REVERSAL'` from the original deposit's effective date. */
  mode?: RefundMode;
}

export interface ServicingDeposit {
  id: string;
  effectiveDate: string;
  clearingDate?: string;
  amountCents: number;
  channel?: string;
  active?: boolean;
  isAdhocRefund?: boolean;
  refunds?: ServicingRefund[];
  note?: string;
  returnedDate?: string;
  returnEnteredDate?: string;
  enteredDate?: string;
  applyTo?: Array<'FEES' | 'INTEREST' | 'PRINCIPAL'>;
  excessTo?: DepositExcessPolicy;
  earlyPaymentWindowDays?: number;
  /** Optional per-deposit override (`'WHOLE' | 'BY_DAYS'`) for mid-month extra principal pricing under `MONTHLY_ON_BALANCE`. */
  extraPrincipalRule?: PartialMonthMode;
}

export interface ServicingLoanInput {
  id: string;
  name: string;
  description?: string;
  startDate: string;
  snapshotDate: string;
  asKnownOnDate?: string;
  principalCents: number;
  annualRateBps?: number;
  annualRatePct?: number;
  /** Number of scheduled payment periods (months for MONTHLY; payment count for SEMI_MONTHLY, BI_WEEKLY, and WEEKLY). */
  termMonths: number;
  termExtensionMonths?: number;
  originationFeeCents?: number;
  /** Unearned origination fee rebate method applied on early payoff (`'NONE'` default). */
  originationFeeRebateMethod?: OriginationFeeRebateMethod;
  contractPaymentCents?: number | null;
  billingModel: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): when regular payments leave the interest-bearing balance (`'RECEIVED'` default, or `'DUE_DATE'`). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  allocationStrategy: AllocationStrategy;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  /** Priority order for `CUSTOM_ORDER`; each entry must be `'FEES' | 'INTEREST' | 'PRINCIPAL'` (unknown or duplicate buckets fail closed). */
  customWaterfall?: Array<'FEES' | 'INTEREST' | 'PRINCIPAL'>;
  /** Defaults to `'PER_BILL'` for `AMORTIZED` and `'ALL_DUE_BILLS'` for `DAILY_SIMPLE_INTEREST` / `MONTHLY_ON_BALANCE`. Passing `'PER_BILL'` on `DAILY_SIMPLE_INTEREST` or `MONTHLY_ON_BALANCE` fails closed (#211). */
  waterfallScope?: WaterfallScope;
  earlyInstallments?: EarlyInstallmentRule;
  feesCountTowardDelinquency?: boolean;
  smallBalanceCents?: number;
  /** Optional delinquency tolerance threshold in cents: past-due bills with `remainingDueCents <= delinquencyThresholdCents` do not accrue `daysPastDue`, do not mark the loan past due, and do not trigger `lateFeeRule` fees (default `0`, off). Unpaid cents are never forgiven and remain in `remainingDueCents` and `payoffQuoteCents`. */
  delinquencyThresholdCents?: number;
  /** Optional delinquency satisfaction rule in basis points (`1..=10000`, e.g., `9000` = 90% paid satisfies the bill for DPD/late fees per 65 FR 36903, Rule `L-1`). Mutually exclusive with non-zero `delinquencyThresholdCents`. */
  delinquencyThresholdPctBps?: number;
  rateOverrides?: ServicingRateOverride[];
  /** Optional per-period payment overrides. `period` is 1-based; when `opening` is present, `period: 1` targets the first future bill (`nextDueDate`), matching `dueDateOverrides` (#298.13). Emits `UNUSED_PAYMENT_OVERRIDE` if a period matches no bill. */
  paymentOverrides?: ServicingPaymentOverride[];
  balanceModifications?: ServicingBalanceMod[];
  perTermFees?: ServicingFeeItem[];
  fees?: ServicingDatedFee[];
  interestAdjustments?: ServicingInterestAdjustment[];
  interestAdjustmentCreditToPrincipal?: boolean;
  changes?: ServicingChange[];
  opening?: ServicingOpeningState;
  deposits?: ServicingDeposit[];
  paymentFrequency?: PaymentFrequency;
  interestOnlyPeriods?: number;
  balloonPaymentCents?: number | null;
  rateFloorBps?: number | null;
  rateCapBps?: number | null;
  skippedPeriods?: number[];
  /** Optional per-period due-date overrides. `period` is 1-based; when `opening` is present, `period: 1` targets the first future bill (`nextDueDate`). Emits `UNUSED_DUE_DATE_OVERRIDE` if a period matches no bill. */
  dueDateOverrides?: ServicingDueDateOverride[];
  convertExcessToPrincipal?: boolean;
  preBillDays?: number;
  earlyPaymentWindowDays?: number;
  partialMonths?: PartialMonthRule;
  creditUnusedDaysOnPayoff?: boolean;
  /** For `DAILY_SIMPLE_INTEREST` (#62): round at each payment (`PER_PAYMENT`, default) or accumulate exact interest within each real billing period (`WITHIN_BILLING_PERIOD`). */
  interestRoundingRule?: DsiInterestRoundingRule;
  /** Optional first scheduled bill due date (`YYYY-MM-DD`, #91). */
  firstDueDate?: string;
  /** Optional monthly due day (`1..=31`, #91). */
  dueDay?: number;
  /** Optional two due days `[day1, day2]` for `SEMI_MONTHLY` loans (`31` means month-end, #91). */
  dueDays?: [number, number];
  /** When true, recalculates the post-interest-only regular payment from the actual principal owed at the end of the IO period (#97). */
  recalculateAfterInterestOnly?: boolean;
  /** Optional contract late-fee rule for automatic late-fee determination and/or charging (#92). */
  lateFeeRule?: ServicingLateFeeRule;
  /** Optional amounts the servicing system asked the borrower for, checked into `report.amountsAsked` (#154). */
  amountsAsked?: ServicingAmountAsked[];
  /** Optional subset of report sections to compute & return (#90). */
  include?: ServicingReportSection[];
}

export interface TilaPaymentRow {
  paymentNumber: number;
  paymentDate: string;
  paymentAmountCents: number;
  principalCents: number;
  interestCents: number;
  feesCents: number;
  balanceCents: number;
}

export interface TilaDisclosure {
  annualPercentageRatePct: number;
  annualPercentageRateBps: number;
  financeChargeCents: number;
  amountFinancedCents: number;
  totalOfPaymentsCents: number;
  prepaidFinanceChargeCents: number;
  paymentCount: number;
  paymentSchedule: TilaPaymentRow[];
  formattedDocument: string;
}

export interface BillPaymentSlice {
  depositId: string;
  effectiveDate: string;
  allocatedFeesCents: number;
  allocatedInterestCents: number;
  allocatedPrincipalCents: number;
  totalCents: number;
}

export interface ServicingBill {
  billNo: number;
  periodStart: string;
  openDate: string;
  dueDate: string;
  annualRateBps: number;
  annualRatePct?: number;
  openingBalanceCents: number;
  balanceModCents: number;
  scheduledInterestCents: number;
  scheduledFeesCents: number;
  scheduledPrincipalCents: number;
  totalDueCents: number;
  paidInterestCents: number;
  paidFeesCents: number;
  paidPrincipalCents: number;
  totalPaidCents: number;
  remainingDueCents: number;
  closingBalanceCents: number;
  status: 'PAID' | 'PARTIAL' | 'PAST_DUE' | 'OPEN' | 'UPCOMING';
  daysPastDue: number;
  splitPayment: boolean;
  payments: BillPaymentSlice[];
  changeIds: string[];
  /** Part of `totalPaidCents` that paid a late fee instead under `16 CFR § 444.4` (#154). */
  lateFeeCreditCents: number;
}

export interface ServicingFeeRecord {
  id: string;
  effectiveDate: string;
  amountCents: number;
  kind: DatedFeeKind;
  waivedDate?: string;
  paidCents: number;
  remainingUnpaidCents: number;
  paidByDepositIds: string[];
}

export interface DepositBillAllocation {
  billNo: number;
  dueDate: string;
  allocatedFeesCents: number;
  allocatedInterestCents: number;
  allocatedPrincipalCents: number;
  totalCents: number;
  billRemainingAfterCents: number;
}

export interface DepositAllocationTrace {
  depositId: string;
  effectiveDate: string;
  channel: string;
  note: string;
  grossAmountCents: number;
  refundedCents: number;
  netAppliedCents: number;
  excessToPrincipalCents: number;
  unallocatedExcessCents: number;
  allocatedFeesCents: number;
  allocatedInterestCents: number;
  allocatedPrincipalCents: number;
  loanPrincipalBeforeCents: number;
  loanPrincipalAfterCents: number;
  billsTouched: number[];
  billAllocations: DepositBillAllocation[];
  refunds: ServicingRefund[];
  active: boolean;
  appliedAsOfSnapshot: boolean;
  heldUntilDueDate?: string;
}

export interface ServicingHighlights {
  billingModel: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): when regular payments leave the interest-bearing balance (`'RECEIVED'` default, or `'DUE_DATE'`). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  allocationStrategy: AllocationStrategy;
  isPaidInFull: boolean;
  paidOffDate?: string;
  isPastDue: boolean;
  daysPastDue: number;
  hasOpenBills: boolean;
  openBillCount: number;
  hasOverpayment: boolean;
  overpaymentCents: number;
  hasRateOverrides: boolean;
  hasPaymentOverrides: boolean;
  hasBalanceModifications: boolean;
  hasTermExtension: boolean;
  hasFees: boolean;
  hasRefunds: boolean;
  paymentFrequency: PaymentFrequency;
  hasInterestOnly: boolean;
  hasBalloon: boolean;
  hasSkippedPeriods: boolean;
  hasDueDateOverrides: boolean;
  hasPreBillDays: boolean;
  accrualSuspended: boolean;
  isCanceled: boolean;
  /** Payoff balance owed when open, non-canceled, and strictly past the last non-zero due date (`0` otherwise, #241). */
  maturedBalanceCents: number;
}

export interface ServicingSummary {
  regularPaymentCents: number;
  remainingPrincipalCents: number;
  totalScheduledInterestCents: number;
  totalScheduledFeesCents: number;
  totalPaidCents: number;
  totalPaidPrincipalCents: number;
  totalPaidInterestCents: number;
  totalPaidFeesCents: number;
  unpaidFeesCents: number;
  totalInterestAdjustmentsCents: number;
  totalRefundedCents: number;
  totalForgivenCents: number;
  writtenOffSmallBalanceCents: number;
  totalPastDueCents: number;
  unallocatedOverpaymentCents: number;
  payoffQuoteCents: number;
  accruedInterestToSnapshotCents: number;
  perDiemMicroCents: number;
  lastSatisfiedBillNo: number | null;
  nextUpcomingDueDate: string | null;
  billsPaid: number;
  billsTotal: number;
  projectedPayoffDate?: string | null;
  projectedFinalPaymentCents?: number | null;
  projectedRemainingPayments: number;
  /** Unused interest credit applied against payoff (MOB early-payoff unused days, or excess unapplied interest credit from negative `interestAdjustments`/`FORGIVE`/opening across all 3 models, #74, #150). */
  unusedInterestCreditCents: number;
  /** Total early installment cash held unapplied until its due date under `earlyInstallments: 'ON_DUE_DATE'`. */
  heldEarlyPaymentsCents: number;
  /** Active regular payment currently in force on `snapshotDate` (#83). */
  currentPaymentCents: number;
  /** Unearned future scheduled interest paid early on an `AMORTIZED` loan (#80). */
  unearnedInterestPaidCents: number;
  /** Non-interest-bearing balance set aside via `SET_ASIDE` or `MODIFY` (#96). */
  setAsideCents: number;
  /** Unearned origination fee rebate credited on early payoff (when `originationFeeRebateMethod` is not `'NONE'`). */
  originationFeeRebateCents: number;
  /** Late-fee money that was also counted toward bills under `16 CFR § 444.4` (equals `sum(bills[].lateFeeCreditCents)`, #154). */
  lateFeeCreditCents: number;
  /** Principal balance that daily payoff interest accrues on as of `snapshotDate` (#238). */
  payoffAccrualPrincipalCents: number;
  /** Canonical maturity date: the term's last scheduled due date (`bill_dates.last()`, ISO `YYYY-MM-DD`, #245, ADR 0016). */
  maturityDate?: string | null;
}

/**
 * Note: When `input.include` (or `options.include` on `evaluateServicingPortfolio`) is specified,
 * unrequested top-level section keys are omitted from the serialized JSON at runtime rather than
 * filled with zeroed placeholder objects. Properties remain required on this type for strict
 * backward compatibility with full-report callers.
 */
export interface ServicingEvaluationReport {
  coreVersion: string;
  loanId: string;
  loanName: string;
  snapshotDate: string;
  highlights: ServicingHighlights;
  summary: ServicingSummary;
  tila: TilaDisclosure;
  bills: ServicingBill[];
  depositTraces: DepositAllocationTrace[];
  feeLedger: ServicingFeeRecord[];
  interestAdjustments: ServicingInterestAdjustmentRecord[];
  accrualLines: AccrualStretchLine[];
  closingSnapshot: ServicingOpeningState;
  markdownExplanation: string;
  warnings: ServicingWarning[];
  lateFees: ServicingLateFeeCheck[];
  modifications: ServicingModificationRecord[];
  /** Checked `amountsAsked` rows when supplied or explicitly requested via `include: ['AMOUNTS_ASKED']` (#154). */
  amountsAsked?: ServicingAmountAskedCheck[];
}

export interface PayoffScheduleDay {
  date: string;
  remainingPrincipalCents: number;
  accruedInterestCents: number;
  unpaidFeesCents: number;
  payoffQuoteCents: number;
}

export interface PayoffScheduleReport {
  coreVersion: string;
  loanId: string;
  fromDate: string;
  throughDate: string;
  days: PayoffScheduleDay[];
}

export type ServicingPortfolioItem =
  | {
      status: 'OK';
      loanId: string;
      report: ServicingEvaluationReport;
    }
  | {
      status: 'ERROR';
      loanId: string;
      error: string;
    };

export interface ServicingPortfolioTotals {
  loanCount: number;
  remainingPrincipalCents: number;
  setAsideCents: number;
  accruedInterestCents: number;
  unpaidFeesCents: number;
  totalPastDueCents: number;
  payoffQuoteCents: number;
}

export interface ServicingPortfolioOptions {
  include?: ServicingReportSection[];
}

export interface ServicingPortfolioReport {
  coreVersion: string;
  totalLoans: number;
  succeeded: number;
  failed: number;
  totals: ServicingPortfolioTotals;
  items: ServicingPortfolioItem[];
}

export interface FormalInvariantCheck {
  id: string;
  law: string;
  passed: boolean;
  verifier: string;
  detail: string;
}

export interface ProofEngineCapability {
  engine: string;
  tier: string;
  status: string;
  target: string;
  notes: string;
}

export interface ProofCertificateV1 {
  version: 'proof-certificate.v1';
  loanId: string;
  snapshotDate: string;
  /** `'CERTIFIED'` means internal runtime self-consistency & conservation invariants passed (not an external compliance audit). */
  status: 'CERTIFIED' | 'INVARIANT_FAILED';
  /** Clarifies scope (`'SELF_CONSISTENT_RUNTIME_INVARIANTS'`). */
  consistencyScope: string;
  /** True iff all runtime self-consistency invariant checks in `invariants` passed (does not run Kani/Verus SMT solvers at runtime). */
  allInvariantsProved: boolean;
  /** Count of non-fatal input warnings emitted during evaluation (#102). */
  warningCount: number;
  /** Sub-checks that were skipped or fell back to identity checks (empty `[]` when all independent checks ran, #117). */
  skippedChecks: string[];
  /** True when the independent `open_bills_closure_replay` check ran (#245 Item 4, ADR 0016). */
  closureChecked: boolean;
  coreVersion: string;
  invariants: FormalInvariantCheck[];
  engines: ProofEngineCapability[];
}

// --- Initialization & Core Functions ---

export declare function isCoreReady(): boolean;
export declare function init(moduleOrPath?: InitInput | Promise<InitInput>): Promise<void>;
export declare function initSync(module: SyncInitInput): void;

export declare function coreVersion(): string;
export declare function calculateFixedMonthly(request: FixedMonthlyInput | unknown): FixedMonthlySchedule | FixedMonthlyError;
export declare function calculateLoanSchedule(startDate: string, principalCents: number, annualRateBps: number, termMonths: number, annualRatePct?: number): FixedMonthlySchedule;
export declare function validateTransactionLog(log: unknown, catalog: unknown): TransactionLogResult;
export declare function verifyLoan(loanCase: VerifyCaseInput, asOf: string): VerifiedLoan;
export declare function verifyPortfolio(cases: VerifyCaseInput[], asOf: string): PortfolioReport;
export declare function explainLoanDifferences(loanCase: VerifyCaseInput, asOf: string): LoanDifferenceExplanation;
export declare function explainPortfolioDifferences(cases: VerifyCaseInput[], asOf: string): PortfolioExplanationReport;
export declare function replayFeeLedger(input: FeeLedgerInput): FeeLedgerResult;
export declare function compareFeeLedger(result: FeeLedgerResult, statement?: ServicerFeeStatement): FeeComparisonVerdict;
export declare function compareCalendars(startDate: string, endDate: string, principalCents: number, annualRateBps: number, roundingMode?: RoundingMode, annualRatePct?: number): CalendarComparisonReport;
export declare function compareRoundingModes(inputDecimal: string, decimals: number): RoundingComparisonReport;
export declare function simulateRoundingLifecycle(input: RoundingSimulationInput): RoundingSimulationReport;
export declare function inferRoundingPolicy(principalCents: number, annualRateBps: number, termMonths: number, observedInterestCents: number[], annualRatePct?: number, contractPaymentCents?: number | null): RoundingForensicsReport;
export declare function evaluatePaymentTiming(input: TimingEvaluationInput): TimingEvaluationReport;
export declare function inferPaymentTiming(input: TimingEvaluationInput, observedInterestCents: number): TimingForensicsReport;
export declare function checkCalendarAdditivity(startDate: string, midDate: string, endDate: string): CalendarAdditivityReport;
export declare function calculatePayoffQuote(principalCents: number, annualRateBps: number, lastPaymentDate: string, payoffDate: string, convention: DayCountConvention, roundingMode: RoundingMode, unpaidFeesCents?: number, annualRatePct?: number): PayoffQuoteReport;
export declare function replayDsiLoan(input: DsiInput): DsiReport;
export declare function evaluateDsiThreeView(input: DsiReamortInput): DsiReamortReport;
export declare function evaluateServicingLoan(input: ServicingLoanInput): ServicingEvaluationReport;
export declare function evaluateServicingPortfolio(inputs: ServicingLoanInput[], options?: ServicingPortfolioOptions): ServicingPortfolioReport;
export declare function generatePayoffSchedule(input: ServicingLoanInput, fromDate: string, throughDate: string): PayoffScheduleReport;
export interface CompareInterestMethodRule {
  label?: string;
  billingModel?: BillingModel;
  /** `MONTHLY_ON_BALANCE` only (#178): `'RECEIVED'` (default) or `'DUE_DATE'` (scheduled principal leaves interest basis on its due date). */
  regularPaymentsCountFrom?: RegularPaymentCountRule;
  convention?: DayCountConvention;
  roundingMode?: RoundingMode;
  earlyPaymentWindowDays?: number;
  partialMonths?: PartialMonthRule;
  creditUnusedDaysOnPayoff?: boolean;
  earlyInstallments?: EarlyInstallmentRule;
  interestRoundingRule?: DsiInterestRoundingRule;
}

export interface CompareInterestMethodsInput {
  loan: Partial<ServicingLoanInput> & {
    id?: string;
    name?: string;
    startDate: string;
    principalCents: number;
    termMonths: number;
  };
  deposits?: ServicingDeposit[];
  a: CompareInterestMethodRule;
  b: CompareInterestMethodRule;
  closeOn?: string;
}

export interface ComparedPaymentRow {
  depositId: string;
  effectiveDate: string;
  isClosingPayoff: boolean;
  aInterestCents: number;
  bInterestCents: number;
  interestDiffCents: number;
  aPrincipalCents: number;
  bPrincipalCents: number;
  principalDiffCents: number;
  aBalanceAfterCents: number;
  bBalanceAfterCents: number;
  balanceDiffCents: number;
  cause: string | null;
}

export interface ComparedPayoffSummary {
  closeOn: string;
  aPayoffCents: number;
  bPayoffCents: number;
  payoffDiffCents: number;
  aPayoffInterestCents: number;
  bPayoffInterestCents: number;
  payoffInterestDiffCents: number;
}

export interface CompareInterestMethodsReport {
  coreVersion: string;
  loanId: string;
  aLabel: string;
  bLabel: string;
  snapshotDate: string;
  payments: ComparedPaymentRow[];
  aTotalInterestCents: number;
  bTotalInterestCents: number;
  totalInterestDiffCents: number;
  aEndingPrincipalCents: number;
  bEndingPrincipalCents: number;
  endingPrincipalDiffCents: number;
  payoff?: ComparedPayoffSummary;
}

export interface MonthEndBucketActivity {
  chargedCents: number;
  paidCents: number;
  forgivenCents: number;
  waivedCents: number;
  refundedCents: number;
  correctedCents: number;
  netChangeCents: number;
}

export interface MonthEndBucketRollforward {
  openingCents: number;
  corrections: MonthEndBucketActivity;
  activity: MonthEndBucketActivity;
  closingCents: number;
}

export interface MonthEndTotalsInput {
  loan: ServicingLoanInput;
  from: string;
  through: string;
  enteredThrough?: string;
}

export interface MonthEndTotalsReport {
  coreVersion: string;
  loanId: string;
  from: string;
  through: string;
  enteredThrough: string;
  principal: MonthEndBucketRollforward;
  interest: MonthEndBucketRollforward;
  fees: MonthEndBucketRollforward;
}

export interface MonthEndPortfolioTotalsInput {
  loans: ServicingLoanInput[];
  from: string;
  through: string;
  enteredThrough?: string;
}

export type MonthEndPortfolioItem =
  | {
      status: 'OK';
      loanId: string;
      report: MonthEndTotalsReport;
    }
  | {
      status: 'ERROR';
      loanId: string;
      error: string;
    };

export interface MonthEndPortfolioTotalsReport {
  coreVersion: string;
  from: string;
  through: string;
  enteredThrough: string;
  totalLoans: number;
  succeeded: number;
  failed: number;
  principal: MonthEndBucketRollforward;
  interest: MonthEndBucketRollforward;
  fees: MonthEndBucketRollforward;
  items: MonthEndPortfolioItem[];
}

export interface OwnerShareSpec {
  id: string;
  shareBps: number;
  from?: string;
  until?: string;
}

export interface OwnerSplitCashFlow {
  depositId: string;
  effectiveDate: string;
  feesCents: number;
  interestCents: number;
  principalCents: number;
  principalBeforeCents?: number;
  daysInPeriod?: number;
}

export type OwnerSplitFeesRecipient = 'OWNERS' | 'SERVICER';

export interface SplitBetweenOwnersInput {
  report?: ServicingEvaluationReport;
  payments?: OwnerSplitCashFlow[];
  owners: OwnerShareSpec[];
  servicingFeeAnnualBps?: number;
  servicingFeeAnnualPct?: number;
  servicingFeeYearDays?: number;
  /** Optional day-count convention for servicing fee strip accrual (e.g. `'THIRTY_360'` for 1/12 monthly strip, #121). */
  servicingFeeConvention?: DayCountConvention;
  /** Who receives payment fees (`'OWNERS'` default, or `'SERVICER'`, #121). */
  lateFeesTo?: OwnerSplitFeesRecipient;
  roundingMode?: RoundingMode;
}

export interface OwnerPaymentShare {
  ownerId: string;
  shareBps: number;
  feesCents: number;
  interestCents: number;
  principalCents: number;
  totalCents: number;
}

export interface OwnerSplitPaymentRow {
  depositId: string;
  effectiveDate: string;
  feesCents: number;
  servicerFeesCents: number;
  grossInterestCents: number;
  servicingFeeCents: number;
  netInterestCents: number;
  principalCents: number;
  shares: OwnerPaymentShare[];
}

export interface OwnerTotalSummary {
  ownerId: string;
  feesCents: number;
  interestCents: number;
  principalCents: number;
  totalCents: number;
}

export interface SplitBetweenOwnersReport {
  coreVersion: string;
  loanId: string;
  totalServicingFeeCents: number;
  totalServicerFeesCents: number;
  payments: OwnerSplitPaymentRow[];
  ownerTotals: OwnerTotalSummary[];
}

export interface FindModificationTermsInput {
  loan: ServicingLoanInput;
  effectiveDate: string;
  firstDueDate: string;
  targetPaymentCents: number;
  minAnnualRatePct?: number;
  maxAddedPayments?: number;
  maxTotalPayments?: number;
  maxSetAsideCents?: number;
  unpaidInterest?: ModifyUnpaidInterestRule;
  pastDueBills?: ModifyPastDueBillsRule;
  rateStepBps?: number;
}

export interface FindModificationTermsReport {
  coreVersion: string;
  loanId: string;
  reachedTarget: boolean;
  targetPaymentCents: number;
  achievedPaymentCents: number;
  annualRatePct: number;
  payments: number;
  newPrincipalCents: number;
  setAsideCents: number;
  lastDueDate: string;
  lastPaymentCents: number;
  totalRemainingInterestCents: number;
  proposedChange: ServicingChange;
}

export declare function certifyServicingLoan(input: ServicingLoanInput): ProofCertificateV1;
export declare function compareInterestMethods(input: CompareInterestMethodsInput): CompareInterestMethodsReport;
export declare function monthEndTotals(input: MonthEndTotalsInput): MonthEndTotalsReport;
export declare function monthEndPortfolioTotals(input: MonthEndPortfolioTotalsInput): MonthEndPortfolioTotalsReport;
export declare function splitBetweenOwners(input: SplitBetweenOwnersInput): SplitBetweenOwnersReport;
export declare function findModificationTerms(input: FindModificationTermsInput): FindModificationTermsReport;

// --- Phase A: Closed-End Extensions (Appendix J, M-3, D-4, Compounding, E-1) ---

export type AprUnitPeriod =
  | 'MONTHLY'
  | 'SEMI_MONTHLY'
  | 'BI_WEEKLY'
  | 'WEEKLY'
  | 'EVERY_FOUR_WEEKS'
  | 'BI_MONTHLY'
  | 'QUARTERLY'
  | 'SEMI_ANNUAL'
  | 'ANNUAL'
  | 'SINGLE_PAYMENT'
  | 'CUSTOM_DAYS'
  | 'CUSTOM_MONTHS';

export interface DatedCashFlow {
  date: string;
  amountCents: number;
}

/**
 * Single-payment APR unit-period basis per Reg Z Appendix J `(b)(5)(vi)`.
 * `'ACTUAL_DAYS'` uses `365 / actual_days` for terms under one year; terms of one year or more
 * always follow `(b)(5)(v)` (`months / 12` for whole leftover months, `days / 365` otherwise).
 */
export type SinglePaymentBasis = 'WHOLE_MONTHS' | 'ACTUAL_DAYS';

export interface DatedAprInput {
  advances: DatedCashFlow[];
  payments: DatedCashFlow[];
  prepaidFinanceChargeCents?: number;
  unitPeriod?: AprUnitPeriod | null;
  customPeriodLength?: number | null;
  singlePaymentBasis?: SinglePaymentBasis | null;
}

export interface DatedAprReport {
  annualPercentageRatePct: number;
  annualPercentageRateBps: number;
  periodsPerYear: number;
  startOfTerm: string;
  totalAdvancesCents: number;
  amountFinancedCents: number;
  totalOfPaymentsCents: number;
  financeChargeCents: number;
  advanceCount: number;
  paymentCount: number;
}

export type OddDaysPlacement = 'UNIFIED' | 'BEFORE_FULL_MONTHS' | 'AFTER_FULL_MONTHS';
export type InterestCompounding = 'NONE' | 'DAILY' | 'MONTHLY' | 'SEMI_ANNUAL';

export interface PeriodInterestInput {
  startDate: string;
  endDate: string;
  principalCents: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
  convention?: DayCountConvention;
  roundingMode?: RoundingMode;
  oddDaysPlacement?: OddDaysPlacement;
  ignoreLeapDay?: boolean;
  interestCompounding?: InterestCompounding;
  dueDay?: number | null;
}

export interface PeriodInterestReport {
  startDate: string;
  endDate: string;
  principalCents: number;
  annualRatePct: number;
  convention: DayCountConvention;
  roundingMode: RoundingMode;
  oddDaysPlacement: OddDaysPlacement;
  ignoreLeapDay: boolean;
  interestCompounding: InterestCompounding;
  fullMonths: number;
  oddDays: number;
  leapDaysIgnored: number;
  simpleInterestCents: number;
  interestCents: number;
  compoundingDeltaCents: number;
  effectiveAnnualRatePct: number;
}

export type PrecomputedRebateMethod = 'ACTUARIAL' | 'RULE_OF_78';

export interface PrecomputedRebateInput {
  principalCents: number;
  totalPrecomputedInterestCents: number;
  totalMonths: number;
  elapsedMonths: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
  method?: PrecomputedRebateMethod;
  roundingMode?: RoundingMode;
}

export interface PrecomputedRebateReport {
  method: PrecomputedRebateMethod;
  totalMonths: number;
  elapsedMonths: number;
  remainingMonths: number;
  totalPrecomputedInterestCents: number;
  earnedInterestCents: number;
  unearnedRebateCents: number;
  warnings: string[];
}

export declare function calculateDatedApr(input: DatedAprInput): DatedAprReport;
export declare function calculatePeriodInterest(input: PeriodInterestInput): PeriodInterestReport;
export declare function calculatePrecomputedRebate(input: PrecomputedRebateInput): PrecomputedRebateReport;

// --- Phase B: Mortgage Servicing (RESPA Escrow, HPA PMI/MIP, ARM, Buydowns) ---

export interface EscrowDisbursement {
  month: number;
  amountCents: number;
  label?: string;
}

export interface RespaEscrowInput {
  startingBalanceCents: number;
  monthlyDepositCents?: number | null;
  cushionMonths?: number | null;
  startMonth?: number | null;
  disbursements: EscrowDisbursement[];
  shortageSpreadMonths?: number | null;
  roundingMode?: RoundingMode;
}

export interface RespaEscrowMonthRow {
  step: number;
  month: number;
  trialBalanceCents: number;
  targetBalanceCents: number;
  openingBalanceCents: number;
  depositCents: number;
  disbursementCents: number;
  endingBalanceCents: number;
}

export interface RespaEscrowReport {
  startMonth: number;
  cushionMonths: number;
  annualDisbursementsCents: number;
  baseMonthlyDepositCents: number;
  targetCushionCents: number;
  lowestTrialBalanceCents: number;
  requiredStartingBalanceCents: number;
  actualStartingBalanceCents: number;
  varianceCents: number;
  shortageCents: number;
  surplusCents: number;
  deficiencyCents: number;
  surplusRefundRequired: boolean;
  shortageMonthlyRecoveryCents: number;
  recommendedMonthlyPaymentCents: number;
  months: RespaEscrowMonthRow[];
}

export type PmiType = 'BORROWER_PAID_CONVENTIONAL' | 'FHA_MIP';

export interface PmiScheduleInput {
  startDate: string;
  originalPropertyValueCents: number;
  originalLoanAmountCents: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
  termMonths: number;
  pmiAnnualRateBps: number;
  pmiType?: PmiType;
  fhaUpfrontMipBps?: number | null;
  roundingMode?: RoundingMode;
}

export interface PmiPeriodRow {
  period: number;
  dueDate: string;
  openingBalanceCents: number;
  closingBalanceCents: number;
  ltvBps: number;
  pmiActive: boolean;
  monthlyPmiCents: number;
}

export interface PmiScheduleReport {
  pmiType: PmiType;
  originalLtvBps: number;
  upfrontMipCents: number;
  borrowerRequest80Period: number | null;
  borrowerRequest80Date: string | null;
  autoTermination78Period: number | null;
  autoTermination78Date: string | null;
  midpointPeriod: number;
  effectiveAutoTerminationPeriod: number | null;
  effectiveAutoTerminationDate: string | null;
  lifeOfLoanMip: boolean;
  totalPmiPaidCents: number;
  periods: PmiPeriodRow[];
}

export interface ArmIndexObservation {
  effectivePeriod: number;
  indexBps: number;
}

export interface ArmScheduleInput {
  startDate: string;
  principalCents: number;
  termMonths: number;
  initialAnnualRateBps?: number;
  initialAnnualRatePct?: number | null;
  fixedPeriods: number;
  adjustmentIntervalPeriods: number;
  marginBps: number;
  indexRatesBps?: ArmIndexObservation[];
  initialCapBps: number;
  periodicCapBps: number;
  lifetimeCapBps: number;
  lifetimeFloorBps?: number;
  rateRoundingIncrementPct?: number | null;
  paymentCapBps?: number | null;
  negAmortCapPct?: number | null;
  roundingMode?: RoundingMode;
}

export interface ArmPeriodRow {
  period: number;
  dueDate: string;
  annualRateBps: number;
  annualRatePct: number;
  isReset: boolean;
  recastReason: string | null;
  openingBalanceCents: number;
  interestCents: number;
  principalCents: number;
  paymentCents: number;
  closingBalanceCents: number;
}

export interface ArmScheduleReport {
  initialAnnualRateBps: number;
  lifetimeCeilingBps: number;
  lifetimeFloorBps: number;
  totalInterestCents: number;
  totalPaymentCents: number;
  maxRateBps: number;
  minRateBps: number;
  peakBalanceCents: number;
  negAmortRecastPeriods: number[];
  periods: ArmPeriodRow[];
}

export interface BuydownScheduleInput {
  startDate: string;
  principalCents: number;
  termMonths: number;
  noteAnnualRateBps?: number;
  noteAnnualRatePct?: number | null;
  yearlyReductionsBps: number[];
  roundingMode?: RoundingMode;
}

export interface BuydownPeriodRow {
  period: number;
  dueDate: string;
  noteRateBps: number;
  effectiveRateBps: number;
  notePaymentCents: number;
  borrowerPaymentCents: number;
  subsidyDrawCents: number;
  subsidyBalanceAfterCents: number;
}

export interface BuydownScheduleReport {
  noteAnnualRateBps: number;
  noteMonthlyPaymentCents: number;
  totalSubsidyEscrowCents: number;
  totalBorrowerPaymentsCents: number;
  totalNotePaymentsCents: number;
  endingSubsidyBalanceCents: number;
  periods: BuydownPeriodRow[];
}

export interface MortgageInvariantCheck {
  id: string;
  passed: boolean;
  detail: string;
}

export interface MortgageCertificationInput {
  escrow?: RespaEscrowInput | null;
  pmi?: PmiScheduleInput | null;
  arm?: ArmScheduleInput | null;
  buydown?: BuydownScheduleInput | null;
}

export interface MortgageCertificationReport {
  status: string;
  allInvariantsProved: boolean;
  invariants: MortgageInvariantCheck[];
}

export declare function analyzeRespaEscrow(input: RespaEscrowInput): RespaEscrowReport;
export declare function evaluatePmiSchedule(input: PmiScheduleInput): PmiScheduleReport;
export declare function evaluateArmSchedule(input: ArmScheduleInput): ArmScheduleReport;
export declare function evaluateBuydownSchedule(input: BuydownScheduleInput): BuydownScheduleReport;
export declare function certifyMortgageServicing(input: MortgageCertificationInput): MortgageCertificationReport;

// --- Phase C: Revolving Credit, Credit Cards & HELOCs ---

export type RevolvingBalanceMethod =
  | 'AVERAGE_DAILY_BALANCE'
  | 'DAILY_BALANCE'
  | 'ADJUSTED_BALANCE'
  | 'PREVIOUS_BALANCE';

export type RevolvingBucketKind = 'PURCHASE' | 'CASH_ADVANCE' | 'BALANCE_TRANSFER' | 'PROMO';
export type RevolvingTxKind = 'CHARGE' | 'PAYMENT' | 'FEE' | 'CREDIT';

export interface RevolvingBucketInput {
  id: string;
  kind?: RevolvingBucketKind;
  openingBalanceCents?: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
  graceEligible?: boolean | null;
}

export interface RevolvingTransaction {
  date: string;
  kind: RevolvingTxKind;
  amountCents: number;
  bucketId?: string | null;
}

export interface RevolvingCycleInput {
  cycleStartDate: string;
  cycleEndDate: string;
  balanceMethod?: RevolvingBalanceMethod;
  yearBasisDays?: number | null;
  creditLimitCents?: number | null;
  priorStatementBalanceCents?: number;
  priorMinPaymentDueCents?: number;
  priorStatementPaidInFull?: boolean;
  minPaymentFloorCents?: number | null;
  minPaymentPctBps?: number | null;
  roundingMode?: RoundingMode;
  buckets: RevolvingBucketInput[];
  transactions?: RevolvingTransaction[];
}

export interface RevolvingBucketResult {
  id: string;
  kind: RevolvingBucketKind;
  annualRateBps: number;
  graceEligible: boolean;
  graceApplied: boolean;
  openingBalanceCents: number;
  chargesCents: number;
  feesCents: number;
  creditsCents: number;
  paymentsMinimumCents: number;
  paymentsExcessCents: number;
  totalPaymentsCents: number;
  averageDailyBalanceCents: number;
  interestCents: number;
  closingBalanceCents: number;
}

export interface RevolvingCycleReport {
  cycleStartDate: string;
  cycleEndDate: string;
  cycleDays: number;
  balanceMethod: RevolvingBalanceMethod;
  gracePeriodSatisfied: boolean;
  trailingInterestActive: boolean;
  openingTotalCents: number;
  totalChargesCents: number;
  totalFeesCents: number;
  totalCreditsCents: number;
  totalPaymentsCents: number;
  minimumPaymentAllocatedCents: number;
  excessPaymentAllocatedCents: number;
  totalInterestCents: number;
  closingTotalCents: number;
  newMinimumPaymentDueCents: number;
  lateFeeTriggered: boolean;
  overLimit: boolean;
  buckets: RevolvingBucketResult[];
}

export interface HelocDraw {
  period: number;
  amountCents: number;
}

export interface HelocRateReset {
  effectivePeriod: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
}

export interface HelocScheduleInput {
  startDate: string;
  creditLimitCents: number;
  openingBalanceCents?: number;
  drawMonths: number;
  repaymentMonths: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
  drawMinPctBps?: number | null;
  draws?: HelocDraw[];
  rateResets?: HelocRateReset[];
  roundingMode?: RoundingMode;
}

export interface HelocPeriodRow {
  period: number;
  dueDate: string;
  phase: string;
  annualRateBps: number;
  openingBalanceCents: number;
  drawCents: number;
  interestCents: number;
  principalCents: number;
  paymentCents: number;
  closingBalanceCents: number;
}

export interface HelocScheduleReport {
  creditLimitCents: number;
  drawMonths: number;
  repaymentMonths: number;
  peakBalanceCents: number;
  balanceAtRepaymentStartCents: number;
  totalDrawsCents: number;
  totalInterestCents: number;
  totalPaymentCents: number;
  periods: HelocPeriodRow[];
}

export interface RevolvingInvariantCheck {
  id: string;
  passed: boolean;
  detail: string;
}

export interface RevolvingCertificationInput {
  cycle?: RevolvingCycleInput | null;
  heloc?: HelocScheduleInput | null;
}

export interface RevolvingCertificationReport {
  status: string;
  allInvariantsProved: boolean;
  invariants: RevolvingInvariantCheck[];
}

export declare function evaluateRevolvingCycle(input: RevolvingCycleInput): RevolvingCycleReport;
export declare function evaluateHelocSchedule(input: HelocScheduleInput): HelocScheduleReport;
export declare function certifyRevolvingAccount(input: RevolvingCertificationInput): RevolvingCertificationReport;

// --- Phase D: Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing ---

export interface FacilityEvent {
  period: number;
  amountMinorUnits: number;
}

export interface FacilityTranche {
  id: string;
  priority: number;
  principalMinorUnits: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
}

export interface CreditFacilityInput {
  startDate: string;
  commitmentMinorUnits: number;
  currencyMinorUnits?: number | null;
  termMonths: number;
  annualRateBps?: number;
  annualRatePct?: number | null;
  undrawnFeeBps?: number;
  interestReserveMinorUnits?: number;
  convention?: DayCountConvention;
  roundingMode?: RoundingMode;
  draws?: FacilityEvent[];
  repayments?: FacilityEvent[];
  tranches?: FacilityTranche[];
}

export interface TrancheAllocation {
  id: string;
  priority: number;
  principalPaidMinorUnits: number;
  endingBalanceMinorUnits: number;
}

export interface CreditFacilityPeriodRow {
  period: number;
  dueDate: string;
  openingDrawnMinorUnits: number;
  drawMinorUnits: number;
  repaymentMinorUnits: number;
  drawnBalanceMinorUnits: number;
  undrawnBalanceMinorUnits: number;
  interestMinorUnits: number;
  undrawnFeeMinorUnits: number;
  interestFromReserveMinorUnits: number;
  cashInterestDueMinorUnits: number;
  reserveRemainingMinorUnits: number;
  trancheAllocations: TrancheAllocation[];
}

export interface CreditFacilityReport {
  currencyMinorUnits: number;
  commitmentMinorUnits: number;
  totalDrawnMinorUnits: number;
  totalRepaidMinorUnits: number;
  endingDrawnMinorUnits: number;
  totalInterestMinorUnits: number;
  totalUndrawnFeesMinorUnits: number;
  totalReserveUsedMinorUnits: number;
  endingReserveMinorUnits: number;
  periods: CreditFacilityPeriodRow[];
}

export interface McaFactorLoanInput {
  startDate: string;
  advanceAmountMinorUnits: number;
  factorRateMillionths: number;
  paymentCount: number;
  paymentFrequencyDays: number;
  originationFeeMinorUnits?: number;
  holdbackBps?: number | null;
  currencyMinorUnits?: number | null;
  roundingMode?: RoundingMode;
}

export interface McaPaymentRow {
  period: number;
  dueDate: string;
  paymentMinorUnits: number;
  remainingPaybackMinorUnits: number;
}

export interface McaFactorLoanReport {
  currencyMinorUnits: number;
  advanceAmountMinorUnits: number;
  netFundedMinorUnits: number;
  factorRateMillionths: number;
  paybackAmountMinorUnits: number;
  financeChargeMinorUnits: number;
  regularPaymentMinorUnits: number;
  finalPaymentMinorUnits: number;
  imputedAprPct: number;
  imputedAprBps: number;
  schedule: McaPaymentRow[];
}

export type LeaseClassification = 'FINANCE' | 'OPERATING';
export type LeasePaymentTiming = 'END_OF_PERIOD' | 'BEGINNING_OF_PERIOD';

export interface LeaseScheduleInput {
  startDate: string;
  termMonths: number;
  monthlyLeasePaymentMinorUnits: number;
  discountRateBps?: number;
  discountRatePct?: number | null;
  classification?: LeaseClassification;
  paymentTiming?: LeasePaymentTiming;
  initialDirectCostsMinorUnits?: number;
  prepaidLeaseMinorUnits?: number;
  leaseIncentivesMinorUnits?: number;
  guaranteedResidualMinorUnits?: number;
  currencyMinorUnits?: number | null;
  roundingMode?: RoundingMode;
}

export interface LeasePeriodRow {
  period: number;
  dueDate: string;
  openingLiabilityMinorUnits: number;
  leasePaymentMinorUnits: number;
  interestExpenseMinorUnits: number;
  liabilityReductionMinorUnits: number;
  closingLiabilityMinorUnits: number;
  rouAmortizationMinorUnits: number;
  closingRouAssetMinorUnits: number;
  totalLeaseExpenseMinorUnits: number;
}

export interface LeaseScheduleReport {
  classification: LeaseClassification;
  paymentTiming: LeasePaymentTiming;
  currencyMinorUnits: number;
  initialLeaseLiabilityMinorUnits: number;
  initialRouAssetMinorUnits: number;
  straightLineMonthlyExpenseMinorUnits: number;
  totalLeasePaymentsMinorUnits: number;
  totalInterestExpenseMinorUnits: number;
  totalRouAmortizationMinorUnits: number;
  totalLeaseExpenseMinorUnits: number;
  periods: LeasePeriodRow[];
}

export declare function evaluateCreditFacility(input: CreditFacilityInput): CreditFacilityReport;
export declare function evaluateMcaFactorLoan(input: McaFactorLoanInput): McaFactorLoanReport;
export declare function evaluateLeaseSchedule(input: LeaseScheduleInput): LeaseScheduleReport;

export declare const BUILT_IN_FEE_CATALOG: readonly FeeRuleDefinition[];
export declare function mergeFeeRules(overrides?: FeeRuleDefinition[]): FeeRuleDefinition[];
