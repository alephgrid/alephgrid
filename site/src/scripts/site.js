import { LAST, record } from '../lib/orders.js';

(() => {
  const $ = (s, r = document) => r.querySelector(s), $$ = (s, r = document) => [...r.querySelectorAll(s)];
  const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const fmt = (n) => n.toLocaleString('en-US');

  /* The page is a sheet. Row numbers count 1, 2, 3 on the first screen, run ahead through the
     middle, and arrive so that the last heading stands on the table's last row. */
  const gutter = $('.gutter'), name = $('.strip .name'), letters = $$('.strip .cols span'), sels = $$('[data-sel]'), lastRow = $('[data-last]'), lost = $('.lost');
  if (gutter) {
    const ROW = 32;
    let spans = [], end = 0, gate = 0, gateRow = 0, from = 1;
    const size = () => {
      const n = Math.max(1, Math.floor(gutter.clientHeight / ROW));
      gutter.replaceChildren(...Array.from({ length: gutter.offsetParent ? n : 0 }, () => document.createElement('span')));
      spans = [...gutter.children];
      if (lost && gutter.offsetParent) {
        // The broken cell stands on row 404, and the table's lines on the gutter's lines.
        const head = lost.previousElementSibling;
        head.style.paddingBottom = '';
        const y = lost.getBoundingClientRect().top + scrollY - 94, up = Math.ceil(y / ROW) * ROW;
        head.style.paddingBottom = parseFloat(getComputedStyle(head).paddingBottom) + up - y + 'px';
        from = 404 - up / ROW;
      } else if (lost) lost.previousElementSibling.style.paddingBottom = '';
      if (lastRow) {
        const box = lastRow.getBoundingClientRect(), head = gutter.offsetParent ? 93 : 88;
        end = box.top + scrollY - head + 16;          // where the last row sits, measured under the header
        gate = Math.max(1, end - innerHeight + head);  // from here on rows are consecutive again
        gateRow = LAST - (end - gate) / ROW;
      }
      draw();
    };
    const rowAt = (y) => {
      if (!lastRow) return from + y / ROW;
      if (calm) return 1 + y / ROW;
      if (y >= gate) return LAST - (end - y) / ROW;
      return 1 + y / ROW + Math.pow(y / gate, 2.4) * (gateRow - 1 - gate / ROW);
    };
    const draw = () => {
      const y = Math.max(0, scrollY), first = Math.round(rowAt(y));
      const top = gutter.offsetParent ? 93 : 88, mid = top + (innerHeight - top) * .45;
      let here = null, best = Infinity;
      sels.forEach((e) => {
        const r = e.getBoundingClientRect(), d = r.top > mid ? r.top - mid : r.bottom < mid ? mid - r.bottom : 0;
        if (r.bottom > top && r.top < innerHeight && r.width && d < best) { best = d; here = e; }
      });
      sels.forEach((e) => e.classList.toggle('here', e === here));
      const box = here && here.getBoundingClientRect();
      spans.forEach((s, i) => {
        const m = top + i * ROW + ROW / 2;
        s.textContent = first + i <= LAST ? first + i : '';
        s.className = s.textContent && box && m > box.top && m < box.bottom ? 'on' : '';
      });
      letters.forEach((l) => {
        const b = l.getBoundingClientRect(), m = (b.left + b.right) / 2;
        l.className = box && m > box.left && m < box.right ? 'on' : '';
      });
      if (name) {
        const col = letters.findIndex((l) => l.className === 'on');
        name.textContent = 'ABCDEFGHIJKL'[Math.max(0, col)] + Math.min(LAST, first + (box ? Math.max(0, Math.round((box.top - top) / ROW)) : 0));
      }
    };
    let q = false;
    addEventListener('scroll', () => { if (!q) { q = true; requestAnimationFrame(() => { q = false; draw(); }); } }, { passive: true });
    addEventListener('resize', size);
    addEventListener('load', size);
    new ResizeObserver(size).observe(document.body);
    document.fonts.ready.then(size);
  }

  /* The live grid. The first rows are in the page already; the rest come from lib/orders.js. */
  const grid = $('[data-grid]');
  if (grid) {
    const rows = $$('tbody tr', grid), track = $('.track', grid), thumb = $('.thumb', grid), input = $('input', grid), said = $('[role=status]', grid), err = $('.err', grid), N = rows.length;
    let top = 2, cur = 2;
    const show = (first, at) => {
      top = Math.max(2, Math.min(LAST - N + 1, Math.round(first)));
      if (at) cur = at;
      rows.forEach((tr, i) => {
        const n = top + i, v = record(n);
        tr.className = n === cur ? 'at' : '';
        [...tr.children].forEach((td, c) => {
          if (!c) td.textContent = n;
          else if (c === 9) { td.firstElementChild.className = 'tick' + (v[8] ? ' y' : ''); td.firstElementChild.setAttribute('aria-label', v[8] ? 'Paid' : 'Not paid'); }
          else td.textContent = v[c - 1];
        });
      });
      const p = (top - 2) / (LAST - N - 1);
      thumb.style.transform = `translateY(${p * (track.clientHeight - 40)}px)`;
      track.setAttribute('aria-valuenow', top);
      track.setAttribute('aria-valuetext', 'Row ' + fmt(top));
    };
    let run = 0;
    const go = (row, slow, tell) => {
      const at = Math.max(2, Math.min(LAST, row)), to = at - Math.floor(N / 2), from = top, id = ++run;
      const end = () => { show(to, at); if (tell) said.textContent = 'Showing row ' + fmt(at); };
      if (calm || !slow) { end(); return; }
      const t0 = performance.now(), ms = 900;
      const step = (now) => {
        if (id !== run) return;
        const t = Math.min(1, (now - t0) / ms), e = 1 - Math.pow(1 - t, 4);
        if (t < 1) { show(from + (to - from) * e, -1); requestAnimationFrame(step); } else end();
      };
      requestAnimationFrame(step);
    };
    const drag = (e) => { const b = track.getBoundingClientRect(); run++; show(2 + Math.max(0, Math.min(1, (e.clientY - b.top - 20) / (b.height - 40))) * (LAST - N - 1)); };
    track.addEventListener('pointerdown', (e) => { track.setPointerCapture(e.pointerId); drag(e); });
    track.addEventListener('pointermove', (e) => { if (track.hasPointerCapture(e.pointerId)) drag(e); });
    track.addEventListener('keydown', (e) => {
      const by = { ArrowDown: 1, ArrowUp: -1, PageDown: N, PageUp: -N }[e.key];
      const to = e.key === 'Home' ? 2 : e.key === 'End' ? LAST : by ? top + by : 0;
      if (to) { e.preventDefault(); run++; show(to); }
    });
    $('form', grid).addEventListener('submit', (e) => {
      e.preventDefault();
      const n = Number(input.value.replace(/[\s,._]/g, '')), ok = Number.isInteger(n) && n >= 1 && n <= LAST;
      input.setAttribute('aria-invalid', String(!ok));
      err.textContent = ok ? '' : `Enter a row from 1 to ${fmt(LAST)}`;
      if (ok) go(n, true, true); else input.focus();
    });
    $$('[data-row]', grid).forEach((b) => b.addEventListener('click', () => { input.value = fmt(Number(b.dataset.row)); input.setAttribute('aria-invalid', 'false'); err.textContent = ''; go(Number(b.dataset.row), true, true); }));
    if (calm) go(5000000);
    else new IntersectionObserver((e, o) => { if (e[0].isIntersecting) { o.disconnect(); go(5000000, true); } }, { threshold: 0.5 }).observe(grid);
  }

  /* Click a cell, read its formula. Values are the app's own. */
  const sum = $('.sum');
  if (sum) {
    const line = $('.fline'), res = $('.explain .res'), txt = $('.explain .txt');
    const paint = (f) => f.replace(/(Orders\[\w+\])|([=(),/:])/g, (m, ref) => `<span class="${ref ? 'a' : 'p'}">${m}</span>`);
    const pick = (b) => {
      $$('button', sum).forEach((x) => { x.setAttribute('aria-pressed', String(x === b)); x.tabIndex = x === b ? 0 : -1; });
      line.innerHTML = paint(b.dataset.f).replace(/>,<\/span>/g, '>,</span><wbr>'); res.textContent = b.textContent.trim(); txt.textContent = b.dataset.t;
    };
    $$('button', sum).forEach((b) => b.addEventListener('click', () => pick(b)));
    // One tab stop; arrow keys move between cells, as in any sheet.
    sum.addEventListener('keydown', (e) => {
      const td = e.target.closest('td'), tr = td && td.parentElement;
      if (!td) return;
      const row = { ArrowUp: tr.previousElementSibling, ArrowDown: tr.nextElementSibling }[e.key];
      const to = { ArrowLeft: td.previousElementSibling, ArrowRight: td.nextElementSibling }[e.key] || (row && row.children[td.cellIndex]);
      const b = to && $('button', to);
      if (!b || !b.offsetParent) return;
      e.preventDefault(); pick(b); b.focus();
    });
    pick($('button[aria-pressed=true]', sum));
  }

  /* Bars grow for as long as the operation takes. */
  const bars = $('.bars');
  if (bars) {
    const play = () => $$('i', bars).forEach((b) => b.animate([{ transform: 'scaleX(0)' }, { transform: 'scaleX(1)' }], { duration: Number(b.dataset.ms), easing: 'linear', delay: 200, fill: 'backwards' }));
    $('.replay').addEventListener('click', play);
    if (!calm) new IntersectionObserver((e, o) => { if (e[0].isIntersecting) { o.disconnect(); play(); } }, { threshold: .6 }).observe(bars);
  }

  $$('[data-tabs]').forEach((root) => {
    const tabs = $$('[role=tab]', root);
    const select = (t, f) => { tabs.forEach((x) => { const on = x === t; x.setAttribute('aria-selected', on); x.tabIndex = on ? 0 : -1; document.getElementById(x.getAttribute('aria-controls')).hidden = !on; }); if (f) t.focus(); };
    tabs.forEach((t, i) => {
      t.addEventListener('click', () => select(t));
      t.addEventListener('keydown', (e) => {
        const to = { ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1 + tabs.length, ArrowUp: i - 1 + tabs.length, Home: 0, End: tabs.length - 1 }[e.key];
        if (to !== undefined) { e.preventDefault(); select(tabs[to % tabs.length], true); }
      });
    });
  });

  /* The two agent illustrations answer to their own buttons. */
  const undo = $('[data-undo]');
  if (undo) undo.addEventListener('click', () => {
    const box = undo.closest('[data-edit]'), off = box.classList.toggle('undone');
    undo.textContent = off ? 'Redo' : 'Undo';
    $('[role=status]', box).textContent = off ? 'Undone. O1:O8 is empty again.' : 'Your agent filled O1:O8. One step in your undo history.';
  });
  const hold = $('[data-hold]');
  if (hold) $$('[data-say]', hold).forEach((b) => b.addEventListener('click', () => { $('[role=status]', hold).textContent = b.dataset.say; }));
  const more = $('.more');
  if (more) more.addEventListener('click', () => {
    const open = $('.wall').classList.toggle('open');
    more.setAttribute('aria-expanded', String(open));
    more.textContent = open ? 'Show only the reviewed names' : 'Show all 546 names';
  });

  const told = $('#told');
  $$('.copy').forEach((b) => b.addEventListener('click', async () => {
    const box = b.closest('li, .code, .run'), word = $('span', b), text = $$('[data-cmd]', box).map((x) => x.textContent).join('\n');
    let ok = true;
    try { await navigator.clipboard.writeText(text); } catch { ok = false; }
    word.textContent = ok ? 'Copied' : 'Select it';
    b.classList.toggle('ok', ok);
    told.textContent = ok ? 'Copied' : 'Could not copy. Select the text instead.';
    setTimeout(() => { word.textContent = 'Copy'; b.classList.remove('ok'); told.textContent = ''; }, 1600);
  }));
})();
