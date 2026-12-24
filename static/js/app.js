/* UniGo client script: theme, menus, modals, toasts, copy buttons, charts,
   link builder interactivity and progressive enhancements for HTMX. */
(function () {
  'use strict';

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));

  // ───────────────────────────── theme ─────────────────────────────

  function currentTheme() {
    try { return localStorage.getItem('unigo-theme') || 'system'; } catch (e) { return 'system'; }
  }
  function applyTheme(mode) {
    const dark = mode === 'dark' || (mode === 'system' && window.matchMedia('(prefers-color-scheme: dark)').matches);
    document.documentElement.classList.toggle('dark', dark);
    try { localStorage.setItem('unigo-theme', mode); } catch (e) {}
  }
  function cycleTheme() {
    const cur = currentTheme();
    const isDark = document.documentElement.classList.contains('dark');
    applyTheme(isDark ? 'light' : 'dark');
    void cur;
  }
  document.addEventListener('click', (e) => {
    const setBtn = e.target.closest('[data-theme-set]');
    if (setBtn) {
      applyTheme(setBtn.getAttribute('data-theme-set'));
      closeAllMenus();
      return;
    }
    const toggle = e.target.closest('[data-theme-toggle]');
    if (toggle) {
      cycleTheme();
    }
  });
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
    if (currentTheme() === 'system') applyTheme('system');
  });

  // ───────────────────────────── toasts ─────────────────────────────

  const TOAST_ICONS = {
    success: '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21.801 10A10 10 0 1 1 17 3.335"/><path d="m9 11 3 3L22 4"/></svg>',
    error: '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="m15 9-6 6"/><path d="m9 9 6 6"/></svg>',
    info: '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></svg>',
  };
  window.unigoToast = function (message, kind = 'success') {
    const root = document.getElementById('toasts');
    if (!root) return;
    const el = document.createElement('div');
    el.className = 'toast ' + kind;
    el.setAttribute('role', 'status');
    el.innerHTML = (TOAST_ICONS[kind] || TOAST_ICONS.info) + '<div class="toast-msg"></div>';
    el.querySelector('.toast-msg').textContent = message;
    root.appendChild(el);
    setTimeout(() => {
      el.classList.add('leaving');
      setTimeout(() => el.remove(), 220);
    }, 4200);
  };

  // ───────────────────────────── dropdown menus ─────────────────────────────

  // ����������������������������� custom selects (ReUI-style) �����������������������������

  function closeAllSelects(except) {
    $$('.cselect.open').forEach((wrap) => {
      if (wrap === except) return;
      wrap.classList.remove('open', 'up');
      const trigger = wrap.querySelector('[data-cselect-trigger]');
      if (trigger) trigger.setAttribute('aria-expanded', 'false');
    });
  }

  function makeSelectOption(sel, opt, index) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'cselect-option' + (sel.selectedIndex === index ? ' selected' : '');
    btn.setAttribute('role', 'option');
    btn.setAttribute('aria-selected', sel.selectedIndex === index ? 'true' : 'false');
    btn.setAttribute('data-index', String(index));
    if (opt.disabled) btn.disabled = true;
    const text = document.createElement('span');
    text.className = 'cselect-option-text';
    text.textContent = opt.textContent.trim();
    const check = document.createElement('span');
    check.className = 'cselect-check';
    check.innerHTML = '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>';
    btn.append(text, check);
    return btn;
  }

  function initCustomSelects(root) {
    const scope = root && root.querySelectorAll ? root : document;
    $$('select:not([data-cselect-ready])', scope).forEach((sel) => {
      if (sel.multiple || sel.size > 1 || sel.hasAttribute('data-native-select') || sel.closest('.cselect')) return;
      const parent = sel.parentNode;
      if (!parent) return;
      sel.dataset.cselectReady = '1';

      const wrap = document.createElement('div');
      wrap.className = 'cselect' + (sel.classList.contains('sm') ? ' sm' : '');
      if (sel.style.width) {
        wrap.style.width = sel.style.width;
        if (sel.style.width === 'auto') wrap.classList.add('cselect-auto');
      }
      parent.insertBefore(wrap, sel);
      wrap.appendChild(sel);
      sel.classList.add('cselect-native');
      sel.setAttribute('tabindex', '-1');

      const trigger = document.createElement('button');
      trigger.type = 'button';
      trigger.className = 'cselect-trigger';
      trigger.setAttribute('data-cselect-trigger', '');
      trigger.setAttribute('aria-haspopup', 'listbox');
      trigger.setAttribute('aria-expanded', 'false');
      const label = document.createElement('span');
      label.className = 'cselect-label';
      const chev = document.createElement('span');
      chev.className = 'cselect-chevron';
      chev.innerHTML = '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>';
      trigger.append(label, chev);

      const menu = document.createElement('div');
      menu.className = 'cselect-menu';
      menu.setAttribute('role', 'listbox');
      wrap.append(trigger, menu);

      const syncLabel = () => {
        const opt = sel.options[sel.selectedIndex];
        const txt = opt ? opt.textContent.trim() : '';
        label.textContent = txt;
        trigger.title = txt;
        trigger.disabled = sel.disabled;
        let aria = sel.getAttribute('aria-label') || '';
        if (!aria && sel.id) {
          try {
            const lbl = document.querySelector(`label[for="${sel.id.replace(/"/g, '\\"')}"]`);
            if (lbl) aria = lbl.textContent.trim();
          } catch (err) {}
        }
        if (aria) trigger.setAttribute('aria-label', aria);
      };

      let activeIndex = -1;
      const updateActive = (idx, scroll) => {
        activeIndex = idx;
        $$('.cselect-option', menu).forEach((btn, i) => {
          btn.classList.toggle('active', i === idx);
          if (i === idx && scroll) btn.scrollIntoView({ block: 'nearest' });
        });
      };
      const choose = (index) => {
        if (index < 0 || index >= sel.options.length) return;
        const opt = sel.options[index];
        if (!opt || opt.disabled) return;
        const changed = sel.selectedIndex !== index;
        sel.selectedIndex = index;
        syncLabel();
        setOpen(false);
        if (changed) {
          sel.dispatchEvent(new Event('input', { bubbles: true }));
          sel.dispatchEvent(new Event('change', { bubbles: true }));
        }
        trigger.focus({ preventScroll: true });
      };
      const buildOptions = () => {
        menu.innerHTML = '';
        Array.from(sel.options).forEach((opt, i) => {
          menu.appendChild(makeSelectOption(sel, opt, i));
        });
      };
      const setOpen = (open) => {
        if (open) {
          closeAllMenus();
          closeAllSelects(wrap);
          buildOptions();
          syncLabel();
          wrap.classList.add('open');
          wrap.classList.remove('up');
          menu.style.left = '';
          menu.style.right = '';
          trigger.setAttribute('aria-expanded', 'true');
          const rect = trigger.getBoundingClientRect();
          const menuRect = menu.getBoundingClientRect();
          if (rect.bottom + 8 + menuRect.height > window.innerHeight && rect.top - 8 - menuRect.height > 0) {
            wrap.classList.add('up');
          }
          if (rect.left + menuRect.width > window.innerWidth - 10) {
            menu.style.left = 'auto';
            menu.style.right = '0';
          }
          const selected = sel.selectedIndex >= 0 ? sel.selectedIndex : 0;
          updateActive(selected, true);
        } else {
          wrap.classList.remove('open', 'up');
          trigger.setAttribute('aria-expanded', 'false');
          trigger.querySelector('.cselect-chevron').style.transform = '';
          activeIndex = -1;
        }
      };
      const toggle = () => {
        if (sel.disabled) return;
        setOpen(!wrap.classList.contains('open'));
      };

      trigger.addEventListener('click', (e) => {
        e.preventDefault();
        toggle();
      });
      trigger.addEventListener('keydown', (e) => {
        if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
          e.preventDefault();
          if (!wrap.classList.contains('open')) { setOpen(true); return; }
          const opts = $$('.cselect-option:not(:disabled)', menu);
          if (!opts.length) return;
          let pos = $$('.cselect-option', menu).findIndex((o) => o.classList.contains('active'));
          if (pos < 0) pos = $$('.cselect-option', menu).findIndex((o) => o.classList.contains('selected'));
          if (pos < 0) pos = e.key === 'ArrowDown' ? -1 : opts.length;
          pos = e.key === 'ArrowDown' ? Math.min(opts.length - 1, pos + 1) : Math.max(0, pos - 1);
          const target = opts[pos];
          if (target) {
            const all = $$('.cselect-option', menu);
            updateActive(all.indexOf(target), true);
          }
        } else if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          if (!wrap.classList.contains('open')) {
            setOpen(true);
          } else {
            const active = menu.querySelector('.cselect-option.active');
            if (active) choose(Number(active.getAttribute('data-index')));
          }
        } else if (e.key === 'Escape' && wrap.classList.contains('open')) {
          e.preventDefault();
          setOpen(false);
          trigger.focus();
        } else if (e.key === 'Tab' && wrap.classList.contains('open')) {
          setOpen(false);
        } else if (e.key === 'Home' && wrap.classList.contains('open')) {
          e.preventDefault(); updateActive(0, true);
        } else if (e.key === 'End' && wrap.classList.contains('open')) {
          e.preventDefault();
          const all = $$('.cselect-option', menu);
          if (all.length) updateActive(all.length - 1, true);
        }
      });
      menu.addEventListener('click', (e) => {
        const opt = e.target.closest('.cselect-option');
        if (!opt || opt.disabled) return;
        e.preventDefault();
        choose(Number(opt.getAttribute('data-index')));
      });
      // Let clicking the original <label for="..."> open the custom trigger.
      if (sel.id) {
        try {
          const lbl = document.querySelector(`label[for="${sel.id.replace(/"/g, '\\"')}"]`);
          if (lbl) lbl.addEventListener('click', (e) => {
            if (e.target.closest('input, select, button, a')) return;
            e.preventDefault();
            trigger.focus();
            toggle();
          });
        } catch (err) {}
      }
      sel.addEventListener('change', syncLabel);
      syncLabel();
    });
  }

  function closeAllMenus(except) {
    $$('.menu.open').forEach((m) => {
      if (m !== except) m.classList.remove('open');
    });
  }
  document.addEventListener('click', (e) => {
    const toggle = e.target.closest('[data-menu-toggle]');
    if (toggle) {
      e.preventDefault();
      e.stopPropagation();
      closeAllSelects();
      const dd = toggle.closest('.dropdown');
      const menu = dd ? dd.querySelector('.menu') : null;
      if (!menu) return;
      const wasOpen = menu.classList.contains('open');
      closeAllMenus();
      if (!wasOpen) menu.classList.add('open');
      return;
    }
    const inMenu = e.target.closest('.menu');
    if (inMenu) {
      if (e.target.closest('[data-menu-close]') || e.target.closest('a')) closeAllMenus();
      return;
    }
    if (!e.target.closest('.dropdown')) closeAllMenus();
    if (!e.target.closest('.cselect')) closeAllSelects();
  });

  // ───────────────────────────── sidebar (mobile) ─────────────────────────────

  function closeSidebar() {
    const sb = document.getElementById('sidebar');
    const ov = document.getElementById('sidebar-overlay');
    if (sb) sb.classList.remove('open');
    if (ov) ov.classList.remove('show');
  }
  document.addEventListener('click', (e) => {
    if (e.target.closest('[data-sidebar-open]')) {
      const sb = document.getElementById('sidebar');
      const ov = document.getElementById('sidebar-overlay');
      if (sb) sb.classList.add('open');
      if (ov) ov.classList.add('show');
    }
    if (e.target.closest('[data-sidebar-close]')) closeSidebar();
    if (e.target.classList && e.target.classList.contains('sidebar-overlay')) closeSidebar();
    if (e.target.closest('.nav-item')) closeSidebar();
  });

  // ───────────────────────────── modals ─────────────────────────────

  function closeModal() {
    const root = document.getElementById('modal-root');
    if (root) root.innerHTML = '';
    document.body.classList.remove('modal-open');
    document.body.style.overflow = '';
  }
  function syncModalState() {
    const root = document.getElementById('modal-root');
    const open = !!(root && root.children.length > 0);
    document.body.style.overflow = open ? 'hidden' : '';
    if (open) {
      const first = root.querySelector('[autofocus]') || root.querySelector('input:not([type="hidden"]):not([type="checkbox"]):not([type="radio"]), .cselect-trigger, textarea');
      if (first) setTimeout(() => first.focus({ preventScroll: true }), 60);
    }
  }
  document.addEventListener('click', (e) => {
    if (e.target.closest('[data-modal-close]')) {
      e.preventDefault();
      closeModal();
      return;
    }
    if (e.target.classList && e.target.classList.contains('modal-backdrop')) closeModal();
  });

  // ───────────────────────────── copy to clipboard ─────────────────────────────

  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      return navigator.clipboard.writeText(text);
    }
    return new Promise((resolve, reject) => {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      try { document.execCommand('copy'); resolve(); } catch (err) { reject(err); }
      ta.remove();
    });
  }
  document.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-copy]');
    if (btn) {
      e.preventDefault();
      const targetSel = btn.getAttribute('data-copy-target');
      let text = btn.getAttribute('data-copy');
      if (targetSel) {
        const t = $(targetSel);
        if (t) text = t.value !== undefined ? t.value : t.textContent.trim();
      }
      if (!text) return;
      copyText(text).then(() => {
        window.unigoToast(btn.getAttribute('data-copy-msg') || 'Copied to clipboard', 'success');
        if (!btn.hasAttribute('data-copy-quiet')) {
          const original = btn.innerHTML;
          btn.classList.add('copied');
          btn.innerHTML = '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>';
          setTimeout(() => { btn.innerHTML = original; btn.classList.remove('copied'); }, 1400);
        }
      }).catch(() => window.unigoToast('Could not copy — please copy manually.', 'error'));
      return;
    }
    const pwBtn = e.target.closest('[data-pw-toggle]');
    if (pwBtn) {
      const wrap = pwBtn.closest('.pw-wrap') || pwBtn.parentElement;
      const input = wrap ? wrap.querySelector('input') : null;
      if (!input) return;
      const show = input.type === 'password';
      input.type = show ? 'text' : 'password';
      pwBtn.innerHTML = show
        ? '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49"/><path d="M14.084 14.158a3 3 0 0 1-4.242-4.242"/><path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143"/><path d="m2 2 20 20"/></svg>'
        : '<svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/></svg>';
    }
  });

  // ───────────────────────────── charts ─────────────────────────────

  function niceMax(v) {
    if (v <= 4) return 4;
    const exp = Math.floor(Math.log10(v));
    const f = v / Math.pow(10, exp);
    let nf;
    if (f <= 1) nf = 1; else if (f <= 2) nf = 2; else if (f <= 5) nf = 5; else nf = 10;
    return nf * Math.pow(10, exp);
  }
  function fmtCompact(n) {
    if (n >= 1000000) return (n / 1000000).toFixed(1).replace(/\.0$/, '') + 'M';
    if (n >= 1000) return (n / 1000).toFixed(1).replace(/\.0$/, '') + 'K';
    return String(n);
  }
  function smoothPath(pts) {
    if (!pts.length) return '';
    if (pts.length === 1) return `M${pts[0][0]},${pts[0][1]}`;
    let d = `M${pts[0][0]},${pts[0][1]}`;
    for (let i = 0; i < pts.length - 1; i++) {
      const p0 = pts[i - 1] || pts[i];
      const p1 = pts[i];
      const p2 = pts[i + 1];
      const p3 = pts[i + 2] || p2;
      const t = 0.17;
      const c1x = p1[0] + (p2[0] - p0[0]) * t;
      const c1y = p1[1] + (p2[1] - p0[1]) * t;
      const c2x = p2[0] - (p3[0] - p1[0]) * t;
      const c2y = p2[1] - (p3[1] - p1[1]) * t;
      d += ` C${c1x.toFixed(2)},${c1y.toFixed(2)} ${c2x.toFixed(2)},${c2y.toFixed(2)} ${p2[0].toFixed(2)},${p2[1].toFixed(2)}`;
    }
    return d;
  }
  function renderChart(el) {
    const raw = el.getAttribute('data-chart') || '[]';
    let points = [];
    try { points = JSON.parse(raw); } catch (e) { points = []; }
    const W = Math.max(280, el.clientWidth || 600);
    const H = Math.max(180, el.clientHeight || 260);
    el.innerHTML = '';
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
    svg.setAttribute('width', W); svg.setAttribute('height', H);
    svg.style.width = '100%'; svg.style.height = '100%';

    const padL = 42, padR = 16, padT = 14, padB = 28;
    const innerW = Math.max(10, W - padL - padR);
    const innerH = Math.max(10, H - padT - padB);
    const values = points.map((p) => Number(p.value) || 0);
    const total = values.reduce((a, b) => a + b, 0);
    const maxVal = Math.max(1, ...values);
    const yMax = niceMax(maxVal);
    const n = points.length;
    const xFor = (i) => padL + (n <= 1 ? innerW / 2 : (i / (n - 1)) * innerW);
    const yFor = (v) => padT + innerH - (Math.max(0, v) / yMax) * innerH;

    const css = getComputedStyle(el);
    const lineColor = css.getPropertyValue('--chart-line').trim() || '#171717';
    const fillTop = css.getPropertyValue('--chart-fill-top').trim() || 'rgba(0,0,0,.1)';
    const fillBottom = css.getPropertyValue('--chart-fill-bottom').trim() || 'rgba(0,0,0,0)';
    const gridColor = css.getPropertyValue('--border-subtle').trim() || '#e5e5e5';
    const labelColor = css.getPropertyValue('--content-muted').trim() || '#a3a3a3';

    // defs gradient
    const defs = document.createElementNS(ns, 'defs');
    const gid = 'cg' + Math.random().toString(36).slice(2, 8);
    const grad = document.createElementNS(ns, 'linearGradient');
    grad.setAttribute('id', gid); grad.setAttribute('x1', '0'); grad.setAttribute('y1', '0'); grad.setAttribute('x2', '0'); grad.setAttribute('y2', '1');
    const stop1 = document.createElementNS(ns, 'stop'); stop1.setAttribute('offset', '0%'); stop1.setAttribute('stop-color', fillTop);
    const stop2 = document.createElementNS(ns, 'stop'); stop2.setAttribute('offset', '100%'); stop2.setAttribute('stop-color', fillBottom);
    grad.appendChild(stop1); grad.appendChild(stop2); defs.appendChild(grad); svg.appendChild(defs);

    // grid + y labels (4 steps)
    if (total === 0) {
      // simple baseline at 0
    }
    const ySteps = 4;
    for (let s = 0; s <= ySteps; s++) {
      const val = (yMax / ySteps) * s;
      const yy = yFor(val);
      const line = document.createElementNS(ns, 'line');
      line.setAttribute('x1', padL); line.setAttribute('x2', W - padR);
      line.setAttribute('y1', yy); line.setAttribute('y2', yy);
      line.setAttribute('stroke', gridColor);
      line.setAttribute('stroke-dasharray', s === 0 ? '0' : '3 4');
      line.setAttribute('stroke-width', '1');
      line.setAttribute('opacity', s === 0 ? '0.9' : '0.65');
      svg.appendChild(line);
      const lab = document.createElementNS(ns, 'text');
      lab.setAttribute('x', padL - 8); lab.setAttribute('y', yy + 3.5); lab.setAttribute('text-anchor', 'end');
      lab.setAttribute('font-size', '10.5'); lab.setAttribute('fill', labelColor);
      lab.textContent = total === 0 ? '' : fmtCompact(Math.round(val));
      svg.appendChild(lab);
    }

    // x labels
    const maxLabels = W < 480 ? 4 : 6;
    const step = Math.max(1, Math.ceil(n / maxLabels));
    if (n > 0) {
      for (let i = 0; i < n; i += step) {
        if (i > n - 1) break;
        const lab = document.createElementNS(ns, 'text');
        lab.setAttribute('x', xFor(i)); lab.setAttribute('y', H - 8);
        lab.setAttribute('text-anchor', n <= 1 ? 'middle' : (i === 0 ? 'start' : (i + step > n - 1 ? 'end' : 'middle')));
        lab.setAttribute('font-size', '10.5'); lab.setAttribute('fill', labelColor);
        lab.textContent = (points[i] && points[i].label) || '';
        svg.appendChild(lab);
      }
      // ensure last label
      const lastI = n - 1;
      const lastX = xFor(lastI);
      const already = Array.from(svg.querySelectorAll('text')).some((t) => Math.abs(parseFloat(t.getAttribute('x')) - lastX) < 2 && t.getAttribute('y') === String(H - 8));
      if (!already && lastI > 0) {
        const lab = document.createElementNS(ns, 'text');
        lab.setAttribute('x', lastX); lab.setAttribute('y', H - 8); lab.setAttribute('text-anchor', 'end');
        lab.setAttribute('font-size', '10.5'); lab.setAttribute('fill', labelColor);
        lab.textContent = (points[lastI] && points[lastI].label) || '';
        svg.appendChild(lab);
      }
    }

    const pts = values.map((v, i) => [xFor(i), yFor(v)]);
    if (n > 0) {
      const lineD = smoothPath(pts);
      const areaD = `${lineD} L${pts[pts.length - 1][0].toFixed(2)},${(padT + innerH).toFixed(2)} L${pts[0][0].toFixed(2)},${(padT + innerH).toFixed(2)} Z`;
      const area = document.createElementNS(ns, 'path');
      area.setAttribute('d', areaD); area.setAttribute('fill', `url(#${gid})`);
      svg.appendChild(area);
      const path = document.createElementNS(ns, 'path');
      path.setAttribute('d', lineD); path.setAttribute('fill', 'none');
      path.setAttribute('stroke', lineColor); path.setAttribute('stroke-width', '2');
      path.setAttribute('stroke-linecap', 'round'); path.setAttribute('stroke-linejoin', 'round');
      svg.appendChild(path);

      // hover guide + dot
      const guide = document.createElementNS(ns, 'line');
      guide.setAttribute('y1', padT); guide.setAttribute('y2', padT + innerH);
      guide.setAttribute('stroke', lineColor); guide.setAttribute('stroke-width', '1');
      guide.setAttribute('stroke-dasharray', '3 3'); guide.setAttribute('opacity', '0');
      svg.appendChild(guide);
      const dotOuter = document.createElementNS(ns, 'circle');
      dotOuter.setAttribute('r', '6'); dotOuter.setAttribute('fill', lineColor); dotOuter.setAttribute('opacity', '0');
      svg.appendChild(dotOuter);
      const dotInner = document.createElementNS(ns, 'circle');
      dotInner.setAttribute('r', '2.5'); dotInner.setAttribute('fill', 'var(--bg-default)'); dotInner.setAttribute('opacity', '0');
      svg.appendChild(dotInner);

      const tt = document.createElement('div');
      tt.className = 'chart-tooltip';
      const hover = document.createElementNS(ns, 'rect');
      hover.setAttribute('x', padL - 6); hover.setAttribute('y', padT - 4);
      hover.setAttribute('width', innerW + 12); hover.setAttribute('height', innerH + 8);
      hover.setAttribute('fill', 'transparent');
      hover.style.cursor = 'crosshair';
      svg.appendChild(hover);

      const showAt = (clientX) => {
        const rect = svg.getBoundingClientRect();
        const scaleX = W / rect.width;
        const px = (clientX - rect.left) * scaleX;
        let idx = 0;
        if (n > 1) idx = Math.round(((px - padL) / innerW) * (n - 1));
        idx = Math.max(0, Math.min(n - 1, idx));
        const cxp = pts[idx][0], cyp = pts[idx][1];
        guide.setAttribute('x1', cxp); guide.setAttribute('x2', cxp); guide.setAttribute('opacity', '0.35');
        dotOuter.setAttribute('cx', cxp); dotOuter.setAttribute('cy', cyp); dotOuter.setAttribute('opacity', '1');
        dotInner.setAttribute('cx', cxp); dotInner.setAttribute('cy', cyp); dotInner.setAttribute('opacity', '1');
        const p = points[idx] || {};
        tt.innerHTML = `<span class="tt-label"></span><span class="tt-value"></span>`;
        tt.querySelector('.tt-label').textContent = p.full || p.label || '';
        tt.querySelector('.tt-value').textContent = (Number(p.value) || 0).toLocaleString() + ' clicks';
        const left = (cxp / W) * rect.width;
        const top = (cyp / H) * rect.height;
        tt.style.left = Math.max(70, Math.min(rect.width - 70, left)) + 'px';
        tt.style.top = Math.max(40, top) + 'px';
        tt.style.opacity = '1';
      };
      const hide = () => {
        guide.setAttribute('opacity', '0'); dotOuter.setAttribute('opacity', '0'); dotInner.setAttribute('opacity', '0');
        tt.style.opacity = '0';
      };
      hover.addEventListener('mousemove', (ev) => showAt(ev.clientX));
      hover.addEventListener('mouseleave', hide);
      hover.addEventListener('touchstart', (ev) => { if (ev.touches[0]) showAt(ev.touches[0].clientX); }, { passive: true });
      hover.addEventListener('touchmove', (ev) => { if (ev.touches[0]) showAt(ev.touches[0].clientX); }, { passive: true });
      hover.addEventListener('touchend', hide);

      el.appendChild(svg);
      el.appendChild(tt);
    } else {
      el.appendChild(svg);
    }
    if (total === 0) {
      const empty = document.createElement('div');
      empty.className = 'chart-empty';
      empty.style.position = 'absolute'; empty.style.inset = '0';
      empty.innerHTML = '<span>No clicks in this period yet</span>';
      el.appendChild(empty);
    }
  }
  function renderAllCharts(root) {
    $$('.chart-wrap[data-chart]', root || document).forEach((el) => renderChart(el));
  }
  let resizeTimer = null;
  window.addEventListener('resize', () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => renderAllCharts(document), 150);
  });

  // ───────────────────────────── link builder ─────────────────────────────

  const KEY_ALPHABET = '23456789abcdefghijkmnpqrstuvwxyz';
  function randomKey(len = 7) {
    let out = '';
    const arr = new Uint32Array(len);
    if (window.crypto && window.crypto.getRandomValues) window.crypto.getRandomValues(arr);
    for (let i = 0; i < len; i++) {
      const r = arr[i] ? arr[i] : Math.floor(Math.random() * 1e9);
      out += KEY_ALPHABET[r % KEY_ALPHABET.length];
    }
    return out;
  }
  function prettyUrl(u) {
    let s = (u || '').trim().replace(/^https?:\/\//i, '').replace(/^www\./i, '').replace(/\/+$/, '');
    if (s.length > 56) s = s.slice(0, 34) + '…' + s.slice(-18);
    return s;
  }

  function initBuilder(root) {
    const form = $('[data-builder-form]', root);
    if (!form || form.dataset.builderReady) return;
    form.dataset.builderReady = '1';
    const scheme = form.getAttribute('data-scheme') || 'https';
    const splashControl = form.querySelector('[data-splash-control]');
    if (splashControl) {
      const hidden = splashControl.querySelector('[data-splash-mode-input]');
      const sw = splashControl.querySelector('[data-splash-switch]');
      const stateLabel = splashControl.querySelector('[data-splash-mode-state]');
      const resetBtn = splashControl.querySelector('[data-splash-reset]');
      const defaultOn = form.getAttribute('data-splash-default') === '1';
      const applySplashMode = (mode) => {
        const m = mode === 'on' || mode === 'off' ? mode : 'inherit';
        if (hidden) hidden.value = m;
        if (sw) sw.checked = m === 'on' || (m === 'inherit' && defaultOn);
        if (stateLabel) {
          stateLabel.textContent = m === 'on'
            ? 'Always show splash screen (override)'
            : m === 'off'
              ? 'Never show splash screen (override)'
              : `Use workspace default (${defaultOn ? 'on' : 'off'})`;
        }
        if (resetBtn) resetBtn.hidden = m === 'inherit';
      };
      if (hidden) applySplashMode(hidden.value || 'inherit');
      if (sw) sw.addEventListener('change', () => applySplashMode(sw.checked ? 'on' : 'off'));
      if (resetBtn) resetBtn.addEventListener('click', () => applySplashMode('inherit'));
    }
    const field = (name) => form.querySelector(`[name="${name}"]`);
    const urlEl = field('url');
    const domainEl = form.querySelector('[data-domain-select]') || field('domain');
    const keyEl = field('key');
    const titleEl = field('title');
    const descEl = field('description');
    const imageEl = field('image');
    const commentsEl = field('comments');

    const pv = {
      title: form.querySelector('[data-preview-title]'),
      desc: form.querySelector('[data-preview-desc]'),
      domain: form.querySelector('[data-preview-domain]'),
      link: form.querySelector('[data-preview-link]'),
      qr: form.querySelector('[data-preview-qr]'),
      thumbImg: form.querySelector('[data-preview-thumb-img]'),
      thumbFallback: form.querySelector('[data-preview-thumb-fallback]'),
      panelLink: form.querySelector('[data-qr-panel-link]'),
    };
    const initialTitle = titleEl ? titleEl.value : '';
    const initialDesc = descEl ? descEl.value : '';
    const initialImage = imageEl ? imageEl.value : '';

    function syncPreview() {
      const domain = (domainEl && domainEl.value) || '';
      const key = (keyEl && keyEl.value.trim().replace(/^\/+/, '')) || '';
      const url = (urlEl && urlEl.value.trim()) || '';
      const title = (titleEl && titleEl.value.trim()) || '';
      const desc = (descEl && descEl.value.trim()) || '';
      const image = (imageEl && imageEl.value.trim()) || '';
      const shortUrl = `${scheme}://${domain}/${key || '…'}`;
      if (pv.title) pv.title.textContent = title || (url ? prettyUrl(url) : 'Your link title');
      if (pv.desc) pv.desc.textContent = desc || 'Add a title and description to make your link stand out when shared.';
      if (pv.domain) pv.domain.textContent = domain;
      if (pv.link) pv.link.textContent = shortUrl.replace(/^https?:\/\//, '');
      if (pv.panelLink) pv.panelLink.textContent = shortUrl.replace(/^https?:\/\//, '');
      if (pv.thumbImg && pv.thumbFallback) {
        if (image) {
          if (pv.thumbImg.getAttribute('src') !== image) {
            pv.thumbImg.hidden = true;
            pv.thumbImg.onload = () => { pv.thumbImg.hidden = false; pv.thumbFallback.hidden = true; };
            pv.thumbImg.onerror = () => { pv.thumbImg.hidden = true; pv.thumbFallback.hidden = false; };
            pv.thumbImg.src = image;
          }
        } else {
          pv.thumbImg.hidden = true; pv.thumbFallback.hidden = false;
        }
      }
      if (pv.qr) {
        const text = `${scheme}://${domain}/${key || 'link'}?qr=1`;
        pv.qr.src = '/api/qr/preview?text=' + encodeURIComponent(text) + '&size=148';
      }
    }
    form.addEventListener('input', (e) => {
      if (e.target && ['url', 'key', 'domain', 'title', 'description', 'image'].includes(e.target.name)) syncPreview();
    });
    if (domainEl) domainEl.addEventListener('change', syncPreview);

    // random key — generated server-side so the workspace key rule is applied.
    const randBtn = form.querySelector('[data-random-key]');
    if (randBtn) randBtn.addEventListener('click', async () => {
      const applyKey = (k) => {
        if (keyEl && k) { keyEl.value = k; keyEl.dispatchEvent(new Event('input', { bubbles: true })); }
      };
      const wsSlug = form.getAttribute('data-ws') || '';
      if (!wsSlug || typeof fetch !== 'function') { applyKey(randomKey()); return; }
      randBtn.disabled = true;
      try {
        const domain = (domainEl && domainEl.value) || '';
        const res = await fetch(`/${encodeURIComponent(wsSlug)}/links/random-key?domain=${encodeURIComponent(domain)}`, {
          credentials: 'same-origin',
          headers: { 'Accept': 'application/json' },
        });
        if (!res.ok) throw new Error('key generation failed');
        const data = await res.json();
        if (!data.key) throw new Error('empty key');
        applyKey(data.key);
      } catch (e) {
        applyKey(randomKey());
      } finally {
        randBtn.disabled = false;
      }
    });

    // UTM template quick-fill
    const utmSelect = form.querySelector('[data-utm-template]');
    if (utmSelect) utmSelect.addEventListener('change', () => {
      const opt = utmSelect.selectedOptions[0];
      if (!opt || !opt.value) return;
      const map = ['utm_source', 'utm_medium', 'utm_campaign', 'utm_term', 'utm_content', 'ref'];
      map.forEach((n) => {
        const val = opt.getAttribute('data-' + n) || '';
        const input = field(n);
        if (input && val) input.value = val;
      });
      const panel = form.querySelector('details[data-panel="utm"]');
      if (panel) panel.open = true;
      utmSelect.value = '';
      syncPreview();
    });

    // geo rows
    const geoWrap = form.querySelector('[data-geo-rows]');
    const geoAdd = form.querySelector('[data-geo-add]');
    const geoTpl = document.getElementById('geo-row-template');
    if (geoAdd && geoWrap && geoTpl) {
      geoAdd.addEventListener('click', () => {
        const frag = geoTpl.content.cloneNode(true);
        geoWrap.appendChild(frag);
        const first = geoWrap.lastElementChild && geoWrap.lastElementChild.querySelector('input');
        if (first) first.focus();
      });
    }
    form.addEventListener('click', (e) => {
      const rm = e.target.closest('[data-geo-remove]');
      if (rm) {
        const row = rm.closest('.geo-row');
        if (row) row.remove();
      }
      const opener = e.target.closest('[data-open-panel]');
      if (opener) {
        e.preventDefault();
        const name = opener.getAttribute('data-open-panel');
        const details = form.querySelector(`details[data-panel="${name}"]`);
        if (details) {
          details.open = true;
          details.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
          const inp = details.querySelector('input:not([type=hidden]), select');
          if (inp) setTimeout(() => inp.focus({ preventScroll: true }), 180);
        }
      }
    });

    // metadata autofill from destination URL
    let metaTimer = null;
    let lastFetched = '';
    function fetchMeta() {
      if (!urlEl) return;
      const url = urlEl.value.trim();
      if (!/^https?:\/\/[^\s]+\.[^\s]+/i.test(url)) return;
      if (url === lastFetched) return;
      const titleEmpty = !titleEl || !titleEl.value.trim() || titleEl.value === initialTitle;
      const descEmpty = !descEl || !descEl.value.trim() || descEl.value === initialDesc;
      const imgEmpty = !imageEl || !imageEl.value.trim() || imageEl.value === initialImage;
      if (!(titleEmpty || descEmpty || imgEmpty)) return;
      lastFetched = url;
      fetch('/api/metatags?url=' + encodeURIComponent(url), { headers: { Accept: 'application/json' } })
        .then((r) => r.ok ? r.json() : null)
        .then((data) => {
          if (!data || data.error) return;
          if (titleEl && data.title && (!titleEl.value.trim() || titleEl.value === initialTitle)) titleEl.value = data.title;
          if (descEl && data.description && (!descEl.value.trim() || descEl.value === initialDesc)) descEl.value = data.description;
          if (imageEl && data.image && (!imageEl.value.trim() || imageEl.value === initialImage)) imageEl.value = data.image;
          syncPreview();
        })
        .catch(() => {});
    }
    if (urlEl) {
      urlEl.addEventListener('blur', () => { clearTimeout(metaTimer); metaTimer = setTimeout(fetchMeta, 250); });
    }
    syncPreview();
  }

  document.addEventListener('click', (e) => {
    const copyShort = e.target.closest('[data-copy-short]');
    if (copyShort) {
      const domain = (document.querySelector('[data-domain-select]') || document.querySelector('[name="domain"]') || {}).value || '';
      const key = (document.querySelector('[name="key"]') || {}).value || '';
      const scheme = (document.querySelector('[data-builder-form]') || { getAttribute: () => 'https' }).getAttribute('data-scheme') || 'https';
      if (key) copyText(`${scheme}://${domain}/${key.trim().replace(/^\/+/, '')}`).then(() => window.unigoToast('Short link copied', 'success'));
    }
  });

  // ───────────────────────────── QR modal ─────────────────────────────

  function initQrModal(root) {
    const box = root.querySelector('[data-qr-modal]');
    if (!box || box.dataset.ready) return;
    box.dataset.ready = '1';
    const q = (sel) => box.querySelector(sel);
    const img = q('[data-qr-img]');
    const frame = q('[data-qr-frame]');
    const color = q('[data-qr-color]');
    const bg = q('[data-qr-bg]');
    const color2 = q('[data-qr-color2]');
    const transparent = q('[data-qr-transparent]');
    const gradientToggle = q('[data-qr-gradient-toggle]');
    const shape = q('[data-qr-shape]');
    const eye = q('[data-qr-eye]');
    const eyeColor = q('[data-qr-eye-color]');
    const eyeMatch = q('[data-qr-eye-match]');
    const ecc = q('[data-qr-ecc]');
    const margin = q('[data-qr-margin]');
    const marginOut = q('[data-qr-margin-out]');
    const size = q('[data-qr-size]');
    const reset = q('[data-qr-reset]');
    const linkId = box.getAttribute('data-link-id');
    const dlSvg = q('[data-qr-download-svg]');
    const dlPng = q('[data-qr-download-png]');
    const defaults = {
      color: '#000000', bg: '#ffffff', color2: '#7c3aed', shape: 'square',
      eye: 'square', eyeColor: '#000000', ecc: 'm', margin: '4', size: '512'
    };
    const setColorLabel = (input, target) => {
      const el = q(target);
      if (el && input) el.textContent = input.value;
    };
    const params = (download = false) => {
      const p = new URLSearchParams();
      p.set('size', download ? (size?.value || '512') : '512');
      p.set('color', color?.value || defaults.color);
      if (gradientToggle?.checked) p.set('color2', color2?.value || defaults.color2);
      if (transparent?.checked) p.set('bg', 'transparent');
      else p.set('bg', bg?.value || defaults.bg);
      p.set('shape', shape?.value || defaults.shape);
      p.set('eye', eye?.value || defaults.eye);
      if (eyeMatch && !eyeMatch.checked) p.set('eyeColor', eyeColor?.value || defaults.eyeColor);
      p.set('ecc', ecc?.value || defaults.ecc);
      p.set('margin', margin?.value || defaults.margin);
      return p;
    };
    function update() {
      if (transparent?.checked && bg) bg.disabled = true;
      else if (bg) bg.disabled = false;
      if (color2) color2.disabled = !gradientToggle?.checked;
      if (eyeColor) eyeColor.disabled = !!eyeMatch?.checked;
      setColorLabel(color, '[data-qr-color-value]');
      setColorLabel(bg, '[data-qr-bg-value]');
      setColorLabel(color2, '[data-qr-color2-value]');
      setColorLabel(eyeColor, '[data-qr-eye-color-value]');
      if (marginOut && margin) marginOut.textContent = margin.value;
      if (frame) frame.classList.toggle('qr-checker', !!transparent?.checked);
      if (img) img.src = `/api/qr/${linkId}?${params(false).toString()}`;
      if (dlSvg) dlSvg.href = `/api/qr/${linkId}?${params(true).toString()}&format=svg&download=1`;
      if (dlPng) dlPng.href = `/api/qr/${linkId}?${params(true).toString()}&format=png&download=1`;
    }
    let qrTimer = null;
    const schedule = () => {
      clearTimeout(qrTimer);
      qrTimer = setTimeout(update, 40);
    };
    [color, bg, color2, transparent, gradientToggle, shape, eye, eyeColor, eyeMatch, ecc, margin, size].forEach((el) => {
      if (!el) return;
      el.addEventListener('input', schedule);
      el.addEventListener('change', update);
    });
    if (reset) reset.addEventListener('click', () => {
      if (color) color.value = defaults.color;
      if (bg) bg.value = defaults.bg;
      if (color2) color2.value = defaults.color2;
      if (transparent) transparent.checked = false;
      if (gradientToggle) gradientToggle.checked = false;
      if (shape) shape.value = defaults.shape;
      if (eye) eye.value = defaults.eye;
      if (eyeColor) eyeColor.value = defaults.eyeColor;
      if (eyeMatch) eyeMatch.checked = true;
      if (ecc) ecc.value = defaults.ecc;
      if (margin) margin.value = defaults.margin;
      if (size) size.value = defaults.size;
      update();
    });
    update();
  }

  // ───────────────────────────── landing hero animation ─────────────────────────────

  function initHero(root) {
    const typed = root.querySelector('[data-hero-typed]');
    const keyEl = root.querySelector('[data-hero-key]');
    const keyWrap = root.querySelector('[data-hero-key-wrap]');
    if (!typed || typed.dataset.ready) return;
    typed.dataset.ready = '1';
    const examples = [
      { url: 'https://docs.example.com/launch?utm_source=newsletter', key: 'launch' },
      { url: 'https://store.example.com/products/summer-drop', key: 'summer' },
      { url: 'https://example.com/pricing?ref=unigo', key: 'pricing' },
      { url: 'https://github.com/your-team/unigo', key: 'github' },
    ];
    let idx = 0;
    let timer = null;
    const fullText = typed.textContent.trim();
    function typeText(text) {
      let i = 0;
      clearInterval(timer);
      typed.textContent = '';
      timer = setInterval(() => {
        i += 2;
        typed.textContent = text.slice(0, i);
        if (i >= text.length) { clearInterval(timer); typed.textContent = text; }
      }, 22);
    }
    function cycle() {
      idx = (idx + 1) % examples.length;
      const ex = examples[idx];
      typeText(ex.url);
      if (keyWrap) keyWrap.style.opacity = '0';
      if (keyEl) keyEl.textContent = '';
      setTimeout(() => {
        if (keyWrap) { keyWrap.style.transition = 'opacity .25s'; keyWrap.style.opacity = '1'; }
        if (keyEl) keyEl.textContent = ex.key;
      }, 260);
    }
    typed.textContent = fullText;
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    setInterval(cycle, 4600);
  }

  // ───────────────────────────── auto-submit & init ─────────────────────────────

  // splash settings live preview

  function initSplashPreview(root) {
    const form = root.querySelector('[data-splash-form]');
    if (!form || form.dataset.splashPreviewReady) return;
    form.dataset.splashPreviewReady = '1';
    const preview = form.querySelector('[data-splash-preview]');
    if (!preview) return;
    const field = (name) => form.querySelector(`[data-splash-field="${name}"]`);
    const textFor = (name, previewName) => {
      const input = field(name);
      const target = preview.querySelector(`[data-splash-preview="${previewName || name}"]`);
      if (input && target) target.textContent = input.value;
    };
    const update = () => {
      const bg = field('bg');
      const accent = field('accent');
      if (bg) preview.style.setProperty('--splash-bg', bg.value || '#0b3a53');
      if (accent) preview.style.setProperty('--splash-accent', accent.value || '#f5c518');
      textFor('title');
      textFor('subtitle');
      textFor('button');
      const countdownEl = preview.querySelector('[data-splash-preview="countdown"]');
      const countdownInput = field('countdown');
      if (countdownEl && countdownInput) countdownEl.textContent = countdownInput.value || '4';
      const bgImage = field('bg-image');
      const bgLayer = preview.querySelector('[data-splash-preview-bg]');
      if (bgImage && bgLayer) {
        const url = bgImage.value.trim();
        bgLayer.style.backgroundImage = url ? `url("${url.replace(/"/g, '\\"')}")` : '';
      }
      const logoInput = field('logo');
      const logoImg = preview.querySelector('[data-splash-preview-logo]');
      if (logoInput && logoImg) {
        const url = logoInput.value.trim();
        if (url) { logoImg.src = url; logoImg.hidden = false; }
      }
      const rightInput = field('right-logo');
      const rightImg = preview.querySelector('[data-splash-preview-right-logo]');
      if (rightInput && rightImg) {
        const url = rightInput.value.trim();
        rightImg.hidden = !url;
        if (url) rightImg.src = url;
      }
    };
    form.addEventListener('input', update);
    form.addEventListener('change', update);
    update();
  }

  document.addEventListener('change', (e) => {
    const el = e.target.closest('[data-autosubmit]');
    if (el && el.form) {
      if (window.htmx && el.form.hasAttribute('hx-get')) {
        window.htmx.trigger(el.form, 'submit');
      } else {
        el.form.requestSubmit ? el.form.requestSubmit() : el.form.submit();
      }
    }
  });

  function initAll(root) {
    root = root || document;
    initCustomSelects(root);
    initSplashPreview(root);
    renderAllCharts(root);
    initBuilder(root);
    initQrModal(root);
    initHero(root);
  }

  document.addEventListener('DOMContentLoaded', () => {
    initAll(document);
    if (window.__UNIGO_FLASH__ && window.__UNIGO_FLASH__.message) {
      window.unigoToast(window.__UNIGO_FLASH__.message, window.__UNIGO_FLASH__.kind || 'info');
    }
  });

  // ───────────────────────────── HTMX integration ─────────────────────────────

  let loadingCount = 0;
  function showLoading() {
    const bar = document.getElementById('page-loading');
    if (bar) bar.classList.add('show');
  }
  function hideLoading() {
    const bar = document.getElementById('page-loading');
    if (bar) bar.classList.remove('show');
  }
  document.addEventListener('htmx:beforeRequest', (e) => {
    loadingCount++;
    const t = e.detail && e.detail.target;
    if (!t || t.id !== 'modal-root') showLoading();
  });
  document.addEventListener('htmx:afterRequest', () => {
    loadingCount = Math.max(0, loadingCount - 1);
    if (loadingCount === 0) hideLoading();
  });
  document.addEventListener('htmx:sendError', () => { loadingCount = 0; hideLoading(); window.unigoToast('Network error — please try again.', 'error'); });
  document.addEventListener('htmx:responseError', (e) => {
    const xhr = e.detail && e.detail.xhr;
    if (xhr && xhr.status >= 400) window.unigoToast('Something went wrong (' + xhr.status + ').', 'error');
  });
  document.addEventListener('htmx:afterSwap', (e) => {
    const t = e.detail && e.detail.target;
    // For outerHTML swaps htmx may report the detached old target, so always
    // re-initialize against the live document.
    initAll(document);
    if (t && t.id === 'modal-root') {
      syncModalState();
    }
    const content = document.getElementById('analytics-content') || document.getElementById('events-content');
    if (t && (t.id === 'analytics-content' || t.id === 'events-content') && content) {
      const rect = content.getBoundingClientRect();
      if (rect.top < 0) content.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }
  });
  document.addEventListener('htmx:afterSettle', () => {
    $$('.modal-backdrop').forEach((b) => { if (b.children.length === 0) closeModal(); });
  });
  document.addEventListener('htmx:beforeSwap', (e) => {
    const target = e.detail && e.detail.target;
    if (target && target.id === 'modal-root' && e.detail.shouldSwap) {
      // if response body empty, clear modal
    }
  });

  // Preset range buttons clear custom from/to dates before submitting.
  document.addEventListener('click', (e) => {
    const btn = e.target.closest('button[name="interval"]');
    if (!btn) return;
    const form = btn.closest('form');
    if (!form) return;
    ['from', 'to'].forEach((n) => {
      const input = form.querySelector(`[name="${n}"]`);
      if (input) input.value = '';
    });
  });

  // ───────────────────────────── keyboard shortcuts & paste ─────────────────────────────

  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      closeAllMenus();
      closeAllSelects();
      closeSidebar();
      const root = document.getElementById('modal-root');
      if (root && root.children.length) { closeModal(); return; }
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const t = e.target;
    const typing = t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable);
    if (typing) return;
    const modalOpen = !!(document.getElementById('modal-root') && document.getElementById('modal-root').children.length);
    if ((e.key === 'c' || e.key === 'C') && !modalOpen) {
      const trigger = document.querySelector('[data-open-builder]');
      if (trigger) { e.preventDefault(); trigger.click(); }
    }
    if (e.key === '/') {
      const search = document.querySelector('[data-search-input]');
      if (search) { e.preventDefault(); search.focus(); search.select && search.select(); }
    }
  });

  document.addEventListener('paste', (e) => {
    const t = e.target;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable)) return;
    if (document.getElementById('modal-root') && document.getElementById('modal-root').children.length) return;
    const trigger = document.querySelector('[data-open-builder]');
    if (!trigger || !window.htmx) return;
    const text = ((e.clipboardData || window.clipboardData || {}).getData ? (e.clipboardData || window.clipboardData).getData('text') : '').trim();
    if (!text || !/^https?:\/\/[^\s]+$/i.test(text) || text.length > 2000) return;
    e.preventDefault();
    const base = trigger.getAttribute('data-builder-base');
    if (!base) return;
    window.htmx.ajax('GET', base + '?url=' + encodeURIComponent(text), { target: '#modal-root', swap: 'innerHTML' });
  });

  // import modal tabs (delegated: works after HTMX modal swaps)
  document.addEventListener('click', (e) => {
    const btn = e.target && e.target.closest ? e.target.closest('[data-import-tab]') : null;
    if (!btn) return;
    const root = btn.closest('[data-import-tabs]') || document;
    const which = btn.getAttribute('data-import-tab');
    root.querySelectorAll('[data-import-tab]').forEach((b) => {
      const on = b === btn;
      b.classList.toggle('active', on);
      b.setAttribute('aria-selected', on ? 'true' : 'false');
    });
    root.querySelectorAll('[data-import-panel]').forEach((p) => {
      p.hidden = p.getAttribute('data-import-panel') !== which;
    });
  });

  // expose for debugging
  window.unigo = { initAll, renderAllCharts, closeModal };
})();
