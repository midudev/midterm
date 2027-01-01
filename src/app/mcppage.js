// Lo que hacen dentro de la página las herramientas del navegador para los agentes (ver
// `app/mcpglue.rs`): el esquema con referencias `@eN` (`snapshot`), `click`, `fill`, `press`,
// `scroll` y las comprobaciones de `browser_wait` (`check`).
//
// WebKit la instala una vez por documento y la inicializa al usarla. Las referencias se comparten
// entre agentes, pero cada conexión compara con su propia última vista. Las peticiones se cuentan
// en `__midtermNet` (ver `CONSOLE_JS` en `web/macos.rs`).
//
// Los errores (`throw new Error(…)`) le llegan al agente tal cual: deben decirle qué hacer. Los que
// pueden arreglarse solos esperando (no existe aún, no se ve, está desactivado) van con `retry`:
// midterm repite la acción un rato antes de darlos por buenos.
// Los eventos son sintéticos (`isTrusted` falso): lo que el navegador haría por su cuenta con uno
// de verdad (mover el foco, escribir, enviar el formulario) se hace aquí a mano.
(() => {
  const boundary = (s, i) => i > 0 && i < s.length && /[\uDC00-\uDFFF]/.test(s[i]) ? i - 1 : i;
  const clip = (s, n) => {
    s = String(s ?? '').replace(/\s+/g, ' ').trim();
    return s.length > n ? s.slice(0, boundary(s, n)) + '…' : s;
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
  const plain = (msg) => msg.startsWith(RETRY) || msg.startsWith(GAVE_UP) ? msg.slice(1) : msg;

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
    if (el.matches(':disabled')) return true;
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
    if (found.some(visible)) return found;
    for (const r of roots(document)) for (const el of r.querySelectorAll(sel)) found.push(el);
    return found;
  };

  // `start`: la primera referencia libre (sigue de página en página); las de hasta `base` son de
  // páginas anteriores.
  const registry = (start = 0) => {
    let R = window.__midtermRefs;
    if (!R) {
      R = { n: start, base: start, byRef: new Map(), byEl: new WeakMap(), views: new Map() };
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
    const pool = [], nested = roots(document);
    for (const root of [document, ...nested]) for (const el of root.querySelectorAll(sel)) pool.push(el);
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
      if (!raw.includes(want) && !norm(el.name).includes(want) && !el.querySelector('img[alt],[aria-label]')) continue;
      const styledToggle = field && ['checkbox', 'radio'].includes(el.type) && el.labels && [...el.labels].some(visible);
      if (!visible(el) && !styledToggle) { hidden++; continue; }
      const names = [nameOf(el), el.getAttribute('placeholder'), el.getAttribute('aria-label'), el.name, !field && !isField(el) ? textOf(el) : ''].map(norm);
      const score = names.includes(want) ? 3 : names.some((n) => n.startsWith(want)) ? 2 : names.some((n) => n.includes(want)) ? 1 : 0;
      if (score) scored.push({ el, score });
    }
    if (!scored.length && !field) {
      // Sin control con ese nombre: el elemento más pequeño con ese texto (los manejadores de un
      // `div` lo reciben igual).
      let partial = null;
      for (const root of [document.body, ...nested]) {
        if (!root) continue;
        const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        for (let n = w.nextNode(); n; n = w.nextNode()) {
          if (!norm(n.textContent).includes(want)) continue;
          const el = n.parentElement;
          if (!el || SKIP.has(el.tagName) || !visible(el)) continue;
          if (norm(textOf(el)) === want) return { el, how: `text ${q(text)}`, note: '', exact: true };
          partial = partial || el;
        }
      }
      if (partial) return { el: partial, how: `text ${q(text)}`, note: '' };
    }
    if (!scored.length) throw retry(`No ${field ? 'form field' : 'element'} matches the text ${q(text)}${hidden ? ` (${hidden} hidden ${hidden > 1 ? 'ones do' : 'one does'})` : ''}.`);
    scored.sort((a, b) => b.score - a.score);
    const best = scored.filter((x) => x.score === scored[0].score);
    const note = best.length > 1 ? `${best.length} elements match the text ${q(text)}, used the first (pass its ref to pick another)` : '';
    return { el: best[0].el, how: `text ${q(text)}`, note, exact: best[0].score === 3 };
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
      return { el, how: '@' + t.ref, note: '', exact: true };
    }
    if (t.text) return byText(t.text, !!t.field);
    const sel = String(t.selector || '');
    const all = queryAll(sel);
    if (!all.length) throw retry(`No element matches the selector ${q(sel)}.`);
    const shown = all.filter(visible);
    const note = all.length > 1 ? `${all.length} elements match ${q(sel)}, used the first ${shown.length ? 'visible ' : ''}one` : '';
    return { el: shown[0] || all[0], how: q(sel), note, exact: all.length === 1 };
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
      const t = by.split(/\s+/).map((id) => { const x = el.getRootNode().getElementById?.(id); return x ? textOf(x) : ''; }).join(' ');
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
    try { bad = bad || ctl.matches(':user-invalid'); } catch { /* Sin :user-invalid. */ }
    if (bad) s.push('invalid');
    if (ctl === active) s.push('focused');
    return s.length ? ` (${s.join(', ')})` : '';
  };

  const optionName = (o) => o.getAttribute('label') || o.text;
  const disabledOption = (o) => o.disabled || (o.parentElement?.tagName === 'OPTGROUP' && o.parentElement.hasAttribute('disabled'));
  const selectedOptions = (el) => el.multiple ? [...el.selectedOptions] : el.selectedIndex < 0 ? [] : [el.options[el.selectedIndex]];
  const valueOf = (el, brief) => {
    const ctl = el.tagName === 'LABEL' && el.control ? el.control : el;
    if (ctl.tagName === 'SELECT') {
      const opts = ctl.options, selected = selectedOptions(ctl);
      const names = (xs, n) => {
        const out = [];
        for (let i = 0; i < Math.min(8, xs.length); i++) out.push(q(clip(optionName(xs[i]), n)));
        return out.join(', ') + (xs.length > 8 ? `, … (${xs.length} in all)` : '');
      };
      const now = selected.length ? ` = ${names(selected, 60)}` : '';
      return now + (brief && opts.length > 5 ? ` (${opts.length} options)` : ` options: ${names(opts, 40)}`);
    }
    if (ctl.isContentEditable) {
      const t = clip(textOf(ctl), 80);
      if (brief && t) return ' (filled)';
      return t ? ` = ${q(t)}` : '';
    }
    if (!isField(ctl) || ctl.type === 'checkbox' || ctl.type === 'radio') return '';
    if (brief && ctl.value && (isText(ctl) || ctl.type === 'file')) return ' (filled)';
    if (ctl.type === 'file') return ctl.files && ctl.files.length ? ` = ${[...ctl.files].map((f) => q(f.name)).join(', ')}` : '';
    if (!ctl.value) return '';
    return ctl.type === 'password' ? ' = "••••"' : ` = ${q(clip(ctl.value, 80))}`;
  };

  const describe = (el, kind, name, ph, brief) => {
    const value = valueOf(el, brief);
    let s = kind;
    if (name) s += ' ' + q(name);
    else if (brief && ph) s += ' ' + q(ph);
    else if (!ph && !value) { const h = clip(hint(el), 60); s += h ? ` (unnamed ${h})` : ' (unnamed)'; }
    s += value;
    if (ph && (name || !brief)) s += ` placeholder ${q(ph)}`;
    return s;
  };

  // ───────────── browser_snapshot ─────────────

  // Lo más que se recorre de una página enorme. Se cuenta la estructura antes de darle
  // formato para que las vistas completa, compacta y de cambios cubran los mismos nodos.
  const LIMIT = 300000;

  // El esquema como entradas en orden: cajas (`box`: nav, form, filas…), encabezados (`head`),
  // texto (`line`) y controles (`ctl`, con su referencia). `sig` es lo que se compara entre
  // miradas: sin el valor de los campos (lo escrito no es un cambio que contar). `range`: dónde
  // empieza y acaba `modal`, si está.
  const outline = (root, R, active, modal, brief, known) => {
    const out = [];
    let size = 0, range = null;
    const add = (t, d, text, sig, compact) => {
      if (!text || size > LIMIT) return;
      const entry = { t, d, text, sig: sig || t + ':' + text, compact };
      out.push(entry);
      size += t === 'ctl' ? Math.max(48, sig.length) : text.length;
      return entry;
    };
    const control = (el, kind, d) => {
      const r = refFor(R, el), name = clip(nameOf(el), 100), st = states(el, active);
      const placeholder = el.getAttribute('placeholder') || el.getAttribute('aria-placeholder') || (el.isContentEditable && el.getAttribute('data-placeholder'));
      const ph = placeholder && norm(placeholder) !== norm(name) ? clip(placeholder, 60) : '';
      const href = el.tagName === 'A' && el.hasAttribute('href') ? ` → ${clip(el.getAttribute('href'), 150)}` : '';
      // El foco cambia con cada clic: no cuenta como cambio.
      const same = st.replace(/(, )?focused/, '').replace(' ()', '');
      const label = `@${r} ${kind} ${name || ph}${same}`;
      const selection = el.tagName === 'SELECT' ? `#${el.options.length}:${selectedOptions(el).map(o => o.index).join(',')}` : '';
      const sig = label + (name && ph ? ' placeholder ' + ph : '') + href + selection;
      // Si ya estaba, no se va a imprimir en las diferencias. Evita leer campos y listas
      // enteras solo para descartarlos. Los filtros sí necesitan la línea completa.
      const line = known?.has(sig) ? label : `@${r} ${describe(el, kind, name, ph, brief)}${st}`;
      // Las direcciones se conservan en la vista completa y al cambiar un enlace.
      const entry = add('ctl', d, line + href, sig, href && name ? line : null);
      if (entry) {
        entry.ref = '@' + r;
        entry.label = label;
        if (el.tagName === 'SELECT') size += Math.min(8, el.options.length) * 44;
      }
      return name;
    };
    const controlsIn = (el, d) => {
      const controls = [];
      for (const c of el.querySelectorAll(CONTROLS)) {
        if (size > LIMIT) break;
        if (!visible(c) || c.getAttribute('aria-hidden') === 'true') continue;
        const k = kindOf(c);
        if (k) controls.push({ el: c, name: control(c, k, d) });
      }
      return controls;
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
        const level = /^H[1-6]$/.test(tag) ? tag[1] : clip(el.getAttribute('aria-level') || 2, 4);
        const title = clip(textOf(el), 120);
        const head = add('head', d, `heading ${level}: ${title}`);
        const controls = controlsIn(el, d + 1);
        // En los listados de noticias el propio título suele ser el enlace.
        if (controls.length === 1 && title && controls[0].name === title) {
          const link = out[out.length - 1];
          head.compact = '';
          link.compact = `h${level} ${link.compact || link.text}`;
        }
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
      // Una confirmación puede ser la única señal del resultado de un lote. Se conserva
      // también al listar los controles, sin duplicar los que contiene una región dinámica.
      if ((tag === 'OUTPUT' || role === 'status' || role === 'alert' || /^(polite|assertive)$/.test(el.getAttribute('aria-live'))) && !el.shadowRoot && flat(el)) {
        const message = clip(textOf(el), 240);
        if (message) add('status', d, `${role || 'status'}: ${message}`);
        return;
      }
      if (tag === 'IMG') { if (el.alt || el === root) add('line', d, `img ${q(clip(el.alt, 120))}`); return; }
      if (tag === 'SVG') { const l = el.getAttribute('aria-label'); if (l) add('line', d, `svg ${q(clip(l, 80))}`); return; }
      if (tag === 'TR') {
        const cells = [...el.cells].map((c) => clip(textOf(c), 60));
        const row = add('row', d, '| ' + cells.join(' | ') + ' |');
        const controls = controlsIn(el, d + 1);
        row.controls = controls.length;
        // Los botones al final de una fila se describen debajo con su referencia.
        for (let i = controls.length - 1; i >= 0 && cells.length > 1; i--) {
          const { el: c, name } = controls[i];
          if (!name || name !== cells[cells.length - 1] || !el.cells[cells.length - 1].contains(c)) break;
          cells.pop();
        }
        if (cells.length < el.cells.length) row.compact = '| ' + cells.join(' | ') + ' |';
        return;
      }
      if (tag === 'LABEL' && el !== root && el.control && visible(el.control) && !el.contains(el.control) && flat(el) && norm(textOf(el)) === norm(nameOf(el.control))) return;
      if (el.children.length && flat(el) && !el.shadowRoot) { add('line', d, clip(textOf(el), 300)); return; }
      // Una etiqueta con su campo: el nombre ya sale en la línea del campo.
      if (tag === 'LABEL' && el.querySelector('input, select, textarea')) { for (const c of el.children) walk(c, d); return; }
      if (BOX.has(tag) || BOX_ROLES.has(role)) {
        const by = el.getAttribute('aria-labelledby');
        const named = el.getAttribute('aria-label') || (by ? by.split(/\s+/).map((id) => textOf(el.getRootNode().getElementById(id) || {})).join(' ') : '');
        const n = clip(named, 80);
        const box = add('box', d, `${role || tag.toLowerCase()}${n ? ' ' + q(n) : ''}:`);
        const at = out.length;
        for (const c of kids(el)) walk(c, d + 1);
        if (!n && !role && tag === 'ARTICLE' && out[at]?.t === 'head' && out[at].compact === '') box.compact = '';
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
      if (mode === 'interactive' && e.compact === '') return;
      if (size > max) { cut = true; return; }
      const l = '  '.repeat(Math.max(0, Math.min(12, e.d - base))) + (mode === 'interactive' && e.compact || e.text);
      lines.push(l);
      size += l.length + 1;
    };
    const flush = () => { for (const c of stack) if (!c.shown) { put(c); c.shown = true; } };
    for (const e of entries) {
      if (cut && mode !== 'diff') break;
      // Lo que ya no contiene a `e`: cajas que acaban, el encabezado anterior del mismo nivel.
      while (stack.length) {
        const t = stack[stack.length - 1];
        if (t.d > e.d || (t.d === e.d && (t.t !== 'head' || e.t === 'head'))) stack.pop();
        else break;
      }
      // Las líneas repetidas también cuentan: añadir una segunda fila igual es un cambio.
      const remaining = seen?.get(e.sig) || 0;
      if (remaining) seen.set(e.sig, remaining - 1);
      const fresh = !e.skip && (mode === 'full' || (mode === 'diff' ? !remaining : e.t === 'ctl' || e.t === 'status'));
      if (e.t === 'box' || e.t === 'head' || e.t === 'row') {
        if (fresh && e.t !== 'box') texts++;
        stack.push({ ...e, shown: false });
        if (fresh && mode !== 'interactive') { flush(); count++; }
        continue;
      }
      if (!fresh) continue;
      flush();
      put(e);
      count++;
      if (e.t === 'line' || e.t === 'status') texts++;
    }
    return { text: lines.join('\n'), cut, count, texts };
  };

  // Al mover una fila al principio, las posiciones de las demás también cambian. Describe
  // solo el bloque movido y su destino. Si hay altas o bajas ya las describe el esquema.
  const orderChange = (old, now, max) => {
    if (old.size !== now.size || now.size < 2) return '';
    const before = old.keys();
    let start = 0;
    for (const ref of now.keys()) {
      if (before.next().value !== ref) break;
      start++;
    }
    if (start === now.size) return '';
    const a = [...old.keys()], b = [...now.keys()];
    let end = b.length;
    while (a[end - 1] === b[end - 1]) end--;
    // Un traslado intercambia dos tramos contiguos. El más corto basta para describirlo.
    const pivot = a.indexOf(b[start], start);
    if (pivot < 0) return '';
    let rotation = true, pos = pivot;
    for (let i = start; i < end; i++) {
      if (!old.has(b[i])) return '';
      if (b[i] !== a[pos]) rotation = false;
      if (++pos === end) pos = start;
    }
    if (rotation) {
      const front = end - pivot, back = pivot - start;
      if (front <= back) end = start + front;
      else start += front;
    }
    let text = rotation ? `Moved to #${start + 1}:` : `Order from #${start + 1}:`;
    for (let i = start; i < end; i++) {
      if (text.length + 1 + b[i].length > Math.min(max, 300)) return text + ' … (more: browser_snapshot)';
      text += ' ' + b[i];
    }
    return text;
  };

  // Sin referencias (p. ej. una tabla de datos) también se puede ordenar la página.
  // Muestra el inicio del tramo que cambió, sin volver a exponer valores de campos.
  const reordered = (entries, a, b, start, max) => {
    let end = b.length;
    while (end > start && a[end - 1] === b[end - 1]) end--;
    const preview = [];
    let i = 0;
    for (const e of entries) {
      if (e.skip || i++ < start) continue;
      preview.push(e.ref || e.text);
      if (i === end || preview.length === 3) break;
    }
    return clip('Order changed: ' + preview.join(' → '), Math.min(max, 200));
  };

  // Lo que ha cambiado desde la última mirada (`old`) a la de ahora (`now`).
  const changes = (entries, old, now, max) => {
    const a = old.sequence, b = now.sequence;
    let first = 0;
    if (a.length === b.length) {
      while (first < b.length && a[first] === b[first]) first++;
      if (first === b.length) return { text: '' };
    }
    const order = orderChange(old.refs, now.refs, max);
    if (a.length === b.length && old.sigs.size === now.sigs.size) {
      let same = true;
      for (const [s, n] of now.sigs) if (old.sigs.get(s) !== n) { same = false; break; }
      if (same) return { text: order || reordered(entries, a, b, first, max) };
    }
    const r = render(entries, 'diff', old.sigs, max);
    const out = r.text ? [r.text] : [];
    if (order) out.push(order);
    const parts = [];
    let gone = 0;
    for (const [ref, label] of old.refs) {
      if (now.refs.has(ref)) continue;
      if (++gone <= 5) parts.push(clip(label, 80));
    }
    // Un texto que cambia sale como nuevo: solo cuentan las líneas que se van sin otra en su lugar.
    let lost = -r.texts;
    for (const [s, n] of old.sigs) if (s.startsWith('line:') || s.startsWith('head:') || s.startsWith('status:') || s.startsWith('row:')) lost += n;
    if (gone > 5) parts.push(`${gone - 5} more controls`);
    if (lost > 0) parts.push(`${lost} line${lost > 1 ? 's' : ''} of text`);
    if (parts.length) out.push(`Gone: ${parts.join('; ')}.`);
    const text = out.join('\n');
    return { text: text.length > max || r.cut ? text.slice(0, boundary(text, max)) + '\n… (more: browser_snapshot)' : text };
  };

  // El offset es opaco para el agente. Evita partir un par UTF-16 y prefiere líneas completas.
  const chunk = (s, o, more = false) => {
    const start = boundary(s, o.offset || 0);
    if (start >= s.length) return start ? '(end)' : '';
    let end = boundary(s, start + o.max);
    if (end === start) end += 2;
    if (end >= s.length && !more) return s.slice(start);
    const line = s.lastIndexOf('\n', end - 1);
    if (line > start + o.max / 2) end = line + 1;
    const same = [o.ref || o.selector ? 'selector' : '', o.filter ? 'filter' : ''].filter(Boolean).join(' and ');
    const mode = o.mode === 'interactive' ? 'interactive:true,' : o.mode === 'html' ? 'html:true,' : '';
    return s.slice(start, end) + `\n… ${same ? 'keep ' + same + ', ' : ''}browser_snapshot(${mode}offset:${end})`;
  };

  // La vista de una parte no reemplaza la del documento. Mantener pocas vistas por página
  // limita la memoria aunque se conecten muchos agentes o se consulten muchos selectores.
  const snapshot = (o) => {
    const R = registry(o.start);
    for (const [k, w] of R.byRef) if (!w.deref()) R.byRef.delete(k);
    const max = o.max || 6000, part = !!(o.ref || o.selector);
    let mode = o.mode || 'full', root = document.body, modal = null;
    if (part) {
      try { root = find(o).el; } catch (e) { throw new Error(plain(e.message), { cause: e }); }
    }
    if (!root) return { text: '(empty page)', n: R.n, mode };
    const filter = norm(o.filter);
    const key = JSON.stringify([o.client || 0, o.ref, o.selector, filter]);
    const old = R.views.get(key);
    if (mode === 'auto') mode = old ? 'diff' : 'interactive';
    if (mode === 'diff' && !old) mode = 'full';
    if (mode === 'interactive' && !part) { try { modal = document.querySelector('dialog:modal'); } catch { /* Sin :modal. */ } }
    const known = mode === 'diff' && !filter ? old.sigs : null;
    const { entries, range, huge } = outline(root, R, deepActive(), modal, mode === 'interactive' || o.mode === 'auto', known);
    const refs = new Map(), sigs = new Map(), sequence = [];
    let rowControls = 0;
    for (const e of entries) {
      // Se dejan en su sitio para conservar los encabezados que rodean cada coincidencia.
      if (filter) {
        // Al buscar una fila por su texto hacen falta las referencias de sus botones.
        if (rowControls) rowControls--;
        else if (!norm(e.text).includes(filter)) { e.skip = true; continue; }
        else rowControls = e.controls || 0;
      }
      sigs.set(e.sig, (sigs.get(e.sig) || 0) + 1);
      sequence.push(e.sig);
      if (e.t === 'ctl') refs.set(e.ref, e.label);
    }
    const now = { sigs, refs, sequence, url: document.URL, title: document.title };
    R.views.delete(key);
    R.views.set(key, now);
    if (R.views.size > 8) R.views.delete(R.views.keys().next().value);
    if (mode === 'diff') {
      let { text } = changes(entries, old, now, max);
      if (huge && text) text += '\n… (partial: narrow with selector)';
      else if (huge && o.mode === 'diff') text = 'No changes in partial view.';
      const samePage = old.url === now.url && old.title === now.title;
      return { text, n: R.n, mode, samePage };
    }
    let list = entries, base = 0, note = '';
    if (range) {
      list = entries.slice(range[0], range[1]);
      base = range[2];
      note = 'Modal open.\n';
    }
    const limit = max + (o.offset || 0);
    let r = render(list, mode, null, limit, base);
    if (o.mode === 'auto' && !r.count) {
      mode = 'full';
      r = render(list, mode, null, limit, base);
    }
    const empty = filter ? '(no matches)' : mode === 'interactive' ? '(no visible controls)' : '(nothing visible)';
    let text = chunk(note + (r.text || empty), { ...o, mode, max }, r.cut);
    if (huge) text += '\n… (partial: narrow with selector)';
    return { text, n: R.n, mode };
  };

  const html = (o) => {
    try {
      const el = o.ref || o.selector ? find(o).el : document.documentElement;
      return chunk(el.outerHTML, { ...o, mode: 'html' });
    } catch (e) { throw new Error(plain(e.message), { cause: e }); }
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

  // Da el foco a `to`, o se lo quita a quien lo tenga si es nulo. El teclado sigue en el terminal
  // (ver `become_first_responder` en `ffi::web`), y a una página que no lo tiene WebKit solo le
  // manda `focusin` y `focusout`: los `focus` y `blur` que falten se ponen aquí.
  const moveTo = (to, options = { preventScroll: true }) => {
    const old = deepActive(), from = old && old !== old.ownerDocument.body && old !== to ? old : null;
    const got = new Set(), note = (e) => got.add(e.type);
    from?.addEventListener('blur', note);
    to?.addEventListener('focus', note);
    if (to) to.focus(options);
    else from?.blur?.();
    from?.removeEventListener('blur', note);
    to?.removeEventListener('focus', note);
    const now = deepActive();
    const fire = (el, type, other) => {
      const relatedTarget = other && other.ownerDocument === el.ownerDocument ? other : null;
      el.dispatchEvent(new (win(el).FocusEvent)(type, { composed: true, relatedTarget }));
    };
    if (from && from !== now && !got.has('blur')) fire(from, 'blur', to);
    if (to && to === now && old !== to && !got.has('focus')) fire(to, 'focus', from);
  };

  // Lo que hace el navegador al pulsar con el ratón: dar el foco a lo enfocable más cercano o
  // quitárselo a quien lo tenga.
  const focusFor = (el) => {
    const f = el.closest(FOCUSABLE);
    if (!f || disabled(f)) moveTo(null);
    else if (el.ownerDocument.activeElement !== f) moveTo(f);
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
  // El lote ya confirma cuántos pasos completó. Las coincidencias parciales, ambigüedades
  // y avisos siempre se describen para que el agente pueda comprobar lo que ha ocurrido.
  const done = (a, f, verb, name, notes) => {
    if (notes.length) return `${verb} ${name} — ${notes.join('; ')}.`;
    if (a.batch && f.exact) return '';
    return `${verb} ${a.ref ? '@' + a.ref : name}.`;
  };
  // Si enviar el formulario desde `el` lo va a parar la validación del navegador.
  const submitIssue = (el, implicit = false) => {
    const form = el.form;
    if (!form || form.noValidate || el.formNoValidate) return '';
    const submits = (el.tagName === 'BUTTON' && el.type === 'submit') || (el.tagName === 'INPUT' && (el.type === 'submit' || el.type === 'image' || (implicit && isText(el))));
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
    return done(a, f, a.double ? 'Double-clicked' : 'Clicked', name, notes);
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
  const inputEvent = (el, inputType, data, before = false) => {
    const w = win(el);
    const name = before ? 'beforeinput' : 'input';
    const init = { bubbles: true, composed: true, cancelable: before, inputType, data };
    let e;
    try { e = new w.InputEvent(name, init); } catch { e = new w.Event(name, init); }
    return el.dispatchEvent(e);
  };
  const changeEvent = (el) => el.dispatchEvent(new (win(el).Event)('change', { bubbles: true }));
  const selection = (el) => {
    try { if (el.selectionStart != null) return [el.selectionStart, el.selectionEnd]; } catch { /* Campo sin selección. */ }
    return [el.value.length, el.value.length];
  };
  const caretTo = (el, a, b = a, dir = 'none') => { try { el.setSelectionRange(a, b, dir); } catch { /* Campo sin selección. */ } };

  // El navegador mueve el cursor por grafemas, no por unidades UTF-16. Un emoji con un
  // modificador o una letra con acento combinado se borran juntos.
  let segmenter;
  const stepText = (s, i, back, word) => {
    if (back && !i || !back && i >= s.length) return i;
    if (word) return back ? s.slice(0, i).replace(/\S+\s*$|\s+$/, '').length : i + (s.slice(i).match(/^\s*\S+|^\s+/) || [''])[0].length;
    segmenter ??= new Intl.Segmenter(undefined, { granularity: 'grapheme' });
    const part = segmenter.segment(s).containing(back ? i - 1 : i);
    return back ? part.index : part.index + part.segment.length;
  };

  // Escribe `s` donde está el cursor, como una tecla.
  const insert = (el, s) => {
    if (el.isContentEditable) { el.ownerDocument.execCommand('insertText', false, s); return ''; }
    const v = el.value, [a, b] = selection(el);
    if (el.maxLength >= 0 && v.length - (b - a) + s.length > el.maxLength) return 'maxlength reached';
    const type = s === '\n' ? 'insertLineBreak' : 'insertText', data = s === '\n' ? null : s;
    if (!inputEvent(el, type, data, true)) return 'the page cancelled beforeinput';
    nativeSet(el, 'value', v.slice(0, a) + s + v.slice(b));
    caretTo(el, a + s.length);
    inputEvent(el, type, data);
    return '';
  };

  const erase = (el, back, word) => {
    if (el.isContentEditable) { el.ownerDocument.execCommand(back ? 'delete' : 'forwardDelete', false); return 'deleted text'; }
    const v = el.value;
    let [a, b] = selection(el);
    if (a === b) {
      if (back) a = stepText(v, a, true, word);
      else b = stepText(v, b, false, word);
      if (a === b) return 'nothing to delete';
    }
    const type = 'delete' + (word ? 'Word' : 'Content') + (back ? 'Backward' : 'Forward');
    if (!inputEvent(el, type, null, true)) return 'the page cancelled beforeinput';
    nativeSet(el, 'value', v.slice(0, a) + v.slice(b));
    caretTo(el, a);
    inputEvent(el, type, null);
    return 'deleted text';
  };

  const caret = (el, k) => {
    if (el.isContentEditable) {
      const dir = /Left|Up|Home/.test(k.key) ? 'backward' : 'forward';
      const unit = /Up|Down/.test(k.key) ? 'line' : /Home|End/.test(k.key) ? 'lineboundary' : k.alt ? 'word' : 'character';
      try { win(el).getSelection().modify(k.shift ? 'extend' : 'move', dir, unit); } catch { /* Sin Selection.modify. */ }
      return;
    }
    const [a, b] = selection(el), value = el.value;
    const backward = el.selectionDirection === 'backward';
    const anchor = backward ? b : a, pos = backward ? a : b;
    const left = k.key === 'ArrowLeft', right = k.key === 'ArrowRight';
    let p;
    if ((left || right) && !k.meta) {
      p = a !== b && !k.shift ? (left ? a : b) : stepText(value, pos, left, k.alt || k.ctrl);
    } else if (left || k.key === 'Home') {
      p = k.ctrl || !pos ? 0 : value.lastIndexOf('\n', pos - 1) + 1;
    } else if (right || k.key === 'End') {
      const end = value.indexOf('\n', pos);
      p = k.ctrl || end < 0 ? value.length : end;
    } else if (k.key === 'ArrowUp' && (k.meta || el.tagName === 'INPUT')) p = 0;
    else if (k.key === 'ArrowDown' && (k.meta || el.tagName === 'INPUT')) p = value.length;
    else return;
    if (k.shift) caretTo(el, Math.min(anchor, p), Math.max(anchor, p), p < anchor ? 'backward' : 'forward');
    else caretTo(el, p);
  };

  const editText = (el, v, clear) => {
    const root = editRoot(el), doc = root.ownerDocument, sel = win(root).getSelection();
    moveTo(root);
    const range = doc.createRange();
    range.selectNodeContents(root);
    if (!clear) range.collapse(false);
    sel.removeAllRanges();
    sel.addRange(range);
    // `execCommand` pasa por `beforeinput`/`input` como al escribir: los editores (ProseMirror,
    // Lexical, Slate…) se enteran.
    let ok = false;
    try { ok = v ? doc.execCommand('insertText', false, v) : !clear || doc.execCommand('delete', false); } catch { /* Se escribe a mano abajo. */ }
    if (!ok) {
      if (clear) root.textContent = v;
      else root.append(v);
      inputEvent(root, 'insertText', v);
    }
  };

  const BOOL = { true: true, false: false, yes: true, no: false, on: true, off: false, checked: true, unchecked: false, check: true, uncheck: false, 1: true, 0: false };

  const choose = async (el, raw, clear, name, notes) => {
    const opts = [...el.options];
    const pick = (w) => {
      const want = norm(w);
      return opts.find((o) => o.value === w)
        || opts.find((o) => optionName(o) === w)
        || opts.find((o) => norm(optionName(o)) === want)
        || (want ? opts.find((o) => norm(optionName(o)).includes(want)) : undefined);
    };
    const chosen = (Array.isArray(raw) ? raw : [raw]).map((x) => {
      const w = String(x ?? '');
      const o = pick(w);
      if (!o) {
        const m = `${name} has no option ${q(clip(w, 60))}. Options: ${opts.slice(0, 8).map((o) => q(clip(optionName(o), 40))).join(', ')}${opts.length > 8 ? `, … (${opts.length} total)` : ''}.`;
        // Con sus opciones ya puestas no va a aparecer otra: se falla ya. Solo se espera si aún
        // está vacío (o con solo un «Elige…»), o la página dice que las está cargando.
        const loading = !opts.some((x) => !disabledOption(x) && x.value !== '') || el.getAttribute('aria-busy') === 'true';
        throw loading ? retry(m) : new Error(m);
      }
      if (disabledOption(o)) throw new Error(`Option ${q(clip(optionName(o), 60))} of ${name} is disabled.`);
      return o;
    });
    if (!el.multiple && chosen.length !== 1) throw new Error(`${name} takes exactly one option.`);
    if (visible(el)) into(el);
    moveTo(el);
    if (el.multiple) {
      if (clear) for (const o of opts) o.selected = false;
      for (const o of chosen) o.selected = true;
    } else nativeSet(el, 'selectedIndex', chosen[0].index);
    el.dispatchEvent(new (win(el).Event)('input', { bubbles: true, composed: true }));
    changeEvent(el);
    await tick();
    if (!chosen.every((o) => o.selected)) notes.push('the page changed the selection');
    const result = chosen.length > 5 ? `${chosen.length} options` : chosen.map((o) => q(clip(optionName(o), 60))).join(', ') || 'none';
    return `Selected ${result} in ${name}${notes.length ? ' — ' + notes.join('; ') : ''}.`;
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
      return done(a, f, want ? 'Checked' : 'Unchecked', name, notes);
    }
    if (!visible(el)) throw retry(`${name} is hidden.`);
    if (type === 'file') throw new Error(`${name} is a file input: pages cannot choose files for it, ask the user to pick the file.`);
    if (tag === 'SELECT') return choose(el, raw, a.clear !== false, name, notes);
    if (el.readOnly || el.getAttribute('aria-readonly') === 'true') throw new Error(`${name} is read-only.`);

    const v = Array.isArray(raw) ? raw.join(', ') : String(raw ?? '');
    into(el);
    moveTo(el);
    if (el.isContentEditable) editText(el, v, a.clear !== false);
    else {
      const next = a.clear === false ? el.value + v : v;
      if (el.maxLength >= 0 && next.length > el.maxLength) throw new Error(`${name} exceeds maxlength ${el.maxLength}.`);
      const type = v ? 'insertText' : 'deleteContentBackward';
      if (!inputEvent(el, type, v || null, true)) throw new Error(`${name}: the page cancelled beforeinput.`);
      nativeSet(el, 'value', next);
      caretTo(el, next.length);
      inputEvent(el, type, v || null);
      changeEvent(el);
      await tick();
      if (el.value !== next) notes.push('the page changed or rejected the value');
    }
    if (a.submit) {
      const did = keyOn(el, ENTER);
      notes.push(did ? `pressed Enter: ${did}` : 'pressed Enter');
      await tick();
    }
    return done(a, f, a.clear === false ? 'Appended to' : 'Filled', name, notes);
  };

  // ───────────── Teclas ─────────────

  const ENTER = { key: 'Enter', code: 'Enter', keyCode: 13, shift: false, ctrl: false, alt: false, meta: false };

  const moveFocus = (el, dir) => {
    // Recorre el orden compuesto: los controles de un componente van en la posición
    // de su anfitrión, y los de un iframe accesible, en la del marco.
    const all = [], groups = new Map();
    const radio = (e) => e.tagName === 'INPUT' && e.type === 'radio' && e.name;
    const scope = (e) => e.form || e.getRootNode();
    const visit = (e) => {
      if (e.nodeType !== 1 || SKIP.has(e.tagName) || e.hasAttribute('inert')) return;
      if (e.tagName === 'IFRAME' || e.tagName === 'FRAME') {
        if (e.tabIndex < 0 || !visible(e)) return;
        const doc = frameDoc(e), at = all.length;
        if (doc?.body) visit(doc.body);
        if (all.length > at) return;
      }
      if ((e.tabIndex >= 0 || (isEditRoot(e) && !e.hasAttribute('tabindex'))) && !disabled(e) && visible(e)) {
        if (radio(e)) {
          const owner = scope(e);
          if (!groups.has(owner)) groups.set(owner, new Map());
          const group = groups.get(owner), prev = group.get(e.name);
          if (!prev || e.checked || (dir < 0 && !prev.checked)) group.set(e.name, e);
        }
        all.push(e);
      }
      for (const child of kids(e)) visit(child);
    };
    let modal;
    try { modal = el.ownerDocument.querySelector('dialog:modal') || document.querySelector('dialog:modal'); } catch { /* Sin :modal. */ }
    visit(modal || document.body);
    const list = all.filter((e) => !radio(e) || groups.get(scope(e)).get(e.name) === e);
    const rank = (e) => e.tabIndex > 0 ? e.tabIndex : Infinity;
    list.sort((a, b) => rank(a) - rank(b));
    if (!list.length) return null;
    const i = list.indexOf(radio(el) ? groups.get(scope(el))?.get(el.name) || el : el);
    const next = list[i < 0 ? (dir > 0 ? 0 : list.length - 1) : (i + dir + list.length) % list.length];
    moveTo(next, {});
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
    const issue = submitIssue(el, true);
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
    if (k.key === 'Escape') {
      let d = null, p = null;
      try { d = doc.querySelector('dialog:modal'); p = doc.querySelector('[popover]:popover-open'); } catch { /* Sin popovers. */ }
      if (p) { p.hidePopover(); return 'closed the popover'; }
      if (d) {
        if (!d.dispatchEvent(new (win(d).Event)('cancel', { cancelable: true }))) return 'close cancelled';
        d.close();
        return 'closed the dialog';
      }
      return '';
    }
    if ((text || edit) && (el.readOnly || el.getAttribute('aria-readonly') === 'true') && (printable || ['Backspace', 'Delete'].includes(k.key) || ((tag === 'TEXTAREA' || edit) && k.key === 'Enter'))) return 'read-only';
    if (k.key === 'Enter' && !mod) {
      if (tag === 'TEXTAREA') return insert(el, '\n') || 'inserted a line break';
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
      if (printable) return insert(el, k.key) || 'typed';
      if ((k.key === 'Backspace' || k.key === 'Delete') && !k.ctrl && !k.meta) return erase(el, k.key === 'Backspace', k.alt);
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
      while (el.options[i] && disabledOption(el.options[i])) i += step;
      if (!el.options[i]) return '';
      nativeSet(el, 'selectedIndex', i);
      el.dispatchEvent(new (win(el).Event)('input', { bubbles: true, composed: true }));
      changeEvent(el);
      return `selected ${q(clip(optionName(el.options[i]), 60))}`;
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
      for (const p of ['keyCode', 'which', 'charCode']) if (e[p] !== i[p]) { try { Object.defineProperty(e, p, { get: () => i[p] }); } catch { /* Propiedad de solo lectura. */ } }
      const target = type === 'keyup' && k.key === 'Tab' ? deepActive() : el;
      return target.dispatchEvent(e);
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
    if (a.ref || a.selector || a.text) {
      const f = find(a);
      el = f.el;
      name = who(el, f.how);
      if (disabled(el) || el.closest('[inert]')) throw retry(`${name} is disabled.`);
      if (!visible(el)) throw retry(`${name} is hidden.`);
      if (deepActive() !== el) {
        into(el);
        moveTo(el);
      }
    } else {
      el = deepActive();
      name = el === el.ownerDocument.body ? 'the page (nothing has the focus)' : short(el);
    }
    const did = keyOn(el, a.key);
    await tick();
    const key = el.type === 'password' && [...a.key.key].length === 1 ? 'key' : a.key.label || a.key.key;
    return `Pressed ${key} on ${name}${did ? ': ' + did : ''}.`;
  };

  // ───────────── browser_scroll ─────────────

  const scroll = (a) => {
    let s;
    if (a.ref || a.selector || a.text) {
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

  // Basta con que el documento principal contenga el texto. Solo se buscan otras raíces
  // si hace falta, sin recorrer toda la página al acertar de primeras.
  const hasText = (want) => {
    if (document.body && norm(document.body.innerText).includes(want)) return true;
    return roots(document).some((r) => norm(r.body ? r.body.innerText : [...r.children].map(textOf).join('\n')).includes(want));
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
      const has = hasText(norm(a.text));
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
