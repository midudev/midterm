if (window.__midtermPickerCleanup) { window.__midtermPickerCleanup(); }
const send = (lvl, txt) => {
  const h = window.webkit && webkit.messageHandlers && webkit.messageHandlers.midtermPicker;
  if (h) h.postMessage(JSON.stringify([lvl, __MIDTERM_PICK_TOKEN, txt]));
};
// Lo que se señala acaba escrito en el agente con Enter, así que solo valen los eventos de verdad
// (`isTrusted`), y lo que se dibuja va en un shadow root cerrado, creado desde el mundo aislado.
const real = (fn) => (ev) => { if (ev.isTrusted) fn(ev); };
const root = document.createElement('div');
root.id = '__midterm_picker_root';
root.style.cssText = 'position:fixed;inset:0;z-index:2147483647;cursor:crosshair;user-select:none;font-family:-apple-system,BlinkMacSystemFont,sans-serif;';
const box = document.createElement('div');
box.style.cssText = 'position:fixed;pointer-events:none;border:2px solid #52a9ff;background:rgba(82,169,255,0.14);border-radius:4px;display:none;box-sizing:border-box;';
const tag = document.createElement('div');
tag.style.cssText = 'position:fixed;pointer-events:none;background:#111;color:#fff;font-size:11px;padding:3px 7px;border-radius:4px;border:1px solid rgba(255,255,255,0.15);display:none;white-space:nowrap;';
const shadow = root.attachShadow({ mode: 'closed' });
shadow.append(box, tag);
document.documentElement.appendChild(root);

const cssSelector = (el) => {
  if (!el || el.nodeType !== 1) return '';
  if (el.id) return '#' + CSS.escape(el.id);
  const tid = el.getAttribute('data-testid');
  if (tid) return `[data-testid="${tid}"]`;
  const parts = [];
  let cur = el;
  while (cur && cur.nodeType === 1 && parts.length < 4) {
    let s = cur.tagName.toLowerCase();
    if (cur.id) { parts.unshift('#' + CSS.escape(cur.id)); break; }
    const cls = Array.from(cur.classList || []).filter(c => c.length < 32).slice(0, 2);
    if (cls.length) s += '.' + cls.map(c => CSS.escape(c)).join('.');
    parts.unshift(s);
    cur = cur.parentElement;
  }
  return parts.join(' > ');
};

const pickStyles = (el) => {
  if (!el) return '';
  const cs = getComputedStyle(el);
  const keys = ['display','position','fontSize','color','backgroundColor','padding','margin','gap','zIndex','overflow'];
  return keys.map(k => `${k}=${cs[k]}`).filter(s => !s.endsWith('=auto') && !s.endsWith('=0px') && !s.endsWith('=normal')).join(', ');
};

let dragging = null, hovered = null, popover = null;

const elementAt = (x, y) => {
  root.style.pointerEvents = 'none';
  const el = document.elementFromPoint(x, y);
  root.style.pointerEvents = 'auto';
  return el;
};

const cleanup = () => {
  document.removeEventListener('keydown', onKey, true);
  root.remove();
  delete window.__midtermPickerCleanup;
};
window.__midtermPickerCleanup = cleanup;

const openPopover = (rect, el) => {
  if (popover) popover.remove();
  popover = document.createElement('div');
  const px = Math.min(Math.max(8, rect.left), Math.max(8, innerWidth - 310));
  const py = rect.bottom + 8 + 70 < innerHeight ? rect.bottom + 8 : Math.max(8, rect.top - 78);
  popover.style.cssText = `position:fixed;left:${px}px;top:${py}px;width:300px;background:#141414;color:#fff;border:1px solid #52a9ff;border-radius:8px;padding:8px;box-shadow:0 10px 30px rgba(0,0,0,0.45);cursor:default;`;
  // La nota va en un documento propio (un `about:blank`, que ninguna CSP impide). En el de la
  // página, sus scripts escribirían en ella con `execCommand('insertText')`, que vale para lo que
  // tenga el foco aunque esté en un shadow root cerrado, y verían lo que se teclea. Un marco de un
  // shadow root no sale en `window.frames`.
  const frame = document.createElement('iframe');
  frame.style.cssText = 'display:block;width:100%;height:30px;border:0;background:#141414;';
  popover.append(frame);
  shadow.append(popover);
  const note = frame.contentDocument;
  note.documentElement.style.cssText = 'height:100%;background:#141414;';
  note.body.style.cssText = 'margin:0;height:100%;font-family:-apple-system,BlinkMacSystemFont,sans-serif;';
  const inp = note.createElement('input');
  inp.placeholder = 'Nota para el agente… (Enter enviar, Esc cancelar)';
  inp.style.cssText = 'width:100%;height:100%;box-sizing:border-box;font-family:inherit;background:#1f1f1f;color:#fff;border:1px solid #333;border-radius:5px;padding:6px 8px;font-size:12px;outline:none;';
  note.body.append(inp);
  inp.focus();
  // Un clic en el borde no señala otra cosa ni le quita el foco a la nota.
  popover.addEventListener('mousedown', (ev) => { ev.stopPropagation(); ev.preventDefault(); });
  note.addEventListener('keydown', real((ev) => {
    if (ev.key === 'Escape') { cleanup(); send('__midterm_pick_cancel', ''); return; }
    if (ev.key === 'Enter') {
      const payload = {
        url: location.href,
        selector: cssSelector(el),
        tag: el ? el.tagName : 'region',
        text: el ? (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 240) : '',
        note: inp.value.trim(),
        viewport_w: innerWidth,
        viewport_h: innerHeight,
        x: Math.max(0, rect.left),
        y: Math.max(0, rect.top),
        w: Math.max(1, rect.width),
        h: Math.max(1, rect.height),
        styles: pickStyles(el),
      };
      cleanup();
      requestAnimationFrame(() => send('__midterm_pick', JSON.stringify(payload)));
    }
  }));
};

const onKey = real((ev) => {
  if (ev.key === 'Escape') {
    ev.preventDefault();
    cleanup();
    send('__midterm_pick_cancel', '');
  }
});
document.addEventListener('keydown', onKey, true);

root.addEventListener('mousemove', real((ev) => {
  if (popover) return;
  if (dragging) {
    const x = Math.min(dragging.x, ev.clientX), y = Math.min(dragging.y, ev.clientY);
    const w = Math.abs(ev.clientX - dragging.x), h = Math.abs(ev.clientY - dragging.y);
    box.style.display = 'block';
    box.style.left = x + 'px'; box.style.top = y + 'px'; box.style.width = w + 'px'; box.style.height = h + 'px';
    tag.style.display = 'block';
    tag.textContent = `${Math.round(w)}×${Math.round(h)}`;
    tag.style.left = x + 'px'; tag.style.top = Math.max(4, y - 24) + 'px';
    return;
  }
  const el = elementAt(ev.clientX, ev.clientY);
  hovered = el;
  if (!el) return;
  const r = el.getBoundingClientRect();
  box.style.display = 'block';
  box.style.left = r.left + 'px'; box.style.top = r.top + 'px'; box.style.width = r.width + 'px'; box.style.height = r.height + 'px';
  tag.style.display = 'block';
  tag.textContent = `${cssSelector(el)} · ${Math.round(r.width)}×${Math.round(r.height)}`;
  tag.style.left = Math.max(4, r.left) + 'px'; tag.style.top = Math.max(4, r.top - 24) + 'px';
}));

root.addEventListener('mousedown', real((ev) => {
  dragging = { x: ev.clientX, y: ev.clientY };
}));

root.addEventListener('mouseup', real((ev) => {
  if (!dragging) return;
  const d = dragging; dragging = null;
  const w = Math.abs(ev.clientX - d.x), h = Math.abs(ev.clientY - d.y);
  if (w > 8 && h > 8) {
    const rect = { left: Math.min(d.x, ev.clientX), top: Math.min(d.y, ev.clientY), width: w, height: h, bottom: Math.max(d.y, ev.clientY) };
    const el = elementAt(rect.left + w / 2, rect.top + h / 2);
    openPopover(rect, el);
  } else {
    const el = hovered || elementAt(ev.clientX, ev.clientY);
    if (!el) return;
    const r = el.getBoundingClientRect();
    openPopover(r, el);
  }
}));
return "ok";
