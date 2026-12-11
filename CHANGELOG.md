# Changelog

All crates and bindings of this workspace share one version.

## 0.4.3

### Fixed: the builtin `ui` port takes positional arguments (#VAPP-326)

- The compiler knows the builtin `ui` port kind's ops and their param
  orders (`toast(message, tone)`, `navigate(screen, params)`,
  `setSurface(path, value)`, as in Exponential's `express-check.json`
  `portKinds`), so `ui.toast("Saved")` compiles without a host profile.
  `vendor/exponential/port-kinds.json` is refreshed from upstream.

### Fixed: a component's `@accessibility` and own `@catalogId` (#VAPP-345)

- `accessibility={label: $/l, live: "polite"}` compiles to the envelope
  key `@accessibility` (a component that declares an `accessibility` prop
  keeps it as a prop). The decompiler writes it instead of dropping it.
- The decompiler writes a component's own `@catalogId` as `catalogId=`
  even where the surface's catalog implies it, so it is no longer lost.
- eui's "§5.1 the envelope keys" step 1 now round-trips.

## 0.4.2

### Added: App Express test runs and expectations (#VAPP-318 findings)

- `run act(args) at "<DateTime>" as trigger rand "<hex>"`: each modifier is
  optional and lowers to `run.now`, `run.origin`, `run.rand`.
- `expect refused "code"` lowers to `{outcome: refused, code}`.
- `expect effect port.op {args}` appends a partial outbox entry to
  `expect.effects`.

## 0.4.1

### Fixed: App Express tests emit the final test shape

- `given K {…}` now lowers to `given: {state: {K: [rows]}}` (Exponential
  `express-package.json` `$defs.test`, #VAPP-312), so eengine-core's test
  runner seeds the store. A row without an `id` gets the test's next
  32-hex-digit id (`000…001`, `000…002`, … across its given rows).
- The decompiler reads `given.state`.

## 0.4.0

### Added: App Express (`app` module, #VAPP-314)

An Exponential app is one `.express` file: screen statements plus the
declarations `app`, `record`, `fn`, `invariant`, `port`, `uses-app`,
`action` (with its steps) and `test`. See `docs/app-express.md`.

- `app::compile_app(source, &AppOptions)`: lowers the file to the format 7
  package envelope (`format: exponential-app`, `version: 7`, `kind: app`,
  `engine: 1`, the manifest keys, `body`) as the Exponential spec's
  `express-grammar.json` says: records, fns, invariants (a `transition`
  finds its enum field), ports, `uses-app` pinned by the resolved hash,
  actions with every step form, hoisted port calls (`_0`, …), tests.
  Positional port and action arguments are named through the host
  profile's param order. CEL is copied verbatim. Screen statements compile
  through a `Compiler` into `templates` + `screens`.
- Refusals are `AppError {code, message, line, column}` (1-based):
  `syntax`, `typeSyntax`, `transitionField`, `duplicate`, `portArgs`,
  `unresolvedApp`, `literal`, `screens`.
- `app::decompile_app(ir, &AppOptions)`: the inverse; its output re-lowers
  to the same IR (hoisted temporaries are written back inline).
- `app::grammar::{GrammarContext, lark}`: a Lark grammar for llguidance
  constrained generation of code over a package, with record kinds, each
  kind's fields, ports, their ops and the ops' params as closed sets
  (`scripts/check-app-grammar.py` checks it with llguidance).
- The spec's cases are vendored under `vendor/exponential/` and replayed
  by `tests/app.rs`.

### Added: the `at_exponential_express` extension (genUI round 4)

On only for a catalog that declares `metadata.extensions.at_exponential_express`;
upstream Express is unchanged (282/282). See `docs/express-extensions.md`.

- `theme(...)`: about 14 seeds expanded by a deterministic, contrast-checked
  expander into an eUI theme for both modes, in
  `createSurface.metadata.extensions.at_exponential_theme`; on a live surface a
  `callRendererFunction` to `setTheme` (#VAPP-304). `#rrggbb[aa]` literals
  inside `theme(...)`. Decompile recovers the seeds.
- `s="col g12 p16 bg-card r-lg"` and `style(name, "…")` classes: a style
  shorthand over eUI's Box whitelist, written back canonically by decompile
  (with shared classes and hoisted children inline again).
- `enter=`, `exit=`, `stagger=`, `delay=` on any component; `Motion(ref=…)`
  from the catalog's registry; `Motion(kf="…")` keyframes.
- `Compiler::compile_patch(screen, patch)`: reassignments, `$/path = …`,
  `style()`, `theme()`, `del()` against an existing surface; only what
  changed is sent. FFI `compile_patch`, `expand_theme`, `style_table`; wasm
  `compilePatch`, `expandTheme`, `styleTable` (feature `patch`); Python
  `compile_patch`, `expand_theme`, `style_table`, `Catalogs.compile_patch`.
- `syntax::Dialect`, `parse_dialect`, `lexer::lex_with`,
  `normalize::normalize_dialect`; `ExprKind::Color`.
- Fixtures `conformance/extensions/*.json`, replayed by Rust, wasm and Python.

### Changed

- `vendor/eui` re-synced to `@exponential_app/eui` 0.22.0 (#AXC-19), which
  writes `@checks` itself; `scripts/gen-eui-express.mjs` no longer renames
  bare `checks`. The compact prompt's template example now names `Row` when
  a catalog's `Text` needs no `text` (eui 0.22.0), and is checked against
  eui's 12,000-token budget. eui 0.22.0's `flattenSurface` drops the fixtures'
  node-level `@checks` (#VAPP-308), so `tests/eui/` carries none until the next
  eui release.

## 0.3.0

A2UI 1.0 only (#AXC-19, #VAPP-289).

### Breaking

- v0.9 and v0.9.1 are gone. A catalog must declare `protocolVersion` 1.0:
  another one is `CatalogError::UnsupportedVersion`, none (which upstream reads
  as 0.9) `CatalogError::MissingVersion`, and a `functions` list
  `CatalogError::FunctionsNotAnObject`.
- `decompile` and `compile::validate` refuse a message whose `version` is not
  `"1.0"`.
- `decompile` and `compile::validate` refuse a component's bare `catalogId`,
  `metadata`, `accessibility` or `checks` (1.0 writes `@catalogId`, …) unless
  its schema declares a property of that name. The decompiler also no longer
  reads `call`, `path` and a top-level `callFunction`.
- `version` options (Rust, FFI, JavaScript, Python) stay and accept only 1.0.
- Removed: `ProtocolVersion`, `CatalogVersion::{V0_9, V0_9_1, DEFAULT, line,
  at_least_v1}` (the enum is now `#[non_exhaustive]`),
  `CatalogSet::resolve_version`, `LoadOptions::protocol_version`,
  `schema::envelope_read_key`, `CatalogError::{MixedVersions, SeveralBelowV1,
  RequestedVersionMismatch}`, `compile::MAX_CALL_DEPTH`.
  `schema::{envelope_key, envelope_value}` lose their version and
  custom-property parameters.

### Changed

- The npm package is `@mrniach/a2ui-express` (#29).
- Pinned to upstream `main` a23b19c4. Ported: function calls have no nesting
  limit of their own (a2ui#4296), and calls nested in a
  `callRendererFunction`'s arguments must be ones the agent may make
  (a2ui#4336).
- The crate no longer depends on `serde` directly.

### Fixed

- v1.0 identifiers (component ids, catalog names, extension keys) follow
  Unicode 17.0.0, as eui does, instead of the Express lexer's older tables:
  an id with ZWJ or ZWNJ (`XID_Continue` since Unicode 15.1) is accepted, and
  the decompiler writes it under a derived variable name with `id="…"`.
  The lexer is unchanged (#AXC-28).
- A v1.0 catalog may name a component, property, function or argument `true`,
  `false`, `null` or `_`, as upstream's loaders allow.

### Added

- `syntax::uax31`: `is_uax31_identifier`, `is_xid_start`, `is_xid_continue`
  and `UNICODE_VERSION`.

## 0.2.0

### Breaking

- `schema::CatalogError` gains `InvalidIdentifier` and `InvalidMetadata`, and
  is now `#[non_exhaustive]`: a `match` on it needs a wildcard arm.
- `compile`, the streaming compiler and response parsing validate their output
  by default. They return `ValidationError` for a renderer-only or
  user-activation function called standalone, an undeclared `@call`, duplicate
  ids, and a tree or call chain past the depth limits.
- A v1.0 catalog whose names are not UAX #31 identifiers, or whose metadata is
  malformed, is rejected at load.

### Added

- `compile::validate`: the same check, for messages you built yourself.
- `compile::MAX_DEPTH` and `compile::MAX_CALL_DEPTH`: the depth limits.

### Fixed

- The decompiler writes a check whose condition is not a call in the long form.

## 0.1.0

The first version: parse, compile, stream and decompile the Express inference
format, with the FFI, Python and WebAssembly bindings.
