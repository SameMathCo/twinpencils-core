package twinpencils

import (
	"encoding/json"
	"errors"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
)

func repoRoot(t *testing.T) string {
	t.Helper()
	root, err := filepath.Abs(filepath.Join("..", ".."))
	if err != nil {
		t.Fatalf("resolve repo root: %v", err)
	}
	return root
}

func decodeAny(t *testing.T, raw string) any {
	t.Helper()
	var v any
	if err := json.Unmarshal([]byte(raw), &v); err != nil {
		t.Fatalf("invalid json %q: %v", raw, err)
	}
	return v
}

func TestMetadata(t *testing.T) {
	if got := ABIVersion(); got != 1 {
		t.Fatalf("ABIVersion() = %d, want 1", got)
	}
	if got := MaxMonetaryCents(); got <= 0 {
		t.Fatalf("MaxMonetaryCents() = %d, want > 0", got)
	}
	ver, err := CoreVersion()
	if err != nil {
		t.Fatalf("CoreVersion error: %v", err)
	}
	if !strings.Contains(ver, "twinpencils-core 0.30.0") || !strings.Contains(ver, "Rust/FFI") {
		t.Fatalf("unexpected CoreVersion: %q", ver)
	}
}

func TestAll30GoldenInstallmentFixtures(t *testing.T) {
	root := repoRoot(t)
	rulesBytes, err := os.ReadFile(filepath.Join(root, "products", "fixed-installment", "v1", "rules.json"))
	if err != nil {
		t.Fatalf("read rules.json: %v", err)
	}
	inputsDir := filepath.Join(root, "reference-data", "installments", "v1", "inputs")
	expectedDir := filepath.Join(root, "reference-data", "installments", "v1", "expected")
	entries, err := os.ReadDir(inputsDir)
	if err != nil {
		t.Fatalf("read inputs dir: %v", err)
	}
	count := 0
	for _, entry := range entries {
		if entry.IsDir() || !strings.HasSuffix(entry.Name(), ".json") {
			continue
		}
		count++
		inBytes, err := os.ReadFile(filepath.Join(inputsDir, entry.Name()))
		if err != nil {
			t.Fatalf("read input %s: %v", entry.Name(), err)
		}
		expBytes, err := os.ReadFile(filepath.Join(expectedDir, entry.Name()))
		if err != nil {
			t.Fatalf("read expected %s: %v", entry.Name(), err)
		}
		actualRaw, err := ValidateTransactionLogJSON(string(inBytes), string(rulesBytes))
		if err != nil {
			t.Fatalf("%s error: %v", entry.Name(), err)
		}
		if !reflect.DeepEqual(decodeAny(t, actualRaw), decodeAny(t, string(expBytes))) {
			t.Fatalf("%s mismatch:\ngot:  %s\nwant: %s", entry.Name(), actualRaw, string(expBytes))
		}
	}
	if count != 30 {
		t.Fatalf("expected 30 installment fixtures, got %d", count)
	}
}

func TestAll21FixedMonthlyContractVectors(t *testing.T) {
	root := repoRoot(t)
	type vector struct {
		Name     string          `json:"name"`
		Input    json.RawMessage `json:"input"`
		Expected json.RawMessage `json:"expected"`
	}
	var all []vector
	for _, fname := range []string{"examples.json", "errors.json"} {
		b, err := os.ReadFile(filepath.Join(root, "contracts", "fixed-monthly", "v1", fname))
		if err != nil {
			t.Fatalf("read %s: %v", fname, err)
		}
		var part []vector
		if err := json.Unmarshal(b, &part); err != nil {
			t.Fatalf("parse %s: %v", fname, err)
		}
		all = append(all, part...)
	}
	if len(all) != 21 {
		t.Fatalf("expected 21 vectors, got %d", len(all))
	}
	for _, tc := range all {
		gotRaw, err := CalculateFixedMonthlyJSON(string(tc.Input))
		if err != nil {
			t.Fatalf("%s error: %v", tc.Name, err)
		}
		if !reflect.DeepEqual(decodeAny(t, gotRaw), decodeAny(t, string(tc.Expected))) {
			t.Fatalf("%s mismatch:\ngot:  %s\nwant: %s", tc.Name, gotRaw, string(tc.Expected))
		}
	}
}

func TestAllRemainingCoreAPIs(t *testing.T) {
	schedRaw, err := CalculateLoanScheduleJSON("2025-01-01", 1200000, 1200, 12, nil)
	if err != nil {
		t.Fatalf("CalculateLoanScheduleJSON: %v", err)
	}
	sched := decodeAny(t, schedRaw).(map[string]any)
	if sched["regularPaymentCents"].(float64) != 106619 {
		t.Fatalf("regularPaymentCents = %v, want 106619", sched["regularPaymentCents"])
	}

	vcase := `{"loan":{"id":"go-verify-1","loanAmount":10000.0,"annualInterestRate":0.12,"term":12,"startDate":"2025-01-01","payments":[]},"reported":{}}`
	vport := `[` + vcase + `]`
	for name, fn := range map[string]func() (string, error){
		"VerifyLoanJSON":                  func() (string, error) { return VerifyLoanJSON(vcase, "2025-02-01") },
		"VerifyPortfolioJSON":             func() (string, error) { return VerifyPortfolioJSON(vport, "2025-02-01") },
		"ExplainLoanDifferencesJSON":      func() (string, error) { return ExplainLoanDifferencesJSON(vcase, "2025-02-01") },
		"ExplainPortfolioDifferencesJSON": func() (string, error) { return ExplainPortfolioDifferencesJSON(vport, "2025-02-01") },
	} {
		if _, err := fn(); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
	}

	flIn := `{"version":"fee-ledger.v1","loanId":"go-fl-1","asOf":"2025-03-01","contract":{"startDate":"2025-01-01","principalCents":100000,"annualRateBps":1200,"termMonths":3,"waterfall":"FEES_INTEREST_PRINCIPAL","feeRules":[]},"events":[]}`
	flRes, err := ReplayFeeLedgerJSON(flIn)
	if err != nil {
		t.Fatalf("ReplayFeeLedgerJSON: %v", err)
	}
	if _, err := CompareFeeLedgerJSON(flRes, ""); err != nil {
		t.Fatalf("CompareFeeLedgerJSON: %v", err)
	}

	if _, err := CompareCalendarsJSON("2025-01-01", "2025-02-01", 1000000, 1200, "ROUND_HALF_UP", nil); err != nil {
		t.Fatalf("CompareCalendarsJSON: %v", err)
	}
	if _, err := CheckCalendarAdditivityJSON("2025-01-01", "2025-02-15", "2025-04-01"); err != nil {
		t.Fatalf("CheckCalendarAdditivityJSON: %v", err)
	}
	pqRaw, err := CalculatePayoffQuoteJSON(1000000, 1200, "2025-01-01", "2025-01-16", "ACTUAL_365", "ROUND_HALF_UP", 0, nil)
	if err != nil {
		t.Fatalf("CalculatePayoffQuoteJSON: %v", err)
	}
	if decodeAny(t, pqRaw).(map[string]any)["principalCents"].(float64) != 1000000 {
		t.Fatalf("unexpected payoff quote: %s", pqRaw)
	}

	if _, err := CompareRoundingModesJSON("12.345", 2); err != nil {
		t.Fatalf("CompareRoundingModesJSON: %v", err)
	}
	if _, err := SimulateRoundingLifecycleJSON(`{"principalCents":1000000,"annualRateBps":1200,"termMonths":12,"mode":"ROUND_HALF_UP","residuePolicy":"SWALLOWED"}`); err != nil {
		t.Fatalf("SimulateRoundingLifecycleJSON: %v", err)
	}
	rows := sched["schedule"].([]any)
	obs, _ := json.Marshal([]int64{
		int64(rows[0].(map[string]any)["interestCents"].(float64)),
		int64(rows[1].(map[string]any)["interestCents"].(float64)),
		int64(rows[2].(map[string]any)["interestCents"].(float64)),
	})
	if _, err := InferRoundingPolicyJSON(1200000, 1200, 12, string(obs), nil, nil); err != nil {
		t.Fatalf("InferRoundingPolicyJSON: %v", err)
	}

	tIn := `{"originationDate":"2025-01-01","periodEndDate":"2025-02-01","paymentCapturedAt":"2025-01-15T18:00:00Z","principalCents":1000000,"paymentAmountCents":100000,"annualRateBps":1200,"cutoffHour":17,"cutoffMinute":0,"accrualStart":"DAY0_INCLUSIVE_HALF_OPEN"}`
	tEvRaw, err := EvaluatePaymentTimingJSON(tIn)
	if err != nil {
		t.Fatalf("EvaluatePaymentTimingJSON: %v", err)
	}
	tEv := decodeAny(t, tEvRaw).(map[string]any)
	obsInt := int64(0)
	if v, ok := tEv["interestCents"].(float64); ok {
		obsInt = int64(v)
	}
	if _, err := InferPaymentTimingJSON(tIn, obsInt); err != nil {
		t.Fatalf("InferPaymentTimingJSON: %v", err)
	}

	dsiIn := `{"startDate":"2026-01-01","principalCents":1000000,"annualRateBps":1200,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","asOf":"2026-04-01","payments":[{"id":"short","date":"2026-02-01","amountCents":5000},{"id":"full","date":"2026-03-01","amountCents":50000}]}`
	if _, err := ReplayDSILoanJSON(dsiIn); err != nil {
		t.Fatalf("ReplayDSILoanJSON: %v", err)
	}
	dsi3In := `{"startDate":"2026-01-01","asOfDate":"2026-04-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","payments":[{"id":"p1","date":"2026-02-01","amountCents":88849}]}`
	if _, err := EvaluateDSIThreeViewJSON(dsi3In); err != nil {
		t.Fatalf("EvaluateDSIThreeViewJSON: %v", err)
	}

	loan := `{"id":"go-smoke-1","name":"Go Smoke Loan","billingModel":"DAILY_SIMPLE_INTEREST","allocationStrategy":"FIFO","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","paymentFrequency":"MONTHLY","startDate":"2025-01-01","snapshotDate":"2025-03-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12,"deposits":[{"id":"d1","effectiveDate":"2025-02-01","amountCents":88849}]}`
	evRaw, err := EvaluateServicingLoanJSON(loan)
	if err != nil {
		t.Fatalf("EvaluateServicingLoanJSON: %v", err)
	}
	certRaw, err := CertifyServicingLoanJSON(loan)
	if err != nil {
		t.Fatalf("CertifyServicingLoanJSON: %v", err)
	}
	cert := decodeAny(t, certRaw).(map[string]any)
	if cert["status"] != "CERTIFIED" {
		t.Fatalf("cert status = %v, want CERTIFIED", cert["status"])
	}
	if len(cert["invariants"].([]any)) != 7 {
		t.Fatalf("invariants len = %d, want 7", len(cert["invariants"].([]any)))
	}
	poRaw, err := GeneratePayoffScheduleJSON(loan, "2025-03-01", "2025-03-05")
	if err != nil {
		t.Fatalf("GeneratePayoffScheduleJSON: %v", err)
	}
	if len(decodeAny(t, poRaw).(map[string]any)["days"].([]any)) != 5 {
		t.Fatalf("expected 5 payoff days")
	}
	if _, err := EvaluateServicingPortfolioJSON("["+loan+"]", ""); err != nil {
		t.Fatalf("EvaluateServicingPortfolioJSON: %v", err)
	}
	cmpIn := `{"loan":{"startDate":"2025-01-01","principalCents":1000000,"annualRateBps":1200,"termMonths":12},"a":{"billingModel":"DAILY_SIMPLE_INTEREST","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP"},"b":{"billingModel":"MONTHLY_ON_BALANCE","convention":"THIRTY_360","roundingMode":"ROUND_HALF_UP"},"closeOn":"2025-04-01"}`
	if _, err := CompareInterestMethodsJSON(cmpIn); err != nil {
		t.Fatalf("CompareInterestMethodsJSON: %v", err)
	}
	if _, err := MonthEndTotalsJSON(`{"loan":` + loan + `,"from":"2025-01-01","through":"2025-02-28"}`); err != nil {
		t.Fatalf("MonthEndTotalsJSON: %v", err)
	}
	if _, err := MonthEndPortfolioTotalsJSON(`{"loans":[` + loan + `],"from":"2025-01-01","through":"2025-02-28"}`); err != nil {
		t.Fatalf("MonthEndPortfolioTotalsJSON: %v", err)
	}
	if _, err := SplitBetweenOwnersJSON(`{"report":` + evRaw + `,"owners":[{"id":"A","shareBps":6000},{"id":"B","shareBps":4000}]}`); err != nil {
		t.Fatalf("SplitBetweenOwnersJSON: %v", err)
	}
	if _, err := FindModificationTermsJSON(`{"loan":` + loan + `,"effectiveDate":"2025-03-01","firstDueDate":"2025-04-01","targetPaymentCents":50000}`); err != nil {
		t.Fatalf("FindModificationTermsJSON: %v", err)
	}
}

func TestNegativeAndAdversarialGuards(t *testing.T) {
	assertStatus := func(err error, want int32, label string) {
		t.Helper()
		var fe *Error
		if !errors.As(err, &fe) {
			t.Fatalf("%s: expected *Error, got %v", label, err)
		}
		if fe.Status != want {
			t.Fatalf("%s: status = %d, want %d (msg=%s)", label, fe.Status, want, fe.Message)
		}
	}

	_, err := CalculateLoanScheduleJSON("2025-01-01\x00", 1000000, 1200, 12, nil)
	assertStatus(err, StatusErrInvalidUTF8, "embedded NUL")

	_, err = CalculateFixedMonthlyJSON("{not-json")
	assertStatus(err, StatusErrInvalidJSON, "malformed JSON")

	nan := math.NaN()
	_, err = CalculateLoanScheduleJSON("2025-01-01", 1000000, 1200, 12, &nan)
	assertStatus(err, StatusErrEngine, "NaN rate")

	inf := math.Inf(1)
	_, err = CalculateLoanScheduleJSON("2025-01-01", 1000000, 1200, 12, &inf)
	assertStatus(err, StatusErrEngine, "Inf rate")

	_, err = CalculateLoanScheduleJSON("2025-01-01", MaxMonetaryCents()+1, 1200, 12, nil)
	assertStatus(err, StatusErrEngine, "monetary overflow")

	_, err = CalculateLoanScheduleJSON("2025-01-01", 1000000, 1200, 0, nil)
	assertStatus(err, StatusErrEngine, "zero term")
}

func TestConcurrentGoroutines(t *testing.T) {
	var wg sync.WaitGroup
	errs := make(chan error, 8)
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func(idx int64) {
			defer wg.Done()
			for j := 0; j < 20; j++ {
				raw, err := CalculateLoanScheduleJSON("2025-01-01", 1200000+idx*100, 1200, 12, nil)
				if err != nil {
					errs <- err
					return
				}
				if !strings.Contains(raw, `"regularPaymentCents":`) {
					errs <- errors.New("missing regularPaymentCents")
					return
				}
			}
		}(int64(i))
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Fatalf("goroutine error: %v", err)
	}
}
