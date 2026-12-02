# Building, platform status and TLS

Only what has actually been run is marked verified. Everything else is a procedure, not a claim.

## Build and test (identical on every platform)
```sh
rustup toolchain install stable          # https://rustup.rs ; no Python needed
cargo build --release --bins             # default TLS = rustls + ring
cargo test --release                     # unit + end-to-end (Rust mock server) + pack parity (real-data tests are opt-in)
./target/release/inferencebench --version
```
Limit resource use on a busy machine: `CARGO_BUILD_JOBS=4 cargo ...`.

## TLS options (certificate validation is never disabled)
| feature | stack | needs | status |
|---|---|---|---|
| `tls` (default) | rustls + ring, bundled Mozilla roots | a C compiler for the TARGET (ring builds C/asm) | builds and tests on Windows x86-64 (verified). Cross-check to macOS/Linux from Windows **fails**: `ring` build script cannot find `cc` / `x86_64-linux-gnu-gcc`. That is a missing cross C toolchain on this host, not a code problem. Use native CI/build on those OSes. |
| `native-tls` (`--no-default-features --features native-tls`) | OS stack: SChannel (Windows), Security.framework (macOS), OpenSSL (Linux) | none extra on Windows/macOS; OpenSSL headers + pkg-config on Linux | `cargo check` for `aarch64-apple-darwin` from Windows **passes** (cross-compilation check only). Linux cross-check fails (no target OpenSSL), expected. Uses the OS certificate store. |
| none (`--no-default-features`) | no TLS; `http://` endpoints only (local servers). `https://` requests fail with a transport error | nothing | pure Rust; `cargo check` passes for `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin` from Windows (check only) |

Why ring is kept as default: it is what reqwest's rustls feature uses, validates certificates against bundled roots on every OS identically, and switching to `aws-lc-rs` needs a C/C++ toolchain plus CMake/NASM on Windows, which is worse. `native-tls` is the supported escape hatch where a C toolchain is unavailable (macOS, Windows); on Linux build natively with `gcc` installed.

## Platform status
| platform | compiles | tests run natively | live runtime / telemetry validated |
|---|---|---|---|
| Windows x86-64 (this host) | yes, default TLS | yes: 88 unit + 9 e2e + 8 pack parity pass; clippy and fmt clean | yes: llama.cpp, Basalt, tqserve (earlier runs), NVML telemetry |
| Linux x86-64 | cross *check* only for no-TLS; default TLS build **not attempted** (no toolchain here) | **no** | **no** |
| macOS ARM64 | cross *check* passes for no-TLS and `native-tls`; default TLS not attempted | **no** | **no**; NVML does not exist there, telemetry is reported unavailable (code path untested on a Mac) |
CI (`.github/workflows/ci.yml`) builds and tests all three natively without Python, and runs on every push, but the Linux and macOS jobs are informational (`continue-on-error`) until they are green. Treat Linux and macOS as unverified until the CI badge for those jobs and a human run on those machines say otherwise.

## Portable artifacts
`dist/` (not tracked; build with `scripts/` equivalents below) holds the Windows x86-64 binary and instructions for machine B. The Mac needs a native build (Rust + `cargo build --release`) or a CI artifact; a Windows binary cannot run there.
