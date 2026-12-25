Refs #

**The rule, in one sentence:**

**Example, worked by hand:** (or a link to the decision record)

| | Last release | This branch | Right |
|---|---|---|---|
|  |  |  |  |

**Also checked** (`docs/ARCHITECTURE.md`, section 4)
- [ ] all three models
- [ ] the refund loops, the hand-off, the forecast, `verify.rs`, the certificate
- [ ] the same mistake elsewhere:

**Tests**
- [ ] The reporter's test failed on the last release and passes now (`scripts/ci/run-reports.mjs`)
- [ ] Random suite, all families, new seeds (`property_scale_suite` & `laws-on-every-event.test.mjs`):
- [ ] Numbers that differ from the last release, and why:
- [ ] Negative/adversarial cases and a planted mistake fail a test
- [ ] Clippy with the version CI uses (`1.100.1`)

**Not covered:**
