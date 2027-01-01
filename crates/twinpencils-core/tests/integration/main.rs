//! Consolidated integration test harness for `twinpencils-core`.
//!
//! All issue, golden, appendix, and invariant suites live under `tests/integration/`
//! so Cargo compiles and links a single binary instead of 43 separate executables.
//! `tests/property_scale_suite.rs` remains a standalone binary for `--test property_scale_suite`.

mod appendix_j_published;
mod eight_universal_rules;
mod golden_17_servicing_loans;
mod golden_25_servicing_loans;
mod issue_150_suite;
mod issue_153_suite;
mod issue_154_suite;
mod issue_156_suite;
mod issue_157_suite;
mod issue_158_suite;
mod issue_159_suite;
mod issue_160_suite;
mod issue_161_suite;
mod issue_163_suite;
mod issue_164_suite;
mod issue_166_suite;
mod issue_167_suite;
mod issue_168_169_suite;
mod issue_170_171_172_174_175_179_suite;
mod issue_178_suite;
mod issue_180_to_186_suite;
mod issue_189_suite;
mod issue_190_191_192_suite;
mod issue_193_suite;
mod issue_196_suite;
mod issue_205_suite;
mod issues_105_to_108_suite;
mod issues_110_to_118_suite;
mod issues_119_to_125_suite;
mod issues_127_128_130_suite;
mod issues_131_132_134_suite;
mod issues_135_136_138_suite;
mod issues_139_to_143_suite;
mod issues_147_148_149_and_145_suite;
mod issues_194_195_suite;
mod issues_200_to_204_suite;
mod issues_206_207_suite;
mod issues_209_210_211_suite;
mod issues_235_to_238_suite;
mod issues_240_241_suite;
mod issues_243_to_246_suite;
mod issues_249_to_257_suite;
mod issues_259_to_265_suite;
mod issues_267_to_276_suite;
mod issues_277_to_289_suite;
mod issues_292_to_299_suite;
mod issues_301_to_312_suite;
mod issue_313_suite;
mod issues_315_to_319_suite;
mod issues_322_to_335_suite;
mod issues_337_to_343_suite;
mod issues_345_to_357_suite;
mod issues_358_to_371_suite;
mod certifier_upgrades_v030_suite;
mod issues_374_to_377_suite;
mod issue_378_suite;
mod issues_380_to_384_suite;
mod issues_23_to_40_suite;
mod issues_47_to_60_suite;
mod issues_65_to_78_suite;
mod issues_79_to_104_suite;
mod universal_invariants_and_pairs_suite;
