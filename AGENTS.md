# Repository rules (`hexu-ui`)

## Shipped LLM Prompts

Every prompt, skill, system instruction, and tool/schema description shipped to an LLM MUST use the absolute fewest words possible without degrading meaning, accuracy, constraints, or edge-case safety.

## GitHub Issues

- When you find a bug, missing feature, or mismatch in another `hexuai/*` component, open a GitHub issue in that repository (`gh issue create -R hexuai/<repo>`) with repro steps and expected vs actual behavior (check existing open issues first to avoid duplicates).
- Regularly check this repository's open GitHub issues (`gh issue list`) and fix issues in scope.

## Tooling, performance, and safety

- Build and test `--locked` (`cargo test --locked`). The Android app compiles `src/protocol.rs`, `src/turbopaseo.rs`, `src/connection.rs` and `src/relay.rs`: after editing them, also run `cargo test --locked` in `../android/rust` if it is checked out. The iOS app uses `src/ios.rs`.
- Only `Cargo.lock` pins `fastframe-*`; update deliberately in a dedicated commit.
- UI code reaches a backend only via `UiCommand`/`DaemonEvent`; keep wire messages in `src/client/`.
- Whole-frame UI-thread budget is 1 ms p50/p95. Lists must scale with visible rows, never total length.
- Cross-frame caches MUST key every input read, bound size, and prove hits with a test.
- Prefer `src/ui/widgets.rs`; use `Palette` colors rather than literals (except art, brand marks, charts).
- A new control needs an entry in `src/manager/surfaces.json`: its Manager action, or why it stays with the user. See [Manager coverage](docs/testing.md#manager-coverage).
- Confirm destructive actions via `loss.rs`, `confirm_removal`, or `confirm_dialog`.
- Under `cfg!(test)`, disable or isolate settings/state/cache writes and sound. Never stop/restart port 6767.
- Pin workflow actions by commit SHA; macOS jobs MUST set `continue-on-error: true` and `publish` MUST NOT depend on them.

## Documentation Standards

- Keep root `README.md` concise and scannable (~60-90 lines): clear Hexu-first identity, quickstart/run commands, component/command table, and links into `docs/`.
- Maintain a structured, single-source-of-truth `docs/` hierarchy (`docs/README.md` index, `docs/architecture.md` with ownership tables, `docs/development.md`, focused guides/reference); cross-link instead of duplicating.
- Frame hexu as the primary platform and Paseo (`hexu-paseo`) strictly as one supported backend (keep Paseo only at genuine protocol, interop, or migration boundaries).
- Every doc uses concrete runnable commands, verified internal links, zero em dashes, and zero AI attribution.

## Release Notes & Changelog Standards

- Curate release notes manually; never publish raw `--generate-notes` commit dumps.
- Group tight, user-visible bullets strictly under `### New Features`, `### Improvements`, `### Bug Fixes`, `### Breaking Changes` / `### Upgrade Guide` (only when applicable), and `### Chores` (brief).
- Omit decorative boilerplate sections (such as theme callouts) unless that release changed or fixed the theme.
- Write one plain, direct sentence per bullet with PR links (`#123`), without bolded mini-headline prefixes on every bullet or internal CI summaries at the top.
- End with concise install or upgrade commands when relevant, a verified `Asset | Size (bytes) | SHA-256` `### Checksums` table, and a `Full Changelog:` link.
- Enforce zero `paseo` or `turbopaseo` release asset filenames, zero em or en dashes, zero personal home paths, zero third-party harness names, and zero AI attribution; verify SHA-256 digests against every uploaded release asset.
