# Loop goal (rostad, 2026-12-16): ArtCraft-suite parity + full Rust rewrite

The /loop goal for SnagCraft now has two halves, on top of ongoing polish:

1. **Match the ArtCraft suite** — model SnagCraft on the ArtCraft family, whose pure-Rust
   desktop app is the reference shape:
   - Reference checkout on this host: `~/.hermes/work/artcraft` (Tauri app + `artcraft-native`).
   - `artcraft-native/README.md`: *pure Rust, egui UI over the same client crates the Tauri app
     uses. No Tauri, no JavaScript.* Look: near-black surfaces, white/15 hairlines, 3 px
     corners, Archivo/Inter/Geist Mono, brand blue for primary actions.
   - `AGENTS.md` + `crates/AGENTS.md` conventions: two-space indent, no `println!`/`eprintln!`
     (use `log`), `anyhow::Result`, `maybe_` prefix for optional fields, aliased duplicate type
     imports (`use foo::Bar as BarFoo`), one Tauri command per file module, constants → types →
     API types (Request/Response/Error) → impls (constructors, public, private) → tests last,
     tests grouped into sub-modules when 2+.
   - SnagCraft's existing `rust/` workspace is already egui-based (`crates/ui-egui`, `engine`,
     `capture`, `ops`, `recording`, `text`, ...) — the same shape as `artcraft-native`.

2. **Rewrite the whole app in Rust** — replace the Tauri v1.5.x app (Rust backend + ~11.5k
   lines TS in `src/ui` + `src/editor`) with the pure-Rust workspace in `rust/`, verified
   against the original's behaviour instead of by eye.

## Tooling: `rust-anything` (github.com/erkamyaman/rust-anything, MIT, ~17k stars)

Installed 2026-12-16: `npm install -g rust-anything` → `~/.local/bin/rust-anything` (v6.1.0);
`rust-anything doctor` green for cargo/node/rustfmt/clippy and the MCP server (38 tools).
Hermes skill: `~/.hermes/skills/rust-anything/` (SKILL.md + `references/whole-app.md`,
`references/new-app.md`, `references/languages/*.md`). MCP: `rust-anything mcp` (stdio).

Workflow (from the skill): `analyze .` → plan per unit → `bridge`/`record` the original's
behaviour → port one unit → `diff`/`gate` (and `bench`/`shadow`) until the gate passes →
`app_record`/`app_replay`/`app_front_door`/`app_wire`/`app_lift` for the whole app →
`obligations --check` lists nothing. UI/editor units can be marked `keep` when recording the
whole app; desktop/UI apps are a supported `whole-app.md` shape.

First real run (2026-12-16) on this repo:

```
rust-anything analyze .
1 package, 11 source files (11543 lines), 0 test files, 0 UI files, 5 units
| Ready | Caution | Blocked | Keep |  ->  2 | 3 | 0 | 0
1  src/editor/  caution  review  3483 lines  bridge wasm-bindgen
2  src/ui/      caution  review  7543 lines  bridge wasm-bindgen
```

Risks it flags for both units: string offsets/slicing, regex features `regex` lacks, callback-
shaped APIs (31/76), async/promises (10/207), number semantics (77/91), exceptions (6/101),
Intl/date parsing, JSON round-trips — plus "no tests found: write characterization tests
against the original code first".

## State of the earlier attempt (do not restart blind)

- `docs/plans/rust-rebuild-status.md`: W0–W12 complete, parity checklist ticked, 474 tests /
  0 failed, native AppImage + .deb + CLI + TCP/MCP automation + WASM web app on one engine;
  open gates: trim, relicense (GPL → MIT/Apache-2.0), cutover — all need rostad.
- Later wake log W41–W44 (`git log -- rust`): KDE Wayland portal capture regressions and
  startup probes were the sticking point; the Tauri app was made the loop target again on
  2026-11-22 while the Rust track paused.
- So the rewrite resumes from the `rust/` workspace + the rust-anything verification loop,
  with the Wayland portal capture path as the known risk area to prove first.
