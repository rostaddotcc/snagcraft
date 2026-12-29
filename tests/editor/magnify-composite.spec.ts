/**
 * Persistent regression suite for the magnify-lens composite fix
 * (docs/known-issues.md #1, spec: docs/magnify-regression-spec.md).
 *
 * Drives the REAL editor through the dev-only `window.__snagEditor` seam
 * (Vite port 1420) and the real tool pointer handlers. No production function
 * (`lensComposite`, `MagnifyRegion._render`, `flatten`) is stubbed or mocked:
 * these tests exist to guard exactly those functions.
 *
 * Run: PLAYWRIGHT_BROWSERS_PATH="$PWD/.playwright-browsers" pnpm test:editor
 */
import { test, expect, type Page } from "@playwright/test";

/* ------------------------------------------------------------------ types */

interface Point {
  x: number;
  y: number;
}

interface SceneObject {
  type: string;
  left: number;
  top: number;
  width: number;
  height: number;
  scaleX: number;
  scaleY: number;
  zoom?: number;
}

interface LensInfo {
  centre: Point;
  /** Half-extents of the lens in scene units (post-scale). */
  halfW: number;
  halfH: number;
  zoom: number;
}

interface EditorSeam {
  load(dataUrl: string): Promise<void>;
  setTool(id: string): void;
  setColor(hex: string): void;
  setStrokeWidth(width: number): void;
  setWatermark(options: { text: string }): void;
  flatten(): string;
  tools: Map<string, {
    onPointerDown(point: Point, event: unknown): void;
    onPointerMove(point: Point): void;
    onPointerUp(point: Point): void;
  }>;
  canvas: {
    lowerCanvasEl: HTMLCanvasElement;
    getZoom(): number;
    viewportTransform: number[];
    getObjects(): SceneObject[];
  };
}

declare global {
  interface Window {
    __snagEditor?: EditorSeam;
  }
}

/* ---------------------------------------------------------------- constants */

/** Arrow ink — deliberately absent from the fixture's base colours. */
const INK = "#ff00ff";
const INK_RGB: [number, number, number] = [255, 0, 255];
/** Fixture base colours (never equal to INK). */
const BASE_A: [number, number, number] = [32, 64, 96];
const BASE_B: [number, number, number] = [210, 180, 140];
const GRID: [number, number, number] = [90, 110, 130];
const FIXTURE_W = 640;
const FIXTURE_H = 400;

/** Scene-space geometry, expressed in fixture (image-pixel) coordinates and
 *  converted to scene coordinates after load() reports the image placement. */
const ARROW_START = { x: 200, y: 200 };
const ARROW_END = { x: 440, y: 200 };
const LENS_TL = { x: 250, y: 120 };
const LENS_BR = { x: 450, y: 280 };

/* ------------------------------------------------------------ browser utils */

/** Two rAFs: Fabric's requestRenderAll() is animation-frame deferred. */
async function settle(page: Page): Promise<void> {
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
}

/** Deterministic two-tone fixture with a fine grid, encoded as a PNG data URL. */
async function fixtureDataUrl(page: Page): Promise<string> {
  return page.evaluate(
    ({ w, h, a, b, grid }) => {
      const canvas = document.createElement("canvas");
      canvas.width = w;
      canvas.height = h;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("no 2d context for fixture");
      ctx.fillStyle = `rgb(${a.join(",")})`;
      ctx.fillRect(0, 0, Math.floor(w / 2), h);
      ctx.fillStyle = `rgb(${b.join(",")})`;
      ctx.fillRect(Math.floor(w / 2), 0, w - Math.floor(w / 2), h);
      ctx.strokeStyle = `rgb(${grid.join(",")})`;
      ctx.lineWidth = 1;
      for (let x = 0; x <= w; x += 40) {
        ctx.beginPath();
        ctx.moveTo(x + 0.5, 0);
        ctx.lineTo(x + 0.5, h);
        ctx.stroke();
      }
      for (let y = 0; y <= h; y += 40) {
        ctx.beginPath();
        ctx.moveTo(0, y + 0.5);
        ctx.lineTo(w, y + 0.5);
        ctx.stroke();
      }
      return canvas.toDataURL("image/png");
    },
    { w: FIXTURE_W, h: FIXTURE_H, a: BASE_A, b: BASE_B, grid: GRID },
  );
}

interface Placement {
  left: number;
  top: number;
  scaleX: number;
  scaleY: number;
}

/** Load the fixture and return the image's scene-space placement. */
async function loadFixture(page: Page): Promise<Placement> {
  const dataUrl = await fixtureDataUrl(page);
  const placement = await page.evaluate(async (url) => {
    const editor = window.__snagEditor;
    if (!editor) throw new Error("window.__snagEditor missing (dev seam, port 1420)");
    editor.setWatermark({ text: "" });
    await editor.load(url);
    const image = editor.canvas.getObjects()[0];
    return {
      left: image.left,
      top: image.top,
      scaleX: image.scaleX,
      scaleY: image.scaleY,
    };
  }, dataUrl);
  await settle(page);
  return placement;
}

/** Image-pixel coords -> scene coords, using the loaded image's placement. */
function toScene(p: Point, place: Placement): Point {
  return {
    x: place.left + p.x * place.scaleX,
    y: place.top + p.y * place.scaleY,
  };
}

/** Drive a real tool through its pointer handlers (the canvas wiring). */
async function dragTool(
  page: Page,
  toolId: string,
  start: Point,
  end: Point,
): Promise<void> {
  await page.evaluate(
    ({ toolId, start, end }) => {
      const editor = window.__snagEditor;
      if (!editor) throw new Error("window.__snagEditor missing");
      editor.setTool(toolId);
      const tool = editor.tools.get(toolId);
      if (!tool) throw new Error(`tool ${toolId} not registered`);
      tool.onPointerDown(start, {});
      tool.onPointerMove({ x: (start.x + end.x) / 2, y: (start.y + end.y) / 2 });
      tool.onPointerMove(end);
      tool.onPointerUp(end);
    },
    { toolId, start, end },
  );
  await settle(page);
}

/** Read the single magnify lens' geometry from the live scene. */
async function lensInfo(page: Page): Promise<LensInfo> {
  return page.evaluate(() => {
    const editor = window.__snagEditor;
    if (!editor) throw new Error("window.__snagEditor missing");
    const lens = editor.canvas.getObjects().find((o) => o.zoom !== undefined);
    if (!lens) throw new Error("no magnify lens in scene");
    const w = lens.width * Math.abs(lens.scaleX);
    const h = lens.height * Math.abs(lens.scaleY);
    return {
      centre: { x: lens.left + w / 2, y: lens.top + h / 2 },
      halfW: w / 2,
      halfH: h / 2,
      zoom: lens.zoom ?? 3,
    };
  });
}

interface InkCount {
  ink: number;
  sampled: number;
}

/**
 * Count arrow-ink pixels inside the lens aperture on the LIVE lower canvas.
 * Mask: aperture interior (>= 6 scene px inside the rounded edge), zoom-badge
 * box excluded, scene->canvas mapping via the real viewport transform and the
 * canvas backing-store ratio (never assumes 1:1).
 */
async function countApertureInkOnCanvas(page: Page): Promise<InkCount> {
  return page.evaluate(
    ({ ink }) => {
      const editor = window.__snagEditor;
      if (!editor) throw new Error("window.__snagEditor missing");
      const lens = editor.canvas.getObjects().find((o) => o.zoom !== undefined);
      if (!lens) throw new Error("no magnify lens in scene");
      const w = lens.width * Math.abs(lens.scaleX);
      const h = lens.height * Math.abs(lens.scaleY);
      const cx = lens.left + w / 2;
      const cy = lens.top + h / 2;

      const canvasEl = editor.canvas.lowerCanvasEl;
      const ctx = canvasEl.getContext("2d");
      if (!ctx) throw new Error("no 2d context on lowerCanvasEl");
      const vt = editor.canvas.viewportTransform;
      const ratioX = canvasEl.width / editor.canvas.lowerCanvasEl.clientWidth;
      const ratioY = canvasEl.height / editor.canvas.lowerCanvasEl.clientHeight;

      const toDevice = (p: Point): Point => ({
        x: (vt[0] * p.x + vt[2] * p.y + vt[4]) * ratioX,
        y: (vt[1] * p.x + vt[3] * p.y + vt[5]) * ratioY,
      });

      const image = ctx.getImageData(0, 0, canvasEl.width, canvasEl.height);
      const data = image.data;

      // Conservative zoom-badge exclusion: top-left min(w,h)*0.45 x *0.22 box,
      // padded, per the locked spec (tools.ts:367-381).
      const shortest = Math.min(w, h);
      const badge = {
        left: lens.left - shortest * 0.05,
        top: lens.top - shortest * 0.05,
        right: lens.left + shortest * 0.45,
        bottom: lens.top + shortest * 0.22,
      };

      const margin = 6;
      const rx = Math.max(1, w / 2 - margin);
      const ry = Math.max(1, h / 2 - margin);

      let inkCount = 0;
      let sampled = 0;
      for (let sy = cy - ry; sy <= cy + ry; sy += 1) {
        for (let sx = cx - rx; sx <= cx + rx; sx += 1) {
          const nx = (sx - cx) / rx;
          const ny = (sy - cy) / ry;
          if (nx * nx + ny * ny >= 1) continue; // outside aperture interior
          if (sx >= badge.left && sx <= badge.right && sy >= badge.top && sy <= badge.bottom)
            continue; // zoom badge
          const d = toDevice({ x: sx, y: sy });
          const px = Math.round(d.x);
          const py = Math.round(d.y);
          if (px < 0 || py < 0 || px >= canvasEl.width || py >= canvasEl.height) continue;
          const i = (py * canvasEl.width + px) * 4;
          sampled += 1;
          const dr = data[i] - ink[0];
          const dg = data[i + 1] - ink[1];
          const db = data[i + 2] - ink[2];
          // Ink match with tolerance for antialiasing/compositing roundoff.
          if (dr * dr + dg * dg + db * db <= 60 * 60 && data[i + 3] > 200) inkCount += 1;
        }
      }
      return { ink: inkCount, sampled };
    },
    { ink: INK_RGB },
  );
}

/**
 * Count arrow-ink pixels in the aperture of the flatten() EXPORT. The export
 * is decoded from the returned PNG data URL; the aperture is mapped from scene
 * coords into export pixels via the image box and the export multiplier.
 */
async function countApertureInkInExport(page: Page): Promise<InkCount> {
  return page.evaluate(
    async ({ ink }) => {
      const editor = window.__snagEditor;
      if (!editor) throw new Error("window.__snagEditor missing");
      const lens = editor.canvas.getObjects().find((o) => o.zoom !== undefined);
      const image = editor.canvas.getObjects()[0];
      if (!lens || !image) throw new Error("scene incomplete");

      const dataUrl = editor.flatten();
      const img = new Image();
      img.src = dataUrl;
      await img.decode();
      const out = document.createElement("canvas");
      out.width = img.naturalWidth;
      out.height = img.naturalHeight;
      const ctx = out.getContext("2d");
      if (!ctx) throw new Error("no 2d context for export decode");
      ctx.drawImage(img, 0, 0);
      const pixels = ctx.getImageData(0, 0, out.width, out.height);

      // Export grid: outputBox() rounds the image box; multiplier maps scene
      // units to export pixels. Recompute both exactly as editor.ts does.
      const box = {
        left: Math.round(image.left),
        top: Math.round(image.top),
        width: Math.max(1, Math.round(image.width * image.scaleX)),
        height: Math.max(1, Math.round(image.height * image.scaleY)),
      };
      const displayed = image.width * image.scaleX;
      const naturalW = image.width;
      const native = Math.min(Math.max(naturalW / displayed, 1), 4);
      const edge = Math.max(box.width, box.height);
      const multiplier = edge <= 0 ? native : Math.max(1, Math.min(native, 8192 / edge));

      const w = lens.width * Math.abs(lens.scaleX);
      const h = lens.height * Math.abs(lens.scaleY);
      const cx = lens.left + w / 2;
      const cy = lens.top + h / 2;

      const shortest = Math.min(w, h);
      const badge = {
        left: lens.left - shortest * 0.05,
        top: lens.top - shortest * 0.05,
        right: lens.left + shortest * 0.45,
        bottom: lens.top + shortest * 0.22,
      };
      const margin = 6;
      const rx = Math.max(1, w / 2 - margin);
      const ry = Math.max(1, h / 2 - margin);

      let inkCount = 0;
      let sampled = 0;
      for (let sy = cy - ry; sy <= cy + ry; sy += 1) {
        for (let sx = cx - rx; sx <= cx + rx; sx += 1) {
          const nx = (sx - cx) / rx;
          const ny = (sy - cy) / ry;
          if (nx * nx + ny * ny >= 1) continue;
          if (sx >= badge.left && sx <= badge.right && sy >= badge.top && sy <= badge.bottom)
            continue;
          const px = Math.round((sx - box.left) * multiplier);
          const py = Math.round((sy - box.top) * multiplier);
          if (px < 0 || py < 0 || px >= out.width || py >= out.height) continue;
          const i = (py * out.width + px) * 4;
          sampled += 1;
          const dr = pixels.data[i] - ink[0];
          const dg = pixels.data[i + 1] - ink[1];
          const db = pixels.data[i + 2] - ink[2];
          if (dr * dr + dg * dg + db * db <= 60 * 60 && pixels.data[i + 3] > 200)
            inkCount += 1;
        }
      }
      return { ink: inkCount, sampled };
    },
    { ink: INK_RGB },
  );
}

/**
 * Raw-source control: count ink pixels in a region of the loaded fixture that
 * no annotation covers. Must be ~0 — proves the base image alone cannot
 * satisfy the aperture assertions.
 */
async function countRawSourceInk(page: Page): Promise<InkCount> {
  return page.evaluate(
    ({ ink, w, h }) => {
      const editor = window.__snagEditor;
      if (!editor) throw new Error("window.__snagEditor missing");
      const image = editor.canvas.getObjects()[0];
      const src = image as unknown as { getElement(): HTMLImageElement };
      const el = src.getElement();
      const canvas = document.createElement("canvas");
      canvas.width = w;
      canvas.height = h;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("no 2d context for raw control");
      ctx.drawImage(el, 0, 0, w, h);
      // Sample the bottom strip (y 320..390): the arrow lives at y=200 and the
      // lens at y=120..280, so this region is pure base image.
      const pixels = ctx.getImageData(0, 320, w, 70);
      let inkCount = 0;
      let sampled = 0;
      for (let i = 0; i < pixels.data.length; i += 4) {
        sampled += 1;
        const dr = pixels.data[i] - ink[0];
        const dg = pixels.data[i + 1] - ink[1];
        const db = pixels.data[i + 2] - ink[2];
        if (dr * dr + dg * dg + db * db <= 60 * 60) inkCount += 1;
      }
      return { ink: inkCount, sampled };
    },
    { ink: INK_RGB, w: FIXTURE_W, h: FIXTURE_H },
  );
}

/**
 * T3 probe: count ink in an OFF-PATH band inside the aperture. The horizontal
 * arrow runs along the aperture's vertical centre; a 1:1 arrow (strokeWidth 4,
 * arrow thickness 8 scene px => half-thickness 4) leaves the band at
 * |dy| in [10, 24] scene px completely clean, while a WRONGLY magnified arrow
 * (3x => half-thickness 12, head half-width 24) would paint ink throughout it.
 * The band still respects the aperture-interior mask and badge exclusion.
 */
async function countOffPathBandInk(page: Page): Promise<InkCount> {
  return page.evaluate(
    ({ ink }) => {
      const editor = window.__snagEditor;
      if (!editor) throw new Error("window.__snagEditor missing");
      const lens = editor.canvas.getObjects().find((o) => o.zoom !== undefined);
      if (!lens) throw new Error("no magnify lens in scene");
      const w = lens.width * Math.abs(lens.scaleX);
      const h = lens.height * Math.abs(lens.scaleY);
      const cx = lens.left + w / 2;
      const cy = lens.top + h / 2;

      const canvasEl = editor.canvas.lowerCanvasEl;
      const ctx = canvasEl.getContext("2d");
      if (!ctx) throw new Error("no 2d context on lowerCanvasEl");
      const vt = editor.canvas.viewportTransform;
      const ratioX = canvasEl.width / canvasEl.clientWidth;
      const ratioY = canvasEl.height / canvasEl.clientHeight;
      const image = ctx.getImageData(0, 0, canvasEl.width, canvasEl.height);

      const shortest = Math.min(w, h);
      const badge = {
        left: lens.left - shortest * 0.05,
        top: lens.top - shortest * 0.05,
        right: lens.left + shortest * 0.45,
        bottom: lens.top + shortest * 0.22,
      };
      const margin = 6;
      const rx = Math.max(1, w / 2 - margin);
      const ry = Math.max(1, h / 2 - margin);

      let inkCount = 0;
      let sampled = 0;
      for (let sy = cy - ry; sy <= cy + ry; sy += 1) {
        const dy = Math.abs(sy - cy);
        if (dy < 10 || dy > 24) continue; // off-path band only
        for (let sx = cx - rx; sx <= cx + rx; sx += 1) {
          const nx = (sx - cx) / rx;
          const ny = (sy - cy) / ry;
          if (nx * nx + ny * ny >= 1) continue;
          if (sx >= badge.left && sx <= badge.right && sy >= badge.top && sy <= badge.bottom)
            continue;
          const px = Math.round((vt[0] * sx + vt[2] * sy + vt[4]) * ratioX);
          const py = Math.round((vt[1] * sx + vt[3] * sy + vt[5]) * ratioY);
          if (px < 0 || py < 0 || px >= canvasEl.width || py >= canvasEl.height) continue;
          const i = (py * canvasEl.width + px) * 4;
          sampled += 1;
          const dr = image.data[i] - ink[0];
          const dg = image.data[i + 1] - ink[1];
          const db = image.data[i + 2] - ink[2];
          if (dr * dr + dg * dg + db * db <= 60 * 60 && image.data[i + 3] > 200)
            inkCount += 1;
        }
      }
      return { ink: inkCount, sampled };
    },
    { ink: INK_RGB },
  );
}

/** Count ink pixels OUTSIDE the lens aperture on the live canvas (T3: the
 *  above-lens arrow must exist at native scale outside the aperture). */
async function countInkOutsideAperture(page: Page): Promise<InkCount> {
  return page.evaluate(
    ({ ink }) => {
      const editor = window.__snagEditor;
      if (!editor) throw new Error("window.__snagEditor missing");
      const lens = editor.canvas.getObjects().find((o) => o.zoom !== undefined);
      if (!lens) throw new Error("no magnify lens");
      const w = lens.width * Math.abs(lens.scaleX);
      const h = lens.height * Math.abs(lens.scaleY);
      const cx = lens.left + w / 2;
      const cy = lens.top + h / 2;

      const canvasEl = editor.canvas.lowerCanvasEl;
      const ctx = canvasEl.getContext("2d");
      if (!ctx) throw new Error("no 2d context");
      const vt = editor.canvas.viewportTransform;
      const ratioX = canvasEl.width / canvasEl.clientWidth;
      const ratioY = canvasEl.height / canvasEl.clientHeight;
      const image = ctx.getImageData(0, 0, canvasEl.width, canvasEl.height);

      let inkCount = 0;
      let sampled = 0;
      // Scan the whole canvas; count ink pixels that lie OUTSIDE the lens rect.
      for (let py = 0; py < canvasEl.height; py += 2) {
        for (let px = 0; px < canvasEl.width; px += 2) {
          const i = (py * canvasEl.width + px) * 4;
          const dr = image.data[i] - ink[0];
          const dg = image.data[i + 1] - ink[1];
          const db = image.data[i + 2] - ink[2];
          if (dr * dr + dg * dg + db * db > 60 * 60 || image.data[i + 3] <= 200) continue;
          // device -> scene
          const sx = (px / ratioX - vt[4]) / vt[0];
          const sy = (py / ratioY - vt[5]) / vt[3];
          sampled += 1;
          if (sx < lens.left || sx > lens.left + w || sy < lens.top || sy > lens.top + h)
            inkCount += 1;
        }
      }
      void cx;
      void cy;
      return { ink: inkCount, sampled };
    },
    { ink: INK_RGB },
  );
}

/* ------------------------------------------------------------------- setup */

async function openEditor(page: Page): Promise<Placement> {
  await page.goto("/");
  await page.waitForFunction(() => Boolean(window.__snagEditor), null, {
    timeout: 15_000,
  });
  return loadFixture(page);
}

async function drawArrowBelowLens(page: Page, place: Placement): Promise<void> {
  await page.evaluate((hex) => {
    const editor = window.__snagEditor;
    if (!editor) throw new Error("no seam");
    editor.setColor(hex);
    editor.setStrokeWidth(4);
  }, INK);
  await dragTool(page, "arrow", toScene(ARROW_START, place), toScene(ARROW_END, place));
  await dragTool(page, "magnify", toScene(LENS_TL, place), toScene(LENS_BR, place));
}

/* -------------------------------------------------------------------- tests */

test("T1: arrow ink below the lens is magnified on lowerCanvasEl", async ({
  page,
}) => {
  const place = await openEditor(page);
  await drawArrowBelowLens(page, place);

  const control = await countRawSourceInk(page);
  const aperture = await countApertureInkOnCanvas(page);
  const lens = await lensInfo(page);

  console.log(
    `T1 pixel evidence: raw-source control ${control.ink}/${control.sampled}, ` +
      `aperture ink ${aperture.ink}/${aperture.sampled} ` +
      `(${(100 * aperture.ink / Math.max(1, aperture.sampled)).toFixed(1)}%), ` +
      `lens zoom ${lens.zoom}x`,
  );

  expect(control.ink, "raw fixture must contain no arrow ink").toBe(0);
  expect(aperture.sampled, "aperture mask must sample real pixels").toBeGreaterThan(500);
  const ratio = aperture.ink / aperture.sampled;
  expect(
    ratio,
    `arrow ink must appear inside the aperture (got ${aperture.ink}/${aperture.sampled})`,
  ).toBeGreaterThanOrEqual(0.05);
});

test("T2: the same composite is present in the flatten() export", async ({
  page,
}) => {
  const place = await openEditor(page);
  await drawArrowBelowLens(page, place);
  await settle(page);

  const control = await countRawSourceInk(page);
  const exported = await countApertureInkInExport(page);

  console.log(
    `T2 pixel evidence: raw-source control ${control.ink}/${control.sampled}, ` +
      `export aperture ink ${exported.ink}/${exported.sampled} ` +
      `(${(100 * exported.ink / Math.max(1, exported.sampled)).toFixed(1)}%)`,
  );

  expect(control.ink, "raw fixture must contain no arrow ink").toBe(0);
  expect(exported.sampled, "export aperture mask must sample real pixels").toBeGreaterThan(500);
  const ratio = exported.ink / exported.sampled;
  expect(
    ratio,
    `flatten() export must contain the magnified arrow ink (got ${exported.ink}/${exported.sampled})`,
  ).toBeGreaterThanOrEqual(0.05);
});

test("T3: an arrow drawn above the lens stays 1:1 (z-order preserved)", async ({
  page,
}) => {
  const place = await openEditor(page);
  await page.evaluate((hex) => {
    const editor = window.__snagEditor;
    if (!editor) throw new Error("no seam");
    editor.setColor(hex);
    editor.setStrokeWidth(4);
  }, INK);
  // Lens FIRST, then the arrow on top of it.
  await dragTool(page, "magnify", toScene(LENS_TL, place), toScene(LENS_BR, place));
  await dragTool(page, "arrow", toScene(ARROW_START, place), toScene(ARROW_END, place));

  const band = await countOffPathBandInk(page);
  const outside = await countInkOutsideAperture(page);

  console.log(
    `T3 pixel evidence: off-path aperture band ink ${band.ink}/${band.sampled}, ` +
      `ink outside aperture ${outside.ink} px (sampled ink candidates ${outside.sampled})`,
  );

  expect(band.sampled, "off-path band must sample real pixels").toBeGreaterThan(500);
  expect(
    band.ink,
    `above-lens arrow must not be magnified into the off-path aperture band (got ${band.ink}/${band.sampled})`,
  ).toBe(0);
  expect(
    outside.ink,
    "the above-lens arrow must exist at native scale outside the aperture",
  ).toBeGreaterThan(50);
});
