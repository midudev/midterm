// Lo que hacen dentro de la página las herramientas del navegador para los agentes (ver
// `app/mcpglue.rs`): el esquema con referencias `@eN` (`snapshot`), `click`, `fill`, `press`,
// `scroll` y las comprobaciones de `browser_wait` (`check`).
//
// Es una expresión: cada herramienta la evalúa en la página (`const M = …`) y llama a una de sus
// funciones. Lo que dura entre llamadas vive en la ventana: las referencias en `__midtermRefs` y
// las peticiones en curso en `__midtermNet` (las cuenta `CONSOLE_JS`, en `web.rs`).
//
// Los errores (`throw new Error(…)`) le llegan al agente tal cual: deben decirle qué hacer. Los que
// pueden arreglarse solos esperando (no existe aún, no se ve, está desactivado) van con `retry`:
// midterm repite la acción un rato antes de darlos por buenos.
// Los eventos son sintéticos (`isTrusted` falso): lo que el navegador haría por su cuenta con uno
// de verdad (mover el foco, escribir, enviar el formulario) se hace aquí a mano.
(() => {
  const clip = (s, n) => {
    s = String(s ?? '').replace(/\s+/g, ' ').trim();
    return s.length > n ? s.slice(0, n) + '…' : s;
  };
  const q = (s) => JSON.stringify(String(s));
  const win = (el) => (el.ownerDocument && el.ownerDocument.defaultView) || window;
  const css = (el) => win(el).getComputedStyle(el);
  const textOf = (el) => el.innerText ?? el.textContent ?? '';
  const tick = async () => { await Promise.resolve(); await Promise.resolve(); };
  const norm = (s) => String(s ?? '').replace(/\s+/g, ' ').trim().toLowerCase();
  const RETRY = '\u0002', GAVE_UP = '\u0003';
  // Lo quieta que tiene que estar la página para dejar de esperar a un elemento (ms).
  const IDLE_GIVE_UP = 800;
  // El último cambio del DOM (lo vigila un MutationObserver que se pone la primera vez que hace
  // falta esperar) y el principio de la acción en curso (`find`).
  const dom = () => {
    let D = window.__midtermDom;
    if (!D) {
      D = { last: performance.now(), from: performance.now() };
      Object.defineProperty(window, '__midtermDom', { value: D, configurable: true });
      new MutationObserver(() => { D.last = performance.now(); }).observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
    }
    return D;
  };
  // Algo que aún no está listo: midterm lo reintenta (`RETRY`) mientras la página cambie o espere
  // peticiones; si lleva un rato quieta, ya no va a llegar (`GAVE_UP`) y se falla sin agotar el plazo.
  const retry = (msg) => {
    const D = dom(), N = window.__midtermNet;
    const busy = (N && N.inflight > 0) || document.readyState !== 'complete';
    const idle = performance.now() - Math.max(D.last, D.from);
    return new Error((busy || idle < IDLE_GIVE_UP ? RETRY : GAVE_UP) + msg);
  };
  const plain = (msg) => String(msg).replace(/^[\u0002\u0003]/, '');

  const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'HEAD', 'META', 'LINK']);
  const BOX = new Set(['NAV', 'MAIN', 'HEADER', 'FOOTER', 'SECTION', 'ARTICLE', 'ASIDE', 'FORM', 'UL', 'OL', 'TABLE', 'DIALOG', 'FIELDSET']);
  const BOX_ROLES = new Set(['dialog', 'alertdialog', 'navigation', 'alert', 'menu', 'menubar', 'listbox', 'tablist', 'toolbar', 'radiogroup', 'tree', 'grid', 'search', 'tabpanel']);
  const INLINE = new Set(['B', 'I', 'EM', 'STRONG', 'SPAN', 'CODE', 'SMALL', 'MARK', 'ABBR', 'SUB', 'SUP', 'BR', 'KBD', 'S', 'U', 'TIME', 'Q', 'CITE', 'DEL', 'INS', 'WBR']);
  const ROLES = new Set(['button', 'link', 'tab', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'checkbox', 'radio', 'switch', 'combobox', 'textbox', 'searchbox', 'option', 'slider', 'spinbutton', 'treeitem']);
  const TOGGLES = new Set(['checkbox', 'switch', 'radio', 'menuitemcheckbox', 'menuitemradio']);
  const BUTTON_TYPES = new Set(['button', 'submit', 'reset', 'image']);
  const EDITABLE = '[contenteditable]:not([contenteditable=false])';
  const CONTROLS = `a[href],button,input:not([type=hidden]),select,textarea,summary,${EDITABLE},` + [...ROLES].map((r) => `[role=${r}]`).join(',');
  const FIELDS = `input:not([type=hidden]),textarea,select,${EDITABLE}`;
  const FOCUSABLE = `a[href],area[href],button,input:not([type=hidden]),select,textarea,summary,iframe,[tabindex],${EDITABLE}`;
  const AGAIN = 'call browser_snapshot again to get fresh refs';

  const roleOf = (el) => (el.getAttribute('role') || '').trim().split(/\s+/)[0].toLowerCase();
  // `display: contents` no tiene caja (checkVisibility dice que no), pero sus hijos se ven.
  const visible = (el) => !el.checkVisibility || el.checkVisibility({ visibilityProperty: true }) || css(el).display === 'contents';
  const disabled = (el) => {
    try { if (el.matches(':disabled')) return true; } catch {}
    return el.getAttribute('aria-disabled') === 'true';
  };
  const isField = (el) => el.tagName === 'TEXTAREA' || el.tagName === 'SELECT' || (el.tagName === 'INPUT' && !BUTTON_TYPES.has(el.type) && el.type !== 'hidden');
  const isText = (el) => el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT' && isField(el) && !['checkbox', 'radio', 'file', 'range', 'color'].includes(el.type));
  const editRoot = (el) => { let e = el; while (e.parentElement && e.parentElement.isContentEditable) e = e.parentElement; return e; };
  const isEditRoot = (el) => el.isContentEditable && !(el.parentElement && el.parentElement.isContentEditable);
  const kids = (el) => el.shadowRoot ? el.shadowRoot.childNodes : el.tagName === 'SLOT' ? el.assignedNodes({ flatten: true }) : el.childNodes;
  const flat = (el) => [...el.children].every((c) => INLINE.has(c.tagName) && !c.hasAttribute('role') && !c.hasAttribute('tabindex') && !c.isContentEditable && flat(c));
  const frameDoc = (el) => { try { return el.contentDocument; } catch { return null; } };

  // ───────────── Buscar elementos ─────────────

  // Las raíces abiertas a las que no llega `querySelectorAll`: shadow DOM abierto e iframes del
  // mismo origen.
  const roots = (top) => {
    const out = [];
    const scan = (root) => {
      for (const el of root.querySelectorAll('*')) {
        if (el.shadowRoot) { out.push(el.shadowRoot); scan(el.shadowRoot); }
        if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
          const d = frameDoc(el);
          if (d && d.documentElement) { out.push(d); scan(d); }
        }
      }
    };
    scan(top);
    return out;
  };
  const queryAll = (sel) => {
    let found;
    try { found = [...document.querySelectorAll(sel)]; } catch { throw new Error(`${q(sel)} is not a valid CSS selector.`); }
    if (found.length) return found;
    for (const r of roots(document)) { try { found.push(...r.querySelectorAll(sel)); } catch {} }
    return found;
  };

  // `start`: la primera referencia libre (sigue de página en página); las de hasta `base` son de
  // páginas anteriores.
  const registry = (start = 0) => {
    let R = window.__midtermRefs;
    if (!R) {
      R = { n: start, base: start, byRef: new Map(), byEl: new WeakMap() };
      Object.defineProperty(window, '__midtermRefs', { value: R, configurable: true });
    } else if (start > R.n) R.n = start;
    return R;
  };
  // El mismo elemento conserva su referencia entre esquemas; uno nuevo (re-renderizado) recibe otra.
  const refFor = (R, el) => {
    const old = R.byEl.get(el);
    if (old && R.byRef.get(old)?.deref() === el) return old;
    const r = 'e' + ++R.n;
    R.byEl.set(el, r);
    R.byRef.set(r, new WeakRef(el));
    return r;
  };

  // El control (o, si no hay, el texto) cuyo nombre es `text`: exacto antes que el principio, y
  // el principio antes que una parte; con `field`, solo campos.
  const byText = (text, field) => {
    const want = norm(text);
    if (!want) throw new Error('`text` is empty.');
    const sel = field ? `${FIELDS},[role=checkbox],[role=switch],[role=radio],label` : `${CONTROLS},label,[onclick],[tabindex]`;
    const pool = [];
    for (const root of [document, ...roots(document)]) pool.push(...root.querySelectorAll(sel));
    const scored = [], seen = new Set();
    let hidden = 0;
    for (let el of pool) {
      if (el.tagName === 'LABEL') {
        if (field) { if (!el.control) continue; el = el.control; }
        else if (!kindOf(el)) continue;
      }
      if (seen.has(el)) continue;
      seen.add(el);
      // Un primer filtro barato, antes de calcular su nombre.
      const raw = norm([el.textContent, el.getAttribute('aria-label'), el.getAttribute('placeholder'), el.title, el.tagName === 'INPUT' ? el.value : '', el.labels ? [...el.labels].map((l) => l.textContent).join(' ') : '', el.getAttribute('aria-labelledby') ? nameOf(el) : ''].join(' '));
      if (!raw.includes(want)) continue;
      if (!visible(el)) { hidden++; continue; }
      const names = [nameOf(el), el.getAttribute('placeholder'), el.getAttribute('aria-label')].map(norm);
      const score = names.includes(want) ? 3 : names.some((n) => n.startsWith(want)) ? 2 : names.some((n) => n.includes(want)) ? 1 : 0;
      if (score) scored.push({ el, score });
    }
    if (!scored.length && !field) {
      // Sin control con ese nombre: el elemento más pequeño con ese texto (los manejadores de un
      // `div` lo reciben igual).
      let partial = null;
      for (const root of [document.body, ...roots(document)]) {
        if (!root) continue;
        const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        for (let n = w.nextNode(); n; n = w.nextNode()) {
          if (!norm(n.textContent).includes(want)) continue;
          const el = n.parentElement;
          if (!el || SKIP.has(el.tagName) || !visible(el)) continue;
          if (norm(textOf(el)) === want) return { el, how: `text ${q(text)}`, note: '' };
          partial = partial || el;
        }
      }
      if (partial) return { el: partial, how: `text ${q(text)}`, note: '' };
    }
    if (!scored.length) throw retry(`No ${field ? 'form field' : 'element'} matches the text ${q(text)}${hidden ? ` (${hidden} hidden ${hidden > 1 ? 'ones do' : 'one does'})` : ''}.`);
    scored.sort((a, b) => b.score - a.score);
    const best = scored.filter((x) => x.score === scored[0].score);
    const note = best.length > 1 ? `${best.length} elements match the text ${q(text)}, used the first (pass its ref to pick another)` : '';
    return { el: best[0].el, how: `text ${q(text)}`, note };
  };

  // `{ref}`, `{text}` o `{selector}` → el elemento (entre varios, el primero visible). `start`: la
  // primera referencia libre, por si hay que dar una nueva.
  const find = (t) => {
    // Primer intento de una acción: lo quieta que esté la página se cuenta desde ahora.
    if (!t.attempt && window.__midtermDom) window.__midtermDom.from = performance.now();
    const R = registry(t.start);
    if (t.ref) {
      if (+t.ref.slice(1) <= R.base) throw new Error(`@${t.ref} is from before the page changed (it navigated or reloaded): ${AGAIN}.`);
      const el = R.byRef.get(t.ref)?.deref();
      if (!el) throw new Error(`@${t.ref} is not a ref of this page (it comes from another page, or its element is gone): ${AGAIN}.`);
      if (!el.isConnected) throw new Error(`@${t.ref} is no longer in the page (the element was removed or re-rendered): ${AGAIN}.`);
      return { el, how: '@' + t.ref, note: '' };
    }
    if (t.text) return byText(t.text, !!t.field);
    const sel = String(t.selector || '');
    const all = queryAll(sel);
    if (!all.length) throw retry(`No element matches the selector ${q(sel)}.`);
    const shown = all.filter(visible);
    const note = all.length > 1 ? `${all.length} elements match ${q(sel)}, used the first ${shown.length ? 'visible ' : ''}one` : '';
    return { el: shown[0] || all[0], how: q(sel), note };
  };

  const deepActive = () => {
    let a = document.activeElement;
    for (;;) {
      if (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
      else if (a && (a.tagName === 'IFRAME' || a.tagName === 'FRAME')) {
        const d = frameDoc(a);
        if (d && d.activeElement && d.activeElement !== d.body) a = d.activeElement;
        else break;
      } else break;
    }
    return a || document.body;
  };

  // ───────────── Describir elementos ─────────────

  // El texto de una etiqueta sin el de su campo (un <select> dentro traería todas sus opciones).
  const labelText = (label, control) => {
    if (!label.contains(control)) return textOf(label);
    let s = '';
    for (const n of label.childNodes) {
      if (n === control) continue;
      if (n.nodeType === 3) s += ' ' + n.textContent;
      else if (n.nodeType === 1) s += ' ' + (n.contains(control) ? labelText(n, control) : isField(n) ? '' : textOf(n));
    }
    return s;
  };

  // Su nombre accesible, aproximado.
  const nameOf = (el) => {
    const by = el.getAttribute('aria-labelledby');
    if (by) {
      const t = by.split(/\s+/).map((id) => { const x = el.ownerDocument.getElementById(id); return x ? textOf(x) : ''; }).join(' ');
      if (t.trim()) return t;
    }
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria;
    if (el.tagName === 'LABEL' && el.control) return labelText(el, el.control);
    if (isField(el)) {
      const t = el.labels ? [...el.labels].map((l) => labelText(l, el)).join(' ') : '';
      if (t.trim()) return t;
      return el.title || (el.placeholder ? '' : el.name || '');
    }
    if (el.tagName === 'INPUT') return el.value || el.alt || el.title || ({ submit: 'Submit', reset: 'Reset' })[el.type] || '';
    if (el.isContentEditable) return el.getAttribute('aria-placeholder') ? '' : el.title || '';
    const t = textOf(el);
    if (t.trim()) return t;
    const img = el.querySelector('img[alt]');
    if (img && img.alt.trim()) return img.alt;
    const inner = el.querySelector('[aria-label]');
    if (inner) return inner.getAttribute('aria-label');
    const title = el.querySelector('svg title');
    if (title && title.textContent.trim()) return title.textContent;
    return el.title || el.getAttribute('alt') || '';
  };

  // Para lo que no tiene nombre (botones con solo un icono): id, atributos de test o clases.
  const hint = (el) => {
    if (el.id) return '#' + el.id;
    for (const a of ['data-testid', 'data-test', 'data-cy', 'name']) {
      const v = el.getAttribute(a);
      if (v) return `[${a}=${q(v)}]`;
    }
    const icon = el.querySelector('svg[class], i[class], [class*=icon]');
    const cls = (icon || el).getAttribute('class');
    return cls && cls.trim() ? '.' + cls.trim().split(/\s+/).slice(0, 2).join('.') : '';
  };

  // Qué es, si se puede usar; '' si no.
  const kindOf = (el, tag = el.tagName.toUpperCase(), role = roleOf(el)) => {
    if (ROLES.has(role)) return role;
    if (tag === 'A') return el.hasAttribute('href') ? 'link' : '';
    if (tag === 'BUTTON') return 'button';
    if (tag === 'INPUT') return el.type === 'hidden' ? '' : BUTTON_TYPES.has(el.type) ? 'button' : el.type || 'text';
    if (tag === 'SELECT') return 'select';
    if (tag === 'TEXTAREA') return 'textarea';
    if (tag === 'SUMMARY') return 'summary';
    if (isEditRoot(el)) return 'editable';
    // Una etiqueta cuyo campo está escondido (casillas con otro dibujo): se usa la etiqueta.
    if (tag === 'LABEL') { const c = el.control; return c && !visible(c) ? kindOf(c) : ''; }
    if (tag === 'BODY' || tag === 'HTML' || tag === 'OPTION' || tag === 'IFRAME') return '';
    if (el.hasAttribute('onclick') || (el.hasAttribute('tabindex') && el.tabIndex >= 0)) return 'clickable';
    // Un `div` con cursor de mano suele ser un botón hecho a mano (si su padre no lo tiene ya).
    if (css(el).cursor === 'pointer') {
      const p = el.parentElement;
      if (!p || css(p).cursor !== 'pointer') return 'clickable';
    }
    return '';
  };

  const short = (el) => {
    const kind = kindOf(el) || el.tagName.toLowerCase();
    const n = clip(nameOf(el), 60);
    if (n) return `${kind} ${q(n)}`;
    const h = clip(hint(el), 60);
    return h ? `${kind} ${h}` : kind;
  };
  // Para los mensajes, con su referencia (nueva si no la tenía) para usarla después.
  const who = (el, how) => {
    if (how.startsWith('@')) return `${how} ${short(el)}`;
    const r = '@' + refFor(registry(), el);
    return how.startsWith('text ') ? `${r} ${short(el)}` : `${r} ${short(el)} (${how})`;
  };

  const states = (el, active) => {
    const s = [];
    const ctl = el.tagName === 'LABEL' && el.control ? el.control : el;
    const ac = el.getAttribute('aria-checked');
    if (ctl.tagName === 'INPUT' && (ctl.type === 'checkbox' || ctl.type === 'radio')) s.push(ctl.indeterminate ? 'mixed' : ctl.checked ? 'checked' : 'unchecked');
    else if (ac) s.push(ac === 'true' ? 'checked' : ac === 'mixed' ? 'mixed' : 'unchecked');
    const ex = el.getAttribute('aria-expanded');
    if (ex) s.push(ex === 'true' ? 'expanded' : 'collapsed');
    else if (el.tagName === 'SUMMARY' && el.parentElement && el.parentElement.tagName === 'DETAILS') s.push(el.parentElement.open ? 'expanded' : 'collapsed');
    if (el.getAttribute('aria-pressed') === 'true') s.push('pressed');
    if (el.getAttribute('aria-selected') === 'true') s.push('selected');
    const cur = el.getAttribute('aria-current');
    if (cur && cur !== 'false') s.push('current');
    if (disabled(ctl)) s.push('disabled');
    if (ctl.readOnly && isText(ctl)) s.push('readonly');
    if (ctl.required) s.push('required');
    let bad = el.getAttribute('aria-invalid') === 'true';
    try { bad = bad || ctl.matches(':user-invalid'); } catch {}
    if (bad) s.push('invalid');
    if (ctl === active) s.push('focused');
    return s.length ? ` (${s.join(', ')})` : '';
  };

  const valueOf = (el) => {
    const ctl = el.tagName === 'LABEL' && el.control ? el.control : el;
    if (ctl.tagName === 'SELECT') {
      const opts = [...ctl.options];
      const now = [...ctl.selectedOptions].map((o) => q(clip(o.text, 60)));
      const list = opts.slice(0, 8).map((o) => q(clip(o.text, 40))).join(', ');
      return (now.length ? ` = ${now.join(', ')}` : '') + ` options: ${list}${opts.length > 8 ? `, … (${opts.length} in all)` : ''}`;
    }
    if (ctl.isContentEditable) {
      const t = clip(textOf(ctl), 80);
      return t ? ` = ${q(t)}` : '';
    }
    if (!isField(ctl) || ctl.type === 'checkbox' || ctl.type === 'radio') return '';
    if (ctl.type === 'file') return ctl.files && ctl.files.length ? ` = ${[...ctl.files].map((f) => q(f.name)).join(', ')}` : '';
    if (!ctl.value) return '';
    return ctl.type === 'password' ? ' = "••••"' : ` = ${q(clip(ctl.value, 80))}`;
  };

  const describe = (el, kind, name) => {
    const ph = el.getAttribute('placeholder') || el.getAttribute('aria-placeholder') || (el.isContentEditable && el.getAttribute('data-placeholder'));
    const value = valueOf(el);
    let s = kind;
    if (name) s += ' ' + q(name);
    else if (!ph && !value) { const h = clip(hint(el), 60); s += h ? ` (unnamed ${h})` : ' (unnamed)'; }
    s += value;
    if (ph) s += ` placeholder ${q(clip(ph, 60))}`;
    return s;
  };

  // ───────────── browser_snapshot ─────────────

  // Lo más que se recorre de una página enorme (caracteres del esquema).
  const LIMIT = 300000;

  // El esquema como entradas en orden: cajas (`box`: nav, form, filas…), encabezados (`head`),
  // texto (`line`) y controles (`ctl`, con su referencia). `sig` es lo que se compara entre
  // miradas: sin el valor de los campos (lo escrito no es un cambio que contar). `range`: dónde
  // empieza y acaba `modal`, si está.
  const outline = (root, R, active, modal) => {
    const out = [];
    let size = 0, range = null;
    const add = (t, d, text, sig) => {
      if (!text || size > LIMIT) return;
      out.push({ t, d, text, sig: sig || text });
      size += text.length;
    };
    const control = (el, kind, d) => {
      const r = refFor(R, el), name = clip(nameOf(el), 100), st = states(el, active);
      const href = el.tagName === 'A' && el.hasAttribute('href') ? ` → ${clip(el.getAttribute('href'), 150)}` : '';
      // El foco cambia con cada clic: no cuenta como cambio.
      const same = st.replace(/(, )?focused/, '').replace(' ()', '');
      add('ctl', d, `@${r} ${describe(el, kind, name)}${st}${href}`, `@${r} ${kind} ${name}${same}${href}`);
    };
    const controlsIn = (el, d) => {
      for (const c of el.querySelectorAll(CONTROLS)) {
        if (!visible(c)) continue;
        const k = kindOf(c);
        if (k) control(c, k, d);
      }
    };
    const walk = (node, d) => {
      if (node !== modal) return step(node, d);
      const at = out.length;
      step(node, d);
      range = [at, out.length, d];
    };
    const step = (node, d) => {
      if (size > LIMIT) return;
      if (node.nodeType === 3) { add('line', d, clip(node.textContent, 300)); return; }
      if (node.nodeType !== 1) return;
      const el = node, tag = el.tagName.toUpperCase(), role = roleOf(el);
      if (SKIP.has(tag) || el.getAttribute('aria-hidden') === 'true' || !visible(el)) return;
      if (tag === 'IFRAME' || tag === 'FRAME') {
        const doc = frameDoc(el), src = clip(el.getAttribute('src') || '', 150);
        if (doc && doc.body) { add('box', d, `iframe ${src}:`); walk(doc.body, d + 1); return; }
        add('line', d, `iframe ${src}${doc ? '' : ' (other origin: not readable)'}`);
        return;
      }
      if (/^H[1-6]$/.test(tag) || role === 'heading') {
        add('head', d, `heading ${/^H[1-6]$/.test(tag) ? tag[1] : el.getAttribute('aria-level') || 2}: ${clip(textOf(el), 120)}`);
        controlsIn(el, d + 1);
        return;
      }
      const kind = kindOf(el, tag, role);
      if (kind) {
        control(el, kind, d);
        // Un control nativo es una línea; un widget hecho con otros elementos (una tarjeta
        // pulsable, una opción con estructura) puede llevar más dentro.
        const native = /^(A|BUTTON|INPUT|SELECT|TEXTAREA|SUMMARY|LABEL)$/.test(tag) || kind === 'editable';
        if (!native && el.children.length && !flat(el)) for (const c of kids(el)) walk(c, d + 1);
        return;
      }
      if (tag === 'INPUT') return;
      if (tag === 'IMG') { add('line', d, `img ${q(clip(el.alt, 120))}`); return; }
      if (tag === 'SVG') { const l = el.getAttribute('aria-label'); if (l) add('line', d, `svg ${q(clip(l, 80))}`); return; }
      if (tag === 'TR') {
        add('box', d, '| ' + [...el.cells].map((c) => clip(textOf(c), 60)).join(' | ') + ' |');
        controlsIn(el, d + 1);
        return;
      }
      if (el.children.length && flat(el) && !el.shadowRoot) { add('line', d, clip(textOf(el), 300)); return; }
      // Una etiqueta con su campo: el nombre ya sale en la línea del campo.
      if (tag === 'LABEL' && el.querySelector('input, select, textarea')) { for (const c of el.children) walk(c, d); return; }
      if (BOX.has(tag) || BOX_ROLES.has(role)) {
        const by = el.getAttribute('aria-labelledby');
        const named = el.getAttribute('aria-label') || (by ? by.split(/\s+/).map((id) => textOf(el.ownerDocument.getElementById(id) || {})).join(' ') : '');
        const n = clip(named, 80);
        add('box', d, `${role || tag.toLowerCase()}${n ? ' ' + q(n) : ''}:`);
        for (const c of kids(el)) walk(c, d + 1);
        return;
      }
      for (const c of kids(el)) walk(c, d);
    };
    walk(root, 0);
    return { entries: out, range, huge: size > LIMIT };
  };

  // Las entradas en texto: todas (`full`), los controles (`interactive`) o lo que no está en
  // `seen` (`diff`); en los dos últimos, con las cajas y encabezados que los contienen.
  const render = (entries, mode, seen, max, base = 0) => {
    const lines = [], stack = [];
    let size = 0, cut = false, count = 0, texts = 0;
    const put = (e) => {
      if (size > max) { cut = true; return; }
      const l = '  '.repeat(Math.max(0, e.d - base)) + e.text;
      lines.push(l);
      size += l.length + 1;
    };
    const flush = () => { for (const c of stack) if (!c.shown) { put(c); c.shown = true; } };
    for (const e of entries) {
      // Lo que ya no contiene a `e`: cajas que acaban, el encabezado anterior del mismo nivel.
      while (stack.length) {
        const t = stack[stack.length - 1];
        if (t.d > e.d || (t.d === e.d && (t.t === 'box' || e.t === 'head'))) stack.pop();
        else break;
      }
      const fresh = mode === 'full' || (mode === 'diff' ? !seen.has(e.sig) : e.t === 'ctl');
      if (e.t === 'box' || e.t === 'head') {
        stack.push({ ...e, shown: false });
        if (fresh && mode !== 'interactive') { flush(); count++; }
        continue;
      }
      if (!fresh) continue;
      flush();
      put(e);
      count++;
      if (e.t === 'line') texts++;
    }
    return { text: lines.join('\n'), cut, count, texts };
  };

  // Lo que ha cambiado desde la última mirada (`old`) a la de ahora (`now`).
  const changes = (entries, old, now, max) => {
    const r = render(entries, 'diff', old.sigs, max);
    const out = r.text ? [r.text + (r.cut ? '\n… (more changes: browser_snapshot to see the page)' : '')] : [];
    const gone = [...old.refs].filter(([ref]) => !now.refs.has(ref));
    // Un texto que cambia sale como nuevo: solo cuentan las líneas que se van sin otra en su lugar.
    let lost = -r.texts;
    for (const s of old.texts) if (!now.sigs.has(s)) lost++;
    const parts = gone.slice(0, 5).map(([, t]) => clip(t.replace(/ → .*$/, ''), 80));
    if (gone.length > 5) parts.push(`${gone.length - 5} more controls`);
    if (lost > 0) parts.push(`${lost} line${lost > 1 ? 's' : ''} of text`);
    if (parts.length) out.push(`Gone: ${parts.join('; ')}.`);
    return { text: out.join('\n'), changed: r.count, gone: gone.length };
  };

  // `o`: { ref | selector, mode, max, start (la primera referencia libre) }. `mode`: `full`,
  // `interactive`, `diff` (lo cambiado desde la última mirada a esta página) o `auto` (`diff` o,
  // si es la primera mirada, `interactive`). Cada mirada a toda la página queda como la última.
  const snapshot = (o) => {
    const R = registry(o.start);
    for (const [k, w] of R.byRef) if (!w.deref()) R.byRef.delete(k);
    const max = o.max || 30000, part = !!(o.ref || o.selector);
    let mode = o.mode || 'full', root = document.body, modal = null;
    if (part) {
      try { root = find(o).el; } catch (e) { return { text: plain(e.message), n: R.n, mode }; }
    }
    if (!root) return { text: '(empty page)', n: R.n, mode };
    if (mode === 'auto') mode = R.seen && !part ? 'diff' : 'interactive';
    // Con un diálogo modal abierto, lo de detrás no se puede usar.
    if (mode === 'interactive' && !part) { try { modal = document.querySelector('dialog:modal'); } catch {} }
    const { entries, range, huge } = outline(root, R, deepActive(), modal);
    const old = R.seen;
    if (!part) {
      const refs = new Map(), texts = new Set();
      for (const e of entries) if (e.t === 'ctl') refs.set(e.sig.slice(0, e.sig.indexOf(' ')), e.text); else texts.add(e.sig);
      R.seen = { sigs: new Set(entries.map((e) => e.sig)), refs, texts };
    }
    if (mode === 'diff' && old && !part) return { ...changes(entries, old, R.seen, max), n: R.n, mode };
    if (mode === 'diff') mode = 'interactive';
    let list = entries, base = 0, note = '';
    if (range) {
      list = entries.slice(range[0], range[1]);
      base = range[2];
      note = 'A modal dialog is open: only its content is listed (the rest of the page is inert).';
    }
    let r = render(list, mode, null, max, base);
    // Una página nueva sin controles: entera, para saber qué dice.
    if (o.mode === 'auto' && !r.count) r = render(list, 'full', null, max, base);
    let text = r.text;
    if (r.cut || huge) text += `\n… (truncated: pass a selector to see one part${mode === 'interactive' ? '' : ', or interactive: true for just the controls'})`;
    if (!text) text = mode === 'interactive' ? '(no interactive elements visible)' : '(nothing visible)';
    if (note) text = note + '\n' + text;
    return { text, n: R.n, mode };
  };

  const html = (o) => {
    if (!o.ref && !o.selector) return document.documentElement.outerHTML;
    try { return find(o).el.outerHTML; } catch (e) { return plain(e.message); }
  };

  // ───────────── Ratón ─────────────

  const into = (el) => {
    try { el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); } catch { el.scrollIntoView({ block: 'center', inline: 'center' }); }
  };

  // Lo pone a la vista y devuelve su centro, y qué lo tapa (un aviso de cookies, un modal).
  const pointAt = (el) => {
    into(el);
    const r = el.getBoundingClientRect();
    const x = r.left + r.width / 2, y = r.top + r.height / 2;
    let by = null;
    if (r.width > 0 && r.height > 0) {
      const root = el.getRootNode();
      const hit = (root.elementFromPoint ? root : el.ownerDocument).elementFromPoint(x, y);
      const mine = (h) => h === el || el.contains(h) || h.contains(el) || (el.labels && [...el.labels].some((l) => l.contains(h)));
      if (hit && !mine(hit)) by = hit;
    }
    return { x, y, by };
  };

  // Lo que hace el navegador al pulsar con el ratón: dar el foco a lo enfocable más cercano o
  // quitárselo a quien lo tenga.
  const focusFor = (el) => {
    const doc = el.ownerDocument;
    const f = el.closest(FOCUSABLE);
    if (f && !disabled(f)) { if (doc.activeElement !== f) f.focus({ preventScroll: true }); return; }
    const a = doc.activeElement;
    if (a && a !== doc.body && a.blur) a.blur();
  };

  const mouse = (el, x, y) => {
    const w = win(el);
    const base = { bubbles: true, cancelable: true, composed: true, view: w, clientX: x, clientY: y, screenX: x, screenY: y, button: 0 };
    const P = w.PointerEvent || w.MouseEvent, M = w.MouseEvent;
    const ptr = (o) => ({ ...base, pointerId: 1, pointerType: 'mouse', isPrimary: true, width: 1, height: 1, ...o });
    const fire = (C, type, init) => el.dispatchEvent(new C(type, init));
    return {
      hover() {
        fire(P, 'pointerover', ptr({ buttons: 0 }));
        fire(P, 'pointerenter', ptr({ buttons: 0, bubbles: false }));
        fire(M, 'mouseover', { ...base, buttons: 0 });
        fire(M, 'mouseenter', { ...base, buttons: 0, bubbles: false });
        fire(P, 'pointermove', ptr({ buttons: 0 }));
        fire(M, 'mousemove', { ...base, buttons: 0 });
      },
      click(detail) {
        const down = fire(P, 'pointerdown', ptr({ buttons: 1, pressure: 0.5 }));
        // Si la página cancela `pointerdown`, no hay `mousedown` ni `mouseup` (pero sí `click`).
        const md = down && fire(M, 'mousedown', { ...base, buttons: 1, detail });
        if (md) focusFor(el);
        fire(P, 'pointerup', ptr({ buttons: 0, pressure: 0 }));
        if (down) fire(M, 'mouseup', { ...base, buttons: 0, detail });
        fire(M, 'click', { ...base, buttons: 0, detail });
      },
      dblclick() { fire(M, 'dblclick', { ...base, buttons: 0, detail: 2 }); },
    };
  };

  const invalidField = (form) => [...form.elements].find((e) => e.willValidate && e.validity && !e.validity.valid);
  // Si enviar el formulario desde `el` lo va a parar la validación del navegador.
  const submitIssue = (el) => {
    const form = el.form;
    if (!form || form.noValidate || el.formNoValidate) return '';
    const submits = (el.tagName === 'BUTTON' && el.type === 'submit') || (el.tagName === 'INPUT' && (el.type === 'submit' || el.type === 'image' || isText(el)));
    if (!submits) return '';
    const bad = invalidField(form);
    return bad ? `the browser blocks submitting the form because ${short(bad)} is invalid: ${bad.validationMessage}` : '';
  };

  const click = async (a) => {
    const f = find(a);
    let el = f.el;
    const name = who(el, f.how), notes = f.note ? [f.note] : [];
    if (el.closest('[inert]')) throw retry(`${name} is inert (the page has disabled it, for example behind a modal dialog).`);
    if (disabled(el)) throw retry(`${name} is disabled.`);
    if (!visible(el)) {
      const l = el.labels && [...el.labels].find(visible);
      if (!l) throw retry(`${name} is not visible (display: none, visibility: hidden or inside something closed): open the menu or section that holds it first, or browser_wait for it.`);
      el = l;
      notes.push('it is hidden, so its label was clicked');
    }
    const issue = submitIssue(el);
    const p = pointAt(el);
    if (p.by) notes.push(`${short(p.by)} covers it, so a real click would land there (the events went to the element anyway)`);
    const m = mouse(el, p.x, p.y);
    m.hover();
    m.click(1);
    if (a.double) { m.click(2); m.dblclick(); }
    if (issue) notes.push(issue);
    await tick();
    return `${a.double ? 'Double-clicked' : 'Clicked'} ${name}${notes.length ? ' — ' + notes.join('; ') : ''}.`;
  };

  // ───────────── Escribir ─────────────

  // Con el setter nativo (no el de la instancia, que React y otros vigilan) y luego `input`: así
  // el framework se entera del valor nuevo.
  const nativeSet = (el, prop, v) => {
    const w = win(el);
    const proto = el.tagName === 'TEXTAREA' ? w.HTMLTextAreaElement.prototype : el.tagName === 'SELECT' ? w.HTMLSelectElement.prototype : w.HTMLInputElement.prototype;
    const d = Object.getOwnPropertyDescriptor(proto, prop);
    if (d && d.set) d.set.call(el, v);
    else el[prop] = v;
  };
  const inputEvent = (el, inputType, data) => {
    const w = win(el);
    let e;
    try { e = new w.InputEvent('input', { bubbles: true, composed: true, inputType, data }); } catch { e = new w.Event('input', { bubbles: true, composed: true }); }
    el.dispatchEvent(e);
  };
  const changeEvent = (el) => el.dispatchEvent(new (win(el).Event)('change', { bubbles: true }));
  const selection = (el) => {
    try { if (el.selectionStart != null) return [el.selectionStart, el.selectionEnd]; } catch {}
    return [el.value.length, el.value.length];
  };
  const caretTo = (el, a, b = a) => { try { el.setSelectionRange(a, b); } catch {} };

  // Escribe `s` donde está el cursor, como una tecla.
  const insert = (el, s) => {
    if (el.isContentEditable) { el.ownerDocument.execCommand('insertText', false, s); return; }
    const v = el.value, [a, b] = selection(el);
    if (el.maxLength >= 0 && v.length - (b - a) + s.length > el.maxLength) return;
    nativeSet(el, 'value', v.slice(0, a) + s + v.slice(b));
    caretTo(el, a + s.length);
    inputEvent(el, s === '\n' ? 'insertLineBreak' : 'insertText', s === '\n' ? null : s);
  };

  const erase = (el, back, word) => {
    if (el.isContentEditable) { el.ownerDocument.execCommand(back ? 'delete' : 'forwardDelete', false); return; }
    const v = el.value;
    let [a, b] = selection(el);
    if (a === b) {
      if (back) {
        if (a === 0) return;
        a = word ? v.slice(0, a).replace(/\S+\s*$|\s+$/, '').length : a - 1;
      } else {
        if (b >= v.length) return;
        b = word ? b + (v.slice(b).match(/^\s*\S+|^\s+/) || [''])[0].length : b + 1;
      }
    }
    nativeSet(el, 'value', v.slice(0, a) + v.slice(b));
    caretTo(el, a);
    inputEvent(el, back ? 'deleteContentBackward' : 'deleteContentForward', null);
  };

  const caret = (el, k) => {
    if (el.isContentEditable) {
      const dir = /Left|Up|Home/.test(k.key) ? 'backward' : 'forward';
      const unit = /Up|Down/.test(k.key) ? 'line' : /Home|End/.test(k.key) ? 'lineboundary' : k.alt ? 'word' : 'character';
      try { win(el).getSelection().modify(k.shift ? 'extend' : 'move', dir, unit); } catch {}
      return;
    }
    const [a, b] = selection(el), n = el.value.length, line = el.tagName === 'INPUT';
    let p;
    if (k.key === 'ArrowLeft') p = a === b || k.shift ? Math.max(0, a - 1) : a;
    else if (k.key === 'ArrowRight') p = a === b || k.shift ? Math.min(n, b + 1) : b;
    else if (k.key === 'Home' || (k.key === 'ArrowUp' && line)) p = 0;
    else if (k.key === 'End' || (k.key === 'ArrowDown' && line)) p = n;
    else return;
    if (k.shift) caretTo(el, Math.min(a, p), Math.max(b, p));
    else caretTo(el, p);
  };

  const editText = (el, v, clear) => {
    const root = editRoot(el), doc = root.ownerDocument, sel = win(root).getSelection();
    root.focus({ preventScroll: true });
    const range = doc.createRange();
    range.selectNodeContents(root);
    if (!clear) range.collapse(false);
    sel.removeAllRanges();
    sel.addRange(range);
    // `execCommand` pasa por `beforeinput`/`input` como al escribir: los editores (ProseMirror,
    // Lexical, Slate…) se enteran.
    let ok = false;
    try { ok = v ? doc.execCommand('insertText', false, v) : !clear || doc.execCommand('delete', false); } catch {}
    if (!ok) {
      if (clear) root.textContent = v;
      else root.append(v);
      inputEvent(root, 'insertText', v);
    }
  };

  const BOOL = { true: true, false: false, yes: true, no: false, on: true, off: false, checked: true, unchecked: false, check: true, uncheck: false, 1: true, 0: false };

  const choose = async (el, raw, clear, name, notes) => {
    const opts = [...el.options];
    const norm = (s) => clip(s, 1e6).toLowerCase();
    const pick = (w) => opts.find((o) => o.value === w)
      || opts.find((o) => clip(o.text, 1e6) === clip(w, 1e6))
      || opts.find((o) => norm(o.text) === norm(w))
      || (norm(w) ? opts.find((o) => norm(o.text).includes(norm(w))) : undefined);
    const chosen = (Array.isArray(raw) ? raw : [raw]).map((x) => {
      const w = String(x ?? '');
      const o = pick(w);
      if (!o) {
        const m = `${name} has no option ${q(w)}. Its options: ${opts.slice(0, 30).map((o) => q(clip(o.text, 50))).join(', ')}${opts.length > 30 ? ', …' : ''}.`;
        // Con sus opciones ya puestas no va a aparecer otra: se falla ya. Solo se espera si aún
        // está vacío (o con solo un «Elige…»), o la página dice que las está cargando.
        const loading = !opts.some((x) => !x.disabled && x.value !== '') || el.getAttribute('aria-busy') === 'true';
        throw loading ? retry(m) : new Error(m);
      }
      if (o.disabled) throw new Error(`Option ${q(clip(o.text, 60))} of ${name} is disabled.`);
      return o;
    });
    if (!el.multiple && chosen.length !== 1) throw new Error(`${name} takes exactly one option.`);
    if (visible(el)) into(el);
    el.focus({ preventScroll: true });
    if (el.multiple) {
      if (clear) for (const o of opts) o.selected = false;
      for (const o of chosen) o.selected = true;
    } else nativeSet(el, 'selectedIndex', chosen[0].index);
    el.dispatchEvent(new (win(el).Event)('input', { bubbles: true, composed: true }));
    changeEvent(el);
    await tick();
    const now = [...el.selectedOptions];
    if (!chosen.every((o) => now.includes(o))) notes.push(`it now shows ${now.map((o) => q(clip(o.text, 60))).join(', ') || 'nothing'}: the page changed the selection`);
    return `Selected ${chosen.map((o) => q(clip(o.text, 60))).join(', ')} in ${name}${notes.length ? ' — ' + notes.join('; ') : ''}.`;
  };

  const fill = async (a) => {
    const f = find(a);
    let el = f.el;
    const notes = f.note ? [f.note] : [];
    if (el.tagName === 'LABEL' && el.control) el = el.control;
    const role = roleOf(el);
    if (!isField(el) && !el.isContentEditable && !TOGGLES.has(role)) {
      const inner = el.querySelector(FIELDS) || (el.shadowRoot && el.shadowRoot.querySelector(FIELDS));
      if (!inner) throw new Error(`${who(el, f.how)} is not a form field: fill takes an input, textarea, select, checkbox, radio or contenteditable element (use browser_click for buttons).`);
      el = inner;
    }
    const name = who(el, f.how), tag = el.tagName, type = (el.type || '').toLowerCase();
    if (el.closest('[inert]')) throw retry(`${name} is inert (the page has disabled it, for example behind a modal dialog).`);
    if (disabled(el)) throw retry(`${name} is disabled.`);
    const raw = a.value;

    // Casillas y botones de opción (nativos o ARIA): se pulsan si hace falta.
    const native = tag === 'INPUT' && (type === 'checkbox' || type === 'radio');
    if (native || (!isField(el) && !el.isContentEditable)) {
      const want = BOOL[String(raw).trim().toLowerCase()];
      if (want === undefined) throw new Error(`${name} is a ${native ? type : role}: pass value true or false.`);
      const now = () => (native ? el.checked : el.getAttribute('aria-checked') === 'true');
      if (now() === want) return `${name} was already ${want ? 'checked' : 'unchecked'}.`;
      if (!want && /radio/.test(native ? type : role)) throw new Error(`${name} cannot be unchecked: check another option of its group.`);
      if (visible(el)) { const p = pointAt(el), m = mouse(el, p.x, p.y); m.hover(); m.click(1); }
      else el.click();
      await tick();
      if (now() !== want) notes.push(`it is still ${now() ? 'checked' : 'unchecked'}: the page did not take the change`);
      return `${want ? 'Checked' : 'Unchecked'} ${name}${notes.length ? ' — ' + notes.join('; ') : ''}.`;
    }
    if (type === 'file') throw new Error(`${name} is a file input: pages cannot choose files for it, ask the user to pick the file.`);
    if (tag === 'SELECT') return choose(el, raw, a.clear !== false, name, notes);
    if (el.readOnly) throw new Error(`${name} is read-only.`);

    const v = Array.isArray(raw) ? raw.join(', ') : String(raw ?? '');
    if (visible(el)) into(el);
    el.focus({ preventScroll: true });
    if (el.isContentEditable) editText(el, v, a.clear !== false);
    else {
      const next = a.clear === false ? el.value + v : v;
      nativeSet(el, 'value', next);
      caretTo(el, next.length);
      inputEvent(el, v ? 'insertText' : 'deleteContentBackward', v || null);
      changeEvent(el);
      await tick();
      if (el.value !== next) notes.push(type === 'password' ? 'the page changed the value' : `the field now shows ${q(clip(el.value, 80))}: the page changed or rejected the value`);
    }
    if (a.submit) {
      const did = keyOn(el, ENTER);
      notes.push(did ? `pressed Enter: ${did}` : 'pressed Enter');
      await tick();
    }
    const what = type === 'password' ? `${[...v].length} characters` : q(clip(v, 200));
    const done = a.clear === false ? `Appended ${what} to ${name}` : `Filled ${name} with ${what}`;
    return `${done}${notes.length ? ' — ' + notes.join('; ') : ''}.`;
  };

  // ───────────── Teclas ─────────────

  const ENTER = { key: 'Enter', code: 'Enter', keyCode: 13, shift: false, ctrl: false, alt: false, meta: false };

  const moveFocus = (el, dir) => {
    const doc = el.ownerDocument;
    const all = [...doc.querySelectorAll(FOCUSABLE)].filter((e) => e.tabIndex >= 0 && !disabled(e) && visible(e) && !e.closest('[inert]'));
    const list = [...all.filter((e) => e.tabIndex > 0).sort((x, y) => x.tabIndex - y.tabIndex), ...all.filter((e) => e.tabIndex === 0)];
    if (!list.length) return null;
    const i = list.indexOf(el);
    const next = list[i < 0 ? (dir > 0 ? 0 : list.length - 1) : (i + dir + list.length) % list.length];
    next.focus();
    return next;
  };

  // Enter en un campo de texto de un formulario: lo envía (con su botón, si tiene).
  const implicitSubmit = (el) => {
    const form = el.form;
    const btn = [...form.elements].find((e) => (e.tagName === 'BUTTON' && e.type === 'submit') || (e.tagName === 'INPUT' && (e.type === 'submit' || e.type === 'image')));
    if (btn) {
      if (disabled(btn)) return `the form was not submitted: its submit button ${short(btn)} is disabled`;
      const issue = submitIssue(btn);
      btn.click();
      return `submitted the form (clicked ${short(btn)})${issue ? `, but ${issue}` : ''}`;
    }
    if ([...form.elements].filter((e) => e.tagName === 'INPUT' && isText(e)).length > 1) return 'nothing happened: the form has several fields and no submit button, so Enter does not submit it';
    const issue = submitIssue(el);
    form.requestSubmit();
    return issue ? `the form was not submitted: ${issue.replace(/^the browser blocks submitting the form because /, '')}` : 'submitted the form';
  };

  const canScroll = (e) => e.scrollHeight > e.clientHeight + 1 && /(auto|scroll|overlay)/.test(css(e).overflowY);
  // Lo que se desplaza «la página»: el documento o, en las apps que lo bloquean y desplazan una
  // caja, la caja desplazable más grande a la vista.
  const pageScroller = () => {
    const se = document.scrollingElement || document.documentElement;
    if (se.scrollHeight > se.clientHeight + 1) return se;
    let best = null, area = 0;
    for (const e of document.querySelectorAll('body *')) {
      if (!canScroll(e)) continue;
      const r = e.getBoundingClientRect();
      const s = Math.max(0, Math.min(r.right, innerWidth) - Math.max(r.left, 0)) * Math.max(0, Math.min(r.bottom, innerHeight) - Math.max(r.top, 0));
      if (s > area) { area = s; best = e; }
    }
    return best || se;
  };
  const scrollParent = (el) => {
    for (let e = el.parentElement; e; e = e.parentElement) if (canScroll(e)) return e;
    return pageScroller();
  };
  const isPage = (s) => s === s.ownerDocument.scrollingElement || s === s.ownerDocument.documentElement;
  const viewOf = (s) => (isPage(s) ? win(s).innerHeight : s.clientHeight);
  const scrollTo = (s, top) => { try { s.scrollTo({ top, behavior: 'instant' }); } catch { s.scrollTop = top; } };
  const where = (s) => {
    const h = viewOf(s), top = Math.round(s.scrollTop), max = Math.max(0, Math.round(s.scrollHeight - h));
    const end = max === 0 ? ' (nothing to scroll)' : top >= max - 1 ? ' (the bottom)' : top <= 0 ? ' (the top)' : '';
    return `${isPage(s) ? 'the page' : short(s)} is at y=${top} of ${max}${end}, ${Math.round(h)} px tall view`;
  };

  // Lo que haría el navegador con la tecla (si la página no la ha cancelado). Devuelve qué ha hecho.
  const act = (el, k, printable) => {
    const tag = el.tagName, type = (el.type || '').toLowerCase(), doc = el.ownerDocument;
    const mod = k.ctrl || k.meta || k.alt, text = isText(el), edit = el.isContentEditable;
    if (k.key === 'Tab' && !k.ctrl && !k.meta && !k.alt) {
      const n = moveFocus(el, k.shift ? -1 : 1);
      return n ? `the focus moved to ${short(n)}` : '';
    }
    if (k.key === 'Enter' && !mod) {
      if (tag === 'TEXTAREA') { insert(el, '\n'); return 'inserted a line break'; }
      if (edit) { doc.execCommand(k.shift ? 'insertLineBreak' : 'insertParagraph', false); return 'inserted a line break'; }
      if ((tag === 'A' && el.hasAttribute('href')) || tag === 'BUTTON' || tag === 'SUMMARY' || (tag === 'INPUT' && BUTTON_TYPES.has(type))) {
        const issue = submitIssue(el);
        el.click();
        return `activated it${issue ? `, but ${issue}` : ''}`;
      }
      if (tag === 'INPUT' && el.form) return implicitSubmit(el);
      return '';
    }
    if (k.key === ' ' && !mod && !text && !edit && (tag === 'BUTTON' || tag === 'SUMMARY' || (tag === 'INPUT' && (BUTTON_TYPES.has(type) || type === 'checkbox' || type === 'radio')))) {
      el.click();
      return 'activated it';
    }
    if (text || edit) {
      if (printable) { insert(el, k.key); return `typed ${q(k.key)}`; }
      if ((k.key === 'Backspace' || k.key === 'Delete') && !k.ctrl && !k.meta) { erase(el, k.key === 'Backspace', k.alt); return 'deleted text'; }
      if ((k.meta || k.ctrl) && k.key.toLowerCase() === 'a') {
        if (edit) doc.execCommand('selectAll', false);
        else el.select();
        return 'selected all the text';
      }
      if (/^(Arrow(Left|Right|Up|Down)|Home|End)$/.test(k.key)) caret(el, k);
      return '';
    }
    if (tag === 'SELECT' && !el.multiple && /^Arrow(Up|Down)$/.test(k.key)) {
      const step = k.key === 'ArrowDown' ? 1 : -1;
      let i = el.selectedIndex + step;
      while (el.options[i] && el.options[i].disabled) i += step;
      if (!el.options[i]) return '';
      nativeSet(el, 'selectedIndex', i);
      el.dispatchEvent(new (win(el).Event)('input', { bubbles: true, composed: true }));
      changeEvent(el);
      return `selected ${q(clip(el.options[i].text, 60))}`;
    }
    if (k.key === 'Escape') {
      let d = null, p = null;
      try { d = doc.querySelector('dialog:modal'); p = doc.querySelector('[popover]:popover-open'); } catch {}
      if (p) { p.hidePopover(); return 'closed the popover'; }
      if (d) {
        if (d.dispatchEvent(new (win(d).Event)('cancel', { cancelable: true }))) d.close();
        return 'closed the dialog';
      }
      return '';
    }
    if (mod) return '';
    // Teclas de desplazamiento, sin un campo con el foco.
    const s = el === doc.body || el === doc.documentElement ? pageScroller() : scrollParent(el);
    const h = viewOf(s) * 0.875;
    const to = { ArrowDown: s.scrollTop + 40, ArrowUp: s.scrollTop - 40, PageDown: s.scrollTop + h, PageUp: s.scrollTop - h, ' ': s.scrollTop + (k.shift ? -h : h), Home: 0, End: s.scrollHeight }[k.key];
    if (to === undefined) return '';
    scrollTo(s, to);
    return `scrolled: ${where(s)}`;
  };

  const keyOn = (el, k) => {
    const w = win(el);
    const init = { key: k.key, code: k.code, keyCode: k.keyCode, which: k.keyCode, charCode: 0, shiftKey: !!k.shift, ctrlKey: !!k.ctrl, altKey: !!k.alt, metaKey: !!k.meta, bubbles: true, cancelable: true, composed: true, view: w };
    const fire = (type, extra) => {
      const i = { ...init, ...extra };
      const e = new w.KeyboardEvent(type, i);
      // `keyCode`/`which` (que aún miran muchas librerías) no siempre se pueden poner al crearlo.
      for (const p of ['keyCode', 'which', 'charCode']) if (e[p] !== i[p]) { try { Object.defineProperty(e, p, { get: () => i[p] }); } catch {} }
      return el.dispatchEvent(e);
    };
    const printable = [...k.key].length === 1 && !k.ctrl && !k.meta;
    let go = fire('keydown');
    if (go && (printable || k.key === 'Enter')) {
      const c = printable ? k.key.codePointAt(0) : 13;
      go = fire('keypress', { charCode: c, keyCode: c, which: c });
    }
    const did = go ? act(el, k, printable) : 'the page handled it (it cancelled the key event)';
    fire('keyup');
    return did;
  };

  const press = async (a) => {
    let el, name;
    if (a.ref || a.selector) {
      const f = find(a);
      el = f.el;
      name = who(el, f.how);
      if (disabled(el)) throw retry(`${name} is disabled.`);
      if (deepActive() !== el) {
        if (visible(el)) into(el);
        el.focus({ preventScroll: true });
      }
    } else {
      el = deepActive();
      name = el === el.ownerDocument.body ? 'the page (nothing has the focus)' : short(el);
    }
    const did = keyOn(el, a.key);
    await tick();
    return `Pressed ${a.key.label || a.key.key} on ${name}${did ? ': ' + did : ''}.`;
  };

  // ───────────── browser_scroll ─────────────

  const scroll = (a) => {
    let s;
    if (a.ref || a.selector) {
      const f = find(a);
      if (!a.direction && a.y == null) {
        if (!visible(f.el)) throw retry(`${who(f.el, f.how)} is not visible, so it cannot be scrolled into view.`);
        into(f.el);
        return `Scrolled ${who(f.el, f.how)} into view (its top is now at y=${Math.round(f.el.getBoundingClientRect().top)} of the viewport).`;
      }
      s = canScroll(f.el) || isPage(f.el) ? f.el : scrollParent(f.el);
    } else s = pageScroller();
    let top;
    if (a.y != null) top = Number(a.y);
    else {
      const by = a.amount != null ? Number(a.amount) : Math.round(viewOf(s) * 0.8);
      top = { down: s.scrollTop + by, up: s.scrollTop - by, top: 0, bottom: s.scrollHeight }[a.direction];
      if (top === undefined) throw new Error(`direction must be up, down, top or bottom, not ${q(a.direction)}.`);
    }
    scrollTo(s, top);
    return `Scrolled: ${where(s)}.`;
  };

  // ───────────── browser_wait ─────────────

  const pageText = () => {
    let t = document.body ? document.body.innerText : '';
    for (const r of roots(document)) t += '\n' + (r.body ? r.body.innerText : [...r.children].map(textOf).join('\n'));
    return t;
  };

  // Una comprobación de `browser_wait` (las repite midterm hasta que se cumple o se acaba el tiempo).
  const check = (a) => {
    const parts = [];
    let ok = true;
    const add = (good, info) => { ok = ok && good; parts.push(info); };
    if (a.ref) {
      const el = window.__midtermRefs?.byRef.get(a.ref)?.deref();
      const on = !!(el && el.isConnected && visible(el));
      add(a.gone ? !on : on, `@${a.ref} is ${on ? 'visible' : el && el.isConnected ? 'not visible' : 'gone'}`);
    }
    if (a.selector) {
      const all = queryAll(a.selector), n = all.filter(visible).length;
      add(a.gone ? n === 0 : n > 0, n ? `${q(a.selector)} is visible${n > 1 ? ` (${n} elements)` : ''}` : all.length ? `${q(a.selector)} matches ${all.length} element${all.length > 1 ? 's' : ''}, none visible` : `nothing matches ${q(a.selector)}`);
    }
    if (a.text) {
      const norm = (s) => String(s).replace(/\s+/g, ' ').trim().toLowerCase();
      const has = norm(pageText()).includes(norm(a.text));
      add(a.gone ? !has : has, `the text ${q(a.text)} is ${has ? '' : 'not '}on the page`);
    }
    if (a.network_idle) {
      const N = window.__midtermNet, now = performance.now();
      const busy = N ? N.inflight : 0, quiet = N ? now - N.last : Infinity, loading = document.readyState !== 'complete';
      const idle = !busy && !loading && quiet >= (a.quiet_ms || 500);
      let info = idle ? 'the network is idle' : loading ? 'the document is still loading' : 'a request has just finished';
      if (busy) info = `${busy} request${busy > 1 ? 's' : ''} in flight: ` + [...N.active.values()].slice(0, 3).map((r) => `${r.m} ${clip(r.u, 100)} (${((now - r.t) / 1000).toFixed(1)} s)`).join(', ');
      add(idle, info);
    }
    return JSON.stringify({ ok, info: parts.join('; ') });
  };

  // Mientras dura una acción: si empieza a cargar otra página (Navigation API). Así midterm solo
  // espera a una carga cuando la hay. `nav` es null si este WebKit no tiene la API.
  const watch = () => {
    const N = window.navigation, seen = [];
    const on = (e) => seen.push(e);
    if (!N || !N.addEventListener) return () => ({ nav: null });
    N.addEventListener('navigate', on);
    return () => {
      N.removeEventListener('navigate', on);
      return { nav: seen.some((e) => !e.defaultPrevented && !(e.destination && e.destination.sameDocument)) };
    };
  };

  // ───────────── browser_screenshot ─────────────

  // Lo que ocupa el elemento en la vista (a la vista y con un margen), para capturar solo eso.
  const rect = (a) => {
    const f = find(a);
    if (!visible(f.el)) throw retry(`${who(f.el, f.how)} is not visible, so there is nothing to capture.`);
    into(f.el);
    let r = f.el.getBoundingClientRect(), x = r.left, y = r.top;
    // Dentro de un iframe, sus coordenadas son las del iframe.
    for (let w = win(f.el); w !== window && w.frameElement; w = w.parent) {
      const fr = w.frameElement.getBoundingClientRect();
      x += fr.left + w.frameElement.clientLeft;
      y += fr.top + w.frameElement.clientTop;
    }
    const pad = 8, left = Math.max(0, x - pad), top = Math.max(0, y - pad);
    const right = Math.min(innerWidth, x + r.width + pad), bottom = Math.min(innerHeight, y + r.height + pad);
    if (right <= left || bottom <= top) throw retry(`${who(f.el, f.how)} is outside the view.`);
    return JSON.stringify({ rect: [left, top, right - left, bottom - top], what: who(f.el, f.how), n: window.__midtermRefs.n });
  };

  return { snapshot, html, click, fill, press, scroll, check, watch, rect };
})()
