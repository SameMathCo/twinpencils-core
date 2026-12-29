// Package twinpencils provides zero-dependency cgo bindings for the hardened
// TwinPencils Core C ABI (v1), exposing all 43 v0.25.0 core APIs plus metadata.
package twinpencils

/*
#cgo CFLAGS: -I../../crates/twinpencils-ffi/include
#include "twinpencils_ffi.h"
#include <stdlib.h>
*/
import "C"

import (
	"encoding/json"
	"fmt"
	"strings"
	"unsafe"
)

// Status codes returned by libtwinpencils_ffi.
const (
	StatusOK               int32 = 0
	StatusErrNullPointer   int32 = 1
	StatusErrInvalidUTF8   int32 = 2
	StatusErrInvalidJSON   int32 = 3
	StatusErrEngine        int32 = 4
	StatusErrInternalPanic int32 = 5
)

// Error represents a structured failure returned by the C ABI or pre-flight guard.
type Error struct {
	Status  int32
	Message string
}

func (e *Error) Error() string {
	return fmt.Sprintf("twinpencils FFI error (status=%d): %s", e.Status, e.Message)
}

func cBytes(s string, name string) (*C.uint8_t, C.size_t, func(), error) {
	if strings.IndexByte(s, 0) >= 0 {
		return nil, 0, func() {}, &Error{
			Status:  StatusErrInvalidUTF8,
			Message: fmt.Sprintf("embedded NUL byte is not allowed in %q", name),
		}
	}
	if len(s) == 0 {
		return nil, 0, func() {}, nil
	}
	buf := C.CBytes([]byte(s))
	cleanup := func() { C.free(buf) }
	return (*C.uint8_t)(buf), C.size_t(len(s)), cleanup, nil
}

func quoteEnum(val string, name string) (string, error) {
	b, err := json.Marshal(val)
	if err != nil {
		return "", &Error{Status: StatusErrInvalidJSON, Message: fmt.Sprintf("marshal %s: %v", name, err)}
	}
	return string(b), nil
}

func consumeRaw(res C.TwinPencilsResult) (string, error) {
	defer C.twinpencils_result_free(res)
	if int32(res.status) == StatusOK {
		if res.data == nil || res.data_len == 0 {
			return "", nil
		}
		return C.GoStringN(res.data, C.int(res.data_len)), nil
	}
	msg := fmt.Sprintf("status=%d", int32(res.status))
	if res.error != nil && res.error_len > 0 {
		msg = C.GoStringN(res.error, C.int(res.error_len))
	}
	return "", &Error{Status: int32(res.status), Message: msg}
}

func boolToU8(b bool) C.uint8_t {
	if b {
		return 1
	}
	return 0
}

// ABIVersion returns the C ABI version implemented by libtwinpencils_ffi.
func ABIVersion() uint32 {
	return uint32(C.twinpencils_abi_version())
}

// MaxMonetaryCents returns the maximum supported monetary magnitude in cents.
func MaxMonetaryCents() int64 {
	return int64(C.twinpencils_max_monetary_cents())
}

// 1. Version, Fixed Monthly Contract & General Schedule (3)

func CoreVersion() (string, error) {
	return consumeRaw(C.twinpencils_core_version())
}

func CalculateFixedMonthlyJSON(requestJSON string) (string, error) {
	rp, rn, rc, err := cBytes(requestJSON, "request")
	if err != nil {
		return "", err
	}
	defer rc()
	return consumeRaw(C.twinpencils_calculate_fixed_monthly_json(rp, rn))
}

func CalculateLoanScheduleJSON(
	startDate string,
	principalCents int64,
	annualRateBps int64,
	termMonths uint32,
	annualRatePct *float64,
) (string, error) {
	sp, sn, sc, err := cBytes(startDate, "start_date")
	if err != nil {
		return "", err
	}
	defer sc()
	hasPct := annualRatePct != nil
	pctVal := 0.0
	if hasPct {
		pctVal = *annualRatePct
	}
	return consumeRaw(C.twinpencils_calculate_loan_schedule_json(
		sp, sn,
		C.int64_t(principalCents),
		C.int64_t(annualRateBps),
		C.uint32_t(termMonths),
		boolToU8(hasPct),
		C.double(pctVal),
	))
}

// 2. Transaction Log Conformance (1)

func ValidateTransactionLogJSON(logJSON, catalogJSON string) (string, error) {
	lp, ln, lc, err := cBytes(logJSON, "log")
	if err != nil {
		return "", err
	}
	defer lc()
	cp, cn, cc, err := cBytes(catalogJSON, "catalog")
	if err != nil {
		return "", err
	}
	defer cc()
	return consumeRaw(C.twinpencils_validate_transaction_log_json(lp, ln, cp, cn))
}

// 3. Verification & Difference Explanation (4)

func VerifyLoanJSON(caseJSON, asOf string) (string, error) {
	cp, cn, cc, err := cBytes(caseJSON, "case")
	if err != nil {
		return "", err
	}
	defer cc()
	ap, an, ac, err := cBytes(asOf, "as_of")
	if err != nil {
		return "", err
	}
	defer ac()
	return consumeRaw(C.twinpencils_verify_loan_json(cp, cn, ap, an))
}

func VerifyPortfolioJSON(casesJSON, asOf string) (string, error) {
	cp, cn, cc, err := cBytes(casesJSON, "cases")
	if err != nil {
		return "", err
	}
	defer cc()
	ap, an, ac, err := cBytes(asOf, "as_of")
	if err != nil {
		return "", err
	}
	defer ac()
	return consumeRaw(C.twinpencils_verify_portfolio_json(cp, cn, ap, an))
}

func ExplainLoanDifferencesJSON(caseJSON, asOf string) (string, error) {
	cp, cn, cc, err := cBytes(caseJSON, "case")
	if err != nil {
		return "", err
	}
	defer cc()
	ap, an, ac, err := cBytes(asOf, "as_of")
	if err != nil {
		return "", err
	}
	defer ac()
	return consumeRaw(C.twinpencils_explain_loan_differences_json(cp, cn, ap, an))
}

func ExplainPortfolioDifferencesJSON(casesJSON, asOf string) (string, error) {
	cp, cn, cc, err := cBytes(casesJSON, "cases")
	if err != nil {
		return "", err
	}
	defer cc()
	ap, an, ac, err := cBytes(asOf, "as_of")
	if err != nil {
		return "", err
	}
	defer ac()
	return consumeRaw(C.twinpencils_explain_portfolio_differences_json(cp, cn, ap, an))
}

// 4. Fee Ledger Replay & Comparison (2)

func ReplayFeeLedgerJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_replay_fee_ledger_json(ip, in))
}

func CompareFeeLedgerJSON(resultJSON, statementJSON string) (string, error) {
	rp, rn, rc, err := cBytes(resultJSON, "result")
	if err != nil {
		return "", err
	}
	defer rc()
	sp, sn, sc, err := cBytes(statementJSON, "statement")
	if err != nil {
		return "", err
	}
	defer sc()
	return consumeRaw(C.twinpencils_compare_fee_ledger_json(rp, rn, sp, sn))
}

// 5. Day-Count Calendars & Payoff Quotes (3)

func CompareCalendarsJSON(
	startDate, endDate string,
	principalCents, annualRateBps int64,
	roundingMode string,
	annualRatePct *float64,
) (string, error) {
	sp, sn, sc, err := cBytes(startDate, "start_date")
	if err != nil {
		return "", err
	}
	defer sc()
	ep, en, ec, err := cBytes(endDate, "end_date")
	if err != nil {
		return "", err
	}
	defer ec()
	rmJSON, err := quoteEnum(roundingMode, "rounding_mode")
	if err != nil {
		return "", err
	}
	mp, mn, mc, err := cBytes(rmJSON, "rounding_mode")
	if err != nil {
		return "", err
	}
	defer mc()
	hasPct := annualRatePct != nil
	pctVal := 0.0
	if hasPct {
		pctVal = *annualRatePct
	}
	return consumeRaw(C.twinpencils_compare_calendars_json(
		sp, sn, ep, en,
		C.int64_t(principalCents),
		C.int64_t(annualRateBps),
		mp, mn,
		boolToU8(hasPct),
		C.double(pctVal),
	))
}

func CheckCalendarAdditivityJSON(startDate, midDate, endDate string) (string, error) {
	sp, sn, sc, err := cBytes(startDate, "start_date")
	if err != nil {
		return "", err
	}
	defer sc()
	mp, mn, mc, err := cBytes(midDate, "mid_date")
	if err != nil {
		return "", err
	}
	defer mc()
	ep, en, ec, err := cBytes(endDate, "end_date")
	if err != nil {
		return "", err
	}
	defer ec()
	return consumeRaw(C.twinpencils_check_calendar_additivity_json(sp, sn, mp, mn, ep, en))
}

func CalculatePayoffQuoteJSON(
	principalCents, annualRateBps int64,
	lastPaymentDate, payoffDate, convention, roundingMode string,
	unpaidFeesCents int64,
	annualRatePct *float64,
) (string, error) {
	lp, ln, lc, err := cBytes(lastPaymentDate, "last_payment_date")
	if err != nil {
		return "", err
	}
	defer lc()
	pp, pn, pc, err := cBytes(payoffDate, "payoff_date")
	if err != nil {
		return "", err
	}
	defer pc()
	cvJSON, err := quoteEnum(convention, "convention")
	if err != nil {
		return "", err
	}
	cp, cn, cc, err := cBytes(cvJSON, "convention")
	if err != nil {
		return "", err
	}
	defer cc()
	rmJSON, err := quoteEnum(roundingMode, "rounding_mode")
	if err != nil {
		return "", err
	}
	mp, mn, mc, err := cBytes(rmJSON, "rounding_mode")
	if err != nil {
		return "", err
	}
	defer mc()
	hasPct := annualRatePct != nil
	pctVal := 0.0
	if hasPct {
		pctVal = *annualRatePct
	}
	return consumeRaw(C.twinpencils_calculate_payoff_quote_json(
		C.int64_t(principalCents),
		C.int64_t(annualRateBps),
		lp, ln, pp, pn, cp, cn, mp, mn,
		C.int64_t(unpaidFeesCents),
		boolToU8(hasPct),
		C.double(pctVal),
	))
}

// 6. Rounding Matrix, Lifecycle & Forensics (3)

func CompareRoundingModesJSON(inputDecimal string, decimals uint32) (string, error) {
	dp, dn, dc, err := cBytes(inputDecimal, "input_decimal")
	if err != nil {
		return "", err
	}
	defer dc()
	return consumeRaw(C.twinpencils_compare_rounding_modes_json(dp, dn, C.uint32_t(decimals)))
}

func SimulateRoundingLifecycleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_simulate_rounding_lifecycle_json(ip, in))
}

func InferRoundingPolicyJSON(
	principalCents, annualRateBps int64,
	termMonths uint32,
	observedInterestJSON string,
	annualRatePct *float64,
	contractPaymentCents *int64,
) (string, error) {
	op, on, oc, err := cBytes(observedInterestJSON, "observed_interest_json")
	if err != nil {
		return "", err
	}
	defer oc()
	hasPct := annualRatePct != nil
	pctVal := 0.0
	if hasPct {
		pctVal = *annualRatePct
	}
	hasCP := contractPaymentCents != nil
	cpVal := int64(0)
	if hasCP {
		cpVal = *contractPaymentCents
	}
	return consumeRaw(C.twinpencils_infer_rounding_policy_json(
		C.int64_t(principalCents),
		C.int64_t(annualRateBps),
		C.uint32_t(termMonths),
		op, on,
		boolToU8(hasPct),
		C.double(pctVal),
		boolToU8(hasCP),
		C.int64_t(cpVal),
	))
}

// 7. Payment Timing & Forensics (2)

func EvaluatePaymentTimingJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_payment_timing_json(ip, in))
}

func InferPaymentTimingJSON(inputJSON string, observedInterestCents int64) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_infer_payment_timing_json(ip, in, C.int64_t(observedInterestCents)))
}

// 8. Daily Simple Interest (DSI) Replay & 3-View Re-Amortization (2)

func ReplayDSILoanJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_replay_dsi_loan_json(ip, in))
}

func EvaluateDSIThreeViewJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_dsi_three_view_json(ip, in))
}

// 9. Servicing, Certification & Analytics (9)

func EvaluateServicingLoanJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_servicing_loan_json(ip, in))
}

func CertifyServicingLoanJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_certify_servicing_loan_json(ip, in))
}

func GeneratePayoffScheduleJSON(inputJSON, fromDate, throughDate string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	fp, fn, fc, err := cBytes(fromDate, "from_date")
	if err != nil {
		return "", err
	}
	defer fc()
	tp, tn, tc, err := cBytes(throughDate, "through_date")
	if err != nil {
		return "", err
	}
	defer tc()
	return consumeRaw(C.twinpencils_generate_payoff_schedule_json(ip, in, fp, fn, tp, tn))
}

func EvaluateServicingPortfolioJSON(inputsJSON, optionsJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputsJSON, "inputs")
	if err != nil {
		return "", err
	}
	defer ic()
	op, on, oc, err := cBytes(optionsJSON, "options")
	if err != nil {
		return "", err
	}
	defer oc()
	return consumeRaw(C.twinpencils_evaluate_servicing_portfolio_json(ip, in, op, on))
}

func CompareInterestMethodsJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_compare_interest_methods_json(ip, in))
}

func MonthEndTotalsJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_month_end_totals_json(ip, in))
}

func MonthEndPortfolioTotalsJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_month_end_portfolio_totals_json(ip, in))
}

func SplitBetweenOwnersJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_split_between_owners_json(ip, in))
}

func FindModificationTermsJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_find_modification_terms_json(ip, in))
}

// 9b. Closed-End Extensions (3)

func CalculateDatedAprJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_calculate_dated_apr_json(ip, in))
}

func CalculatePeriodInterestJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_calculate_period_interest_json(ip, in))
}

func CalculatePrecomputedRebateJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_calculate_precomputed_rebate_json(ip, in))
}

// 9c. Mortgage Servicing (5)

func AnalyzeRespaEscrowJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_analyze_respa_escrow_json(ip, in))
}

func EvaluatePmiScheduleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_pmi_schedule_json(ip, in))
}

func EvaluateArmScheduleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_arm_schedule_json(ip, in))
}

func EvaluateBuydownScheduleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_buydown_schedule_json(ip, in))
}

func CertifyMortgageServicingJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_certify_mortgage_servicing_json(ip, in))
}

// 9d. Revolving Credit, Credit Cards & HELOCs (3)

func EvaluateRevolvingCycleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_revolving_cycle_json(ip, in))
}

func EvaluateHelocScheduleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_heloc_schedule_json(ip, in))
}

func CertifyRevolvingAccountJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_certify_revolving_account_json(ip, in))
}

// 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)

func EvaluateCreditFacilityJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_credit_facility_json(ip, in))
}

func EvaluateMcaFactorLoanJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_mca_factor_loan_json(ip, in))
}

func EvaluateLeaseScheduleJSON(inputJSON string) (string, error) {
	ip, in, ic, err := cBytes(inputJSON, "input")
	if err != nil {
		return "", err
	}
	defer ic()
	return consumeRaw(C.twinpencils_evaluate_lease_schedule_json(ip, in))
}

// Suppress unused import if unsafe is kept for future direct helpers.
var _ = unsafe.Sizeof(0)
