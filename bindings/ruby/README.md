# TwinPencils Core — Ruby SDK (In-Repo, Unpublished)

Zero-dependency Ruby 2.6+ / 3.x stdlib `Fiddle` bindings for `twinpencils-ffi` ABI v1 (via the pointer-ABI dispatcher `twinpencils_call_json` + `twinpencils_result_clear`), exposing all **43** `twinpencils-core` `v0.21.0` APIs plus metadata.

> **Status:** In-repo and CI-verified; **not published to RubyGems** (`allowed_push_host = http://localhost`).

## Test

```bash
TWINPENCILS_LIB_PATH="${PWD}/target/release/libtwinpencils_ffi.so" \
ruby -Ibindings/ruby/lib bindings/ruby/test/conformance_test.rb
```

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
