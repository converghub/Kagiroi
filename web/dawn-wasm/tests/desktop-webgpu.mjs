// Exercise actual WebGPU draws, adapter loss and both compatibility paths.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

const url = process.argv[2];
if (!url) throw Error('Pass the URL of a packaged Dawn desktop');
const browser = await chromium.launch({ channel: 'chromium' });
const result = { role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false };
try {
  for (const backend of ['webgpu', 'webgl2', 'cpu']) {
    const page = await browser.newPage({
      viewport: { width: 960, height: 640 },
      reducedMotion: 'reduce'
    });
    await page.addInitScript((kind) => {
      if (kind === 'webgpu' && globalThis.GPUAdapter) {
        const request = GPUAdapter.prototype.requestDevice;
        GPUAdapter.prototype.requestDevice = async function (options) {
          const device = await request.call(this, options);
          window.dawnTestDevice = device;
          return device;
        };
      } else {
        Object.defineProperty(navigator, 'gpu', { value: undefined });
        if (kind === 'cpu') {
          const getContext = HTMLCanvasElement.prototype.getContext;
          HTMLCanvasElement.prototype.getContext = function (type, ...args) {
            return this.id === 'dawn-desktop' && type === 'webgl2'
              ? null
              : getContext.call(this, type, ...args);
          };
        }
      }
    }, backend);
    let releaseBoot;
    if (backend === 'webgpu') {
      const hold = new Promise((resolve) => {
        releaseBoot = resolve;
      });
      await page.route(/\/system\/wayland_probe_xdg_toplevel\.wasm(?:\.pack)?$/, async (route) => {
        await hold;
        await route.continue();
      });
    }
    await page.goto(url);
    if (releaseBoot) {
      try {
        await page.locator('#desktop-viewport[data-phase="boot"]').waitFor();
        assert(await page.locator('#desktop-line').isDisabled());
        const image = await page.locator('#dawn-desktop').screenshot();
        assert(image.length > 2048);
        result.nativeBootFrameBytes = image.length;
      } finally {
        releaseBoot();
      }
    }
    await page.locator('#desktop-line:enabled').waitFor({ state: 'attached' });
    const canvas = page.locator('#dawn-desktop');
    assert.equal(await canvas.getAttribute('data-renderer'), backend);
    if (backend === 'webgpu') {
      result.gpu = await page.evaluate(async () => {
        const device = window.dawnTestDevice,
          info = device.adapterInfo;
        const { webgpuDesktop } = await import('./desktop-webgpu.mjs');
        const { bundleConfig } = await import('./assets.mjs');
        const { verifiedModule } = await import('./native.mjs');
        const api = (
          await WebAssembly.instantiate(
            await verifiedModule('./display.wasm', (await bundleConfig('modules.json')).display)
          )
        ).exports;
        const input = new TextEncoder().encode('日本語');
        new Uint8Array(api.memory.buffer, api.input_buffer(), input.length).set(input);
        if (!api.desktop_draft(input.length, 3)) throw Error('Japanese draft rejected');
        const test = document.createElement('canvas'),
          copy = document.createElement('canvas');
        const ctx = copy.getContext('2d', { willReadFrequently: true });
        const renderer = await webgpuDesktop(
          test,
          () => {},
          (reason) => {
            throw Error(reason);
          }
        );
        const rows = [];
        // The brushes DisplayOS recorded last, with every row of their atlas.
        function recorded() {
          const count = api.desktop_ink_count(),
            atlasWidth = api.desktop_ink_atlas_width();
          return {
            count,
            ink: {
              records: new Uint8Array(api.memory.buffer, api.desktop_ink_records(), count * 64).slice(),
              atlasWidth,
              atlasHeight: api.desktop_ink_atlas_max_rows(),
              atlas: {
                y: 0,
                pixels: new Uint8Array(
                  api.memory.buffer,
                  api.desktop_ink_atlas(),
                  api.desktop_ink_atlas_len() * 4
                ).slice()
              }
            }
          };
        }
        function compare(reference, width, height) {
          copy.width = width;
          copy.height = height;
          ctx.drawImage(test, 0, 0);
          const actual = ctx.getImageData(0, 0, width, height).data;
          let max = 0,
            overOne = 0,
            worst;
          for (let i = 0; i < actual.length; i += 4) {
            const delta = Math.max(
              ...[0, 1, 2, 3].map((k) => Math.abs(reference[i + k] - actual[i + k]))
            );
            if (delta > max) {
              max = delta;
              worst = [
                (i / 4) % width,
                Math.floor(i / 4 / width),
                [...reference.slice(i, i + 4)],
                [...actual.slice(i, i + 4)]
              ];
            }
            if (delta > 1) overOne++;
          }
          return { width, height, max, overOne, worst };
        }
        for (const [width, height] of [
          [3840, 2160],
          [1280, 720],
          [390, 844],
          [1500, 502]
        ]) {
          if (!api.desktop_resize(width, height)) throw Error('DisplayOS rejected viewport');
          const args = [4000n, 1n, 2000, 4, true, true, true, 5, 2, 60, 0];
          const ptr = api.desktop_render(...args);
          const pixels = new Uint8ClampedArray(api.memory.buffer, ptr, width * height * 4).slice();
          if (!api.desktop_render_commands(...args)) throw Error('No native brush records');
          const [gx, gy] = new Int32Array(api.memory.buffer, api.desktop_text_rect(), 4);
          const signatures = new Set();
          for (let n = 0; n < 3; n++) {
            const x0 = gx + 8 * 'kagi-sh> '.length + 16 * n;
            const tile = [];
            for (let y = 0; y < 16; y++)
              for (let x = 0; x < 16; x++) tile.push(pixels[4 * ((gy + y) * width + x0 + x)]);
            if (new Set(tile).size < 2) throw Error('Empty Japanese glyph');
            signatures.add(tile.join(','));
          }
          if (signatures.size !== 3) throw Error('Japanese glyphs are indistinguishable');
          const { count, ink } = recorded();
          renderer.show({ width, height, ink });
          rows.push({ ...compare(pixels, width, height), count });
          const patch = new Uint8ClampedArray(16 * 16 * 4);
          patch.set([27, 78, 155, 255]);
          pixels.set(patch.subarray(0, 4), pixels.length - 4);
          renderer.patch({ x: width - 1, y: height - 1, pixels: patch, visible: true });
          rows.push(compare(pixels, width, height));
        }
        // Two device pixels to each of the shell's: the same picture, drawn
        // on a canvas twice as large with glyphs set at their device size.
        const dense = { width: 640, height: 480 };
        if (!api.desktop_resize(dense.width, dense.height)) throw Error('DisplayOS rejected viewport');
        {
          const { width, height } = dense,
            args = [4000n, 1n, 2000, 4, true, true, true, 5, 2, 60, 0];
          const reference = new Uint8ClampedArray(
            api.memory.buffer,
            api.desktop_render(...args),
            width * height * 4
          ).slice();
          if (!api.desktop_density(2) || !api.desktop_render_commands(...args))
            throw Error('No dense brush records');
          if (api.desktop_ink_density() !== 2 || api.desktop_ink_atlas_width() !== 1024)
            throw Error('The records are not dense');
          renderer.show({ width, height, density: 2, ink: recorded().ink });
          copy.width = 2 * width;
          copy.height = 2 * height;
          ctx.drawImage(test, 0, 0);
          const fine = ctx.getImageData(0, 0, 2 * width, 2 * height).data;
          // Each of the shell's pixels against the mean of its four device pixels.
          let sum = 0,
            sharper = 0;
          for (let y = 0; y < height; y++)
            for (let x = 0; x < width; x++)
              for (let k = 0; k < 3; k++) {
                const at = (dy, dx) => fine[4 * ((2 * y + dy) * 2 * width + 2 * x + dx) + k];
                const four = [at(0, 0), at(0, 1), at(1, 0), at(1, 1)];
                sum += Math.abs(four.reduce((a, b) => a + b) / 4 - reference[4 * (y * width + x) + k]);
                if (Math.max(...four) - Math.min(...four) > 96) sharper++;
              }
          rows.push({
            dense: [test.width, test.height],
            meanDifference: sum / (width * height * 3),
            sharper
          });
          // The pointer is drawn over the presented desktop and leaves it as it was.
          const before = fine.slice();
          // Every shape DisplayOS has, drawn for this density; the arrow is shown.
          const shapes = [];
          for (let art = 0; art < 8; art++) {
            const at = api.desktop_cursor_image(art, 32),
              side = api.desktop_cursor_side(art, 32),
              hot = api.desktop_cursor_hot();
            if (!at || !side) throw Error('No pointer shape ' + art);
            shapes.push({
              size: side,
              hot: [hot >>> 16, hot & 65535],
              pixels: new Uint8Array(api.memory.buffer, at, side * side * 4).slice()
            });
          }
          if (new Set(shapes.map((shape) => shape.pixels.join())).size !== 8)
            throw Error('Pointer shapes are not distinct');
          const [arrow] = shapes,
            size = arrow.size,
            left = 200 - arrow.hot[0],
            top = 240 - arrow.hot[1];
          renderer.setCursorImage(arrow);
          const changed = () => {
            ctx.drawImage(test, 0, 0);
            const now = ctx.getImageData(0, 0, 2 * width, 2 * height).data;
            let inside = 0,
              outside = 0;
            for (let i = 0; i < now.length; i += 4) {
              const x = (i / 4) % (2 * width),
                y = Math.floor(i / 4 / (2 * width));
              if (now[i] === before[i] && now[i + 1] === before[i + 1] && now[i + 2] === before[i + 2]) continue;
              if (x >= left && x < left + size && y >= top && y < top + size) inside++;
              else outside++;
            }
            return { inside, outside };
          };
          renderer.cursor([100, 120]);
          const shown = changed();
          renderer.cursor(null);
          rows.push({ pointer: shown, afterLeaving: changed() });
          if (!api.desktop_density(1)) throw Error('DisplayOS kept the density');
        }
        // Sample the same Wasm grain records at a deterministic point on
        // the animation clock, before the final desktop replaces them.
        const w = 1280,
          h = 720;
        // Only a panel with dots contributes grain records. The default
        // launcher and windows list intentionally have none.
        const config = new TextEncoder().encode('panels = frame\n');
        new Uint8Array(api.memory.buffer, api.input_buffer(), config.length).set(config);
        if (!api.desktop_saved_config(config.length, true)) throw Error('Frame panel rejected');
        api.desktop_resize(w, h);
        api.desktop_request_boot();
        const ptr = api.desktop_render(4000n, 1n, 2000, 4, true, true, true, 5, 2, 60, 0);
        const pixels = (p) => new Uint8ClampedArray(api.memory.buffer, p, w * h * 4).slice();
        const base = pixels(api.desktop_boot_pixels());
        const records = new Uint8Array(
          api.memory.buffer,
          api.desktop_grain_bytes(),
          api.desktop_grain_count_bytes()
        ).slice();
        if (records.length <= 288) throw Error('Missing DisplayOS grain records');
        const palette = new Float32Array(api.memory.buffer, api.desktop_grain_palette(), 9).slice();
        const raf = window.requestAnimationFrame;
        let tick;
        window.requestAnimationFrame = (f) => {
          tick = f;
          return 1;
        };
        Object.defineProperty(performance, 'now', { value: () => 0, configurable: true });
        try {
          renderer.show({ width: w, height: h, pixels: pixels(ptr), scene: { base, records, palette } });
          for (const ms of [420, 800, 1330]) {
            tick(ms);
            const cpu = pixels(api.desktop_sample_boot(ms / 1000));
            rows.push({ ...compare(cpu, w, h), ms, moving: cpu.some((v, i) => base[i] !== v) });
          }
          renderer.stop();
        } finally {
          delete performance.now;
          window.requestAnimationFrame = raf;
          api.desktop_release_boot();
        }
        // The extra diagnostic device may have replaced the captured reference.
        window.dawnTestDevice = device;
        return {
          vendor: info.vendor,
          architecture: info.architecture,
          fallback: info.isFallbackAdapter,
          rows
        };
      });
      console.log(JSON.stringify(result.gpu));
      for (const row of result.gpu.rows) {
        assert(row.count === undefined || row.count > 0);
        assert(row.moving === undefined || row.moving);
        if (row.dense) {
          assert.deepEqual(row.dense, [1280, 960]);
          assert(row.meanDifference < 3, JSON.stringify(row));
          assert(row.sharper > 500, JSON.stringify(row));
        } else if (row.pointer) {
          assert(row.pointer.inside > 40 && row.pointer.outside === 0, JSON.stringify(row));
          assert.deepEqual(row.afterLeaving, { inside: 0, outside: 0 });
        } else assert(row.max <= 1, JSON.stringify(row));
      }
    }
    await page.locator('#desktop-line').fill('shell side left');
    await page.locator('#desktop-line').press('Enter');
    await page.waitForFunction(() =>
      document.querySelector('#desktop-transcript').textContent.includes('side = left')
    );
    if (backend === 'webgpu') {
      await page.evaluate(() => window.dawnTestDevice.destroy());
      await page.waitForFunction(
        () => document.querySelector('#dawn-desktop').dataset.rendererReason === 'webgpu_device_lost'
      );
      result.afterLoss = await canvas.getAttribute('data-renderer');
    }
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForFunction(() => document.querySelector('#dawn-desktop').height === 844);
    await page.mouse.move(389, 843);
    await page.locator('#desktop-line').fill('shell show');
    await page.locator('#desktop-line').press('Enter');
    await page.waitForFunction(() =>
      document
        .querySelector('#desktop-transcript')
        .textContent.includes('kagi-sh> shell show\nside = left')
    );
    assert.equal(await page.locator('#desktop-status').textContent(), '');
    await page.close();
  }
  console.log(JSON.stringify({ ...result, passed: true }));
} finally {
  await browser.close();
}
