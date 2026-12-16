# Rules for agents working on AtlasCraft

- **English only** in code, identifiers, comments, commit messages, docs next to the code and user-facing source strings. (docs/PIANO.md is the one Italian document.)
- If the `codegraph` CLI is installed, use it to find code (`codegraph explore "<question>"`, `callers`, `impact`) and run `codegraph sync` after editing.
- The design is in docs/PIANO.md. Follow it; say so when you depart from it.
- Rust only, edition 2024. No Electron, webview or Node.
- Every change to a map goes through a command in `atlascraft-core`, so GUI, CLI and MCP share one path and undo/redo works.
- `core`, `terrain`, `roads` and `export` must not depend on any UI or GPU crate.
- No `unwrap`, `expect` or `panic` in non-test code. No `unsafe`. Fix lints, don't silence them.
- UI text goes through the translation layer with English as the key.
- Never present unfinished behaviour as success.
- Tests check behaviour and relations, not constants. Keep them few and meaningful.
- Before finishing: `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Dependencies and assets: only licences on the Craft allowlist (storytold/craft-contrib, `standards/licences.md`: MIT, Apache-2.0, BSD, Zlib, ISC, BSL-1.0, Unicode, CC0, CC-BY, OFL and similar; MPL-2.0 only unmodified). Never read or copy GPL code.
- Public repository: no secrets, personal data, e-mail addresses or local absolute paths in any committed file.
