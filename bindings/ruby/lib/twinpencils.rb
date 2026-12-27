# frozen_string_literal: true

require "fiddle"
require "fiddle/import"
require "json"
require "thread"

# Zero-dependency Ruby bindings for libtwinpencils_ffi (ABI v1) using stdlib Fiddle
# and the portable pointer-ABI dispatcher (`twinpencils_call_json` / `twinpencils_result_clear`).
module TwinPencils
  VERSION = "0.18.0"
  EXPECTED_ABI_VERSION = 1

  STATUS_OK = 0
  STATUS_ERR_NULL_POINTER = 1
  STATUS_ERR_INVALID_UTF8 = 2
  STATUS_ERR_INVALID_JSON = 3
  STATUS_ERR_ENGINE = 4
  STATUS_ERR_INTERNAL_PANIC = 5

  class Error < StandardError
    attr_reader :status

    def initialize(message, status = STATUS_ERR_ENGINE)
      super(message)
      @status = status
    end
  end

  class NullPointerError < Error; end
  class InvalidUtf8Error < Error; end
  class InvalidJsonError < Error; end
  class EngineError < Error; end
  class InternalPanicError < Error; end

  STATUS_ERRORS = {
    STATUS_ERR_NULL_POINTER => NullPointerError,
    STATUS_ERR_INVALID_UTF8 => InvalidUtf8Error,
    STATUS_ERR_INVALID_JSON => InvalidJsonError,
    STATUS_ERR_ENGINE => EngineError,
    STATUS_ERR_INTERNAL_PANIC => InternalPanicError
  }.freeze

  # Exact platform-aligned struct TwinPencilsResult via Fiddle::CStructBuilder
  module Native
    extend Fiddle::Importer
    # Placeholder struct layout matching:
    # { int32_t status; char *data; size_t data_len; char *error; size_t error_len; }
    ResultStruct = struct([
      "int status",
      "void *data",
      "size_t data_len",
      "void *error",
      "size_t error_len"
    ])
  end

  @load_mutex = Mutex.new
  @handles = nil

  class << self
    def candidate_names
      case RbConfig::CONFIG["host_os"]
      when /darwin/i
        ["libtwinpencils_ffi.dylib"]
      when /mswin|mingw|cygwin/i
        ["twinpencils_ffi.dll"]
      else
        ["libtwinpencils_ffi.so.1", "libtwinpencils_ffi.so"]
      end
    end

    def load_handles
      @load_mutex.synchronize do
        return @handles if @handles

        env_path = ENV["TWINPENCILS_LIB_PATH"]
        candidates = env_path && !env_path.empty? ? [env_path] : candidate_names
        last_err = nil
        candidates.each do |path|
          begin
            lib = Fiddle.dlopen(path)
            abi_fn = Fiddle::Function.new(lib["twinpencils_abi_version"], [], -Fiddle::TYPE_INT)
            max_fn = Fiddle::Function.new(lib["twinpencils_max_monetary_cents"], [], Fiddle::TYPE_LONG_LONG)
            call_fn = Fiddle::Function.new(
              lib["twinpencils_call_json"],
              [Fiddle::TYPE_VOIDP, Fiddle::TYPE_SIZE_T, Fiddle::TYPE_VOIDP, Fiddle::TYPE_SIZE_T, Fiddle::TYPE_VOIDP],
              Fiddle::TYPE_INT
            )
            clear_fn = Fiddle::Function.new(
              lib["twinpencils_result_clear"],
              [Fiddle::TYPE_VOIDP],
              Fiddle::TYPE_VOID
            )
            abi = abi_fn.call
            if abi != EXPECTED_ABI_VERSION
              raise EngineError.new("Incompatible twinpencils-ffi ABI version #{abi}; expected #{EXPECTED_ABI_VERSION}", STATUS_ERR_ENGINE)
            end
            @handles = { lib: lib, abi: abi_fn, max: max_fn, call: call_fn, clear: clear_fn }
            return @handles
          rescue Fiddle::DLError => e
            last_err = e
          end
        end
        raise EngineError.new("Failed to load libtwinpencils_ffi. Set TWINPENCILS_LIB_PATH. Last error: #{last_err}", STATUS_ERR_ENGINE)
      end
    end

    def check_no_nul!(str, name)
      if str.bytes.include?(0)
        raise InvalidUtf8Error.new("Embedded NUL byte is not allowed in `#{name}`", STATUS_ERR_INVALID_UTF8)
      end
      str
    end

    def check_no_nul_deep!(val, name)
      case val
      when String
        check_no_nul!(val, name)
      when Array
        val.each { |item| check_no_nul_deep!(item, name) }
      when Hash
        val.each { |k, v| check_no_nul_deep!(k, name); check_no_nul_deep!(v, name) }
      end
    end

    def call_raw(op, args_hash = nil, parse_json: true)
      h = load_handles
      op_bytes = check_no_nul!(op.to_s.encode("UTF-8"), "op").b
      check_no_nul_deep!(args_hash, "args") unless args_hash.nil?
      args_str = args_hash.nil? ? "{}" : JSON.generate(args_hash)
      args_bytes = check_no_nul!(args_str.encode("UTF-8"), "args_json").b

      res = Native::ResultStruct.malloc
      op_ptr = Fiddle::Pointer[op_bytes]
      args_ptr = Fiddle::Pointer[args_bytes]
      begin
        status = h[:call].call(op_ptr, op_bytes.bytesize, args_ptr, args_bytes.bytesize, res.to_ptr)
        if status == STATUS_OK
          data_ptr = res.data
          data_len = res.data_len
          return parse_json ? nil : "" if data_ptr.null? || data_len == 0

          text = data_ptr.to_s(data_len).force_encoding("UTF-8")
          return parse_json ? JSON.parse(text) : text
        end

        err_ptr = res.error
        err_len = res.error_len
        msg = if err_ptr.null? || err_len == 0
                "TwinPencils FFI error (status=#{status})"
              else
                err_ptr.to_s(err_len).force_encoding("UTF-8")
              end
        err_cls = STATUS_ERRORS.fetch(status, Error)
        raise err_cls.new(msg, status)
      ensure
        h[:clear].call(res.to_ptr)
      end
    end

    def abi_version
      load_handles[:abi].call
    end

    def max_monetary_cents
      load_handles[:max].call
    end

    # 1. Version, Fixed Monthly & General Schedule (3)
    def core_version
      call_raw("core_version", nil, parse_json: false)
    end

    def calculate_fixed_monthly(request)
      call_raw("calculate_fixed_monthly_json", { "request" => normalize_json_arg(request) })
    end

    def calculate_loan_schedule(start_date, principal_cents, annual_rate_bps, term_months, annual_rate_pct: nil)
      if annual_rate_pct.is_a?(Float) && !annual_rate_pct.finite?
        raise EngineError.new("annualRatePct must be finite", STATUS_ERR_ENGINE)
      end
      args = {
        "startDate" => start_date,
        "principalCents" => principal_cents,
        "annualRateBps" => annual_rate_bps,
        "termMonths" => term_months
      }
      args["annualRatePct"] = annual_rate_pct unless annual_rate_pct.nil?
      call_raw("calculate_loan_schedule_json", args)
    end

    # 2. Transaction Log Conformance (1)
    def validate_transaction_log(log, catalog)
      call_raw("validate_transaction_log_json", { "log" => normalize_json_arg(log), "catalog" => normalize_json_arg(catalog) })
    end

    # 3. Verification & Difference Explanation (4)
    def verify_loan(loan_case, as_of)
      call_raw("verify_loan_json", { "case" => normalize_json_arg(loan_case), "asOf" => as_of })
    end

    def verify_portfolio(cases, as_of)
      call_raw("verify_portfolio_json", { "cases" => normalize_json_arg(cases), "asOf" => as_of })
    end

    def explain_loan_differences(loan_case, as_of)
      call_raw("explain_loan_differences_json", { "case" => normalize_json_arg(loan_case), "asOf" => as_of })
    end

    def explain_portfolio_differences(cases, as_of)
      call_raw("explain_portfolio_differences_json", { "cases" => normalize_json_arg(cases), "asOf" => as_of })
    end

    # 4. Fee Ledger (2)
    def replay_fee_ledger(input)
      call_raw("replay_fee_ledger_json", { "input" => normalize_json_arg(input) })
    end

    def compare_fee_ledger(result, statement = nil)
      args = { "result" => normalize_json_arg(result) }
      args["statement"] = normalize_json_arg(statement) unless statement.nil?
      call_raw("compare_fee_ledger_json", args)
    end

    # 5. Day-Count Calendars & Payoff Quotes (3)
    def compare_calendars(start_date, end_date, principal_cents, annual_rate_bps, rounding_mode: "ROUND_HALF_UP", annual_rate_pct: nil)
      args = {
        "startDate" => start_date,
        "endDate" => end_date,
        "principalCents" => principal_cents,
        "annualRateBps" => annual_rate_bps,
        "roundingMode" => rounding_mode
      }
      args["annualRatePct"] = annual_rate_pct unless annual_rate_pct.nil?
      call_raw("compare_calendars_json", args)
    end

    def check_calendar_additivity(start_date, mid_date, end_date)
      call_raw("check_calendar_additivity_json", { "startDate" => start_date, "midDate" => mid_date, "endDate" => end_date })
    end

    def calculate_payoff_quote(principal_cents, annual_rate_bps, last_payment_date, payoff_date,
                               convention: "ACTUAL_365", rounding_mode: "ROUND_HALF_UP",
                               unpaid_fees_cents: 0, annual_rate_pct: nil)
      args = {
        "principalCents" => principal_cents,
        "annualRateBps" => annual_rate_bps,
        "lastPaymentDate" => last_payment_date,
        "payoffDate" => payoff_date,
        "convention" => convention,
        "roundingMode" => rounding_mode,
        "unpaidFeesCents" => unpaid_fees_cents
      }
      args["annualRatePct"] = annual_rate_pct unless annual_rate_pct.nil?
      call_raw("calculate_payoff_quote_json", args)
    end

    # 6. Rounding Matrix, Lifecycle & Forensics (3)
    def compare_rounding_modes(input_decimal, decimals = 2)
      call_raw("compare_rounding_modes_json", { "inputDecimal" => input_decimal, "decimals" => decimals })
    end

    def simulate_rounding_lifecycle(input)
      call_raw("simulate_rounding_lifecycle_json", { "input" => normalize_json_arg(input) })
    end

    def infer_rounding_policy(principal_cents, annual_rate_bps, term_months, observed_interest_cents,
                              annual_rate_pct: nil, contract_payment_cents: nil)
      args = {
        "principalCents" => principal_cents,
        "annualRateBps" => annual_rate_bps,
        "termMonths" => term_months,
        "observedInterestCents" => normalize_json_arg(observed_interest_cents)
      }
      args["annualRatePct"] = annual_rate_pct unless annual_rate_pct.nil?
      args["contractPaymentCents"] = contract_payment_cents unless contract_payment_cents.nil?
      call_raw("infer_rounding_policy_json", args)
    end

    # 7. Payment Timing & Forensics (2)
    def evaluate_payment_timing(input)
      call_raw("evaluate_payment_timing_json", { "input" => normalize_json_arg(input) })
    end

    def infer_payment_timing(input, observed_interest_cents)
      call_raw("infer_payment_timing_json", { "input" => normalize_json_arg(input), "observedInterestCents" => observed_interest_cents })
    end

    # 8. DSI Replay & 3-View Re-Amortization (2)
    def replay_dsi_loan(input)
      call_raw("replay_dsi_loan_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_dsi_three_view(input)
      call_raw("evaluate_dsi_three_view_json", { "input" => normalize_json_arg(input) })
    end

    # 9. Servicing, Certification & Analytics (9)
    def evaluate_servicing_loan(input)
      call_raw("evaluate_servicing_loan_json", { "input" => normalize_json_arg(input) })
    end

    def certify_servicing_loan(input)
      call_raw("certify_servicing_loan_json", { "input" => normalize_json_arg(input) })
    end

    def generate_payoff_schedule(input, from_date, through_date)
      call_raw("generate_payoff_schedule_json", {
        "input" => normalize_json_arg(input),
        "fromDate" => from_date,
        "throughDate" => through_date
      })
    end

    def evaluate_servicing_portfolio(inputs, options = nil)
      args = { "inputs" => normalize_json_arg(inputs) }
      args["options"] = normalize_json_arg(options) unless options.nil?
      call_raw("evaluate_servicing_portfolio_json", args)
    end

    def compare_interest_methods(input)
      call_raw("compare_interest_methods_json", { "input" => normalize_json_arg(input) })
    end

    def month_end_totals(input)
      call_raw("month_end_totals_json", { "input" => normalize_json_arg(input) })
    end

    def month_end_portfolio_totals(input)
      call_raw("month_end_portfolio_totals_json", { "input" => normalize_json_arg(input) })
    end

    def split_between_owners(input)
      call_raw("split_between_owners_json", { "input" => normalize_json_arg(input) })
    end

    def find_modification_terms(input)
      call_raw("find_modification_terms_json", { "input" => normalize_json_arg(input) })
    end

    # 9b. Closed-End Extensions (3)
    def calculate_dated_apr(input)
      call_raw("calculate_dated_apr_json", { "input" => normalize_json_arg(input) })
    end

    def calculate_period_interest(input)
      call_raw("calculate_period_interest_json", { "input" => normalize_json_arg(input) })
    end

    def calculate_precomputed_rebate(input)
      call_raw("calculate_precomputed_rebate_json", { "input" => normalize_json_arg(input) })
    end

    # 9c. Mortgage Servicing (5)
    def analyze_respa_escrow(input)
      call_raw("analyze_respa_escrow_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_pmi_schedule(input)
      call_raw("evaluate_pmi_schedule_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_arm_schedule(input)
      call_raw("evaluate_arm_schedule_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_buydown_schedule(input)
      call_raw("evaluate_buydown_schedule_json", { "input" => normalize_json_arg(input) })
    end

    def certify_mortgage_servicing(input)
      call_raw("certify_mortgage_servicing_json", { "input" => normalize_json_arg(input) })
    end

    # 9d. Revolving Credit, Credit Cards & HELOCs (3)
    def evaluate_revolving_cycle(input)
      call_raw("evaluate_revolving_cycle_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_heloc_schedule(input)
      call_raw("evaluate_heloc_schedule_json", { "input" => normalize_json_arg(input) })
    end

    def certify_revolving_account(input)
      call_raw("certify_revolving_account_json", { "input" => normalize_json_arg(input) })
    end

    # 9e. Commercial Credit Facilities, MCA & ASC 842 / IFRS 16 Leasing (3)
    def evaluate_credit_facility(input)
      call_raw("evaluate_credit_facility_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_mca_factor_loan(input)
      call_raw("evaluate_mca_factor_loan_json", { "input" => normalize_json_arg(input) })
    end

    def evaluate_lease_schedule(input)
      call_raw("evaluate_lease_schedule_json", { "input" => normalize_json_arg(input) })
    end

    private

    def normalize_json_arg(value)
      return value unless value.is_a?(String)

      JSON.parse(value)
    rescue JSON::ParserError => e
      raise InvalidJsonError.new(e.message, STATUS_ERR_INVALID_JSON)
    end
  end
end
