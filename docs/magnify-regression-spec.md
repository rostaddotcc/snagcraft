# Magnify-lens regression specification (locked)

Status: **SPECIFICATION ONLY — no implementation, no production change.**
Card: SNAG-SPEC (`t_e2191911`). Any defect discovered while implementing this
spec requires a separate scoped card; this spec locks the *what* and *how to
prove it*, not a fix.

## 1. Background and target defect

Known issue #1 in `docs/known-issues.md` ("Magnify lens ignores your
annotations", FIXED 1.5.5, unreleased): `MagnifyRegion._render`
(`src/editor/tools.ts:293`) used to sample only the `FabricImage` element, so
annotations drawn *below* a lens were invisible inside it, and `flatten()`
(`src/editor/editor.ts:453`) exported the same hole. The fix routes the lens
through `Editor.lensComposite(lens)` (`src/editor/editor.ts:1533`), which
renders every object stacked below the lens into an offscreen canvas in
image-pixel space (`skipOffscreen` forced off while compositing), cached per
`lensVersion`. `flatten()` builds the composites *before* hiding effect regions
(`editor.ts:476-479`), so a lens over a blur magnifies the blur.

This specification locks a persistent browser regression suite so that fix —
and any future change to `_render`, `lensComposite`, `flatten()`, or the
z-order walk — is caught mechanically instead of by a manual pixel probe.

## 2. System under test (real interfaces, no mocks of the editor)

- **Dev-only seam:** `window.__snagEditor` is exposed only when
  `location.port === "1420"` (`src/ui/app.ts:1564-1570`). A packaged build never
  has that port; the seam is inert in production. Tests must run against
  `pnpm dev` (Vite, port 1420 per `vite.config.ts`), never a packaged build.
- **Real editor API driven through the seam:**
  - `__snagEditor.load(dataUrl)` — load a synthetic PNG data URL (editor.ts:417).
  - `__snagEditor.setTool(id)` with `"arrow"` and `"magnify"` — real tools from
    the registry (`editor.ts:525`, `tools.ts:1994`).
  - `__snagEditor.tools.get(id).onPointerDown(point, event)` /
    `onPointerMove(point)` / `onPointerUp(point)` — the same handlers the canvas
    wires to pointer events (`tools.ts:495-497`), with `{x, y}` scene points.
  - `__snagEditor.canvas.lowerCanvasEl` — fabric's lower (content) canvas,
    probed with `getContext("2d").getImageData(...)`.
  - `__snagEditor.flatten()` — the real export path (`editor.ts:453`), decoded
    from the returned PNG data URL.
- No test may stub `lensComposite`, `MagnifyRegion._render`, or `flatten`; the
  tests exist to guard exactly those functions.

## 3. Required persistent tests (Playwright, three tests, one spec file)

All three tests share one deterministic scene fixture: a synthetic PNG
(e.g. 640×400) with a known two-tone pattern (e.g. left half solid colour A,
right half solid colour B, plus a fine grid line every 40 px) generated in the
test and fed to `load()`. Deterministic pixels make "annotation ink present"
assertions exact.

1. **T1 — Annotated ink below the lens is magnified on the live canvas.**
   Draw an arrow (tool `"arrow"`) across the area the lens will cover, then create
   a `"magnify"` lens over it (drag from corner to corner via the tool handlers).
   Assert, by pixel-probing `lowerCanvasEl` inside the lens aperture, that the
   arrow's ink colour appears in the aperture interior (ink-pixel count above a
   threshold, e.g. ≥ 5% of sampled aperture pixels). This is the regression
   test for known-issues #1 (before the fix the count was 0/900 at the centre).
2. **T2 — The same composite is present in the `flatten()` export.**
   Same scene; call `__snagEditor.flatten()`, decode the data URL to an image,
   draw it to an offscreen canvas, and assert the lens aperture interior in the
   *export* also contains the arrow's ink (same masking rules). Guards the
   `flatten()` composite-before-hide ordering (`editor.ts:476-479`).
3. **T3 — Z-order: an arrow drawn *above* the lens is not magnified.**
   Create the lens first, then draw the arrow on top. Assert the aperture
   interior (excluding the zoom badge) shows *no* magnified arrow ink — the
   arrow paints over the lens at 1:1, so the aperture's magnified content equals
   the composite of what is below the lens only. Also assert the arrow's own
   pixels are present *outside* the aperture at native scale, proving the
   arrow exists and the negative is meaningful.

## 4. Pixel-sampling rules (mandatory for all three tests)

- **Mask to the aperture interior:** sample only points whose distance² to the
  lens centre is < r² with r = min(w,h)/2 minus a safety margin (rounded-corner
  radius is `min(w,h)*0.12`, border ≤ 3 px — keep samples ≥ 6 px inside the
  edge). Never let the raw base image satisfy the assertion: the fixture's
  base colours must differ from the arrow ink colour, and the sample region must
  overlap the arrow's path.
- **Exclude the zoom badge:** the `"N×"` badge is painted top-left inside the
  aperture (`tools.ts:367-381`) with fill `rgba(12,16,24,0.82)` and white text.
  Exclude the badge rectangle (inset + badgeWidth/Height, computable from the
  same font metrics or conservatively: the top-left `min(w,h)*0.45 ×
  min(w,h)*0.22` box) from every sample mask.
- **Wait for Fabric's animation frame:** `requestRenderAll()` is rAF-deferred;
  a synchronous probe right after a tool call reads the previous frame. After
  every tool action, `await page.evaluate(() => new Promise(r =>
  requestAnimationFrame(() => requestAnimationFrame(r))))` (two rAFs) before
  reading `lowerCanvasEl`, and again before reading the `flatten()` output.
- **Raw-source control:** in T1/T2, also probe the *raw source* (the loaded
  fixture drawn alone, or the `FabricImage` region outside any lens) and assert
  the arrow ink count there is ~0. This proves the aperture assertion can only be
  satisfied by the composite, not by the base image (a control that passes
  before the fix is not a regression test).
- Probe via `getImageData` on the lower canvas in **canvas pixel space**: map
  scene coords → canvas pixels with the canvas's own
  `getBoundingClientRect()` and devicePixelRatio, or read
  `__snagEditor.canvas.getZoom()`/viewport transform — do not assume 1:1.

## 5. Runner configuration (pinned exactly)

- `@playwright/test` pinned to **exactly `1.66.1`** in `devDependencies`
  (no caret), plus `playwright` core at the matching version; install browsers
  once with `npx playwright install chromium` — **local browser binaries only,
  no CDN at test time**.
- `playwright.config.ts` locked to:
  - `projects: [{ name: "chromium", use: { browserName: "chromium" } }]` —
    **Chromium only**, no firefox/webkit projects.
  - `workers: 1` — one worker (shared dev server + canvas state are not
    parallel-safe).
  - `webServer`: `command: "pnpm dev"`, `url: "http://127.0.0.1:1420"`,
    `reuseExistingServer: false` — always a fresh dev server the test owns.
  - `use.baseURL: "http://127.0.0.1:1420"`.
  - `timeout` per test ≥ 30 s; `retries: 0` in CI (flake hides regressions).
- Tests live in `tests/magnify.spec.ts` (or `e2e/`); they are dev-server tests,
  not packaged-app tests, and must be excluded from any production build.

## 6. Acceptance criteria for the implementing card

- Three persistent tests T1/T2/T3 exist, run under the pinned config above, and
  pass against the current pilot branch (`fleet/magnify-regression`, head
  86bb1e0) with `pnpm exec playwright test`.
- Red-green proof: reverting the `composer` preference in
  `MagnifyRegion._render` (`tools.ts`, `const source = this.composer?.() ??
  this.source;`) must make T1 and T2 fail; restoring it must make them pass.
- `git diff --exit-code -- src src-tauri rust` in the pilot worktree is empty
  for the spec card itself; the test files land under `tests/` (new directory)
  plus `package.json`/`playwright.config.ts`, never under `src/`.

## 7. Out of scope / stop conditions

- No changes to `src/`, `src-tauri/`, `rust/`, or any other pilot worktree.
- No commit, push, deploy, or release from this card.
- If the seam `window.__snagEditor` is missing on port 1420, or the tools
  cannot be driven via `onPointerDown/Move/Up`, stop and report — do not
  weaken the tests to mocks.
- Browser tests have **not** run at specification stage; this document is the
  locked spec, not evidence of a passing suite.

## 8. Evidence anchors

- `src/ui/app.ts:1564-1570` — dev-only `window.__snagEditor` seam (port 1420).
- `src/editor/editor.ts:453` `flatten()`, `:476-479` composite-before-hide,
  `:1533-1586` `lensComposite`, `:525` `setTool`, `:417` `load`.
- `src/editor/tools.ts:263-383` `MagnifyRegion` (`composer`, `_render`,
  aperture clip, badge at `:367-381`), `:870-896` `MagnifyTool`, `:960+`
  `ArrowTool`, `:495-497` tool pointer interface.
- `docs/known-issues.md:11-53` — the fixed defect and the hand-run pixel
  evidence (630/900 ink after fix; 0/900 before; export 528/576; above-lens 0)
  that T1/T2/T3 mechanise.
- `vite.config.ts` — dev port 1420; `package.json` — fabric `^6.0.0`, no
  existing Playwright dependency (must be added pinned at 1.66.1).
