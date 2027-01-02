// midterm on mobile: live view of your computer's agents and terminals.
//
// No framework or build step: loads instantly over 4G. All traffic with the computer is encrypted
// (see crypto.js); the relay only bridges the two endpoints.

import { Session } from './session.js';
import { preferences } from './preferences.js';

const { MTC } = self;
const prefs = preferences();
// Strip the pairing link before touching storage or initializing the UI.
let pairingHash = location.hash;
const initialPane = new URLSearchParams(location.search).get('pane');
if (pairingHash || location.search) history.replaceState(null, '', location.pathname);
// The camera app can reuse an open tab and change only the URL fragment.
// Reload so it goes through the same boot flow as a new QR scan, including switch confirmation.
addEventListener('hashchange', () => {
  if (location.hash) location.reload();
});

// ───────────────────────── Strings ─────────────────────────

const ES = {
  secureOnly: 'Abre midterm con HTTPS para vincular el móvil.',
  temporary: 'No se pudo guardar la clave. Esta vinculación solo dura en esta pestaña.',
  unlinkFailed: 'No se pudo borrar la clave. Genera un código nuevo en el equipo.',
  pairTitle: 'midterm, en tu bolsillo',
  pairBody: 'Sigue a tus agentes, aprueba lo que te piden y escribe en tus terminales desde aquí.',
  pairStep1: 'Abre midterm en tu equipo.',
  pairStep2: 'Abre <kbd>Control remoto…</kbd> y pulsa <kbd>Mostrar QR</kbd> si está oculto.',
  pairStep3: 'Escanea el código con la cámara.',
  pairStep3Home: 'Pulsa <kbd>Copiar enlace</kbd>, pásalo a este iPhone y pégalo aquí abajo.',
  pairPaste: 'O pega el enlace',
  pairGo: 'Vincular',
  pairBad: 'Ese enlace no es de midterm.',
  connecting: 'Conectando…',
  online: 'En línea',
  macOff: 'Tu equipo no responde',
  otherMac:
    'Este enlace pertenece a otro equipo. ¿Quieres desconectarte del actual y cambiar de equipo? Quien haya creado el enlace verá lo que escribas.',
  macOffBody: 'Puede que esté dormido o que midterm esté cerrado. En cuanto vuelva, lo verás aquí.',
  noAnswer: 'Tu equipo no reconoce este móvil',
  noAnswerBody:
    'Pon la fecha y la hora del móvil y del equipo en automático. Si sigue igual, escanea otra vez el código.',
  offline: 'Sin conexión',
  needYou: 'Te necesitan',
  agents: 'Agentes',
  terminals: 'Terminales',
  working: 'Trabajando',
  waiting: 'Te espera',
  done: 'Terminado',
  failed: 'Terminó con errores',
  idle: 'Esperando tu mensaje',
  atPrompt: 'En el prompt',
  approve: 'Aprobar',
  reject: 'Rechazar',
  answer: 'Responder',
  open: 'Abrir',
  messageTo: (n) => `Mensaje para ${n}`,
  command: 'Escribe un comando',
  direct: 'Lo que escribas va directo al terminal',
  empty: 'No hay nada abierto en midterm.',
  emptyHint: 'Abre una sesión en tu equipo y aparecerá aquí.',
  notifTitle: 'Avisos',
  notifBody: 'Te avisamos cuando un agente te necesite o termine y no estés mirando.',
  notifOn: 'Activar avisos',
  notifIos: 'En iPhone, los avisos llegan con midterm en la pantalla de inicio. Prepara el enlace antes de añadirla.',
  notifIosGo: 'Preparar',
  notifIosAdd: 'Ahora pulsa Compartir › Añadir a pantalla de inicio y abre midterm desde allí. El icono guarda el acceso a tu equipo.',
  notifIosScan: 'Para recibir avisos en iPhone, escanea otra vez el código y añade midterm a la pantalla de inicio desde aquí.',
  notifDenied: 'Los avisos están bloqueados en los ajustes del navegador.',
  notifReady: 'Avisos activados',
  newOutput: 'Nuevo',
  loadingOlder: 'Cargando lo anterior…',
  closed: 'Esta sesión se ha cerrado en el equipo.',
  settings: 'Ajustes',
  close: 'Cerrar',
  back: 'Volver',
  send: 'Enviar',
  enter: 'Intro',
  fit: 'Ajustar al móvil',
  fitBody: 'El terminal se adapta al ancho de la pantalla mientras lo miras.',
  textSize: 'Tamaño del texto',
  unpair: 'Desvincular este móvil',
  unpairBody: 'Para volver a usarlo, escanea otra vez el código.',
  sent: 'Enviado',
  approved: 'Aprobado',
  rejected: 'Rechazado',
  stale: 'La petición ha cambiado. No se envió la respuesta.',
  now: 'ahora',
  ago: (s) => fmtDur(s),
  bg: (n) => (n === 1 ? '1 subagente' : `${n} subagentes`),
  queued: (n) => (n === 1 ? '1 en cola' : `${n} en cola`),
  linked: 'Mensajes cifrados de punta a punta: el relé no recibe la clave',
};

const EN = {
  secureOnly: 'Open midterm over HTTPS to link this phone.',
  temporary: 'Could not save your key. This pairing will only last in this tab.',
  unlinkFailed: 'Could not erase the key. Generate a new code on your computer.',
  pairTitle: 'midterm, in your pocket',
  pairBody: 'Follow your agents, approve what they ask and type in your terminals from here.',
  pairStep1: 'Open midterm on your computer.',
  pairStep2: 'Open <kbd>Remote Control…</kbd> and choose <kbd>Show QR</kbd> if hidden.',
  pairStep3: 'Scan the code with your camera.',
  pairStep3Home: 'Choose <kbd>Copy link</kbd>, send it to this iPhone and paste it below.',
  pairPaste: 'Or paste the link',
  pairGo: 'Link',
  pairBad: 'That is not a midterm link.',
  connecting: 'Connecting…',
  online: 'Online',
  macOff: 'Your computer is not answering',
  otherMac:
    'This link belongs to another computer. Disconnect from yours and switch computers? Whoever created the link will see what you type.',
  macOffBody: 'It may be asleep or midterm may be closed. It will show up here as soon as it is back.',
  noAnswer: 'Your computer does not recognize this phone',
  noAnswerBody:
    'Set the date and time of both the phone and the computer to automatic. If nothing changes, scan the code again.',
  offline: 'Offline',
  needYou: 'Need you',
  agents: 'Agents',
  terminals: 'Terminals',
  working: 'Working',
  waiting: 'Waiting for you',
  done: 'Done',
  failed: 'Finished with errors',
  idle: 'Waiting for your message',
  atPrompt: 'At the prompt',
  approve: 'Approve',
  reject: 'Reject',
  answer: 'Answer',
  open: 'Open',
  messageTo: (n) => `Message ${n}`,
  command: 'Type a command',
  direct: 'What you type goes straight to the terminal',
  empty: 'Nothing is open in midterm.',
  emptyHint: 'Start a session on your computer and it will show up here.',
  notifTitle: 'Notifications',
  notifBody: 'Get notified when an agent needs you or finishes while you are not looking.',
  notifOn: 'Turn on',
  notifIos: 'On iPhone, notifications need midterm on the Home Screen. Prepare the link before adding it.',
  notifIosGo: 'Prepare',
  notifIosAdd: 'Now tap Share › Add to Home Screen and open midterm from there. The icon keeps the access to your computer.',
  notifIosScan: 'To get notifications on iPhone, scan the code again and add midterm to the Home Screen from here.',
  notifDenied: 'Notifications are blocked in the browser settings.',
  notifReady: 'Notifications on',
  newOutput: 'New',
  loadingOlder: 'Loading earlier output…',
  closed: 'This session was closed on the computer.',
  settings: 'Settings',
  close: 'Close',
  back: 'Back',
  send: 'Send',
  enter: 'Enter',
  fit: 'Fit to phone',
  fitBody: 'The terminal adapts to the screen width while you look at it.',
  textSize: 'Text size',
  unpair: 'Unlink this phone',
  unpairBody: 'To use it again, scan the code again.',
  sent: 'Sent',
  approved: 'Approved',
  rejected: 'Rejected',
  stale: 'The request changed. No response was sent.',
  now: 'now',
  ago: (s) => fmtDur(s),
  bg: (n) => (n === 1 ? '1 subagent' : `${n} subagents`),
  queued: (n) => `${n} queued`,
  linked: 'End-to-end encrypted messages: the relay never receives the key',
};

const L = (navigator.language || 'en').toLowerCase().startsWith('es') ? ES : EN;
document.documentElement.lang = L === ES ? 'es' : 'en';

function fmtDur(s) {
  s = Math.max(0, Math.round(s));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  if (s < 86400) return `${Math.floor(s / 3600)} h`;
  return `${Math.floor(s / 86400)} d`;
}

// ───────────────────────── Icons ─────────────────────────

const ICON = {
  back: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M15 5l-7 7 7 7"/></svg>',
  chev: '<svg class="chev" viewBox="0 0 8 13" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 1.5l5 5-5 5"/></svg>',
  gear: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/></svg>',
  up: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5M5 12l7-7 7 7"/></svg>',
  down: '<svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M5 12l7 7 7-7"/></svg>',
  fit: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="2.5" width="12" height="19" rx="2.5"/><path d="M9.5 12h5M9.5 12l1.6-1.6M9.5 12l1.6 1.6M14.5 12l-1.6-1.6M14.5 12l-1.6 1.6"/></svg>',
  bell: '<svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9M13.7 21a2 2 0 0 1-3.4 0"/></svg>',
  share:
    '<svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15V3M7 8l5-5 5 5M5 12v7a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-7"/></svg>',
  kbd: '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="6" width="19" height="12" rx="2.5"/><path d="M6.5 10h.01M10 10h.01M14 10h.01M17.5 10h.01M8 14.2h8"/></svg>',
  lock: '<svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>',
  clock: '<svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.5 2"/></svg>',
  moon: '<svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z"/></svg>',
};

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

function el(html) {
  const t = document.createElement('template');
  t.innerHTML = html.trim();
  return t.content.firstElementChild;
}

// ───────────────────────── State ─────────────────────────

const S = {
  key: null,
  saved: false,
  room: null,
  ws: null,
  link: 'idle', // idle | connecting | open | offline
  relay: false, // relay has sent hello
  hostOn: null,
  myId: null,
  session: null,
  vapid: null,
  mac: prefs.get('mt.mac') || '',
  theme: null,
  sessions: [],
  logos: new Map(),
  stateAt: 0,
  view: null, // open pane
  fit: prefs.get('mt.fit') !== '0',
  size: Math.max(9, Math.min(20, Number(prefs.get('mt.size')) || 13)),
  direct: false,
  // Kind of session the draft was started for. If the agent exits before it is sent, the host
  // returns it instead of letting the shell run it.
  draftFor: null,
  retry: 0,
  synced: false,
  skew: 0, // see Session
  greetedAt: 0,
  stuck: false, // host is online but not replying to handshake
};

const app = document.getElementById('app');

// ───────────────────────── Boot ─────────────────────────

const isIos = /iPhone|iPad|iPod/.test(navigator.userAgent);
const standalone = matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
// QR link kept in memory only on iPhone Safari (see `prepareInstall`).
let installLink = '';

function keepForInstall(link) {
  if (isIos && !standalone) installLink = '#' + MTC.keyFromLink(link);
}

async function boot() {
  // An iPhone Home Screen web app always launches with the URL it was added from. Only use it
  // the first time; afterwards the stored key (or unlinked state) takes precedence.
  const hash = isIos && standalone && prefs.get('mt.home') === '1' ? '' : pairingHash;
  pairingHash = '';
  trackViewport();
  if (!isSecureContext || !crypto.subtle) return showPair(L.secureOnly);
  try {
    const worker = navigator.serviceWorker;
    worker?.register('sw.js', { updateViaCache: 'none' }).catch(() => {});
    worker?.addEventListener('message', (e) => {
      if (e.data?.open != null) openSession(e.data.open);
    });
  } catch {
    // Without storage permissions we can still connect in the current tab.
  }
  // Migration from the version that stored two plaintext copies of the link.
  const previous = prefs.get('mt.key');
  if (previous && !prefs.remove('mt.key')) return showPair(L.unlinkFailed);
  prefs.remove('mt.logos');
  const stored = await MTC.idbGet('key').catch(() => null);
  S.saved = !!stored;
  const old = previous || (typeof stored === 'string' ? stored : null);
  let pair = old ? await MTC.pairing(old) : stored;
  const fromLink = await MTC.pairing(hash);
  // Scanning the same code again changes nothing.
  if (fromLink && pair?.room !== fromLink.room && (!pair || confirm(L.otherMac))) pair = fromLink;
  if (!pair?.key || !pair.room) return showPair(hash ? L.pairBad : '');
  if ((old || pair === fromLink) && !(await remember(pair))) return showPair(L.unlinkFailed);
  if (pair.room === fromLink?.room) keepForInstall(hash);
  if (isIos && standalone && S.saved) prefs.set('mt.home', '1');
  const parsedPane = initialPane != null ? Number(initialPane) : NaN;
  if (Number.isSafeInteger(parsedPane) && parsedPane >= 0) S.pendingOpen = parsedPane;
  start(pair);
}

async function remember(pair) {
  try {
    await MTC.idbSet('dated', undefined); // see oldPush in sw.js
    await MTC.idbSet('key', pair);
    S.saved = true;
    // Must actually notify other tabs or roll back persistent pairing.
    localStorage.setItem('mt.pairing', crypto.randomUUID());
  } catch {
    // If IndexedDB cannot store CryptoKey, keep the key for this tab only.
    if (S.saved) {
      try {
        await MTC.idbSet('key', undefined);
        S.saved = false;
      } catch {
        return false;
      }
    }
    toast(L.temporary);
  }
  return true;
}

function disconnect() {
  S.key = S.session = S.room = null;
  const ws = S.ws;
  S.ws = null;
  ws?.close();
  clearInterval(beat);
  clearTimeout(retryTimer);
}

// Other open tabs must also drop access when switching computers or unlinking.
addEventListener('storage', (event) => {
  if (event.key === 'mt.pairing' || event.key === null) {
    disconnect();
    location.replace(location.pathname);
  }
});

function start({ key, room }) {
  S.key = key;
  S.room = room;
  showHome();
  connect();
  setInterval(tick, 1000);
  document.addEventListener('visibilitychange', () => {
    const visible = document.visibilityState === 'visible';
    relaySend({ t: 'vis', v: visible });
    // When hidden, the host releases the pane (restoring its size); request it again on return.
    if (visible && S.link !== 'open') connect(true);
    else if (visible && S.view != null) sendView();
  });
  addEventListener('online', () => connect(true));
  addEventListener('offline', () => setLink('offline'));
}

// ───────────────────────── Connection ─────────────────────────

let retryTimer = null;
let beat = null;

function deviceName() {
  const ua = navigator.userAgent;
  if (/iPad/.test(ua)) return 'iPad';
  if (/iPhone/.test(ua)) return 'iPhone';
  if (/Android/.test(ua)) return 'Android';
  return 'Navegador';
}

function connect(now) {
  if (!S.key) return;
  if (S.ws && (S.ws.readyState === WebSocket.OPEN || S.ws.readyState === WebSocket.CONNECTING)) return;
  clearTimeout(retryTimer);
  if (now) S.retry = 0;
  setLink('connecting');
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  const ws = new WebSocket(`${proto}://${location.host}/ws/${S.room}?role=phone`);
  ws.binaryType = 'arraybuffer';
  S.ws = ws;
  S.relay = false;
  S.myId = null;
  S.session = null;
  S.hostOn = null;
  S.synced = false;
  let lastRx = Date.now();
  let openedAt = null;
  ws.onopen = () => {
    if (S.ws !== ws) return;
    openedAt = lastRx = Date.now();
    clearInterval(beat);
    beat = setInterval(() => {
      if (ws.readyState !== WebSocket.OPEN) return;
      if (Date.now() - lastRx > 65_000) return ws.close();
      ws.send('ping');
    }, 25000);
    relaySend({ t: 'vis', v: document.visibilityState === 'visible' });
  };
  let incoming = Promise.resolve();
  let pendingBytes = 0;
  ws.onmessage = ({ data }) => {
    if (S.ws !== ws) return;
    lastRx = Date.now();
    if (typeof data === 'string') return onRelay(data);
    const session = S.session;
    if (!session || data.byteLength < 29) return;
    pendingBytes += data.byteLength;
    if (data.byteLength > 8 * 1024 * 1024 || pendingBytes > 16 * 1024 * 1024) return ws.close();
    incoming = incoming
      .then(async () => {
        if (session === S.session) await onHost(data, session);
        pendingBytes -= data.byteLength;
      })
      .catch(() => ws.close());
  };
  ws.onclose = () => {
    if (S.ws !== ws) return;
    clearInterval(beat);
    S.ws = null;
    S.session = null;
    S.relay = false;
    S.synced = false;
    setLink(navigator.onLine === false ? 'offline' : 'connecting');
    // Only reset backoff after a connection that lasted: a relay that opens and immediately
    // drops must not be hammered multiple times per second.
    if (openedAt && Date.now() - openedAt > 10_000) S.retry = 0;
    const wait = Math.min(8000, 400 * 2 ** S.retry++);
    retryTimer = setTimeout(connect, wait);
  };
}

function relaySend(m) {
  if (S.ws?.readyState === WebSocket.OPEN) S.ws.send(JSON.stringify(m));
}

function send(m) {
  const { ws, session, key } = S;
  if (!session || !key || ws?.readyState !== WebSocket.OPEN || !S.hostOn) return false;
  if (m.t !== 'hi' && (!S.synced || document.visibilityState !== 'visible')) return false;
  // Encryption is async. A keystroke must never overtake a pane switch or leak to another socket.
  const live = () => S.session === session && ws.readyState === WebSocket.OPEN && S.key;
  session.outgoing = session.outgoing
    .then(async () => {
      if (!live() || (m.t !== 'hi' && document.visibilityState !== 'visible')) return false;
      // Assign the sequence number here once sending is certain: the host drops on gaps.
      const data = await MTC.seal(key, 'p', session.message(m));
      if (!live()) return false;
      ws.send(data);
      return true;
    })
    .catch(() => false);
  return session.outgoing;
}

function onRelay(text) {
  if (text === 'pong' || text.length > 8192) return;
  let m;
  try {
    m = JSON.parse(text);
  } catch {
    return;
  }
  if (!m) return;
  if (m.t === 'hello' && !S.relay && /^[A-Za-z0-9_-]{8}$/.test(m.id)) {
    S.relay = true;
    S.myId = m.id;
    if (typeof m.vapid === 'string') S.vapid = m.vapid;
    setHost(m.host);
    if (S.vapid && pushWanted()) subscribePush(true);
  } else if (m.t === 'host' && S.relay) {
    if (typeof m.vapid === 'string') S.vapid = m.vapid;
    setHost(m.on);
    if (m.on && S.vapid && pushWanted()) subscribePush(true);
  } else if (m.t === 'subbed') {
    renderNotifCard();
  }
}

function greet() {
  S.session = new Session(S.myId, S.skew);
  send({ t: 'hi', name: deviceName(), strict: true });
}

function setHost(on) {
  S.hostOn = on === true;
  S.synced = S.stuck = false;
  S.session = null;
  S.greetedAt = Date.now();
  if (S.hostOn) {
    greet();
  } else {
    // When the host shuts down or rotates the code, also clear previous content and controls.
    S.sessions = [];
    S.logos.clear();
    closeSession(true);
  }
  setLink('open');
}

async function onHost(buf, session) {
  let m;
  try {
    m = await MTC.open(S.key, 'h', buf);
  } catch {
    return;
  }
  if (S.session !== session) return;
  if (!session.accept(m)) {
    // Missed a message from the host: displayed state is no longer trustworthy. Reconnect.
    if (session.broken) S.ws?.close();
    // One of the clocks is off. Re-greet using the host's clock offset.
    else if (session.late != null && Math.abs(session.late - session.skew) > 30_000) {
      S.skew = session.late;
      greet();
    }
    return;
  }
  switch (m.t) {
    case 'resync':
      // The host missed a message from this phone.
      S.ws?.close();
      break;
    case 'state':
      onState(m);
      break;
    case 'logos':
      if (m.svg && typeof m.svg === 'object') {
        for (const [id, svg] of Object.entries(m.svg)) {
          if (typeof svg === 'string' && svg.length <= 65536 && S.logos.size < 64) S.logos.set(id, svg);
        }
        renderHome();
        renderSessHead();
      }
      break;
    case 'screen':
      if (m.pane === S.view) term?.apply(m);
      break;
    case 'older':
      if (m.pane === S.view) term?.older(m.lines);
      break;
    case 'gone':
      if (m.pane === S.view) showGone();
      break;
    case 'note':
      toast(m.text);
      if (typeof m.unsent === 'string' && m.pane === S.view) giveBack(m.unsent);
      break;
    case 'answered':
      toast(m.sent ? (m.yes ? L.approved : L.rejected) : L.stale);
      break;
  }
}

function setLink(state) {
  S.link = state;
  renderLink();
  renderHome();
}

// ───────────────────────── Theme ─────────────────────────

const hex = (n) => '#' + ((n & 0xffffff) >>> 0).toString(16).padStart(6, '0');

function applyTheme(t) {
  if (!t || typeof t !== 'object') return;
  const r = document.documentElement.style;
  const set = (k, v) => typeof v === 'number' && Number.isFinite(v) && r.setProperty(k, hex(v));
  set('--bg', t.bg);
  set('--fg', t.fg);
  set('--chrome', t.chrome);
  set('--raised', t.raised);
  set('--border', t.border);
  set('--muted', t.muted);
  set('--accent', t.accent);
  set('--accent-fg', t.accentFg);
  set('--success', t.success);
  set('--error', t.error);
  set('--term-bg', t.termBg ?? t.bg);
  set('--term-fg', t.termFg ?? t.fg);
  document.documentElement.classList.toggle('light', !t.dark);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta && typeof t.bg === 'number' && Number.isFinite(t.bg)) meta.content = hex(t.bg);
  prefs.set('mt.theme', JSON.stringify(t));
}

try {
  applyTheme(JSON.parse(prefs.get('mt.theme') || 'null'));
} catch {
  prefs.remove('mt.theme');
}

// ───────────────────────── Session state ─────────────────────────

function onState(m) {
  if (!Array.isArray(m.sessions) || !m.sessions.every((s) => Number.isSafeInteger(s?.id))) return;
  const first = !S.synced;
  S.synced = true;
  S.stuck = false;
  // The service worker uses this to check push notification timestamps.
  if (first && S.saved) MTC.idbSet('skew', S.skew || undefined).catch(() => {});
  S.mac = m.mac || S.mac;
  prefs.set('mt.mac', S.mac);
  S.stateAt = Date.now();
  for (const s of m.sessions) s.at = typeof s.since === 'number' && Number.isFinite(s.since) ? Date.now() - s.since * 1000 : null;
  S.sessions = m.sessions;
  if (JSON.stringify(m.theme) !== JSON.stringify(S.theme)) {
    S.theme = m.theme;
    applyTheme(m.theme);
  }
  renderLink();
  renderHome();
  renderSessHead();
  renderDock();
  if (first && S.view != null) sendView();
  if (first && S.pendingOpen != null) {
    const p = S.pendingOpen;
    S.pendingOpen = null;
    if (S.sessions.some((s) => s.id === p)) openSession(p);
  }
}

const byId = (id) => S.sessions.find((s) => s.id === id);

function stateLine(s) {
  switch (s.state) {
    case 'working': {
      const parts = [`<b class="working-text">${esc(L.working)}</b>`];
      if (s.msg) parts.push(esc(s.msg));
      if (s.bg) parts.push(esc(L.bg(s.bg)));
      return parts.join(' · ');
    }
    case 'waiting':
      return `<b class="waiting-text">${esc(s.ask?.text || L.waiting)}</b>`;
    case 'done':
      return esc(s.turn != null ? `${L.done} · ${fmtDur(s.turn)}` : L.done);
    case 'failed':
      return esc(L.failed);
    case 'idle':
      return esc(L.idle);
    case 'running':
      return `<span style="font-family:var(--mono)">${esc(s.cmd || '')}</span>`;
    default:
      return esc(L.atPrompt);
  }
}

function badge(s) {
  // Render the SVG as an isolated image; never inject it into the document as HTML.
  const logo = S.logos.get(s.agent);
  const inner = logo
    ? `<img class="logo" alt="" src="data:image/svg+xml,${encodeURIComponent(logo.replaceAll('currentColor', hex(S.theme?.fg ?? 0xffffff)))}">`
    : `<span class="glyph">${s.kind === 'agent' ? '✦' : '$'}</span>`;
  return `<div class="badge ${esc(s.state)}">${inner}</div>`;
}

function since(s) {
  if (s.at == null) return '';
  const secs = (Date.now() - s.at) / 1000;
  return secs < 5 ? L.now : fmtDur(secs);
}

function title(s) {
  return s.topic || s.place || s.name || 'midterm';
}

function subtitlePlace(s) {
  return s.topic && s.place ? s.place : s.kind === 'agent' ? s.name : s.place;
}

// ───────────────────────── Screens ─────────────────────────

let home = null;
let sess = null;
let term = null;

function showPair(error) {
  app.innerHTML = '';
  const s = el(`
    <div class="screen">
      <div class="pair">
        <img class="logo-big" src="icon-192.png" alt="">
        <h1>${esc(L.pairTitle)}</h1>
        <p>${esc(L.pairBody)}</p>
        <ol class="steps">
          <li><span>${L.pairStep1}</span></li>
          <li><span>${L.pairStep2}</span></li>
          <li><span>${isIos && standalone ? L.pairStep3Home : L.pairStep3}</span></li>
        </ol>
        <form class="paste">
          <input type="password" name="link" placeholder="${esc(L.pairPaste)}" autocomplete="off" autocapitalize="off" spellcheck="false">
          <button class="btn primary">${esc(L.pairGo)}</button>
        </form>
        <div class="err">${esc(error || '')}</div>
      </div>
    </div>`);
  s.querySelector('form').addEventListener('submit', async (e) => {
    e.preventDefault();
    if (!isSecureContext || !crypto.subtle) return;
    const link = e.target.link.value;
    const pair = await MTC.pairing(link);
    e.target.reset();
    if (!pair) return (s.querySelector('.err').textContent = L.pairBad);
    if (!(await remember(pair))) return (s.querySelector('.err').textContent = L.unlinkFailed);
    keepForInstall(link);
    start(pair);
  });
  app.append(s);
}

function showHome() {
  app.innerHTML = '';
  home = el(`
    <div class="screen home">
      <div class="head home-head">
        <button class="mac">
          <div class="mac-name"></div>
          <div class="link-state"><span class="dot"></span><span class="ls-text"></span></div>
        </button>
        <button class="icon-btn settings" aria-label="${esc(L.settings)}">${ICON.gear}</button>
      </div>
      <div class="scroll">
        <div class="content"></div>
        <div class="notif"></div>
      </div>
    </div>`);
  home.querySelector('.settings').onclick = openSettings;
  home.querySelector('.mac').onclick = openSettings;
  const sc = home.querySelector('.scroll');
  sc.addEventListener('scroll', () => home.querySelector('.head').classList.toggle('scrolled', sc.scrollTop > 4), { passive: true });
  app.append(home);
  renderLink();
  renderHome();
  renderNotifCard();
}

function renderLink() {
  if (!home) return;
  home.querySelector('.mac-name').textContent = S.mac || 'midterm';
  const dot = home.querySelector('.dot');
  const text = home.querySelector('.ls-text');
  let cls = 'wait';
  let label = L.connecting;
  if (S.link === 'offline') {
    cls = 'off';
    label = L.offline;
  } else if (S.link === 'open' && S.hostOn === false) {
    cls = 'off';
    label = L.macOff;
  } else if (S.link === 'open' && S.hostOn && S.synced) {
    cls = 'on';
    label = L.online;
  }
  dot.className = `dot ${cls}`;
  text.textContent = label;
}

const rowCache = new Map();

function renderHome() {
  if (!home) return;
  const box = home.querySelector('.content');
  if (S.link === 'open' && S.hostOn === false) {
    box.innerHTML = `<div class="card"><div style="color:var(--muted)">${ICON.moon}</div><div class="body"><div class="t">${esc(L.macOff)}</div><div class="d">${esc(L.macOffBody)}</div></div></div>`;
    rowCache.clear();
    return;
  }
  if (S.stuck) {
    box.innerHTML = `<div class="card"><div style="color:var(--muted)">${ICON.clock}</div><div class="body"><div class="t">${esc(L.noAnswer)}</div><div class="d">${esc(L.noAnswerBody)}</div></div></div>`;
    rowCache.clear();
    return;
  }
  if (!S.synced) {
    if (!box.querySelector('.skeleton')) {
      const rows =
        '<div class="row"><div class="badge"></div><div class="body"><div class="title"></div><div class="sub"></div></div></div>'.repeat(
          3,
        );
      box.innerHTML = `<div class="section skeleton"><div class="list">${rows}</div></div>`;
      rowCache.clear();
    }
    return;
  }
  const waiting = S.sessions.filter((s) => s.state === 'waiting');
  const agents = S.sessions.filter((s) => s.kind === 'agent' && s.state !== 'waiting');
  const shells = S.sessions.filter((s) => s.kind !== 'agent' && s.state !== 'waiting');
  if (!S.sessions.length) {
    box.innerHTML = `<div class="empty"><div class="prompt">›<span>_</span></div><div>${esc(L.empty)}</div><div style="margin-top:4px">${esc(L.emptyHint)}</div></div>`;
    rowCache.clear();
    return;
  }
  // Create sections once and reuse rows to avoid flicker.
  if (!box.querySelector('.sec-wait')) {
    box.innerHTML = `
      <div class="section sec-wait"><div class="section-title">${esc(L.needYou)} <span class="count"></span></div><div class="asks"></div></div>
      <div class="section sec-agents"><div class="section-title">${esc(L.agents)}</div><div class="list"></div></div>
      <div class="section sec-shells"><div class="section-title">${esc(L.terminals)}</div><div class="list"></div></div>`;
    rowCache.clear();
  }
  const fill = (sel, list, make) => {
    const sec = box.querySelector(sel);
    sec.style.display = list.length ? '' : 'none';
    const holder = sec.querySelector('.asks, .list');
    const keep = new Set();
    let prev = null;
    for (const s of list) {
      const key = `${sel}:${s.id}`;
      keep.add(key);
      const html = make(s);
      let c = rowCache.get(key);
      if (!c || c.html !== html) {
        const node = el(html);
        bindRow(node, s);
        if (c) c.node.replaceWith(node);
        c = { html, node };
        rowCache.set(key, c);
      }
      const want = prev ? prev.nextSibling : holder.firstChild;
      if (want !== c.node) holder.insertBefore(c.node, want);
      prev = c.node;
    }
    for (const [k, c] of rowCache) {
      if (k.startsWith(sel + ':') && !keep.has(k)) {
        c.node.remove();
        rowCache.delete(k);
      }
    }
    const count = sec.querySelector('.count');
    if (count) count.textContent = list.length;
  };
  fill('.sec-wait', waiting, askCard);
  fill('.sec-agents', agents, sessionRow);
  fill('.sec-shells', shells, sessionRow);
}

function sessionRow(s) {
  return `<button class="row" data-id="${s.id}">
    ${badge(s)}
    <div class="body">
      <div class="title">${esc(title(s))}</div>
      <div class="sub">${stateLine(s)}</div>
    </div>
    <div class="meta" data-at="${s.at ?? ''}">${esc(since(s))}</div>
    ${ICON.chev}
  </button>`;
}

function askCard(s) {
  const a = s.ask || {};
  const who = [s.name, subtitlePlace(s) !== s.name ? subtitlePlace(s) : null].filter(Boolean).join(' · ');
  const detail = a.detail ? `<div class="detail ${a.mono ? 'mono' : ''}">${esc(a.detail)}</div>` : '';
  const actions = a.permission
    ? `<div class="actions"><button class="btn reject">${esc(L.reject)} <kbd>esc</kbd></button><button class="btn primary approve">${esc(L.approve)} <kbd>⏎</kbd></button></div>`
    : `<div class="actions"><button class="btn primary openit">${esc(L.answer)}</button></div>`;
  return `<div class="ask" data-id="${s.id}">
    <button class="ask-top">${badge(s)}<div class="body"><div class="who">${esc(who || title(s))}</div><div class="q">${esc(a.text || L.waiting)}</div></div>${ICON.chev}</button>
    ${detail}${actions}
  </div>`;
}

function bindRow(node, s) {
  const id = s.id;
  if (node.classList.contains('row')) node.onclick = () => openSession(id);
  node.querySelector('.ask-top')?.addEventListener('click', () => openSession(id));
  node.querySelector('.openit')?.addEventListener('click', () => openSession(id));
  node.querySelector('.approve')?.addEventListener('click', () => answer(id, true, node));
  node.querySelector('.reject')?.addEventListener('click', () => answer(id, false, node));
}

async function answer(id, yes, node) {
  // Prompt currently shown: the host only answers if the agent is still asking the same thing
  // (`ask_key` in src/app/smartglue.rs).
  const a = byId(id)?.ask;
  if (!a?.permission || !node?.isConnected) return;
  const seen = `${a.text ?? ''}\n${a.detail ?? ''}`;
  if (node.dataset.pending) return;
  node.dataset.pending = '1';
  // Only the host knows whether the same permission was still pending. Updated state arrives separately.
  const sent = await send({ t: 'answer', pane: id, yes, seen });
  setTimeout(() => delete node.dataset.pending, sent ? 1500 : 0);
}

function tick() {
  // Older versions of midterm that do not report their clock stay silent if the phone's clock is wrong.
  if (S.link === 'open' && S.hostOn && !S.synced && !S.stuck && Date.now() - S.greetedAt > 10_000) {
    S.stuck = true;
    renderHome();
  }
  for (const m of document.querySelectorAll('.meta[data-at]')) {
    const at = Number(m.dataset.at);
    if (!at) continue;
    const secs = (Date.now() - at) / 1000;
    m.textContent = secs < 5 ? L.now : fmtDur(secs);
  }
  renderSessSub();
}

// ───────────────────────── Push notifications ─────────────────────────

const pushWanted = () => S.saved && prefs.get('mt.push') === '1' && self.Notification?.permission === 'granted';

function renderNotifCard() {
  if (!home) return;
  const box = home.querySelector('.notif');
  const dismissed = prefs.get('mt.notifHidden') === '1';
  if (!S.saved || dismissed || pushWanted()) return (box.innerHTML = '');
  if (isIos && !standalone) {
    const ready = !!location.hash;
    const text = ready ? L.notifIosAdd : installLink ? L.notifIos : L.notifIosScan;
    const go = installLink && !ready ? `<button class="btn primary">${esc(L.notifIosGo)}</button>` : '';
    box.innerHTML = `<div class="card"><div style="color:var(--accent)">${ICON.share}</div><div class="body"><div class="t">${esc(L.notifTitle)}</div><div class="d">${esc(text)}</div>${go}</div></div>`;
    if (go) box.querySelector('button').onclick = prepareInstall;
    return;
  }
  if (!('PushManager' in self) || !('Notification' in self)) return (box.innerHTML = '');
  if (Notification.permission === 'denied') {
    box.innerHTML = `<div class="card"><div style="color:var(--muted)">${ICON.bell}</div><div class="body"><div class="t">${esc(L.notifTitle)}</div><div class="d">${esc(L.notifDenied)}</div></div></div>`;
    return;
  }
  box.innerHTML = `<div class="card"><div style="color:var(--accent)">${ICON.bell}</div><div class="body"><div class="t">${esc(L.notifTitle)}</div><div class="d">${esc(L.notifBody)}</div><button class="btn primary">${esc(L.notifOn)}</button></div></div>`;
  box.querySelector('button').onclick = () => subscribePush();
}

// The Home Screen app cannot see Safari's storage, so it would open unlinked. The only thing it
// inherits is the URL, so put the key back in the fragment just long enough to add it.
function prepareInstall() {
  history.replaceState(null, '', location.pathname + installLink);
  const done = () => {
    if (document.visibilityState !== 'visible') return;
    document.removeEventListener('visibilitychange', done);
    clearTimeout(timer);
    history.replaceState(null, '', location.pathname);
    renderNotifCard();
  };
  const timer = setTimeout(done, 300_000);
  document.addEventListener('visibilitychange', done);
  renderNotifCard();
}

async function subscribePush(quiet) {
  try {
    if (!S.vapid || !S.key) return;
    if (Notification.permission !== 'granted') {
      const p = await Notification.requestPermission();
      if (p !== 'granted') return renderNotifCard();
    }
    const reg = await navigator.serviceWorker.ready;
    let sub = await reg.pushManager.getSubscription();
    const want = MTC.b64url(MTC.unb64url(S.vapid));
    const has = sub?.options?.applicationServerKey && MTC.b64url(sub.options.applicationServerKey);
    if (sub && has && has !== want) {
      await sub.unsubscribe();
      sub = null;
    }
    if (!sub) sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: MTC.unb64url(S.vapid) });
    if (!S.key) return;
    S.pushEndpoint = sub.endpoint;
    relaySend({ t: 'sub', sub: sub.toJSON() });
    prefs.set('mt.push', '1');
    if (!quiet) toast(L.notifReady);
    renderNotifCard();
  } catch {
    renderNotifCard();
  }
}

async function unsubscribePush() {
  prefs.set('mt.push', '0');
  if (S.pushEndpoint) relaySend({ t: 'unsub', endpoint: S.pushEndpoint });
  const previous = S.pushEndpoint;
  S.pushEndpoint = null;
  try {
    const reg = await navigator.serviceWorker?.getRegistration();
    if (!reg?.pushManager) return;
    const sub = await reg.pushManager.getSubscription();
    if (sub) {
      if (previous !== sub.endpoint) relaySend({ t: 'unsub', endpoint: sub.endpoint });
      await sub.unsubscribe();
    }
  } catch {
    // The browser no longer allows access to the push subscription.
  }
}

// ───────────────────────── Session ─────────────────────────

function openSession(id, fromHistory = false) {
  if (!byId(id)) return;
  if (sess) closeSession(true);
  S.view = id;
  S.direct = false;
  S.draftFor = null;
  sess = el(`
    <div class="screen sess ahead">
      <div class="head sess-head">
        <button class="icon-btn back" aria-label="${esc(L.back)}">${ICON.back}</button>
        <div class="sh-badge"></div>
        <div class="sess-title"><div class="t"></div><div class="s"></div></div>
        <button class="icon-btn fitb" aria-label="${esc(L.fit)}">${ICON.fit}</button>
      </div>
      <div class="term-wrap">
        <div class="term"><div class="more-hint" hidden>${esc(L.loadingOlder)}</div><div class="lines"></div></div>
        <button class="jump">${ICON.down}<span>${esc(L.newOutput)}</span></button>
      </div>
      <div class="dock">
        <div class="dock-ask"></div>
        <div class="keys"></div>
        <div class="composer">
          <div class="field"><span class="p">›</span><textarea rows="1" enterkeyhint="send" autocomplete="off" autocapitalize="sentences"></textarea></div>
          <button class="send" aria-label="${esc(L.send)}"></button>
        </div>
      </div>
    </div>`);
  app.append(sess);
  home?.classList.add('behind');
  if (home) home.inert = true;
  const screen = sess;
  requestAnimationFrame(() => requestAnimationFrame(() => screen.classList.remove('ahead')));
  sess.querySelector('.back').onclick = () => history.back();
  const fitb = sess.querySelector('.fitb');
  fitb.classList.toggle('on', S.fit);
  fitb.onclick = () => {
    S.fit = !S.fit;
    prefs.set('mt.fit', S.fit ? '1' : '0');
    fitb.classList.toggle('on', S.fit);
    term.setFit(S.fit);
    sendView();
  };
  term = new Term(sess.querySelector('.term'), sess.querySelector('.jump'));
  buildKeys();
  buildComposer();
  renderSessHead();
  renderDock();
  edgeSwipe(sess);
  if (!fromHistory) {
    if (history.state?.sess != null) history.replaceState({ sess: id }, '');
    else history.pushState({ sess: id }, '');
  }
  requestAnimationFrame(sendView);
}

function closeSession(instant) {
  if (!sess) return;
  send({ t: 'view', pane: null });
  const s = sess;
  sess = null;
  term = null;
  S.view = null;
  home?.classList.remove('behind');
  if (home) home.inert = false;
  s.inert = true;
  if (instant) s.remove();
  else {
    s.classList.add('ahead');
    setTimeout(() => s.remove(), 450);
  }
  document.activeElement?.blur();
  renderHome();
}

addEventListener('popstate', (event) => {
  if (event.state?.sess != null && byId(event.state.sess)) openSession(event.state.sess, true);
  else if (sess) closeSession();
});

// Swipe from the left edge to go back, like in native apps.
function edgeSwipe(screen) {
  let x0 = null;
  let y0 = 0;
  let dx = 0;
  screen.addEventListener(
    'touchstart',
    (e) => {
      const t = e.touches[0];
      if (t.clientX > 24 || standalone === false) return;
      x0 = t.clientX;
      y0 = t.clientY;
      dx = 0;
    },
    { passive: true },
  );
  screen.addEventListener(
    'touchmove',
    (e) => {
      if (x0 == null) return;
      const t = e.touches[0];
      dx = t.clientX - x0;
      if (Math.abs(t.clientY - y0) > Math.abs(dx) && dx < 30) {
        x0 = null;
        screen.style.transform = '';
        return;
      }
      if (dx > 0) {
        screen.style.transition = 'none';
        screen.style.transform = `translateX(${dx}px)`;
      }
    },
    { passive: true },
  );
  screen.addEventListener('touchend', () => {
    if (x0 == null) return;
    x0 = null;
    screen.style.transition = '';
    screen.style.transform = '';
    if (dx > screen.clientWidth * 0.3) history.back();
  });
}

function sendView() {
  if (S.view == null || !term) return;
  const { cols, rows } = term.measure();
  send({ t: 'view', pane: S.view, fit: S.fit, cols, rows });
}

function renderSessHead() {
  if (!sess) return;
  const s = byId(S.view);
  if (!s) return;
  const b = sess.querySelector('.sh-badge');
  const html = badge(s);
  if (b.dataset.html !== html) {
    b.innerHTML = html;
    b.dataset.html = html;
  }
  sess.querySelector('.sess-title .t').textContent = title(s);
  renderSessSub();
  const ta = sess.querySelector('textarea');
  if (!S.direct) ta.placeholder = s.kind === 'agent' ? L.messageTo(s.name) : L.command;
}

function renderSessSub() {
  if (!sess) return;
  const s = byId(S.view);
  if (!s) return;
  const parts = [];
  const place = subtitlePlace(s);
  if (place) parts.push(esc(place));
  if (s.state === 'working') parts.push(`<span class="working-text">${esc(L.working)}${s.at ? ' · ' + esc(since(s)) : ''}</span>`);
  else if (s.state === 'waiting') parts.push(`<span class="waiting-text">${esc(L.waiting)}</span>`);
  else if (s.state === 'running') parts.push(esc(s.cmd || ''));
  else if (s.state === 'done') parts.push(`<span style="color:var(--success)">${esc(L.done)}</span>`);
  else if (s.state === 'failed') parts.push(`<span style="color:var(--error)">${esc(L.failed)}</span>`);
  else if (s.state === 'idle') parts.push(esc(L.idle));
  if (s.queued) parts.push(esc(L.queued(s.queued)));
  const html = parts.join(' · ');
  const sub = sess.querySelector('.sess-title .s');
  if (sub.innerHTML !== html) sub.innerHTML = html;
}

function renderDock() {
  if (!sess) return;
  const s = byId(S.view);
  const box = sess.querySelector('.dock-ask');
  if (!s || s.state !== 'waiting' || !s.ask) {
    box.innerHTML = '';
    box.dataset.html = '';
    return;
  }
  const a = s.ask;
  const detail = a.detail ? `<div class="detail ${a.mono ? 'mono' : ''}">${esc(a.detail)}</div>` : '';
  const actions = a.permission
    ? `<div class="actions"><button class="btn reject">${esc(L.reject)} <kbd>esc</kbd></button><button class="btn primary approve">${esc(L.approve)} <kbd>⏎</kbd></button></div>`
    : '';
  const html = `<div class="ask"><div class="q">${esc(a.text || L.waiting)}</div>${detail}${actions}</div>`;
  if (box.dataset.html === html) return;
  box.dataset.html = html;
  box.innerHTML = html;
  const card = box.firstElementChild;
  const id = s.id;
  noBlur(box.querySelector('.approve'), () => answer(id, true, card));
  noBlur(box.querySelector('.reject'), () => answer(id, false, card));
  term?.stick();
}

function showGone() {
  if (!sess || sess.querySelector('.gone')) return;
  sess.querySelector('.term-wrap').append(el(`<div class="gone"><div>${esc(L.closed)}</div></div>`));
  sess.querySelector('.dock').style.display = 'none';
}

// Buttons that do not dismiss the keyboard: touch is handled manually and prevented from
// turning into a click (which would move focus). A finger drag (scrolling the key bar) cancels it.
function noBlur(node, fn, repeat) {
  if (!node) return;
  let sx = 0;
  let moved = false;
  let fired = false;
  let timer = null;
  let touchedAt = 0;
  const stop = () => {
    clearTimeout(timer);
    clearInterval(timer);
    timer = null;
    node.classList.remove('hit');
  };
  node.addEventListener(
    'touchstart',
    (e) => {
      sx = e.touches[0].clientX;
      moved = false;
      fired = false;
      touchedAt = Date.now();
      node.classList.add('hit');
      // Holding down an arrow key or ⌫ repeats it, like on a physical keyboard.
      if (repeat) {
        timer = setTimeout(() => {
          fired = true;
          fn();
          timer = setInterval(fn, 70);
        }, 420);
      }
    },
    { passive: true },
  );
  node.addEventListener(
    'touchmove',
    (e) => {
      if (Math.abs(e.touches[0].clientX - sx) > 8) {
        moved = true;
        stop();
      }
    },
    { passive: true },
  );
  node.addEventListener('touchend', (e) => {
    e.preventDefault();
    stop();
    if (!moved && !fired) fn();
  });
  node.addEventListener('touchcancel', stop);
  node.addEventListener('mousedown', (e) => e.preventDefault());
  node.addEventListener('click', () => {
    if (Date.now() - touchedAt > 800) fn();
  });
}

const KEYS = [
  ['esc', 'esc'],
  ['tab', 'tab'],
  ['⇧tab', 'btab'],
  ['↑', 'up', true],
  ['↓', 'down', true],
  ['←', 'left', true],
  ['→', 'right', true],
  ['⏎', 'enter'],
  ['⌫', 'bs', true],
  ['⌃C', 'ctrl-c'],
  ['⌃D', 'ctrl-d'],
  ['⌃R', 'ctrl-r'],
  ['⌃L', 'ctrl-l'],
  ['1', '=1'],
  ['2', '=2'],
  ['3', '=3'],
  ['y', '=y'],
  ['n', '=n'],
  ['/', '=/'],
  ['@', '=@'],
  ['!', '=!'],
];

function buildKeys() {
  const bar = sess.querySelector('.keys');
  const direct = el(`<button class="key" aria-label="${esc(L.direct)}">${ICON.kbd}</button>`);
  bar.append(direct);
  noBlur(direct, () => setDirect(!S.direct));
  KEYS.forEach(([label, key, rep], i) => {
    const b = el(`<button class="key${i === 0 ? ' sep' : ''}">${esc(label)}</button>`);
    noBlur(b, () => pressKey(key), rep);
    bar.append(b);
  });
}

function pressKey(key) {
  if (S.view == null) return;
  term?.stick();
  if (key.startsWith('=')) send({ t: 'text', pane: S.view, data: key.slice(1) });
  else send({ t: 'key', pane: S.view, key });
}

function setDirect(on) {
  S.direct = on;
  S.draftFor = null;
  const field = sess.querySelector('.field');
  const ta = sess.querySelector('textarea');
  field.classList.toggle('direct', on);
  sess.querySelector('.keys .key').classList.toggle('on', on);
  ta.value = '';
  ta.setAttribute('autocorrect', on ? 'off' : 'on');
  ta.setAttribute('autocapitalize', on ? 'off' : 'sentences');
  ta.spellcheck = !on;
  ta.placeholder = on ? L.direct : byId(S.view)?.kind === 'agent' ? L.messageTo(byId(S.view).name) : L.command;
  autosize(ta);
  syncSend();
  ta.focus();
}

function autosize(ta) {
  ta.style.height = '22px';
  ta.style.height = Math.min(ta.scrollHeight, 132) + 'px';
}

function syncSend() {
  const ta = sess?.querySelector('textarea');
  const b = sess?.querySelector('.send');
  if (!ta || !b) return;
  const empty = !ta.value.trim();
  const enter = empty || S.direct;
  if (b.dataset.mode === (enter ? 'enter' : 'send')) return;
  b.dataset.mode = enter ? 'enter' : 'send';
  b.setAttribute('aria-label', enter ? L.enter : L.send);
  b.classList.toggle('enter', enter);
  b.innerHTML = enter ? '⏎' : ICON.up;
}

function buildComposer() {
  const ta = sess.querySelector('textarea');
  const b = sess.querySelector('.send');
  syncSend();
  ta.addEventListener('input', () => {
    if (S.direct) {
      // Anything that bypassed `beforeinput` (autocomplete, paste): send as-is.
      if (ta.value) send({ t: 'text', pane: S.view, data: ta.value });
      ta.value = '';
    }
    S.draftFor = ta.value ? (S.draftFor ?? byId(S.view)?.kind) : null;
    autosize(ta);
    syncSend();
  });
  ta.addEventListener('beforeinput', (e) => {
    if (!S.direct) return;
    const map = { insertLineBreak: '\r', insertParagraph: '\r', deleteContentBackward: '\x7f', deleteWordBackward: '\x17' };
    if (map[e.inputType]) {
      e.preventDefault();
      send({ t: 'text', pane: S.view, data: map[e.inputType] });
    } else if (e.inputType === 'insertText' && e.data) {
      e.preventDefault();
      send({ t: 'text', pane: S.view, data: e.data });
    }
    term?.stick();
  });
  ta.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !S.direct) {
      e.preventDefault();
      submit();
    }
  });
  ta.addEventListener('focus', () => setTimeout(() => term?.stick(), 300));
  noBlur(b, submit);
}

async function submit() {
  const ta = sess?.querySelector('textarea');
  if (!ta || S.view == null) return;
  if (S.direct) return pressKey('enter');
  const text = ta.value.trim();
  if (!text) return pressKey('enter');
  const agent = (S.draftFor ?? byId(S.view)?.kind) === 'agent';
  if (await send({ t: 'send', pane: S.view, text, agent })) {
    ta.value = '';
    S.draftFor = null;
    autosize(ta);
    syncSend();
    term?.stick();
  }
}

// The host did not send the message (agent awaiting permission, queue full…): restore it to
// the input box unless the user has already started typing another.
function giveBack(text) {
  const ta = sess?.querySelector('textarea');
  if (!ta || S.direct || ta.value) return;
  ta.value = text;
  S.draftFor = byId(S.view)?.kind;
  autosize(ta);
  syncSend();
}

// ───────────────────────── Terminal ─────────────────────────
//
// Rows arrive as text with style runs: [text, [len, fg, bg, flags]…] (or plain text).
// The last `rows` entries are the active screen; everything above is scrollback.
// When the screen scrolls, the host only reports how many rows scrolled up and sends the new ones.

const FL = { 1: 'b', 2: 'i', 4: 'u', 8: 'd', 16: 's', 64: 'c' };
const MAX_LINES = 4000;

function lineNode(line) {
  const d = document.createElement('div');
  if (line == null || line === '') return d;
  if (typeof line === 'string') {
    d.textContent = line;
    return d;
  }
  if (!Array.isArray(line) || typeof line[0] !== 'string') return d;
  const text = line[0];
  let pos = 0;
  for (let i = 1; i < line.length; i++) {
    if (!Array.isArray(line[i])) continue;
    const [len, fg, bg, fl] = line[i];
    if (typeof len !== 'number' || len < 0) continue;
    const part = text.slice(pos, pos + len);
    pos += len;
    if (fg < 0 && bg < 0 && !fl) {
      d.append(part);
      continue;
    }
    const sp = document.createElement('span');
    sp.textContent = part;
    if (fg >= 0) sp.style.color = hex(fg);
    if (bg >= 0) sp.style.background = hex(bg);
    if (fl) {
      for (const bit in FL) if (fl & bit) sp.classList.add(FL[bit]);
    }
    d.append(sp);
  }
  if (pos < text.length) d.append(text.slice(pos));
  return d;
}

class Term {
  constructor(node, jump) {
    this.node = node;
    this.lines = node.querySelector('.lines');
    this.hint = node.querySelector('.more-hint');
    this.jump = jump;
    this.rows = 0;
    this.cols = 0;
    this.atBottom = true;
    this.loading = false;
    this.exhausted = false;
    this.setFit(S.fit);
    this.setSize(S.size);
    node.addEventListener('scroll', () => this.onScroll(), { passive: true });
    jump.onclick = () => this.stick(true);
    // In the alternate screen (fullscreen Claude Code, less, vim…) there is no local scrollback:
    // gestures are forwarded to the host as mouse wheel events so the program handles scrolling.
    this.wheelPx = 0;
    this.wheelOut = 0;
    this.wheelAt = null;
    this.drag = null;
    this.fling = 0;
    node.addEventListener('touchstart', (e) => this.touchStart(e), { passive: true });
    node.addEventListener('touchmove', (e) => this.touchMove(e), { passive: false });
    node.addEventListener('touchend', () => this.touchEnd(), { passive: true });
    node.addEventListener('touchcancel', () => (this.drag = null), { passive: true });
    node.addEventListener('wheel', (e) => this.onWheel(e), { passive: false });
  }

  lineHeight() {
    return parseFloat(getComputedStyle(this.node).lineHeight) || 16;
  }

  // Cell under the finger: Claude Code scrolls the pane underneath.
  cellAt(x, y) {
    const r = this.lines.getBoundingClientRect();
    const cw = this.cw || 8;
    const row = Math.floor((y - r.top) / this.lineHeight());
    const col = Math.floor((x - r.left) / cw);
    return { row: Math.max(0, Math.min(this.rows - 1, row)), col: Math.max(0, Math.min(this.cols - 1, col)) };
  }

  // `px` > 0: scroll up (earlier content). Emits one row per line-height traveled, matching
  // desktop wheel scrolling, at most one message per frame.
  wheel(px, at) {
    // Discard leftover sub-line delta when reversing direction.
    if (px * this.wheelPx < 0) this.wheelPx = 0;
    this.wheelPx += px;
    const lh = this.lineHeight();
    const n = Math.trunc(this.wheelPx / lh);
    if (!n) return;
    this.wheelPx -= n * lh;
    this.wheelOut += n;
    if (at) this.wheelAt = at;
    if (this.wheelRaf) return;
    this.wheelRaf = requestAnimationFrame(() => {
      this.wheelRaf = 0;
      const lines = this.wheelOut;
      this.wheelOut = 0;
      if (lines && this.alt && term === this) send({ t: 'wheel', pane: S.view, lines, ...(this.wheelAt || {}) });
    });
  }

  touchStart(e) {
    cancelAnimationFrame(this.fling);
    this.fling = 0;
    this.drag = null;
    if (!this.alt || e.touches.length !== 1) return;
    const t = e.touches[0];
    this.drag = { x0: t.clientX, y0: t.clientY, y: t.clientY, dir: null, samples: [[e.timeStamp, t.clientY]] };
    this.wheelPx = 0;
    this.wheelAt = this.cellAt(t.clientX, t.clientY);
  }

  touchMove(e) {
    const d = this.drag;
    if (!d || !this.alt || e.touches.length !== 1) return;
    const t = e.touches[0];
    if (!d.dir) {
      const dx = Math.abs(t.clientX - d.x0);
      const dy = Math.abs(t.clientY - d.y0);
      if (dx < 6 && dy < 6) return;
      // Let horizontal swipes use native scrolling (when the terminal is wider than the phone).
      d.dir = dy > dx ? 'y' : 'x';
      d.y = t.clientY;
    }
    if (d.dir !== 'y') return;
    // While selecting text, let drag handles adjust the selection rather than scrolling.
    const sel = getSelection();
    if (sel && !sel.isCollapsed && this.node.contains(sel.anchorNode)) return;
    e.preventDefault();
    this.wheel(t.clientY - d.y);
    d.y = t.clientY;
    d.samples.push([e.timeStamp, t.clientY]);
    if (d.samples.length > 6) d.samples.shift();
  }

  // On a fast release, coast briefly with momentum like native scrolling.
  touchEnd() {
    const d = this.drag;
    this.drag = null;
    if (!d || d.dir !== 'y' || !this.alt) return;
    const s = d.samples.filter(([ts]) => d.samples.at(-1)[0] - ts < 100);
    if (s.length < 2) return;
    const [t0, y0] = s[0];
    const [t1, y1] = s.at(-1);
    let v = (y1 - y0) / Math.max(1, t1 - t0);
    if (Math.abs(v) < 0.3 || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    let last = performance.now();
    const step = (now) => {
      const dt = Math.min(48, now - last);
      last = now;
      this.wheel(v * dt);
      v *= Math.pow(0.95, dt / 16);
      this.fling = Math.abs(v) > 0.05 && this.alt && term === this ? requestAnimationFrame(step) : 0;
    };
    this.fling = requestAnimationFrame(step);
  }

  // Mouse wheel or trackpad (when opened on a desktop browser).
  onWheel(e) {
    if (!this.alt || Math.abs(e.deltaY) < Math.abs(e.deltaX)) return;
    e.preventDefault();
    const k = e.deltaMode === 1 ? this.lineHeight() : e.deltaMode === 2 ? this.node.clientHeight : 1;
    this.wheel(-e.deltaY * k, this.cellAt(e.clientX, e.clientY));
  }

  setFit(fit) {
    this.node.classList.toggle('nofit', !fit);
  }

  setSize(px) {
    const r = document.documentElement.style;
    r.setProperty('--term-size', `${px}px`);
    r.setProperty('--term-line', `${Math.round(px * 1.24)}px`);
    this.cw = null;
  }

  measure() {
    if (!this.cw) {
      const probe = document.createElement('span');
      probe.textContent = 'M'.repeat(50);
      probe.style.cssText = 'position:absolute;visibility:hidden;white-space:pre';
      this.lines.append(probe);
      this.cw = probe.getBoundingClientRect().width / 50;
      probe.remove();
    }
    const cs = getComputedStyle(this.node);
    const w = this.node.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight);
    const lh = parseFloat(cs.lineHeight) || 16;
    const h = this.node.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom);
    return { cols: Math.max(20, Math.floor(w / this.cw)), rows: Math.max(8, Math.floor(h / lh)) };
  }

  onScroll() {
    const n = this.node;
    this.atBottom = n.scrollHeight - n.scrollTop - n.clientHeight < 24;
    if (this.atBottom) this.jump.classList.remove('show');
    if (n.scrollTop < 300 && !this.loading && !this.exhausted && !this.alt && this.lines.childElementCount > this.rows) {
      this.loading = true;
      this.hint.hidden = false;
      send({ t: 'more', pane: S.view, have: this.lines.childElementCount - this.rows });
    }
  }

  stick(smooth) {
    this.atBottom = true;
    this.jump.classList.remove('show');
    const n = this.node;
    if (smooth) n.scrollTo({ top: n.scrollHeight, behavior: 'smooth' });
    else n.scrollTop = n.scrollHeight;
  }

  apply(m) {
    const L_ = this.lines;
    const scroll = typeof m.scroll === 'number' && m.scroll > 0 ? Math.min(Math.trunc(m.scroll), 400) : 0;
    if (m.reset) {
      const rows = Math.max(1, Math.min(500, Math.trunc(Number(m.rows) || 0)));
      const cols = Math.max(1, Math.min(500, Math.trunc(Number(m.cols) || 0)));
      L_.textContent = '';
      this.exhausted = false;
      this.loading = false;
      this.hint.hidden = true;
      this.alt = !!m.alt;
      this.rows = rows;
      this.cols = cols;
      const frag = document.createDocumentFragment();
      for (const line of Array.isArray(m.hist) ? m.hist.slice(-MAX_LINES) : []) frag.append(lineNode(line));
      for (let i = 0; i < rows; i++) frag.append(document.createElement('div'));
      L_.append(frag);
      if (!m.fit) this.node.classList.add('nofit');
      else this.node.classList.toggle('nofit', !S.fit);
      this.atBottom = true;
    } else if (scroll > 0) {
      const frag = document.createDocumentFragment();
      for (let i = 0; i < scroll; i++) frag.append(document.createElement('div'));
      L_.append(frag);
    }
    const base = L_.childElementCount - this.rows;
    if (Array.isArray(m.set)) {
      for (const entry of m.set) {
        if (!Array.isArray(entry)) continue;
        const [i, line] = entry;
        const old = L_.children[base + i];
        if (old) old.replaceWith(lineNode(line));
      }
    }
    while (L_.childElementCount > MAX_LINES) L_.firstElementChild.remove();
    if (this.atBottom) this.stick();
    else if (scroll > 0 || (Array.isArray(m.set) && m.set.length)) this.jump.classList.add('show');
  }

  older(lines) {
    this.loading = false;
    this.hint.hidden = true;
    if (!Array.isArray(lines) || !lines.length) {
      this.exhausted = true;
      return;
    }
    const n = this.node;
    const before = n.scrollHeight;
    const frag = document.createDocumentFragment();
    for (const line of lines) frag.append(lineNode(line));
    this.lines.prepend(frag);
    n.scrollTop += n.scrollHeight - before;
  }
}

// ───────────────────────── Settings ─────────────────────────

function openSettings() {
  const trigger = document.activeElement;
  const veil = el('<div class="veil"></div>');
  const pushOn = pushWanted();
  const sheet = el(`
    <div class="sheet" role="dialog" aria-modal="true" aria-label="${esc(L.settings)}">
      <div class="grip"></div>
      <button class="sheet-close" aria-label="${esc(L.close)}">×</button>
      <h2>${esc(S.mac || 'midterm')}</h2>
      <div class="s">${ICON.lock}${esc(L.linked)}</div>
      ${S.saved && 'PushManager' in self && (!isIos || standalone) ? `<button class="opt push"><div class="body"><div>${esc(L.notifTitle)}</div><div class="d">${esc(L.notifBody)}</div></div><div class="switch ${pushOn ? 'on' : ''}"></div></button>` : ''}
      <button class="opt fit"><div class="body"><div>${esc(L.fit)}</div><div class="d">${esc(L.fitBody)}</div></div><div class="switch ${S.fit ? 'on' : ''}"></div></button>
      <div class="opt"><div class="body"><div>${esc(L.textSize)}</div></div><div class="stepper"><button class="key smaller">A−</button><button class="key bigger">A+</button></div></div>
      <button class="opt danger unpair"><div class="body"><div>${esc(L.unpair)}</div><div class="d">${esc(L.unpairBody)}</div></div></button>
    </div>`);
  const close = () => {
    if (sheet.inert) return;
    sheet.inert = true;
    app.inert = false;
    trigger?.focus({ preventScroll: true });
    veil.classList.remove('show');
    sheet.classList.remove('show');
    setTimeout(() => {
      veil.remove();
      sheet.remove();
    }, 400);
  };
  veil.onclick = close;
  sheet.querySelector('.sheet-close').onclick = close;
  sheet.onkeydown = (event) => {
    if (event.key === 'Escape') close();
  };
  sheet.querySelector('.push')?.addEventListener('click', async (e) => {
    const sw = e.currentTarget.querySelector('.switch');
    if (sw.classList.contains('on')) {
      await unsubscribePush();
      sw.classList.remove('on');
    } else {
      await subscribePush();
      sw.classList.toggle('on', pushWanted());
    }
    renderNotifCard();
  });
  sheet.querySelector('.fit').onclick = (e) => {
    S.fit = !S.fit;
    prefs.set('mt.fit', S.fit ? '1' : '0');
    e.currentTarget.querySelector('.switch').classList.toggle('on', S.fit);
  };
  const size = (d) => {
    S.size = Math.max(9, Math.min(20, S.size + d));
    prefs.set('mt.size', String(S.size));
    term?.setSize(S.size);
    sendView();
  };
  sheet.querySelector('.smaller').onclick = () => size(-1);
  sheet.querySelector('.bigger').onclick = () => size(1);
  sheet.querySelector('.unpair').onclick = async () => {
    // Send `unsub` to the relay while the WebSocket is still open before disconnecting.
    await Promise.race([unsubscribePush(), new Promise((resolve) => setTimeout(resolve, 1500))]);
    disconnect();
    try {
      if (S.saved) await MTC.idbSet('key', undefined);
    } catch {
      return toast(L.unlinkFailed);
    }
    if (!prefs.clear() && prefs.get('mt.key')) return toast(L.unlinkFailed);
    if (isIos && standalone) prefs.set('mt.home', '1'); // prevent the Home Screen icon from re-linking
    location.replace(location.pathname);
  };
  // Swipe down to dismiss.
  let y0 = null;
  sheet.addEventListener('touchstart', (e) => (y0 = sheet.scrollTop <= 0 ? e.touches[0].clientY : null), { passive: true });
  sheet.addEventListener(
    'touchmove',
    (e) => {
      if (y0 == null) return;
      const dy = Math.max(0, e.touches[0].clientY - y0);
      sheet.style.transition = 'none';
      sheet.style.transform = `translateY(${dy}px)`;
    },
    { passive: true },
  );
  sheet.addEventListener('touchend', (e) => {
    if (y0 == null) return;
    const dy = e.changedTouches[0].clientY - y0;
    sheet.style.transition = '';
    sheet.style.transform = '';
    y0 = null;
    if (dy > 90) close();
  });
  document.body.append(veil, sheet);
  app.inert = true;
  sheet.querySelector('.sheet-close').focus({ preventScroll: true });
  requestAnimationFrame(() => {
    veil.classList.add('show');
    sheet.classList.add('show');
  });
}

// ───────────────────────── Toast ─────────────────────────

let toastEl = null;
let toastTimer = null;

function toast(text) {
  if (!toastEl) {
    toastEl = el('<div class="toast" role="status"></div>');
    document.body.append(toastEl);
  }
  toastEl.textContent = text;
  requestAnimationFrame(() => toastEl.classList.add('show'));
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toastEl.classList.remove('show'), 1800);
}

// ───────────────────────── Keyboard and viewport ─────────────────────────
//
// On iOS the keyboard overlays the page instead of resizing it: adjust the app to the visible
// area (visualViewport) so the input box and key bar always sit directly above the keyboard.

function trackViewport() {
  const vv = window.visualViewport;
  if (!vv) return;
  let lastW = innerWidth;
  const sync = () => {
    const r = document.documentElement.style;
    r.setProperty('--vvh', `${vv.height}px`);
    r.setProperty('--vvt', `${vv.offsetTop}px`);
    const kb = innerHeight - vv.height > 120;
    r.setProperty('--kb-gap', kb ? '0px' : 'env(safe-area-inset-bottom, 0px)');
    if (term?.atBottom) term.stick();
    // Refit the terminal on orientation change (skip while the keyboard is open to avoid shrinking).
    if (innerWidth !== lastW) {
      lastW = innerWidth;
      if (!kb) setTimeout(sendView, 150);
    }
  };
  vv.addEventListener('resize', sync);
  vv.addEventListener('scroll', sync);
  sync();
}

boot();
