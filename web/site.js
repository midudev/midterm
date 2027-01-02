const tour = document.querySelector('.tour')
const nav = document.querySelector('.tour-nav nav')
const stage = document.createElement('div')
stage.className = 'stage'
const chapters = Array.from(tour.querySelectorAll('article'), article => {
  const link = document.createElement('a')
  link.textContent = article.dataset.name
  link.href = '#' + article.id
  nav.append(link)
  return { article, link, figure: article.querySelector('figure') }
})

// On small screens, the example stays inline with the text in normal document flow.
const wide = matchMedia('(width > 930px) and (height > 610px)')
function layout() {
  if (wide.matches) tour.append(stage)
  for (const { article, figure } of chapters) {
    const parent = wide.matches ? stage : article
    if (figure.parentNode !== parent) parent.append(figure)
  }
  if (!wide.matches) stage.remove()
  active = null
  update()
}

const reduce = matchMedia('(prefers-reduced-motion: reduce)')

function setupGallery() {
  const frame = document.querySelector('.window')
  const shots = frame.querySelectorAll('a')
  const controls = document.querySelector('.slides')
  const choices = controls.querySelectorAll('[aria-pressed]')
  const playback = controls.querySelector('.playback')
  let index = 0
  let visible = false
  let playing = !reduce.matches

  function scheduleSlide() {
    controls.classList.toggle('visible', visible && !document.hidden)
    controls.classList.toggle('playing', playing)
  }

  // The progress bar itself drives the timing, preserving the exact position when off-screen.
  controls.addEventListener('animationend', event => {
    if (playing && event.animationName === 'progress') show(index + 1)
  })

  function show(next) {
    index = (next + shots.length) % shots.length
    shots.forEach((shot, i) => {
      shot.classList.toggle('selected', i === index)
      shot.inert = i !== index
      choices[i].setAttribute('aria-pressed', String(i === index))
    })
    scheduleSlide()
  }

  function setPlaying(value) {
    playing = value
    playback.classList.toggle('paused', !playing)
    const label = playing ? playback.dataset.pause : playback.dataset.play
    playback.setAttribute('aria-label', label)
    playback.title = label
    scheduleSlide()
  }

  function select(next) {
    setPlaying(false)
    show(next)
  }

  choices.forEach((button, i) => button.addEventListener('click', () => select(i)))
  playback.addEventListener('click', () => setPlaying(!playing))
  frame.addEventListener('focusin', () => setPlaying(false))
  controls.addEventListener('keydown', event => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
    event.preventDefault()
    select(index + (event.key === 'ArrowLeft' ? -1 : 1))
    choices[index].focus()
  })

  // A tap opens the image; only horizontal swipes are intercepted.
  let start
  frame.addEventListener('touchstart', event => {
    start = event.touches.length === 1 ? event.touches[0] : null
  }, { passive: true })
  frame.addEventListener('touchend', event => {
    if (!start) return
    const end = event.changedTouches[0]
    const dx = end.clientX - start.clientX
    if (Math.abs(dx) < 40 || Math.abs(dx) <= Math.abs(end.clientY - start.clientY)) return
    event.preventDefault()
    select(index + (dx < 0 ? 1 : -1))
  })

  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting
    scheduleSlide()
  }).observe(frame.parentElement)
  document.addEventListener('visibilitychange', scheduleSlide)
  reduce.addEventListener('change', () => setPlaying(!reduce.matches))
  setPlaying(playing)
  controls.hidden = false
}
setupGallery()

let active
let pending = false
function update() {
  pending = false
  const mid = innerHeight * .52
  const current = chapters.find(({ article }) => article.getBoundingClientRect().bottom > mid) ?? chapters.at(-1)
  if (active === current) return
  active = current
  for (const chapter of chapters) {
    const selected = current === chapter
    chapter.figure.classList.toggle('current', selected)
    chapter.figure.setAttribute('aria-hidden', String(wide.matches && !selected))
    if (selected) chapter.link.setAttribute('aria-current', 'location')
    else chapter.link.removeAttribute('aria-current')
  }
  // Scrolls only the chapter bar, never the page.
  nav.scrollLeft += current.link.getBoundingClientRect().left - nav.getBoundingClientRect().left
    - (nav.clientWidth - current.link.offsetWidth) / 2
}
function schedule() {
  if (!pending) requestAnimationFrame(update)
  pending = true
}
wide.addEventListener('change', layout)
addEventListener('resize', schedule)
addEventListener('scroll', schedule, { passive: true })
layout()

const systems = document.querySelector('.systems')
systems.hidden = false
function choose(os) {
  for (const button of systems.querySelectorAll('button')) {
    const selected = button.dataset.os === os
    button.setAttribute('aria-pressed', String(selected))
    document.getElementById(button.dataset.os).hidden = !selected
  }
  for (const link of document.querySelectorAll('.actions [data-os]')) {
    if (link.dataset.os === os) link.setAttribute('aria-current', 'true')
    else link.removeAttribute('aria-current')
  }
  for (const key of document.querySelectorAll('[data-linux]')) {
    key.dataset.mac ??= key.textContent
    key.textContent = key.dataset[os] ?? key.dataset.linux
  }
}
const platform = navigator.userAgentData?.platform || navigator.platform
const detected = /^Win/.test(platform) ? 'windows' : /Linux/.test(platform) ? 'linux' : 'mac'
function linkedSystem() {
  const os = location.hash.slice(1)
  return ['mac', 'windows', 'linux'].includes(os) ? os : null
}
choose(linkedSystem() || detected)
for (const link of document.querySelectorAll('.actions [data-os]')) {
  link.addEventListener('click', () => choose(link.dataset.os))
}
for (const button of systems.querySelectorAll('button')) {
  button.addEventListener('click', () => {
    const os = button.dataset.os
    choose(os)
    history.replaceState(null, '', '#' + os)
  })
}
addEventListener('hashchange', () => {
  const os = linkedSystem()
  if (os) {
    choose(os)
    document.getElementById('instalar').scrollIntoView()
  }
})

const copy = document.documentElement.lang === 'es'
  ? { action: 'Copiar comandos', done: 'Copiado ✓', fallback: 'Texto seleccionado. Usa el atajo de copiar.' }
  : { action: 'Copy commands', done: 'Copied ✓', fallback: 'Text selected. Use your copy shortcut.' }

for (const code of document.querySelectorAll('.installer code')) {
  const button = document.createElement('button')
  button.className = 'copy'
  button.textContent = copy.action
  button.setAttribute('aria-live', 'polite')
  code.parentElement.after(button)
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(code.textContent)
      button.textContent = copy.done
    } catch {
      const selection = getSelection()
      selection.selectAllChildren(code)
      button.textContent = copy.fallback
    }
    setTimeout(() => { button.textContent = copy.action }, 2500)
  })
}
