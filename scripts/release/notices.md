# Third-party notices

Run `python3 scripts/release/notices.py` from a checkout with Python 3.9+
and rustup toolchain 1.100.1 before a release build or Cargo packaging.
The generated file stays out of Git and is included in the Cargo package.
Cargo sees this ignored file as dirty. Confirm `git status --porcelain` is
empty before running `cargo +1.100.1 package --locked --allow-dirty`.
Verify the archived notices against the digest before any publication.
Debug builds without this step report how to rebuild when asked for notices.
Use `--locked` for builds. A different dependency resolution or Rust version
requires a fresh review before redistribution.

## Scope of the 0.2.5 review

The index combines normal dependencies and features for both architectures
on macOS, Linux and Windows. It includes 228 registry packages before linker
dead-code elimination. Each entry points to the actual packaged texts,
including nested copyright, licence and attribution files. Identical texts
share a number. No separate NOTICE files were present in these packages.
The Rust standard library section includes the toolchain's library copyright
report, including code used only on other targets, and the in-tree terms.

- Check the Tokio 1.54.1 MIT attribution and permission grant together.
  Check third-party files for atomic-waker, futures-lite and parking, the
  spin code in tracing-core and the regex-syntax Unicode tables.
- Preserve the complete AWS-LC composite licence, including BoringSSL,
  OpenSSL, BSD, MIT, MIT-0 and ISC terms, plus the nested Fiat licence.
- Preserve both parts of the encoding_rs WHATWG/BSD and Unicode compound
  terms. Keep the LLVM exception texts, foldhash Zlib terms and alternatives
  for dual-licensed packages, including slash-separated alternatives.
  The MPL-2.0 option-ext source is unmodified and linked in the bundle.
- Dev-only dependencies, build tools and proc macros are excluded from the
  application graph. Review any generated or copied runtime code when those
  change. Git, CI tools, Homebrew prerequisites and OS frameworks are
  separately supplied. Check platform runtime redistribution terms when
  changing the Windows static CRT or native build flags.

For dependency changes, generate the old bundle first. Use
`python3 scripts/release/notices.py --candidate target/new.txt` on the new
tree and compare the files. Inspect changed upstream sources for embedded
licences, missing attributions, NOTICE files, code generation and native
libraries. Update `notices.sha256` with the printed digest only after review.
The normal command, archive tests and release job enforce that digest.

## Changes since the 0.2.5 review

The CI graph adds nine packages, 237 in all: axum, axum-core, httpdate and
matchit for its local server, and serde-saphyr, granit-parser,
annotate-snippets, encoding_rs_io and unicode-width to read workflow files.
None has a NOTICE file, native code or a build script.

- matchit is MIT and BSD-3-Clause: keep the httprouter text beside its own.
- granit-parser continues two earlier parsers. Keep the four texts in its
  `.licenses` directory.
- annotate-snippets adapts code from the Rust compiler, under the same terms
  as its own.
- axum's WebSocket source has a separate MIT notice. The `ws` feature is off,
  so it isn't compiled. Check it again if that changes.

Streamable HTTP brings the total to 242 packages. chacha20, rand, rand_core
and sse-stream offer MIT or Apache-2.0. tokio-stream uses MIT. None of these
five packages ships a separate NOTICE file.

## Distribution

The public Cargo index listed only 0.2.1 on 2026-12-19. A future Cargo
release requires a separate publication decision. Check the staged .crate
contains the same notices as the executables. The Linux installer, manual
copies and WinGet portable alias retain the text via `--licenses`.
Remove a manually installed executable to uninstall it.

After approval, the tag workflow checks all six archives, writes SHA256SUMS
and attests the archives and checksums together. Never replace v0.2.4.
Apply `homebrew-notices.patch` to the tap alongside the new version and four
verified hashes. Test installation, `brew test` and uninstall on a clean host.
Follow [WinGet packaging](winget.md) for both native architectures. Check
the existing submission again before submitting. If merged, submit a new
version. Otherwise coordinate the pending submission with its reviewer.
