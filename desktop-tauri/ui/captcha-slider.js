/* 阿里云滑块：静默求解器（离屏摆放 + 合成指针事件 + 人工轨迹）。
 *
 * ── 它解决的问题 ─────────────────────────────────────────────
 * 自动签到走到领取人机验证时，SDK 在「无痕校验被退回」后会弹一个滑块等人拖。
 * 本模块接管这一步：把弹窗挪到屏幕外（用户看不见），用与真人同形的轨迹把滑块
 * 拖到位，再让 SDK 自己走 onSuccess → getValidate()。
 *
 * ── 为什么不直接伪造令牌 ─────────────────────────────────────
 * `captchaVerifyParam` / v4 的四元组是 SDK 与 capserver 往返签发的，前端造不出来。
 * 唯一能拿到真令牌的办法就是「真的让 SDK 跑完一次验证」——本模块只改「谁来拖」。
 *
 * ── 边界 ───────────────────────────────────────────────────
 * · 合成事件的 `isTrusted` 为 false。阿里云 v2/v3 的滑块多数版本不校验它，但
 *   新版可能校验；被拒的表现是「拖到位后仍不通过」。这时只能走真实输入
 *   （WebView2 CDP / 系统级 SendInput），不在本模块范围内。
 * · 同账号高频拖动会让风控升级成更强的验证，不要重试风暴：一次失败就交回调用方。
 */
(() => {
  const clamp = (value, min, max) => Math.min(max, Math.max(min, value));
  const rnd = (min, max) => min + Math.random() * (max - min);
  const sleep = ms => new Promise(resolve => window.setTimeout(resolve, Math.max(0, ms)));

  // ── 1. 人工轨迹 ──────────────────────────────────────────────
  // 三段：加速（步长随剩余量收缩）→ 减速逼近 → 过冲回弹。每步带独立延时抖动，
  // 直线匀速是机器特征最明显的一种，这里刻意避开。
  function humanPath(distance) {
    const path = [];
    let x = 0;
    const knee = distance * rnd(0.58, 0.72);
    while (x < knee) {
      x = Math.min(knee, x + Math.max(1, (knee - x) * rnd(0.16, 0.28)));
      path.push({ x, dt: rnd(9, 17) });
    }
    while (x < distance - 0.6) {
      x = Math.min(distance, x + Math.max(0.6, (distance - x) * rnd(0.22, 0.38)) + rnd(-0.25, 0.25));
      path.push({ x, dt: rnd(12, 26) });
    }
    if (Math.random() < 0.75) {
      path.push({ x: distance + rnd(1.2, 3.6), dt: rnd(18, 34) });
      path.push({ x: distance - rnd(0.2, 1.1), dt: rnd(45, 110) });
      path.push({ x: distance, dt: rnd(16, 30) });
    }
    return path;
  }

  // ── 2. 像素分析 ──────────────────────────────────────────────
  function pixels(el) {
    if (!el) return null;
    const width = Math.max(1, Math.round(el.width || el.naturalWidth || el.clientWidth || 0));
    const height = Math.max(1, Math.round(el.height || el.naturalHeight || el.clientHeight || 0));
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext('2d', { willReadFrequently: true });
    if (!context) return null;
    try { context.drawImage(el, 0, 0, width, height); } catch { return null; }
    try { return context.getImageData(0, 0, width, height); } catch { return null; }
  }

  /** Sobel 梯度幅值：滑块的缺口在灰度上是「一小段强边缘」，比直接比色稳。 */
  function edges(image) {
    const { width, height, data } = image;
    const gray = new Float32Array(width * height);
    for (let index = 0; index < gray.length; index += 1) {
      const at = index * 4;
      gray[index] = 0.299 * data[at] + 0.587 * data[at + 1] + 0.114 * data[at + 2];
    }
    const out = new Float32Array(width * height);
    for (let y = 1; y < height - 1; y += 1) {
      for (let x = 1; x < width - 1; x += 1) {
        const at = y * width + x;
        const gx = -gray[at - width - 1] - 2 * gray[at - 1] - gray[at + width - 1]
          + gray[at - width + 1] + 2 * gray[at + 1] + gray[at + width + 1];
        const gy = -gray[at - width - 1] - 2 * gray[at - width] - gray[at - width + 1]
          + gray[at + width - 1] + 2 * gray[at + width] + gray[at + width + 1];
        out[at] = Math.hypot(gx, gy);
      }
    }
    return { width, height, value: out };
  }

  /** 有独立的拼图块时：用归一化互相关找它在背景里的位置（最准）。 */
  function matchPiece(background, piece) {
    const bg = edges(background);
    const pc = edges(piece);
    const maxX = bg.width - pc.width;
    const minX = 4;
    if (maxX <= minX) return { distance: -1, score: 0 };
    let best = { distance: -1, score: 0 };
    for (let dx = minX; dx <= maxX; dx += 1) {
      let sum = 0;
      let bgs = 0;
      let pcs = 0;
      for (let y = 0; y < pc.height; y += 2) {
        const row = y * pc.width;
        const bgRow = y * bg.width + dx;
        for (let x = 0; x < pc.width; x += 2) {
          const p = pc.value[row + x];
          if (p < 40) continue;
          const b = bg.value[bgRow + x];
          sum += p * b;
          bgs += b * b;
          pcs += p * p;
        }
      }
      const score = sum / (Math.sqrt(bgs * pcs) || 1);
      if (score > best.score) best = { distance: dx, score };
    }
    return best;
  }

  /** 拿不到独立拼图块时：找背景上边缘能量最集中的那一列（缺口左边沿）。 */
  function gapColumn(background) {
    const bg = edges(background);
    const scores = new Float32Array(bg.width);
    for (let y = 1; y < bg.height - 1; y += 1) {
      for (let x = 1; x < bg.width - 1; x += 1) {
        const value = bg.value[y * bg.width + x];
        if (value > 40) scores[x] += value;
      }
    }
    let bestX = -1;
    let best = 0;
    // 起点那一小段通常是拼图块自己的左沿，跳过；末尾留出块宽。
    for (let x = 12; x < bg.width - 40; x += 1) {
      if (scores[x] > best) { best = scores[x]; bestX = x; }
    }
    return bestX;
  }

  function offsetOf(background, piece, pieceLeft) {
    if (!background) return -1;
    if (piece) {
      const matched = matchPiece(background, piece);
      if (matched.distance > 0 && matched.score > 0.3) {
        // 缺口位置 = 背景里的匹配点；滑块位移 = 缺口 - 拼图块当前左沿。
        return matched.distance - (pieceLeft || 0);
      }
    }
    const column = gapColumn(background);
    return column > 0 ? column - (pieceLeft || 0) : -1;
  }

  // ── 3. 事件派发 ──────────────────────────────────────────────
  // 同时发 Pointer / Mouse 两套：不同版本的 SDK 分别监听其中一套，多发热成本为零，
  // 少发一套就会出现「坐标都算对了但组件毫无反应」。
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
    for (const step of humanPath(distance)) {
      if (signal?.aborted) throw new DOMException('已取消', 'AbortError');
      const x = startX + step.x;
      const y = startY + rnd(-0.6, 0.6);
      // 移动事件两处都发：SDK 可能挂在滑块上，也可能挂在 document/window 上。
      fire(handle, 'move', x, y);
      fire(document, 'move', x, y);
      await sleep(step.dt);
    }
    if (signal?.aborted) throw new DOMException('已取消', 'AbortError');
    fire(handle, 'up', startX + distance, startY);
    fire(document, 'up', startX + distance, startY);
  }

  // ── 4. 部件定位（按结构找，不依赖易变的类名）─────────────────
  function partsOf(popup) {
    const nodes = [...popup.querySelectorAll('canvas, img')]
      .map(node => ({ node, rect: node.getBoundingClientRect() }))
      .filter(item => item.rect.width > 40 && item.rect.height > 20);
    if (!nodes.length) return null;
    const background = nodes.sort((a, b) => b.rect.width - a.rect.width)[0];
    if (!background || !pixels(background.node)) return null;
    const piece = nodes.find(item => item !== background
      && item.rect.width < background.rect.width * 0.5
      && item.rect.width > 20
      && item.rect.top < background.rect.top + background.rect.height * 0.6);
    // 滑块把手：宽 24~80、高 24~56，落在弹窗下半部分的可点元素。
    let handle = null;
    let best = 0;
    for (const node of popup.querySelectorAll('div, span, button, [role="button"]')) {
      const rect = node.getBoundingClientRect();
      if (rect.width < 24 || rect.width > 80 || rect.height < 24 || rect.height > 56) continue;
      if (rect.top < background.rect.top + background.rect.height * 0.5) continue;
      const style = window.getComputedStyle(node);
      let score = 0;
      if (style.cursor === 'pointer' || style.cursor === 'grab' || style.cursor === 'ew-resize') score += 3;
      if (style.position === 'absolute') score += 2;
      if (style.backgroundImage !== 'none' || style.backgroundColor !== 'rgba(0, 0, 0, 0)') score += 1;
      if (node.getAttribute('role') === 'button') score += 2;
      if (score > best) { best = score; handle = node; }
    }
    if (!handle) return null;
    return {
      background: pixels(background.node),
      piece: piece ? pixels(piece.node) : null,
      pieceLeft: piece ? piece.rect.left - background.rect.left : 0,
      handle,
    };
  }

  /** 把弹窗整体挪到屏幕外：仍在渲染（能截图、能算坐标），但用户看不到。 */
  function offscreen(node) {
    if (!node || !node.style) return;
    const set = (name, value) => node.style.setProperty(name, value, 'important');
    set('position', 'fixed');
    set('left', '-30000px');
    set('top', '0px');
    set('opacity', '0');
    set('pointer-events', 'none');
    set('z-index', '-1');
  }

  async function waitParts(popup, timeoutMs, signal) {
    const deadline = performance.now() + timeoutMs;
    while (performance.now() < deadline) {
      if (signal?.aborted) return null;
      const parts = partsOf(popup);
      if (parts && parts.background) return parts;
      await sleep(120);
    }
    return null;
  }

  /**
   * 求解当前已经弹出的滑块。返回 true 表示拖动动作已发完（是否通过由 SDK 判定，
   * 结果经 `captchaVerifyCallback` / `onSuccess` 回流给调用方）。
   */
  async function solveShown(options = {}) {
    const { signal, waitMs = 4000, tolerance = 4 } = options;
    const deadline = performance.now() + waitMs;
    let popup = null;
    while (performance.now() < deadline) {
      if (signal?.aborted) return false;
      popup = document.getElementById('aliyunCaptcha-window-popup');
      if (popup) break;
      await sleep(100);
    }
    if (!popup) return false;   // 无痕直接过了，压根没弹滑块
    offscreen(popup);
    const parts = await waitParts(popup, 5000, signal);
    if (!parts) return false;
    const distance = offsetOf(parts.background, parts.piece, parts.pieceLeft);
    if (!(distance > tolerance) || !Number.isFinite(distance)) return false;
    await drag(parts.handle, distance, signal);
    return true;
  }

  window.wbCaptchaSlider = { solveShown, offscreen, humanPath, offsetOf, partsOf };
})();
