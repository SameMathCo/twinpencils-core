//! Full Servicing calculation engine (pure deterministic Rust).
//! Implements amortization schedules, bill generation, deposit traces,
//! payment allocation strategies (FIFO / LIFO / CustomOrder / EqualDistribution),
//! dated fees, dated loan changes, mid-life onboarding, contract payment terms,
//! hand-checkable accrual stretch lines, daily payoff letter schedules, batch servicing,
//! and Regulation Z Appendix J TILA APR disclosures.

mod analytics;
mod engine;
mod engine_amort;
mod engine_dsi;
mod engine_mob;
mod handoff;
mod helpers;
mod late_fees;
mod post_loop;
mod projection;
mod rate_timeline;
mod refunds_and_reopen;
mod schedule_state;
mod setup;
mod types;

pub(crate) use self::engine::{
    build_small_balance_probe_base, evaluate_servicing_loan_with_opts,
    small_balance_candidate_dates,
};

pub use self::analytics::{
    compare_interest_methods, compare_interest_methods_from_json, evaluate_servicing_portfolio,
    evaluate_servicing_portfolio_values, evaluate_servicing_portfolio_with_options,
    find_modification_terms, generate_payoff_schedule, month_end_portfolio_totals,
    month_end_totals, split_between_owners, CompareInterestMethodRule,
    CompareInterestMethodsInput, CompareInterestMethodsReport, ComparedPaymentRow,
    ComparedPayoffSummary, FindModificationTermsInput, FindModificationTermsReport,
    MonthEndBucketActivity, MonthEndBucketRollforward, MonthEndPortfolioItem,
    MonthEndPortfolioTotalsInput, MonthEndPortfolioTotalsReport, MonthEndTotalsInput,
    MonthEndTotalsReport, OwnerPaymentShare, OwnerShareSpec, OwnerSplitCashFlow,
    OwnerSplitFeesRecipient, OwnerSplitPaymentRow, OwnerTotalSummary, SplitBetweenOwnersInput,
    SplitBetweenOwnersReport,
};
pub use self::engine::evaluate_servicing_loan;
pub use self::helpers::diagnose_json_value_error;
pub use self::types::{
    AddToPrincipalAmount, AllocationStrategy, BillPaymentSlice, BillingModel, DatedFeeKind,
    DepositAllocationTrace, DepositBillAllocation, DepositExcessPolicy, EarlyInstallmentRule,
    LateFeeCalcMode, ModifyPastDueBillsRule, ModifyUnpaidInterestRule, OriginationFeeRebateMethod,
    PartialMonthMode, PartialMonthRule, PaymentFrequency, PayoffScheduleDay, PayoffScheduleReport,
    RateChangePaymentRule, RefundMode, RegularPaymentCountRule, ServicingAmountAsked,
    ServicingAmountAskedCheck, ServicingBalanceMod, ServicingBill, ServicingChange,
    ServicingDatedFee, ServicingDeposit, ServicingDueDateOverride, ServicingEvaluationReport,
    ServicingFeeItem, ServicingFeeRecord, ServicingHighlights, ServicingInterestAdjustment,
    ServicingInterestAdjustmentRecord, ServicingLateFeeCalculation, ServicingLateFeeCheck,
    ServicingLateFeeRule, ServicingLoanInput, ServicingModificationRecord,
    ServicingOpeningPrepaidPeriod, ServicingOpeningState, ServicingOpeningUnpaidBill,
    ServicingPaymentOverride, ServicingPortfolioItem, ServicingPortfolioOptions,
    ServicingPortfolioReport, ServicingPortfolioTotals, ServicingRateOverride, ServicingRefund,
    ServicingReportSection, ServicingSummary, ServicingWarning, SetAsideDueOn, SkipInterestRule,
    TermChangePaymentRule, UnusedDaysCredit, WaterfallScope,
};
pub(crate) use self::types::ChargedAhead;

pub(crate) use self::engine::{
    as_known_on_day, evaluate_servicing_loan_post_snapshot_replay,
    evaluate_servicing_loan_uncertified,
};
pub(crate) use self::helpers::{
    bill_delinquency_limit_cents, bill_pct_rule_base, calc_origination_fee_rebate, cash_to_catch_up,
    cash_to_clear_principal, fees_only, payment_order, pct_rule_status_remaining,
    solve_level_payment_on_dates, split_period_mods,
};
pub(crate) use self::rate_timeline::{
    build_effective_rate_timeline, mob_accrue_across_rates_and_anchors, mob_period_rate_plan,
    mob_whole_period_share_at, std_period_min_days,
};
pub(crate) use self::types::with_pending_changes;
