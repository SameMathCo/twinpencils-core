#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "twinpencils_ffi.h"

int main(void) {
    /* 1. Metadata */
    assert(twinpencils_abi_version() == 1u);
    assert(twinpencils_max_monetary_cents() > 0);

    TwinPencilsResult ver = twinpencils_core_version();
    assert(ver.status == TWINPENCILS_OK);
    assert(ver.data != NULL && strstr(ver.data, "Rust/FFI") != NULL);
    assert(ver.error == NULL);
    twinpencils_result_free(ver);

    /* Freeing zeroed result must be a safe no-op */
    TwinPencilsResult empty = {0, NULL, 0, NULL, 0};
    twinpencils_result_free(empty);

    /* 2. Null / UTF-8 / embedded NUL / JSON / NaN / overflow guards */
    TwinPencilsResult r_null = twinpencils_calculate_fixed_monthly_json(NULL, 4);
    assert(r_null.status == TWINPENCILS_ERR_NULL_POINTER);
    assert(r_null.data == NULL && r_null.error != NULL);
    twinpencils_result_free(r_null);

    const uint8_t nul_buf[6] = {'{', '"', 'a', '\0', '"', '}'};
    TwinPencilsResult r_nul = twinpencils_calculate_fixed_monthly_json(nul_buf, 6);
    assert(r_nul.status == TWINPENCILS_ERR_INVALID_UTF8);
    twinpencils_result_free(r_nul);

    const uint8_t bad_utf8[2] = {0xffu, 0xfeu};
    TwinPencilsResult r_utf8 = twinpencils_calculate_fixed_monthly_json(bad_utf8, 2);
    assert(r_utf8.status == TWINPENCILS_ERR_INVALID_UTF8);
    twinpencils_result_free(r_utf8);

    const char *bad_json = "{not-json";
    TwinPencilsResult r_json = twinpencils_calculate_fixed_monthly_json(
        (const uint8_t *)bad_json, strlen(bad_json)
    );
    assert(r_json.status == TWINPENCILS_ERR_INVALID_JSON);
    twinpencils_result_free(r_json);

    const char *start = "2025-01-01";
    TwinPencilsResult r_nan = twinpencils_calculate_loan_schedule_json(
        (const uint8_t *)start, strlen(start),
        1200000, 1200, 12u, 1u, (double)NAN
    );
    assert(r_nan.status == TWINPENCILS_ERR_ENGINE);
    twinpencils_result_free(r_nan);

    TwinPencilsResult r_ovf = twinpencils_calculate_loan_schedule_json(
        (const uint8_t *)start, strlen(start),
        INT64_MAX, 1200, 12u, 0u, 0.0
    );
    assert(r_ovf.status == TWINPENCILS_ERR_ENGINE);
    twinpencils_result_free(r_ovf);

    /* 3. Golden loan schedule: $12,000, 12%, 12 months => regularPaymentCents 106619 */
    TwinPencilsResult sched = twinpencils_calculate_loan_schedule_json(
        (const uint8_t *)start, strlen(start),
        1200000, 1200, 12u, 0u, 0.0
    );
    assert(sched.status == TWINPENCILS_OK);
    assert(sched.data != NULL && strstr(sched.data, "\"regularPaymentCents\":106619") != NULL);
    twinpencils_result_free(sched);

    /* 4. Servicing evaluation + ProofCertificateV1 (CERTIFIED) + payoff schedule */
    const char *loan =
        "{"
        "\"id\":\"c-smoke-1\","
        "\"name\":\"C Smoke Loan\","
        "\"billingModel\":\"DAILY_SIMPLE_INTEREST\","
        "\"allocationStrategy\":\"FIFO\","
        "\"convention\":\"ACTUAL_365\","
        "\"roundingMode\":\"ROUND_HALF_UP\","
        "\"paymentFrequency\":\"MONTHLY\","
        "\"startDate\":\"2025-01-01\","
        "\"snapshotDate\":\"2025-03-01\","
        "\"principalCents\":1000000,"
        "\"annualRateBps\":1200,"
        "\"termMonths\":12,"
        "\"deposits\":[{\"id\":\"d1\",\"effectiveDate\":\"2025-02-01\",\"amountCents\":88849}]"
        "}";
    TwinPencilsResult ev = twinpencils_evaluate_servicing_loan_json(
        (const uint8_t *)loan, strlen(loan)
    );
    assert(ev.status == TWINPENCILS_OK);
    assert(ev.data != NULL && strstr(ev.data, "\"loanId\":\"c-smoke-1\"") != NULL);
    twinpencils_result_free(ev);

    TwinPencilsResult cert = twinpencils_certify_servicing_loan_json(
        (const uint8_t *)loan, strlen(loan)
    );
    assert(cert.status == TWINPENCILS_OK);
    assert(cert.data != NULL && strstr(cert.data, "\"status\":\"CERTIFIED\"") != NULL);
    twinpencils_result_free(cert);

    const char *from_d = "2025-03-01";
    const char *thru_d = "2025-03-05";
    TwinPencilsResult po = twinpencils_generate_payoff_schedule_json(
        (const uint8_t *)loan, strlen(loan),
        (const uint8_t *)from_d, strlen(from_d),
        (const uint8_t *)thru_d, strlen(thru_d)
    );
    assert(po.status == TWINPENCILS_OK);
    assert(po.data != NULL && strstr(po.data, "\"fromDate\":\"2025-03-01\"") != NULL);
    assert(strstr(po.data, "\"days\":[") != NULL);
    twinpencils_result_free(po);

    /* 5. Portfolio evaluation with NULL/0 options */
    const char *port_prefix = "[";
    const char *port_suffix = "]";
    char port_buf[1024];
    assert(strlen(loan) + 3 < sizeof(port_buf));
    snprintf(port_buf, sizeof(port_buf), "%s%s%s", port_prefix, loan, port_suffix);
    TwinPencilsResult port = twinpencils_evaluate_servicing_portfolio_json(
        (const uint8_t *)port_buf, strlen(port_buf), NULL, 0
    );
    assert(port.status == TWINPENCILS_OK);
    assert(port.data != NULL && strstr(port.data, "\"items\"") != NULL);
    twinpencils_result_free(port);

    /* 6. Pointer-ABI dispatcher (twinpencils_call_json + twinpencils_result_clear) */
    assert(twinpencils_call_json((const uint8_t *)"core_version", 12, NULL, 0, NULL)
           == TWINPENCILS_ERR_NULL_POINTER);
    twinpencils_result_clear(NULL);

    TwinPencilsResult out = {0, NULL, 0, NULL, 0};
    const char *op_ver = "core_version";
    assert(twinpencils_call_json((const uint8_t *)op_ver, strlen(op_ver), NULL, 0, &out)
           == TWINPENCILS_OK);
    assert(out.data != NULL && strstr(out.data, "Rust/FFI") != NULL);
    twinpencils_result_clear(&out);
    assert(out.data == NULL && out.error == NULL && out.status == 0);

    const char *op_sched = "calculate_loan_schedule_json";
    const char *args_sched = "{\"startDate\":\"2025-01-01\",\"principalCents\":1200000,\"annualRateBps\":1200,\"termMonths\":12}";
    assert(twinpencils_call_json((const uint8_t *)op_sched, strlen(op_sched),
           (const uint8_t *)args_sched, strlen(args_sched), &out) == TWINPENCILS_OK);
    assert(out.data != NULL && strstr(out.data, "\"regularPaymentCents\":106619") != NULL);
    twinpencils_result_clear(&out);

    const char *op_bad = "does_not_exist";
    assert(twinpencils_call_json((const uint8_t *)op_bad, strlen(op_bad), NULL, 0, &out)
           == TWINPENCILS_ERR_ENGINE);
    assert(out.data == NULL && out.error != NULL);
    twinpencils_result_clear(&out);

    /* 7. Phase A closed-end extensions (direct + pointer-ABI) */
    const char *apr_in = "{\"advances\":[{\"date\":\"2020-01-01\",\"amountCents\":100000}],\"payments\":[{\"date\":\"2020-01-15\",\"amountCents\":50500},{\"date\":\"2020-02-01\",\"amountCents\":50500}]}";
    TwinPencilsResult apr_r = twinpencils_calculate_dated_apr_json((const uint8_t *)apr_in, strlen(apr_in));
    assert(apr_r.status == TWINPENCILS_OK && apr_r.data != NULL && strstr(apr_r.data, "annualPercentageRatePct") != NULL);
    twinpencils_result_free(apr_r);

    const char *per_in = "{\"startDate\":\"2027-01-10\",\"endDate\":\"2027-03-01\",\"principalCents\":1000000,\"annualRateBps\":1200,\"convention\":\"THIRTY_360\",\"oddDaysPlacement\":\"BEFORE_FULL_MONTHS\"}";
    TwinPencilsResult per_r = twinpencils_calculate_period_interest_json((const uint8_t *)per_in, strlen(per_in));
    assert(per_r.status == TWINPENCILS_OK && per_r.data != NULL && strstr(per_r.data, "\"interestCents\":17333") != NULL);
    twinpencils_result_free(per_r);

    const char *reb_in = "{\"principalCents\":1000000,\"totalPrecomputedInterestCents\":100000,\"totalMonths\":72,\"elapsedMonths\":12,\"method\":\"RULE_OF_78\"}";
    TwinPencilsResult reb_r = twinpencils_calculate_precomputed_rebate_json((const uint8_t *)reb_in, strlen(reb_in));
    assert(reb_r.status == TWINPENCILS_OK && reb_r.data != NULL && strstr(reb_r.data, "RULE_OF_78_PROHIBITED_OVER_61_MONTHS") != NULL);
    twinpencils_result_free(reb_r);

    /* 8. Phase B mortgage servicing */
    const char *esc_in = "{\"startingBalanceCents\":60000,\"disbursements\":[{\"month\":6,\"amountCents\":180000},{\"month\":12,\"amountCents\":180000}]}";
    TwinPencilsResult esc_r = twinpencils_analyze_respa_escrow_json((const uint8_t *)esc_in, strlen(esc_in));
    assert(esc_r.status == TWINPENCILS_OK && esc_r.data != NULL && strstr(esc_r.data, "\"shortageCents\":0") != NULL);
    twinpencils_result_free(esc_r);

    const char *bd_in = "{\"startDate\":\"2026-01-01\",\"principalCents\":40000000,\"termMonths\":360,\"noteAnnualRateBps\":700,\"yearlyReductionsBps\":[200,100]}";
    TwinPencilsResult bd_r = twinpencils_evaluate_buydown_schedule_json((const uint8_t *)bd_in, strlen(bd_in));
    assert(bd_r.status == TWINPENCILS_OK && bd_r.data != NULL && strstr(bd_r.data, "\"endingSubsidyBalanceCents\":0") != NULL);
    twinpencils_result_free(bd_r);

    /* 9. Phase C revolving credit & HELOC */
    const char *rev_in = "{\"cycleStartDate\":\"2026-01-01\",\"cycleEndDate\":\"2026-01-30\",\"priorStatementBalanceCents\":100000,\"priorMinPaymentDueCents\":5000,\"buckets\":[{\"id\":\"p\",\"kind\":\"PURCHASE\",\"openingBalanceCents\":100000,\"annualRateBps\":1800},{\"id\":\"c\",\"kind\":\"CASH_ADVANCE\",\"openingBalanceCents\":50000,\"annualRateBps\":2800}],\"transactions\":[{\"date\":\"2026-01-01\",\"kind\":\"PAYMENT\",\"amountCents\":50000}]}";
    TwinPencilsResult rev_r = twinpencils_evaluate_revolving_cycle_json((const uint8_t *)rev_in, strlen(rev_in));
    assert(rev_r.status == TWINPENCILS_OK && rev_r.data != NULL && strstr(rev_r.data, "\"excessPaymentAllocatedCents\":45000") != NULL);
    twinpencils_result_free(rev_r);

    /* 10. Phase D commercial facilities, MCA & ASC 842 leasing */
    const char *fac_in = "{\"startDate\":\"2026-01-01\",\"commitmentMinorUnits\":100000000,\"termMonths\":6,\"annualRateBps\":800,\"undrawnFeeBps\":50,\"interestReserveMinorUnits\":1000000,\"draws\":[{\"period\":1,\"amountMinorUnits\":40000000}],\"repayments\":[{\"period\":5,\"amountMinorUnits\":40000000}]}";
    TwinPencilsResult fac_r = twinpencils_evaluate_credit_facility_json((const uint8_t *)fac_in, strlen(fac_in));
    assert(fac_r.status == TWINPENCILS_OK && fac_r.data != NULL && strstr(fac_r.data, "\"endingDrawnMinorUnits\":0") != NULL);
    twinpencils_result_free(fac_r);

    const char *mca_in = "{\"startDate\":\"2026-01-01\",\"advanceAmountMinorUnits\":10000000,\"factorRateMillionths\":1250000,\"paymentCount\":100,\"paymentFrequencyDays\":7}";
    TwinPencilsResult mca_r = twinpencils_evaluate_mca_factor_loan_json((const uint8_t *)mca_in, strlen(mca_in));
    assert(mca_r.status == TWINPENCILS_OK && mca_r.data != NULL && strstr(mca_r.data, "\"paybackAmountMinorUnits\":12500000") != NULL);
    twinpencils_result_free(mca_r);

    const char *lease_in = "{\"startDate\":\"2026-01-01\",\"termMonths\":36,\"monthlyLeasePaymentMinorUnits\":100000,\"discountRateBps\":600,\"classification\":\"FINANCE\"}";
    TwinPencilsResult lease_r = twinpencils_evaluate_lease_schedule_json((const uint8_t *)lease_in, strlen(lease_in));
    assert(lease_r.status == TWINPENCILS_OK && lease_r.data != NULL && strstr(lease_r.data, "\"closingLiabilityMinorUnits\":0") != NULL);
    twinpencils_result_free(lease_r);

    printf("PASS c_smoke: all hardened C ABI checks passed\n");
    return 0;
}
