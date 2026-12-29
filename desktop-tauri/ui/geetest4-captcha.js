/* 极验 V4 滑块：为领取人机验证提供可见人工拖动与屏幕外静默求解。 */
(() => {
  const SDK_URL = 'https://static.geetest.com/v4/gt4.js';
  const SCRIPT_ID = 'geetest4-captcha-sdk';
  const SILENT_STYLE_ID = 'geetest4-captcha-silent-style';
  const API_SERVER = 'gcaptcha4.geetest.com';
  const CAPTCHA_ID_RE = /^[\w-]{1,128}$/;
  const SCRIPT_TIMEOUT_MS = 40000;
  const INIT_TIMEOUT_MS = 30000;
  const VERIFY_TIMEOUT_MS = 120000;
  const t = (key, params) => window.wbI18n?.t?.(key, params) || key;

  class CaptchaError extends Error {
    constructor(message, details = {}) {
      super(message);
      this.name = 'CaptchaError';
      this.code = details.code || '';
      this.upstreamMessage = details.upstreamMessage || '';
    }
  }

  class CaptchaCancelledError extends CaptchaError {
    constructor() {
      super(t('已取消验证码'));
      this.name = 'CaptchaCancelledError';
    }
  }

  const sleep = ms => new Promise(resolve => window.setTimeout(resolve, Math.max(0, ms)));
  const rnd = (min, max) => min + Math.random() * (max - min);
  const clamp = (value, min, max) => Math.min(max, Math.max(min, value));

  let scriptPromise = null;
  let active = null;
  let silentStyle = null;

  function errorOf(value, fallback = t('验证码校验失败，请重试')) {
    if (value instanceof CaptchaError) return value;
    const source = value && typeof value === 'object' ? value : {};
    const code = String(source.code || source.Code || source.error_code || '');
    const message = String(source.message || source.msg || source.detail || source.error || (typeof value === 'string' ? value : '') || fallback);
    let reason = message || fallback;
    if (/封禁|forbidden/i.test(reason) || code === 'forbidden' || code === '20000') {
      reason = t('验证被上游风控拒绝，请稍后重试');
    }
    const error = new CaptchaError([reason, code && !reason.includes(code) ? code : ''].filter(Boolean).join(' · ') || fallback, {
      code,
      upstreamMessage: message,
    });
    const log = { code, message: reason };
    console.warn('[Geetest4Captcha]', log);
    window.wbApp?.debug?.(`[Geetest4Captcha] ${JSON.stringify(log)}`);
    return error;
  }

  function destroy(instance) {
    try {
      if (typeof instance?.destroy === 'function') instance.destroy();
    } catch {}
  }

  function cleanupDom() {
    document.querySelectorAll('.geetest_captcha').forEach(node => node.remove());
  }

  function setSilentStyle(on) {
    if (!on) {
      silentStyle?.remove();
      silentStyle = null;
      return;
    }
    if (silentStyle?.isConnected) return;
    const style = document.createElement('style');
    style.id = SILENT_STYLE_ID;
    style.textContent = '.geetest_box_wrap{opacity:0!important;pointer-events:none!important;z-index:-1!important;transition:none!important;animation:none!important}';
    document.head.appendChild(style);
    silentStyle = style;
  }

  function current(flow) {
    return active === flow && !flow.settled;
  }

  function requireCurrent(flow) {
    if (!current(flow) || flow.signal?.aborted) throw new CaptchaCancelledError();
  }

  function onPhase(flow, phase) {
    try {
      flow.onPhase?.(phase);
    } catch {}
  }

  function armTimeout(flow, delay, message) {
    window.clearTimeout(flow.timer);
    flow.timer = window.setTimeout(() => settle(flow, null, new CaptchaError(message)), Math.max(100, delay));
  }

  function settle(flow, value, error) {
    if (!current(flow)) return false;
    flow.settled = true;
    active = null;
    window.clearTimeout(flow.timer);
    flow.signal?.removeEventListener('abort', flow.onAbort);
    flow.cancelInit?.();
    flow.cancelInit = null;
    destroy(flow.instance);
    flow.instance = null;
    cleanupDom();
    setSilentStyle(false);
    if (error) flow.reject(error);
    else flow.resolve(value);
    return true;
  }

  function loadSdk() {
    if (typeof window.initGeetest4 === 'function') return Promise.resolve();
    if (scriptPromise) return scriptPromise;
    const promise = new Promise((resolve, reject) => {
      document.getElementById(SCRIPT_ID)?.remove();
      const script = document.createElement('script');
      script.id = SCRIPT_ID;
      script.src = SDK_URL;
      script.async = true;
      script.referrerPolicy = 'no-referrer';
      const finish = error => {
        window.clearTimeout(timer);
        script.onload = null;
        script.onerror = null;
        if (error) {
          script.remove();
          reject(error);
          return;
        }
        if (typeof window.initGeetest4 !== 'function') {
          script.remove();
          reject(new CaptchaError(t('验证码组件加载异常，请重试')));
          return;
        }
        resolve();
      };
      const timer = window.setTimeout(() => finish(new CaptchaError(t('验证码组件加载超时，请检查网络后重试'))), SCRIPT_TIMEOUT_MS);
      script.onload = () => finish();
      script.onerror = () => finish(new CaptchaError(t('验证码组件加载失败，请检查网络后重试')));
      document.head.appendChild(script);
    });
    scriptPromise = promise;
    promise.catch(() => {
      if (scriptPromise === promise) scriptPromise = null;
    });
    return promise;
  }

  function imageUrlOf(el) {
    if (!el) return '';
    const raw = window.getComputedStyle(el).backgroundImage || '';
    if (!raw || raw === 'none') return '';
    const match = /url\(\s*(?:"([^"]+)"|'([^']+)'|([^)]+))\s*\)/i.exec(raw);
    return match ? (match[1] || match[2] || match[3] || '').trim() : '';
  }

  function drawPixels(source, width, height) {
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d', { willReadFrequently: true });
    if (!context) return null;
    context.drawImage(source, 0, 0);
    try {
      return { w: width, h: height, data: context.getImageData(0, 0, width, height).data };
    } catch {
      return null;
    }
  }

  function loadViaImage(url) {
    return new Promise(resolve => {
      const image = new Image();
      image.crossOrigin = 'anonymous';
      image.onload = () => {
        const width = image.naturalWidth || image.width;
        const height = image.naturalHeight || image.height;
        resolve(width && height ? drawPixels(image, width, height) : null);
      };
      image.onerror = () => resolve(null);
      image.src = url;
    });
  }

  async function loadImage(url) {
    if (!url) return null;
    try {
      const response = await fetch(url, { cache: 'no-store', credentials: 'omit', mode: 'cors' });
      if (!response.ok) return null;
      const blob = await response.blob();
      if (typeof createImageBitmap === 'function') {
        const bitmap = await createImageBitmap(blob);
        const pixels = drawPixels(bitmap, bitmap.width, bitmap.height);
        try { bitmap.close?.(); } catch {}
        if (pixels) return pixels;
      }
    } catch {}
    return loadViaImage(url);
  }

  /** 极验 V4 的拼图块带有真实纹理，目标缺口是同一纹理的压暗版本；用色彩相关性定位，再用轮廓边缘排除相似干扰项。 */
  function findTargetOffset(bg, sl) {
    if (!bg || !sl || bg.w <= sl.w || bg.h <= sl.h) return null;
    const alphaAt = (x, y) => sl.data[(y * sl.w + x) * 4 + 3];
    const pts = [];
    for (let y = 0; y < sl.h; y += 2) {
      for (let x = 0; x < sl.w; x += 2) {
        if (alphaAt(x, y) < 230) continue;
        let inner = true;
        for (const [dx, dy] of [[-8, 0], [8, 0], [0, -8], [0, 8], [-6, -6], [6, 6], [-6, 6], [6, -6]]) {
          const nx = x + dx;
          const ny = y + dy;
          if (nx < 0 || ny < 0 || nx >= sl.w || ny >= sl.h || alphaAt(nx, ny) < 180) {
            inner = false;
            break;
          }
        }
        if (inner) pts.push([x, y]);
      }
    }
    if (pts.length < 16) return null;
    const slicePixels = [];
    const means = [0, 0, 0];
    for (const [x, y] of pts) {
      const at = (y * sl.w + x) * 4;
      const pixel = [sl.data[at], sl.data[at + 1], sl.data[at + 2]];
      slicePixels.push(pixel);
      for (let c = 0; c < 3; c += 1) means[c] += pixel[c];
    }
    const count = pts.length;
    for (let c = 0; c < 3; c += 1) means[c] /= count;
    const variances = [0, 0, 0];
    for (let c = 0; c < 3; c += 1) {
      let sum = 0;
      for (const pixel of slicePixels) {
        const delta = pixel[c] - means[c];
        sum += delta * delta;
      }
      variances[c] = sum;
    }
    if (variances.every(value => value < 1)) return null;
    const colorScore = (ox, oy) => {
      const sums = [0, 0, 0];
      for (let k = 0; k < count; k += 1) {
        const at = ((oy + pts[k][1]) * bg.w + ox + pts[k][0]) * 4;
        sums[0] += bg.data[at];
        sums[1] += bg.data[at + 1];
        sums[2] += bg.data[at + 2];
      }
      let total = 0;
      let channels = 0;
      for (let c = 0; c < 3; c += 1) {
        if (variances[c] < 1) continue;
        channels += 1;
        const mean = sums[c] / count;
        let cov = 0;
        let bgVar = 0;
        for (let k = 0; k < count; k += 1) {
          const at = ((oy + pts[k][1]) * bg.w + ox + pts[k][0]) * 4 + c;
          const delta = bg.data[at] - mean;
          cov += (slicePixels[k][c] - means[c]) * delta;
          bgVar += delta * delta;
        }
        total += cov / Math.sqrt(variances[c] * bgVar || 1);
      }
      return channels ? total / channels : 0;
    };

    const grid = [];
    for (let oy = 0; oy <= bg.h - sl.h; oy += 2) {
      const row = [];
      for (let ox = 0; ox <= bg.w - sl.w; ox += 2) row.push(colorScore(ox, oy));
      grid.push(row);
    }
    const candidates = [];
    for (let gy = 1; gy < grid.length - 1; gy += 1) {
      for (let gx = 1; gx < grid[0].length - 1; gx += 1) {
        const value = grid[gy][gx];
        if (value < 0.2) continue;
        let isMax = true;
        for (let dy = -1; dy <= 1 && isMax; dy += 1) {
          for (let dx = -1; dx <= 1; dx += 1) {
            if (dx === 0 && dy === 0) continue;
            if (grid[gy + dy][gx + dx] > value) {
              isMax = false;
              break;
            }
          }
        }
        if (isMax) candidates.push({ score: value, ox: gx * 2, oy: gy * 2 });
      }
    }
    if (!candidates.length) return null;
    candidates.sort((a, b) => b.score - a.score);
    const peaks = [];
    for (const candidate of candidates) {
      if (!peaks.some(peak => Math.hypot(peak.ox - candidate.ox, peak.oy - candidate.oy) < 14)) peaks.push(candidate);
      if (peaks.length >= 8) break;
    }
    for (const peak of peaks) {
      let best = { ...peak };
      for (let dy = -4; dy <= 4; dy += 1) {
        for (let dx = -4; dx <= 4; dx += 1) {
          const ox = peak.ox + dx;
          const oy = peak.oy + dy;
          if (ox < 0 || oy < 0 || ox > bg.w - sl.w || oy > bg.h - sl.h) continue;
          const score = colorScore(ox, oy);
          if (score > best.score) best = { score, ox, oy };
        }
      }
      peak.ox = best.ox;
      peak.oy = best.oy;
      peak.score = best.score;
    }
    peaks.sort((a, b) => b.score - a.score);
    const merged = [];
    for (const peak of peaks) {
      if (!merged.some(other => Math.hypot(other.ox - peak.ox, other.oy - peak.oy) < 10)) merged.push(peak);
    }

    const boundary = [];
    for (let y = 1; y < sl.h - 1; y += 1) {
      for (let x = 1; x < sl.w - 1; x += 1) {
        if (alphaAt(x, y) < 128) continue;
        if (alphaAt(x - 1, y) < 128 || alphaAt(x + 1, y) < 128 || alphaAt(x, y - 1) < 128 || alphaAt(x, y + 1) < 128) {
          boundary.push([x, y]);
        }
      }
    }
    let choose = merged[0];
    if (boundary.length >= 8) {
      const grayBg = new Float32Array(bg.w * bg.h);
      for (let i = 0, p = 0; i < grayBg.length; i += 1, p += 4) {
        grayBg[i] = 0.299 * bg.data[p] + 0.587 * bg.data[p + 1] + 0.114 * bg.data[p + 2];
      }
      const edges = new Float32Array(bg.w * bg.h);
      for (let y = 1; y < bg.h - 1; y += 1) {
        for (let x = 1; x < bg.w - 1; x += 1) {
          const i = y * bg.w + x;
          const gx = -grayBg[i - bg.w - 1] - 2 * grayBg[i - 1] - grayBg[i + bg.w - 1]
            + grayBg[i - bg.w + 1] + 2 * grayBg[i + 1] + grayBg[i + bg.w + 1];
          const gy = -grayBg[i - bg.w - 1] - 2 * grayBg[i - bg.w] - grayBg[i - bg.w + 1]
            + grayBg[i + bg.w - 1] + 2 * grayBg[i + bg.w] + grayBg[i + bg.w + 1];
          edges[i] = Math.hypot(gx, gy);
        }
      }
      const shapeScore = (ox, oy) => {
        let sum = 0;
        let hits = 0;
        for (const [x, y] of boundary) {
          const bx = ox + x;
          const by = oy + y;
          if (bx < 1 || by < 1 || bx >= bg.w - 1 || by >= bg.h - 1) continue;
          let peak = 0;
          for (let dy = -2; dy <= 2; dy += 1) {
            for (let dx = -2; dx <= 2; dx += 1) {
              const value = edges[(by + dy) * bg.w + bx + dx];
              if (value > peak) peak = value;
            }
          }
          sum += peak;
          hits += 1;
        }
        return hits ? sum / hits : 0;
      };
      for (const peak of merged) {
        let best = { score: -1 };
        for (let dy = -4; dy <= 4; dy += 1) {
          for (let dx = -4; dx <= 4; dx += 1) {
            const score = shapeScore(peak.ox + dx, peak.oy + dy);
            if (score > best.score) best = { score, ox: peak.ox + dx, oy: peak.oy + dy };
          }
        }
        peak.shape = best.score;
      }
      const maxShape = Math.max(...merged.map(peak => peak.shape || 0), 1);
      for (const peak of merged) {
        peak.combined = peak.score * (0.35 + 0.65 * (peak.shape || 0) / maxShape);
      }
      merged.sort((a, b) => b.combined - a.combined);
      choose = { ...merged[0] };
      let refined = { ...choose };
      for (let dy = -2; dy <= 2; dy += 1) {
        for (let dx = -2; dx <= 2; dx += 1) {
          const ox = choose.ox + dx;
          const oy = choose.oy + dy;
          if (ox < 0 || oy < 0 || ox > bg.w - sl.w || oy > bg.h - sl.h) continue;
          const score = colorScore(ox, oy) * (0.35 + 0.65 * shapeScore(ox, oy) / maxShape);
          if (score > (refined.combined || -1)) refined = { ...choose, ox, oy, combined: score };
        }
      }
      choose = refined;
    }
    return { ox: choose.ox, oy: choose.oy, score: choose.combined ?? choose.score };
  }

  function humanPath(distance) {
    const path = [];
    let x = 0;
    const knee = distance * rnd(0.55, 0.72);
    while (x < knee) {
      x = Math.min(knee, x + Math.max(1, (knee - x) * rnd(0.14, 0.26)));
      path.push({ x, dt: rnd(10, 20) });
    }
    while (x < distance - 0.5) {
      x = Math.min(distance, x + Math.max(0.5, (distance - x) * rnd(0.18, 0.32)) + rnd(-0.2, 0.2));
      path.push({ x, dt: rnd(14, 28) });
    }
    if (Math.random() < 0.8) {
      path.push({ x: distance + rnd(1.0, 2.8), dt: rnd(20, 36) });
      path.push({ x: distance - rnd(0.2, 0.8), dt: rnd(50, 110) });
      path.push({ x: distance, dt: rnd(16, 30) });
    }
    return path;
  }

  function fire(target, kind, x, y) {
    if (!target) return;
    const base = {
      bubbles: true, cancelable: true, composed: true, view: window,
      clientX: x, clientY: y, screenX: x, screenY: y,
    };
    if (typeof PointerEvent === 'function') {
      target.dispatchEvent(new PointerEvent(`pointer${kind}`, {
        ...base, pointerId: 1, pointerType: 'mouse', isPrimary: true,
        width: 1, height: 1, pressure: kind === 'up' ? 0 : 0.5,
        button: 0, buttons: kind === 'up' ? 0 : 1,
      }));
    }
    target.dispatchEvent(new MouseEvent(`mouse${kind}`, {
      ...base, button: 0, buttons: kind === 'up' ? 0 : 1, detail: 1,
    }));
  }

  async function drag(handle, distance, signal) {
    const rect = handle.getBoundingClientRect();
    const startX = rect.left + rect.width / 2;
    const startY = rect.top + rect.height / 2;
    fire(handle, 'down', startX, startY);
    await sleep(rnd(70, 140));
    for (const step of humanPath(distance)) {
      if (signal?.aborted) throw new CaptchaCancelledError();
      fire(handle, 'move', startX + step.x, startY + rnd(-0.7, 0.7));
      await sleep(step.dt);
    }
    if (signal?.aborted) throw new CaptchaCancelledError();
    const endY = startY + rnd(-0.4, 0.4);
    fire(handle, 'move', startX + distance, endY);
    await sleep(rnd(45, 90));
    if (signal?.aborted) throw new CaptchaCancelledError();
    fire(handle, 'up', startX + distance, endY);
  }

  function partsOf() {
    const bg = document.querySelector('.geetest_bg');
    const slice = document.querySelector('.geetest_slice');
    const sliceBg = document.querySelector('.geetest_slice_bg');
    const handle = document.querySelector('.geetest_btn');
    const track = document.querySelector('.geetest_track');
    if (!bg || !slice || !sliceBg || !handle || !track || !handle.isConnected) return null;
    const bgUrl = imageUrlOf(bg);
    const slUrl = imageUrlOf(sliceBg);
    if (!bgUrl || !slUrl) return null;
    const bgRect = bg.getBoundingClientRect();
    const sliceRect = slice.getBoundingClientRect();
    const handleRect = handle.getBoundingClientRect();
    const trackRect = track.getBoundingClientRect();
    if (bgRect.width <= 80 || sliceRect.width <= 20 || handleRect.width <= 20 || trackRect.width <= 40) return null;
    return { bg, slice, sliceBg, handle, track, bgUrl, slUrl, bgRect, sliceRect, handleRect, trackRect };
  }

  async function waitParts(flow, timeoutMs) {
    const deadline = performance.now() + timeoutMs;
    while (performance.now() < deadline) {
      if (!current(flow) || flow.signal?.aborted) return null;
      const parts = partsOf();
      if (parts) return parts;
      await sleep(100);
    }
    return null;
  }

  async function autoSolve(flow) {
    const maxSolves = 2;
    let attempts = 0;
    let lastDrag = null;
    while (current(flow) && !flow.submitting) {
      if (flow.signal?.aborted) return;
      if (attempts >= maxSolves) {
        await sleep(700);
        if (current(flow) && !flow.submitting) {
          settle(flow, null, new CaptchaError(t('安全验证未通过，请稍后重试')));
        }
        return;
      }
      const parts = await waitParts(flow, 5000);
      if (!current(flow)) return;
      if (!parts) {
        await sleep(150);
        continue;
      }
      const key = `${parts.bgUrl}|${parts.slUrl}`;
      if (lastDrag && lastDrag.key === key) {
        const currentLeft = parts.sliceRect.left - parts.bgRect.left;
        if (currentLeft >= lastDrag.targetLeft - 12) {
          await sleep(250);
          continue;
        }
      }
      const [bg, sl] = await Promise.all([loadImage(parts.bgUrl), loadImage(parts.slUrl)]);
      if (!current(flow)) return;
      if (!bg || !sl) {
        await sleep(250);
        continue;
      }
      const offset = findTargetOffset(bg, sl);
      if (!offset) {
        await sleep(250);
        continue;
      }
      const scale = parts.bgRect.width / bg.w;
      const targetLeft = offset.ox * scale;
      const currentLeft = parts.sliceRect.left - parts.bgRect.left;
      const max = Math.max(0, parts.trackRect.width - parts.handleRect.width);
      const distance = clamp(targetLeft - currentLeft, 0, max);
      if (!(distance > 1)) {
        await sleep(250);
        continue;
      }
      attempts += 1;
      lastDrag = { key, targetLeft };
      try {
        await drag(parts.handle, distance, flow.signal);
      } catch {
        return;
      }
      await sleep(1300);
    }
  }

  async function initialize(flow, config) {
    await loadSdk();
    requireCurrent(flow);
    onPhase(flow, 'preparing');
    await new Promise((resolve, reject) => {
      let done = false;
      const timer = window.setTimeout(() => finish(new CaptchaError(t('验证码组件初始化超时，请重试'))), INIT_TIMEOUT_MS);
      const finish = error => {
        if (done) return;
        done = true;
        flow.cancelInit = null;
        window.clearTimeout(timer);
        if (error) reject(error);
        else resolve();
      };
      flow.cancelInit = () => finish(new CaptchaCancelledError());
      const fail = value => {
        if (!current(flow) || flow.submitting) return;
        const error = errorOf(value);
        finish(error);
        settle(flow, null, error);
      };
      try {
        window.initGeetest4({
          captchaId: config.captchaId,
          product: 'bind',
          language: 'zho',
          https: true,
          apiServers: [API_SERVER],
        }, captcha => {
          if (!current(flow)) {
            destroy(captcha);
            finish(new CaptchaCancelledError());
            return;
          }
          flow.instance = captcha;
          if (typeof captcha.onError === 'function') captcha.onError(error => fail(error));
          if (typeof captcha.onFail === 'function') captcha.onFail(error => fail(error));
          if (typeof captcha.onClose === 'function') {
            captcha.onClose(() => {
              if (current(flow) && !flow.submitting) fail(new CaptchaCancelledError());
            });
          }
          if (typeof captcha.onSuccess === 'function') {
            captcha.onSuccess(() => {
              if (!current(flow) || flow.submitting) return;
              let raw;
              try { raw = captcha.getValidate(); } catch { raw = null; }
              const genRaw = raw?.gen_time;
              const genTime = typeof genRaw === 'number' ? String(genRaw) : typeof genRaw === 'string' ? genRaw.trim() : '';
              const fields = {
                lot_number: typeof raw?.lot_number === 'string' ? raw.lot_number.trim() : '',
                captcha_output: typeof raw?.captcha_output === 'string' ? raw.captcha_output.trim() : '',
                pass_token: typeof raw?.pass_token === 'string' ? raw.pass_token.trim() : '',
                gen_time: genTime,
              };
              const keys = ['lot_number', 'captcha_output', 'pass_token', 'gen_time'];
              if (keys.some(key => !fields[key] || fields[key].length > 8192 || /[\r\n\0]/.test(fields[key]))) {
                fail(new CaptchaError(t('验证码组件返回的验证结果无效')));
                return;
              }
              const param = JSON.stringify(fields);
              if (param.length > 16384) {
                fail(new CaptchaError(t('验证码组件返回的验证结果无效')));
                return;
              }
              flow.submitting = true;
              onPhase(flow, 'submitting');
              Promise.resolve().then(() => flow.request(param)).then(result => {
                if (current(flow)) settle(flow, result);
              }, error => {
                if (current(flow)) settle(flow, null, errorOf(error));
              });
            });
          }
          if (typeof captcha.onReady === 'function') {
            captcha.onReady(() => {
              if (!current(flow) || flow.readyHandled) return;
              flow.readyHandled = true;
              try {
                captcha.showCaptcha();
              } catch (error) {
                fail(error);
                return;
              }
              armTimeout(flow, VERIFY_TIMEOUT_MS, t('验证码校验超时，请重试'));
              onPhase(flow, 'verifying');
              finish();
              if (flow.silent) void autoSolve(flow);
            });
          }
        });
      } catch (error) {
        fail(error);
      }
    });
    requireCurrent(flow);
  }

  function solve(config, request, signal, options = {}) {
    if (signal?.aborted) return Promise.reject(new CaptchaCancelledError());
    if (active) return Promise.reject(new CaptchaError(t('已有验证码流程正在进行，请先完成或取消')));
    if (!config || typeof config.captchaId !== 'string' || !CAPTCHA_ID_RE.test(config.captchaId) || typeof request !== 'function') {
      return Promise.reject(new CaptchaError(t('风控验证配置不完整，请稍后重试')));
    }
    const silent = options.silent === true;
    setSilentStyle(silent);
    return new Promise((resolve, reject) => {
      const flow = {
        captchaId: config.captchaId,
        silent,
        request,
        signal,
        resolve,
        reject,
        timer: 0,
        instance: null,
        settled: false,
        submitting: false,
        readyHandled: false,
        cancelInit: null,
        onPhase: options.onPhase,
        onAbort: null,
      };
      flow.onAbort = () => {
        if (!flow.submitting) settle(flow, null, new CaptchaCancelledError());
      };
      active = flow;
      signal?.addEventListener('abort', flow.onAbort, { once: true });
      armTimeout(flow, SCRIPT_TIMEOUT_MS + INIT_TIMEOUT_MS, t('验证码组件初始化超时，请重试'));
      void initialize(flow, config).catch(error => {
        settle(flow, null, errorOf(error));
      });
    });
  }

  const requestToken = (config, signal, options = {}) =>
    solve(config, async param => ({ param }), signal, { ...options, silent: options.silent === true });

  const solveSilently = (config, signal, options = {}) =>
    solve(config, async param => ({ param }), signal, { ...options, silent: true });

  function cancel() {
    return active && !active.submitting ? settle(active, null, new CaptchaCancelledError()) : false;
  }

  window.addEventListener('pagehide', () => {
    if (active) settle(active, null, new CaptchaCancelledError());
  });

  window.wbGeetest4Captcha = {
    solve,
    solveSilently,
    requestToken,
    cancel,
    isBusy: () => active !== null,
    CaptchaError,
    CaptchaCancelledError,
  };
})();
