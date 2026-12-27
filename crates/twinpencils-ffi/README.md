# `twinpencils-ffi`

Hardened C ABI (`cdylib` / `staticlib` / `rlib`) exposing all 43 `twinpencils-core` `v0.17.0` APIs (plus 3 metadata/lifecycle functions and 2 pointer-ABI helpers = 48 exported `extern "C"` symbols) via `include/twinpencils_ffi.h`.

This single native library powers downstream SDK bindings for Python, Go, Java (FFM), .NET (P/Invoke), Ruby (`Fiddle`), PHP (`FFI`), and Perl (`FFI::Platypus`) with bit-exact parity against Rust and WebAssembly.

> **Status:** In-repo, CI-verified, `publish = false` (not yet published to crates.io).

## Guarantees
- **Stateless & thread-safe:** Zero global mutable state.
- **Explicit byte slices `(ptr, len)`:** Rejects `ptr == NULL && len > 0`, payloads over 64 MiB (`MAX_FFI_INPUT_BYTES`), invalid UTF-8, and embedded NUL (`0x00`) bytes. `len == 0` is treated as `""`.
- **Finite option validation:** Optional `double` arguments (`has_* != 0`) reject `NaN` and `±Infinity`.
- **No unwinding across FFI:** Every `extern "C"` entrypoint runs inside `std::panic::catch_unwind`.
- **Explicit ownership:** Always release every returned `TwinPencilsResult` with `twinpencils_result_free(res)`.

## Build (Path-Remapped)
```sh
# macOS
RUSTFLAGS="-C link-arg=-Wl,-install_name,@rpath/libtwinpencils_ffi.dylib \
  --remap-path-prefix=$HOME=/home-redacted \
  --remap-path-prefix=$PWD=/src \
  --remap-path-prefix=$HOME/.cargo/registry/src=/cargo-registry" \
  cargo build --locked --release -p twinpencils-ffi

# Linux
RUSTFLAGS="-C link-arg=-Wl,-soname,libtwinpencils_ffi.so.1 \
  --remap-path-prefix=$HOME=/home-redacted \
  --remap-path-prefix=$PWD=/src \
  --remap-path-prefix=$HOME/.cargo/registry/src=/cargo-registry" \
  cargo build --locked --release -p twinpencils-ffi
```

Licensed under [Apache-2.0](./LICENSE). See [NOTICE](./NOTICE) and [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md).
