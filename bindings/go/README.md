# TwinPencils Core — Go SDK (In-Repo, Unpublished)

Zero-dependency Go 1.22+ `cgo` bindings for the hardened `twinpencils-ffi` C ABI (`v1`), exposing all **43** `twinpencils-core` `v0.24.0` APIs plus ABI metadata helpers.

> **Status:** In-repo and CI-verified; **not published / tagged as a standalone Go module**.

## Build & Test

Build `crates/twinpencils-ffi` first:

```bash
cargo build --locked --release -p twinpencils-ffi
ln -sf libtwinpencils_ffi.so target/release/libtwinpencils_ffi.so.1  # Linux SONAME symlink
```

Then run the conformance suite from `bindings/go`:

```bash
cd bindings/go
CGO_LDFLAGS="-L${PWD}/../../target/release -ltwinpencils_ffi -lm" \
LD_LIBRARY_PATH="${PWD}/../../target/release" \
go test -v -race ./...
```

On macOS use `DYLD_LIBRARY_PATH` instead of `LD_LIBRARY_PATH`.

## Guarantees

- Zero external Go module dependencies (standard library + `cgo` only).
- Stateless and safe for concurrent goroutines (verified with `go test -race`).
- Rejects embedded NUL bytes before crossing `cgo`.
- Always releases native `TwinPencilsResult` buffers via `defer C.twinpencils_result_free`.
- Plain enum strings (`"ROUND_HALF_UP"`, `"ACTUAL_365"`) are automatically JSON-quoted where required by the C ABI.

## License

Apache License 2.0 — see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
