// One window and one continuous take. Scroll yields `t` (the scene and progress within it) and
// everything visible is a function of `t`, so it works in reverse too.
const $ = (selector, root = document) => root.querySelector(selector)
const $$ = (selector, root = document) => [...root.querySelectorAll(selector)]
const { min, max, round, floor, hypot } = Math

const clamp = x => min(1, max(0, x))
const mix = (a, b, k) => a + (b - a) * k
const ease = k => (k < .5 ? 4 * k ** 3 : 1 - (2 - 2 * k) ** 3 / 2)
const out = k => 1 - (1 - k) ** 4
const seg = (t, a, b) => clamp((t - a) / (b - a))

// Interpolates between keyframes [[t, value], …]. Value is a number or an array.
function track(keys, t, curve = ease) {
  if (t <= keys[0][0]) return keys[0][1]
  for (let i = 1; i < keys.length; i++) {
    const [b, to] = keys[i]
    if (t > b) continue
    const [a, from] = keys[i - 1]
    const k = curve((t - a) / (b - a))
    return Array.isArray(to) ? to.map((v, j) => mix(from[j], v, k)) : mix(from, to, k)
  }
  return keys.at(-1)[1]
}

const still = matchMedia('(prefers-reduced-motion: reduce)')
const platform = navigator.userAgentData?.platform || navigator.platform
const os = /^Win/.test(platform) ? 'windows' : /Linux/.test(platform) ? 'linux' : 'mac'

/* Keys */

function keys(combo) {
  const parts = combo.split(' ')
  const key = parts.pop()
  if (os === 'mac') return [...parts.map(p => ({ shift: '⇧', alt: '⌥', mod: '⌘' })[p]), key]
  if (!parts.length) return [key]
  if (parts.includes('alt')) return ['Ctrl', 'Alt', key]
  return parts.includes('shift') ? ['Ctrl', 'Shift', 'Alt', key] : ['Ctrl', 'Shift', key]
}
for (const kbd of $$('kbd[data-keys]')) kbd.textContent = keys(kbd.dataset.keys).join(os === 'mac' ? '' : ' ')

/* Content that is easier to generate */

const AGENTS = [
  ['Claude Code', '../claude.svg'], ['Codex', '../openai.svg'], ['Gemini CLI', '../gemini.svg'],
  ['Antigravity', '../antigravity.svg'], ['Copilot CLI', '../copilot.svg'], ['opencode', '../opencode.svg'],
  ['Grok Build', '../grok.svg'], ['Pi', '../pi.svg'], ['Amp', 'amp'], ['Cline', 'cline'], ['Goose', 'goose'],
  ['Hermes', 'hermes'], ['Junie', 'junie'], ['Kilo Code', 'kilo'], ['Kimi', 'kimi'], ['Kiro', 'kiro'],
  ['MiniMax', 'minimax'], ['Mistral Vibe', 'mistral'], ['OpenClaw', 'openclaw'], ['Qwen Code', 'qwen'],
]
$('.grid').innerHTML = AGENTS.map(([name, file]) =>
  `<li><img src="${file.includes('/') ? file : `agents/${file}.svg`}" alt="">` + `<span>${name}</span></li>`).join('')

// From src/themes.rs: background, foreground, red, green, yellow, blue, cyan, and the page backdrop color.
const THEMES = [
  ['Dark'],
  ['Dracula', '#282a36', '#f8f8f2', '#ff5555', '#50fa7b', '#f1fa8c', '#bd93f9', '#8be9fd', '#bd93f9'],
  ['Nord', '#2e3440', '#d8dee9', '#bf616a', '#a3be8c', '#ebcb8b', '#81a1c1', '#88c0d0', '#88c0d0'],
  ['One Dark', '#282c34', '#abb2bf', '#e06c75', '#98c379', '#e5c07b', '#61afef', '#56b6c2', '#e5c07b'],
  ['Tokyo Night', '#1a1b26', '#c0caf5', '#f7768e', '#9ece6a', '#e0af68', '#7aa2f7', '#7dcfff', '#7aa2f7'],
  ['Catppuccin Mocha', '#1e1e2e', '#cdd6f4', '#f38ba8', '#a6e3a1', '#f9e2af', '#89b4fa', '#94e2d5', '#f5c2e7'],
  ['Catppuccin Latte', '#eff1f5', '#4c4f69', '#d20f39', '#40a02b', '#df8e1d', '#1e66f5', '#179299', '#ea76cb'],
  ['Gruvbox Dark', '#282828', '#ebdbb2', '#cc241d', '#98971a', '#d79921', '#458588', '#689d6a', '#fabd2f'],
  ['Gruvbox Light', '#fbf1c7', '#3c3836', '#cc241d', '#98971a', '#d79921', '#458588', '#689d6a', '#b8bb26'],
]
$('.picker ol').innerHTML = THEMES.map(([name, , , ...colors]) =>
  `<li>${name}<span>${colors.slice(0, 4).map(c => `<i style="background:${c}"></i>`).join('')}</span></li>`).join('')

const CODE = [
  ['', '<i class="k">import</i> { useMetrics } <i class="k">from</i> <i class="s">\'../hooks/useMetrics\'</i>'],
  ['add', '<i class="k">import</i> { <i class="f">Chart</i> } <i class="k">from</i> <i class="s">\'./Chart\'</i>'],
  ['', ''],
  ['', '<i class="k">export function</i> <i class="f">LatencyCard</i>() {'],
  ['del', '  <i class="k">const</i> { p95 } = <i class="f">useMetrics</i>()'],
  ['add', '  <i class="k">const</i> { p95<mark>, history</mark> } = <i class="f">useMetrics</i>()'],
  ['', ''],
  ['', '  <i class="k">return</i> ('],
  ['', '    &lt;<i class="s">section</i> <i class="f">className</i>=<i class="s">"card"</i>&gt;'],
  ['del', '      &lt;<i class="s">h2</i>&gt;<mark>Latency</mark>&lt;/<i class="s">h2</i>&gt;'],
  ['add', '      &lt;<i class="s">h2</i>&gt;<mark>P95 latency</mark>&lt;/<i class="s">h2</i>&gt;'],
  ['', '      &lt;<i class="s">strong</i>&gt;{p95} ms&lt;/<i class="s">strong</i>&gt;'],
  ['add', '      &lt;<i class="s">Chart</i> <i class="f">data</i>={history} <i class="f">unit</i>=<i class="s">"ms"</i> /&gt;'],
  ['', '    &lt;/<i class="s">section</i>&gt;'],
  ['', '  )'],
  ['', '}'],
]
let number = 0
$('.code').innerHTML = CODE.map(([kind, html]) =>
  `<p class="${kind}" data-n="${kind === 'del' ? '−' : `${++number}${kind === 'add' ? ' +' : ''}`}">${html}</p>`).join('')
const changed = $$('.code .add, .code .del')

const TOKENS = [5.8, 2.4, 2.3, 3.6, 6.1, 3.1, 3, 4.4, 1.7, .7, 4.5, 5.5, 3.4, 6, 1.2, .6, 2, 1.4, 2.5, 5.4, 3.8, 2.6, 1.1, 2.9, 4.9, 1, 2.4, 3.9, 1.8, 7.1]
const total = TOKENS.reduce((a, b) => a + b * 1.028, 0)
$('.use-bars').innerHTML = TOKENS.map((v, i) =>
  `<i style="--in:${(v / 7.1).toFixed(3)};--out:${min(1, v / 7.1 * (.8 + (i * 7 % 5) / 10)).toFixed(3)}"></i>`).join('')
const bars = $$('.use-bars i')

$('.pixels').innerHTML = '<i></i>'.repeat(12)
const pixels = $$('.pixels i')
// Position of each pixel in the icon, as fractions of its side length.
const MARK = [
  ...[0, 1, 2, 3, 2, 1, 0].map((column, line) => [.2206 + column * .0558, .3042 + line * .0558]),
  ...[0, 1, 2, 3, 4].map(column => [.4994 + column * .0558, .6388]),
]
const PIXEL = .0497

/* Scenes */

const scenes = $$('.scenes section').map(el => {
  const [title, text] = el.children
  return { el, id: el.id, title: title.textContent, text: text.textContent }
})
// With Reduce Motion enabled there is no scrubbing: each scene shows its completed states.
const HOLDS = { open: [0], ask: [.58, .98], wait: [.3, .78], panes: [.35, .66, .96], browser: [.5, .97], themes: [.2, .35, .5, .65, .8, .95], stream: [.4, .95], phone: [.5, .95] }

$('.ticks').innerHTML = scenes.map(s => `<a href="#${s.id}" aria-label="${s.title}"><span>${s.title}</span></a>`).join('')
const ticks = $$('.ticks a')

/* Layout measurements */

const stage = $('.stage')
const head = $('.head')
const say = $('.say')
const sub = $('.sub')
const hint = $('.hint')
const win = $('.win')
const ui = $('.ui')
const side = $('.side')
const main = $('.main')
const home = $('.home')
const mobile = $('.mobile')
const grid = $('.grid')
const field = $('.field')
const paint = field.getContext('2d')
const view = { tops: [] }

function measure() {
  const w = stage.clientWidth
  // The window fits in the visible height even when the browser bar is expanded.
  const h = min(innerHeight, stage.clientHeight)
  const narrow = w <= 800
  const edge = parseFloat(getComputedStyle(head).left)
  const size = narrow ? min(w * .112, h * .062) : min(w * .058, h * .108, 104)
  stage.style.setProperty('--say', size + 'px')
  stage.style.setProperty('--hero', narrow ? 1.22 : 1.24)
  const top = parseFloat(getComputedStyle(head).top) + size + (narrow ? size + 74 : 50 + size * .3)
  const foot = narrow ? 16 : max(28, h * .045)
  const full = [edge, top, w - 2 * edge, h - top - foot]
  const u = narrow ? min(18, full[2] / 29) : min(22, max(11, min(full[2] / 80, full[3] / 33)))
  const tile = narrow ? min(w * .5, h * .34) : min(h * .38, w * .3)
  const tall = min(full[3], 720)
  const wide = min(tall * .51, full[2])
  Object.assign(view, {
    w, h, narrow, u, full,
    tile: [edge, h - foot - tile, tile, tile],
    phone: [(w - wide) / 2, full[1] + (full[3] - tall) / 2, wide, tall],
  })
  win.style.setProperty('--u', u + 'px')
  grid.style.setProperty('--cols', narrow ? 4 : 5)
  ui.style.width = full[2] + 'px'
  ui.style.height = full[3] + 'px'
  mobile.style.fontSize = wide / 21 + 'px'
  mobile.style.width = wide + 'px'
  mobile.style.height = tall + 'px'
  side.style.width = (narrow ? full[2] : 22 * u) + 'px'
  hint.style.left = edge + tile + 20 + 'px'
  hint.style.top = h - foot - 26 + 'px'
  const scale = min(2, devicePixelRatio)
  field.width = round(w * scale)
  field.height = round(stage.clientHeight * scale)
  paint.setTransform(scale, 0, 0, scale, 0, 0)
  view.painted = null
  const y = scrollY
  view.tops = scenes.map(s => s.el.getBoundingClientRect().top + y)
  view.end = $('.tour').getBoundingClientRect().bottom + y - stage.clientHeight
}

function target() {
  const { tops, end } = view
  let i = tops.length - 1
  while (i > 0 && scrollY < tops[i]) i--
  const k = clamp((scrollY - tops[i]) / ((tops[i + 1] ?? end) - tops[i]))
  if (!still.matches) return i + k
  const holds = HOLDS[scenes[i].id] ?? [.95]
  return i + holds[min(holds.length - 1, floor(k * holds.length))]
}

/* The backdrop acts as a status indicator: the new color spreads, pixel by pixel, from its trigger. */

const PAPER = '#eceef1', BLUE = '#52a7ff', AMBER = '#ffb224', GREEN = '#45cf74', GRAY = '#b4bac3'
const FLOODS = [
  [1.62, 1.96, BLUE, '.send'],
  [3.05, 3.4, AMBER, '.row.ask .logo'],
  [3.84, 4.1, BLUE, '#p-perm .yes'],
  [5.74, 5.98, GREEN, '.site .ms'],
  [6.04, 6.32, PAPER, '#p-diff .cap'],
  [9.04, 9.34, GRAY, '#p-env'],
  [10.16, 10.42, AMBER, '.card .logo'],
  [10.64, 10.92, GREEN, '.btns .yes'],
  [11.02, 11.3, PAPER, '.win'],
]

function paintField(t) {
  let base = PAPER
  let flood
  for (const f of FLOODS) {
    if (f[1] <= t) base = f[2]
    else if (f[0] < t) flood = f
  }
  const theme = themeAt(t)
  if (theme > 0 || (t >= 8 && t < 9.34)) base = THEMES[theme || (t > 8.5 ? THEMES.length - 1 : 0)][8] ?? PAPER
  const k = flood ? seg(t, flood[0], flood[1]) : 0
  const state = base + (flood?.[2] ?? '') + k.toFixed(4)
  if (state === view.painted) return
  view.painted = state
  const { w } = view
  const h = stage.clientHeight
  paint.fillStyle = base
  paint.fillRect(0, 0, w, h)
  setTone(k > .6 ? flood[2] : base)
  if (!flood) return
  const box = $(flood[3]).getBoundingClientRect()
  const origin = stage.getBoundingClientRect()
  const ox = box.left - origin.left + box.width / 2
  const oy = box.top - origin.top + box.height / 2
  const cell = max(26, w / 40)
  const band = cell * 7
  const reach = hypot(max(ox, w - ox), max(oy, h - oy)) + cell
  const front = k * (reach + band)
  paint.fillStyle = flood[2]
  for (let y = 0; y < h; y += cell) {
    for (let x = 0; x < w; x += cell) {
      const grown = clamp((front - hypot(x + cell / 2 - ox, y + cell / 2 - oy)) / band)
      if (!grown) continue
      // At full size, overlap by half a pixel with neighbors to avoid seams.
      const s = grown === 1 ? cell + .5 : cell * grown
      paint.fillRect(x + (cell - min(s, cell)) / 2, y + (cell - min(s, cell)) / 2, s, s)
    }
  }
}

const tone = $('meta[name=theme-color]')
function setTone(color) {
  if (tone.content === color) return
  tone.content = color
  stage.style.backgroundColor = color
}

/* Window */

// [left, top, right, bottom] of each pane, as fractions of the pane area.
const ALL = [0, 0, 1, 1]
const WIDE = {
  agent: [[4.06, ALL], [4.24, [0, 0, .5, 1]], [5.02, [0, 0, .5, 1]], [5.22, [0, 0, .5, .58]], [7.4, [0, 0, .5, .58]], [7.41, [0, 0, .5, 1]]],
  test: [[4.06, [1, 0, 1.5, 1]], [4.24, [.5, 0, 1, 1]], [4.42, [.5, 0, 1, 1]], [4.58, [.5, 0, 1, .54]], [4.72, [.5, 0, 1, .54]], [4.88, [.5, 0, 1, 1]]],
  dev: [[4.42, [.5, 1, 1, 1.46]], [4.58, [.5, .54, 1, 1]], [4.72, [.5, .54, 1, 1]], [4.88, [.27, .34, .76, .76]], [5.02, [.27, .34, .76, .76]], [5.22, [0, .58, .5, 1]]],
  web: [[5.02, [1, 0, 1.5, 1]], [5.22, [.5, 0, 1, 1]]],
}
const NARROW = {
  agent: [[4.06, ALL], [4.24, [0, 0, 1, .46]], [7.4, [0, 0, 1, .46]], [7.41, [0, 0, 1, .5]]],
  test: [[4.06, [0, 1, 1, 1.54]], [4.24, [0, .46, 1, 1]], [7.4, [0, .46, 1, 1]], [7.41, [0, .5, 1, 1]]],
  dev: [[4.42, [0, 1, 1, 1.3]], [4.58, [0, .7, 1, 1]], [4.72, [0, .7, 1, 1]], [4.88, [.1, .36, .95, .64]], [5.02, [.1, .36, .95, .64]], [5.22, [.1, 1.05, .95, 1.33]]],
  web: [[5.02, [0, 1, 1, 1.54]], [5.22, [0, .46, 1, 1]]],
}
const SHARED = {
  perm: [[3.42, [0, .2, 1, 1.2]], [3.58, ALL], [4, ALL], [4.12, [0, -.2, 1, .8]]],
  diff: [[6, [1, 0, 2, 1]], [6.2, ALL]],
  usage: [[7, [0, 1, 1, 2]], [7.2, ALL], [7.98, ALL], [8.14, [0, -1.05, 1, -.05]]],
  env: [[9, [1, 0, 2, 1]], [9.2, ALL]],
}
// When each pane is visible and at what opacity.
const SHOWN = {
  agent: [[1.66, 0], [1.76, 1], [9.2, 1], [9.21, 0]],
  perm: [[3.42, 0], [3.52, 1], [4.02, 1], [4.12, 0]],
  test: [[4.06, 0], [4.08, 1], [5.2, 1], [5.24, 0], [7.4, 0], [7.41, 1], [9.2, 1], [9.21, 0]],
  dev: [[4.42, 0], [4.44, 1], [6.2, 1], [6.21, 0]],
  web: [[5.02, 0], [5.04, 1], [6.2, 1], [6.21, 0]],
  diff: [[6, 0], [6.01, 1], [7.2, 1], [7.21, 0]],
  usage: [[7, 0], [7.01, 1], [8.14, 1], [8.15, 0]],
  env: [[9, 0], [9.01, 1], [10.24, 1], [10.25, 0]],
}
// Lines written in each terminal.
const LINES = {
  agent: [[1.74, 0], [1.8, 2], [2.15, 2], [2.85, 6], [5.22, 6], [5.34, 8], [5.52, 8], [5.58, 10], [5.72, 10], [5.78, 12]],
  test: [[4.22, 0], [4.4, 11]],
  dev: [[4.54, 0], [4.66, 5]],
}
const CASTS = [
  [1.98, 2.34, 'shift mod A'], [3.4, 3.76, 'mod J'], [4.02, 4.36, 'mod D'], [4.38, 4.66, 'mod D'],
  [4.7, 5, 'alt mod F'], [5.98, 6.36, 'mod E'], [6.98, 7.36, 'shift mod U'], [7.98, 8.3, 'mod ,'],
]

const panes = Object.fromEntries($$('.pane').map(el => {
  const term = $('.term', el)
  // Strip HTML line breaks: each line is a block element.
  if (term) for (const node of [...term.childNodes]) if (node.nodeType === 3) node.remove()
  return [el.id.slice(2), { el, term, lines: term ? [...term.children] : [], count: -1 }]
}))

const show = (el, on) => { if (el.hidden === on) el.hidden = !on }
const place = (el, [x, y, w, h]) => {
  el.style.transform = `translate(${x}px, ${y}px)`
  el.style.width = w + 'px'
  el.style.height = h + 'px'
}

const themeAt = t => (t < 8.22 || t >= 9.34 ? 0 : min(THEMES.length - 1, floor(seg(t, 8.22, 8.92) * THEMES.length)))
const PARTS = ['--bg', '--fg', '--r', '--g', '--y', '--b', '--c']
let worn = 0
function wear(index) {
  if (index === worn) return
  worn = index
  const [, ...colors] = THEMES[index]
  PARTS.forEach((part, i) => colors[i] ? win.style.setProperty(part, colors[i]) : win.style.removeProperty(part))
  for (const [part, amount] of [['--line', 16], ['--fill', 9], ['--dim', 62]]) {
    if (index) win.style.setProperty(part, `color-mix(in srgb, ${colors[1]} ${amount}%, ${colors[0]})`)
    else win.style.removeProperty(part)
  }
}

const typed = $('.typed')
const PROMPT = 'Add a live latency chart'
const cast = $('.cast')
const web = { site: $('.site'), pointer: $('.pointer'), line: $('.p95'), choices: $$('.site .seg i') }

function render(t) {
  const { full, tile, phone, u, narrow } = view

  // The icon opens into the window, shrinks into a phone, and expands back into a window.
  // It stretches sideways first, then rises once the hero headline is gone.
  const opening = ease(seg(t, .1, .84))
  const across = ease(seg(t, .1, .62))
  const upward = ease(seg(t, .4, .84))
  const toPhone = ease(seg(t, 10, 10.2)) * (1 - ease(seg(t, 11, 11.2)))
  const box = full.map((v, i) => mix(mix(tile[i], v, i % 2 ? upward : across), phone[i], toPhone))
  place(win, box)
  win.style.borderRadius = mix(mix(tile[2] * .22, 14, opening), phone[2] * .13, toPhone) + 'px'
  win.classList.toggle('shut', t < .1)
  ui.style.transform = `translate(${full[0] - box[0]}px, ${full[1] - box[1]}px)`
  show(ui, t < 10.25 && opening > .2)
  ui.style.opacity = seg(opening, .55, .95) * (1 - seg(t, 10.02, 10.16))
  hint.style.opacity = 1 - seg(t, .02, .1)

  const s = track(narrow ? [[2, 0], [2.2, 1], [3.42, 1], [3.58, 0]] : [[2, 0], [2.2, 1], [7, 1], [7.18, 0]], t)
  const sideWidth = narrow ? full[2] : 22 * u
  show(side, s > 0)
  side.style.transform = `translateX(${(s - 1) * sideWidth}px)`
  side.style.zIndex = narrow ? 2 : 0
  const pad = .55 * u
  const left = (narrow ? 0 : s * sideWidth) + (narrow || s < 1 ? pad * (1 - s) : 0)
  const room = [full[2] - left - pad, full[3] - 3.1 * u - pad]
  main.style.left = left + 'px'
  main.style.width = room[0] + 'px'
  main.style.bottom = pad + 'px'

  // Home screen: the prompt chevron morphs into the agent icon and the underscore into the caret.
  show(home, t < 1.82)
  home.style.opacity = 1 - seg(t, 1.68, 1.8)
  const letters = PROMPT.slice(0, round(seg(t, 1.1, 1.5) * PROMPT.length))
  if (typed.textContent !== letters) typed.textContent = letters
  $('.send').classList.toggle('hit', t > 1.58)
  const landed = seg(t, .78, .9)
  $('.who').style.opacity = landed
  $('.caret').style.opacity = landed === 1 ? 1 : 0
  show($('.pixels'), t < .9)
  if (t < .9) placePixels(box, opening, across, upward, landed)

  // Panes
  const rects = narrow ? NARROW : WIDE
  const gap = .5 * u
  for (const [name, pane] of Object.entries(panes)) {
    const alpha = track(SHOWN[name], t, k => k)
    show(pane.el, alpha > 0)
    if (!alpha) continue
    const [x0, y0, x1, y1] = track(rects[name] ?? SHARED[name], t)
    const inset = [x0 > .01 && x0 < .99 ? gap / 2 : 0, y0 > .01 && y0 < .99 ? gap / 2 : 0, x1 < .99 ? gap / 2 : 0, y1 < .99 ? gap / 2 : 0]
    const height = (y1 - y0) * room[1] - inset[1] - inset[3]
    place(pane.el, [x0 * room[0] + inset[0], y0 * room[1] + inset[1], (x1 - x0) * room[0] - inset[0] - inset[2], height])
    pane.el.style.opacity = alpha
    if (!LINES[name]) continue
    const count = round(track(LINES[name], t, k => k))
    if (count !== pane.count) {
      pane.count = count
      pane.lines.forEach((line, i) => { line.style.visibility = i < count ? '' : 'hidden' })
    }
    // Like a terminal, if it overflows, show the latest lines.
    const over = (count * 1.62 * .93 + 1.5) * u - (height - 2.7 * u)
    pane.term.style.transform = `translateY(${-max(0, over)}px)`
  }
  panes.dev.el.style.setProperty('--lift', track([[4.72, 0], [4.88, 1], [5.02, 1], [5.2, 0]], t))
  panes.dev.el.style.zIndex = t > 4.7 && t < 5.15 ? 3 : ''

  // Sidebar
  const waiting = t >= 3.05 && t < 3.86
  win.classList.toggle('waiting', waiting)
  $('.n-wait').textContent = waiting ? 1 : 0
  $('.n-work').textContent = waiting ? 3 : 4
  const jumped = t > 3.46 && t < 4.02
  $('.row.ask').classList.toggle('sel', jumped)
  $('.row.mine').classList.toggle('sel', !jumped)
  $$('.agents > :nth-child(n + 3)').forEach((el, i) => {
    const k = out(seg(t, 2.1 + i * .05, 2.3 + i * .05))
    el.style.opacity = k
    el.style.transform = k < 1 ? `translateY(${(1 - k) * u}px)` : ''
  })
  $('.tab.two').style.opacity = seg(t, 2.1, 2.2)
  const files = seg(t, 6.06, 6.14)
  show($('.tree'), files > 0)
  $('.tree').style.opacity = files
  $('.agents').style.opacity = 1 - seg(t, 5.98, 6.06)
  $('#p-perm .yes').classList.toggle('hit', t > 3.8)

  // Browser: the agent moves the pointer, clicks "1h", and the chart line draws.
  if (!panes.web.el.hidden) {
    const clicked = t > 5.5
    web.choices[0].classList.toggle('hit', !clicked)
    web.choices[1].classList.toggle('hit', clicked)
    web.line.style.strokeDasharray = `${out(seg(t, 5.51, 5.74))} 1`
    web.line.style.opacity = clicked ? 1 : 0
    const site = web.site.getBoundingClientRect()
    const goal = web.choices[1].getBoundingClientRect()
    const k = ease(seg(t, 5.28, 5.48))
    const x = mix(site.width * .3, goal.left - site.left + goal.width * .5, k)
    const y = mix(site.height * .86, goal.top - site.top + goal.height * .5, k) - Math.sin(k * Math.PI) * u * 2
    web.pointer.style.transform = `translate(${x}px, ${y}px) scale(${t > 5.48 && t < 5.53 ? .84 : 1})`
    web.pointer.style.opacity = seg(t, 5.2, 5.28)
  }

  if (!panes.diff.el.hidden) {
    changed.forEach((line, i) => { line.style.height = ease(seg(t, 6.24 + i * .06, 6.38 + i * .06)) * 1.62 + 'em' })
  }

  if (!panes.usage.el.hidden) {
    bars.forEach((bar, i) => bar.style.setProperty('--k', out(seg(t, 7.14 + i * .008, 7.42 + i * .008)).toFixed(4)))
    $('.count').textContent = (out(seg(t, 7.14, 7.66)) * total).toFixed(1) + 'M'
  }

  const picking = seg(t, 8.12, 8.19) * (1 - seg(t, 8.98, 9.06))
  show($('.picker'), picking > 0)
  $('.picker').style.opacity = picking
  $('.picker').style.transform = `translate(-50%, -50%) scale(${mix(.96, 1, picking)})`
  const theme = themeAt(t)
  // The last theme remains active until the next pane covers the window.
  wear(t >= 9.2 ? 0 : theme)
  $$('.picker li').forEach((li, i) => li.classList.toggle('on', i === theme))

  if (!panes.env.el.hidden) {
    panes.env.term.style.fontSize = mix(.93, narrow ? 1.06 : 1.75, ease(seg(t, 9.2, 9.36))) + 'em'
    $$('.key').forEach((key, i) => key.style.setProperty('--k', ease(seg(t, 9.44 + i * .09, 9.56 + i * .09))))
  }
  say.style.setProperty('--mask', ease(seg(t, 9.5, 9.7)))

  // Phone
  const held = seg(t, 10.12, 10.24) * (1 - seg(t, 11, 11.1))
  show(mobile, held > 0)
  mobile.style.opacity = held
  mobile.style.transform = `translate(${phone[0] - box[0]}px, ${phone[1] - box[1]}px)`
  mobile.classList.toggle('approved', t > 10.66)
  $('.btns .yes').classList.toggle('hit', t > 10.58 && t < 10.66)

  show(grid, t > 11.08)
  if (t > 11.08) {
    grid.style.opacity = seg(t, 11.08, 11.14)
    $$('li', grid).forEach((li, i) => {
      for (const el of li.children) el.style.opacity = seg(t, 11.1 + i * .012, 11.18 + i * .012)
    })
  }

  const press = CASTS.find(([a, b]) => t > a && t < b)
  show(cast, Boolean(press))
  if (press) {
    const [a, b, combo] = press
    if (cast.dataset.combo !== combo) {
      cast.dataset.combo = combo
      cast.innerHTML = keys(combo).map(key => `<kbd>${key}</kbd>`).join('')
    }
    const k = seg(t, a, a + .04) * (1 - seg(t, b - .05, b))
    cast.style.opacity = k
    cast.style.transform = `translate(-50%, ${(1 - k) * .6}em)`
  }

  paintField(t)
}

function placePixels(box, opening, across, upward, landed) {
  const { tile } = view
  // `ui` does not move while the window opens: the target can be measured at any time.
  const goal = opening > 0 && !ui.hidden ? [$('.who'), $('.caret')].map(el => el.getBoundingClientRect()) : null
  const origin = stage.getBoundingClientRect()
  // The chevron and bar travel as units: their corner tracks the window while the rest scales down.
  const corner = bar => {
    const [fx, fy] = MARK[bar ? 7 : 0]
    const from = [tile[0] + fx * tile[2], tile[1] + fy * tile[3]]
    if (!goal) return from
    const to = goal[bar ? 1 : 0]
    return [
      mix(from[0], to.left - origin.left + (bar ? 0 : to.width * .25), across),
      mix(from[1], to.top - origin.top + (bar ? to.height * .8 : 0), upward),
    ]
  }
  const corners = [corner(false), corner(true)]
  pixels.forEach((pixel, i) => {
    const bar = i > 6
    const first = MARK[bar ? 7 : 0]
    let dx = (MARK[i][0] - first[0]) * tile[2]
    let dy = (MARK[i][1] - first[1]) * tile[3]
    let w = PIXEL * tile[2]
    let h = w
    if (goal) {
      const to = goal[bar ? 1 : 0]
      const step = bar ? to.height / 5 : to.height / 7
      dx = mix(dx, bar ? 0 : (i < 4 ? i : 6 - i) * step, opening)
      dy = mix(dy, bar ? (7 - i) * step : i * step, opening)
      w = mix(w, bar ? to.width : step * .9, opening)
      h = mix(h, bar ? step : step * .9, opening)
    }
    const [x, y] = corners[Number(bar)]
    pixel.style.transform = `translate(${x + dx - box[0]}px, ${y + dy - box[1]}px) scale(${w}, ${h})`
    pixel.style.opacity = bar ? (landed === 1 ? 0 : 1) : 1 - landed
  })
}

/* The headline types at its own pace: pausing mid-scene never leaves a half-typed sentence. */

const line = { scene: -1, text: '', shown: 0, done: true, due: 0 }
function draw() {
  const { text, shown } = line
  const cover = s => s.replace('secrets', '<span class="secret">secrets</span>')
  say.innerHTML = cover(text.slice(0, shown)) + '<i class="cur"></i>' + (shown < text.length ? `<span class="rest">${text.slice(shown)}</span>` : '')
}
function begin() {
  line.text = scenes[line.scene].title
  line.shown = 0
  head.classList.toggle('hero', line.scene === 0)
  sub.textContent = scenes[line.scene].text
  sub.style.opacity = 1
}
function write(time) {
  if (line.done) return
  // After a long pause (hidden tab), avoid dumping all overdue characters at once.
  line.due = max(line.due, time - 400)
  const before = line.shown + line.text
  while (line.due <= time && !line.done) {
    if (line.text !== scenes[line.scene].title) {
      line.shown -= 2
      line.due += 12
      if (line.shown <= 0) begin()
    } else {
      line.shown++
      line.due += 20
      line.done = line.shown >= line.text.length
    }
  }
  if (before !== line.shown + line.text) draw()
  head.classList.toggle('idle', line.done)
}
function speak(index, time) {
  if (index === line.scene) return
  const first = line.scene < 0
  line.scene = index
  ticks.forEach((tick, i) => i === index ? tick.setAttribute('aria-current', 'true') : tick.removeAttribute('aria-current'))
  if (first || still.matches) {
    begin()
    line.shown = line.text.length
    line.done = true
    head.classList.add('idle')
    return draw()
  }
  sub.style.opacity = line.text === scenes[index].title ? 1 : 0
  line.done = false
  line.due = time
}

/* Loop: only runs while there is remaining motion. */

const header = $('header')
const brand = $('.brand')
const more = $('.more')
let now
let last = 0
let queued = false
function tick(time) {
  queued = false
  const goal = target()
  const dt = min(64, time - last)
  last = time
  now ??= goal
  now = still.matches || Math.abs(goal - now) < .0008 || Math.abs(goal - now) > 2.5 ? goal : mix(now, goal, 1 - Math.exp(-dt / 85))
  render(now)
  // Once the scene unpins, the brand scrolls away with it and the button lightens over dark sections.
  brand.style.transform = `translateY(${min(0, view.end - scrollY)}px)`
  header.classList.toggle('dark', [win, more].some(el => {
    const { top, bottom } = el.getBoundingClientRect()
    return top < 40 && bottom > 40
  }))
  speak(now < 1 ? Number(now > .24) : min(scenes.length - 1, floor(now + .02)), time)
  write(time)
  if (now !== goal || !line.done) wake()
}
function wake() {
  if (queued) return
  queued = true
  requestAnimationFrame(tick)
}
function refresh() {
  measure()
  wake()
}

addEventListener('scroll', () => {
  if (!queued && now === target()) last = performance.now()
  wake()
}, { passive: true })
addEventListener('resize', refresh)
still.addEventListener('change', refresh)
document.fonts.ready.then(refresh)
measure()
requestAnimationFrame(time => { last = time; tick(time) })

/* Feature palette */

const search = $('.palette input')
const features = $$('#features li')
const none = $('.none')
// Preserve height while filtering so the page does not jump beneath the input.
search.addEventListener('focus', () => {
  const palette = search.closest('.palette')
  if (!search.value) palette.style.minHeight = ''
  palette.style.minHeight = palette.offsetHeight + 'px'
})
search.addEventListener('input', () => {
  const words = search.value.toLowerCase().split(/\s+/).filter(Boolean)
  let found = 0
  for (const li of features) {
    const text = li.textContent.toLowerCase()
    li.hidden = !words.every(word => text.includes(word))
    if (!li.hidden) found++
  }
  none.textContent = found ? '' : `Nothing called “${search.value.trim()}”. Try “ports” or “editor”.`
})
search.addEventListener('keydown', event => {
  if (event.key !== 'Escape' || !search.value) return
  search.value = ''
  search.dispatchEvent(new Event('input'))
})

$(`.install [data-os=${os}]`).classList.add('yours')
