const es = document.documentElement.lang === 'es'
const menu = document.querySelector('.menu')
const topics = document.querySelector('#topics')
const main = document.querySelector('main')
const pages = [...main.querySelectorAll('#start, .level3, .level2:not(:has(.level3))')]
const links = [...topics.querySelectorAll('a')]
const title = document.title
const normalize = text => text.toLowerCase().normalize('NFD').replace(/\p{M}/gu, '')
const label = page => page.firstElementChild.textContent.trim()
const dialog = document.querySelector('dialog')
const find = document.querySelector('.find')
const input = dialog.querySelector('input')
const results = dialog.querySelector('.results')
const statusText = dialog.querySelector('[role=status]')
const shortcuts = document.querySelector('#atajos, #shortcuts')
const filter = document.createElement('input')
const empty = document.createElement('p')
filter.type = 'search'
filter.placeholder = es ? 'Filtrar por acción o tecla…' : 'Filter by action or key…'
filter.setAttribute('aria-label', filter.placeholder)
empty.setAttribute('role', 'status')
shortcuts.querySelector('table').before(filter, empty)
function filterShortcuts() {
  const query = normalize(filter.value.trim())
  for (const row of shortcuts.querySelectorAll('tbody tr')) {
    row.hidden = !normalize(row.textContent).includes(query)
  }
  empty.textContent = shortcuts.querySelector('tbody tr:not([hidden])') ? '' : es ? 'No hay coincidencias.' : 'No matches.'
}
filter.oninput = filterShortcuts

function toggleMenu(show) {
  menu.setAttribute('aria-expanded', String(show))
  topics.classList.toggle('open', show)
}

menu.hidden = false
menu.onclick = () => toggleMenu(!topics.classList.contains('open'))
topics.addEventListener('click', () => toggleMenu(false))

for (const task of main.querySelectorAll('.level4')) {
  const details = document.createElement('details')
  const summary = document.createElement('summary')
  summary.append(...task.firstElementChild.childNodes)
  task.firstElementChild.remove()
  details.append(summary, ...task.childNodes)
  task.append(details)
}

// El HTML sin JavaScript sigue siendo un manual completo con su índice.
function navigate() {
  let id
  try { id = decodeURIComponent(location.hash.slice(1)) } catch { id = '' }
  const target = document.getElementById(id)
  let page = pages[0]
  if (target?.matches('main section')) {
    page = target.closest('.level3') || target.querySelector('.level3') || target
    if (id === 'linux') page = target.querySelector('#platform-differences, #lo-que-cambia-en-linux')
  }
  for (const section of pages) section.hidden = section !== page
  for (const group of main.querySelectorAll('.level2:has(.level3)')) {
    group.hidden = !group.contains(page)
    group.firstElementChild.hidden = true
  }
  for (const link of links) {
    if (link.getAttribute('href') === '#' + page.id) {
      link.setAttribute('aria-current', 'page')
      if (topics.clientHeight) {
        const y = link.offsetTop - topics.scrollTop
        if (y < 0 || y + link.offsetHeight > topics.clientHeight) topics.scrollTop += y - topics.clientHeight / 2
      }
    } else link.removeAttribute('aria-current')
  }
  document.querySelector('.hit')?.classList.remove('hit')
  document.title = page === pages[0] ? title : label(page) + ' · ' + title
  toggleMenu(false)
  page.tabIndex = -1
  if (location.hash) page.focus({ preventScroll: true })
  window.scrollTo({ top: 0, behavior: 'instant' })
  if (target?.classList.contains('level4')) {
    target.querySelector('details').open = true
    target.scrollIntoView({ behavior: 'instant' })
  }
}

window.addEventListener('hashchange', navigate)
navigate()

for (const example of main.querySelectorAll('.examples details')) {
  example.querySelector('summary').onclick = event => {
    if (example.open) event.preventDefault()
  }
}

// Se busca en cada fila y párrafo, incluso en los capítulos que no están abiertos.
for (const code of main.querySelectorAll('pre code')) {
  const lines = code.textContent.split('\n')
  code.replaceChildren()
  lines.forEach((text, i) => {
    const line = document.createElement('span')
    line.textContent = text
    if (i) code.append('\n')
    code.append(line)
  })
}
const entries = pages.slice(1).flatMap(page =>
  [...page.querySelectorAll('h2, h3, summary, p, li, tbody tr, pre code span')].map(node => {
    const text = node.textContent.replace(/\s+/g, ' ').trim()
    return { page, node, text, key: normalize(text) }
  })
)

function search() {
  const query = normalize(input.value.trim())
  const words = query.split(/\s+/)
  results.replaceChildren()
  for (const { page, node, text, key } of entries) {
    const heading = node.matches('h2, h3')
    if (!query ? !heading : !words.every(word => key.includes(word))) continue
    const link = document.createElement('a')
    const task = node.closest('.level4')
    link.href = '#' + (task || page).id
    if (!heading) {
      const category = document.createElement('small')
      category.textContent = label(page)
      link.append(category)
    }
    const start = Math.max(0, key.indexOf(words[0]) - 44)
    link.append((start ? '…' : '') + text.slice(start, start + 140) + (text.length > start + 140 ? '…' : ''))
    link.onclick = event => {
      if (event.metaKey || event.ctrlKey) return
      event.preventDefault()
      dialog.close()
      if (filter.value) {
        filter.value = ''
        filterShortcuts()
      }
      if (location.hash !== link.hash) history.pushState(null, '', link.hash)
      navigate()
      if (!heading) {
        node.classList.add('hit')
        node.scrollIntoView({ block: 'center', behavior: 'instant' })
      }
    }
    results.append(link)
  }
  results.scrollTop = 0
  statusText.textContent = results.childElementCount ? '' : es ? 'No hay resultados. Prueba con otra palabra.' : 'No results. Try another word.'
}

find.hidden = false
find.onclick = () => {
  toggleMenu(false)
  input.value = ''
  search()
  dialog.showModal()
  input.focus()
}
input.oninput = search
dialog.querySelector('form').onsubmit = event => {
  event.preventDefault()
  results.firstElementChild?.click()
}
dialog.querySelector('button').onclick = event => {
  event.preventDefault()
  dialog.close()
}
document.addEventListener('keydown', event => {
  if (dialog.open) {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
    event.preventDefault()
    const active = results.querySelector(':focus')
    if (event.key === 'ArrowDown') (active ? active.nextElementSibling : results.firstElementChild)?.focus()
    else (active?.previousElementSibling || input).focus()
  } else if (event.key === '/' || ((event.metaKey || event.ctrlKey) && event.key === 'k')) {
    if (event.target.matches('input')) return
    event.preventDefault()
    find.click()
  } else if (event.key === 'Escape' && topics.classList.contains('open')) {
    toggleMenu(false)
    menu.focus()
  }
})

for (const pre of main.querySelectorAll('pre')) {
  const code = pre.querySelector('code')
  const button = document.createElement('button')
  const copy = es ? 'Copiar' : 'Copy'
  button.textContent = copy
  button.setAttribute('aria-live', 'polite')
  button.onclick = async () => {
    try {
      await navigator.clipboard.writeText(code.textContent)
      button.textContent = es ? 'Copiado ✓' : 'Copied ✓'
    } catch {
      getSelection().selectAllChildren(code)
      button.textContent = es ? 'Texto seleccionado' : 'Text selected'
    }
    setTimeout(() => { button.textContent = copy }, 1800)
  }
  pre.prepend(button)
}
