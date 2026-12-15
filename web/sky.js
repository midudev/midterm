// Cada unidad es un píxel del paisaje. Se amplía la cuadrícula por un factor entero.
;(() => {
  const sky = document.querySelector('.sky')
  const gallery = document.querySelector('.gallery')
  const banner = sky.closest('.banner')
  const canvas = document.createElement('canvas')
  const ctx = canvas.getContext('2d')
  const still = document.createElement('canvas')
  const bg = still.getContext('2d')
  const reduced = matchMedia('(prefers-reduced-motion: reduce)')
  const { round, abs, sin, cos, max, min } = Math
  const ink = '#05050a'
  let width, horizon, stars, ripples, chimney, scale, moon
  let visible = false
  let timer

  function rect(c, color, x, y, w = 1, h = 1) {
    c.fillStyle = color
    c.fillRect(round(x), round(y), round(w), round(h))
  }

  // Una misma semilla mantiene los detalles al redimensionar la ventana.
  let seed
  function random() {
    seed = (seed * 16807) % 2147483647
    return seed / 2147483647
  }

  function pine(x, y, h, color) {
    rect(bg, color, x, y, 1, -h)
    for (let i = 2; i < h; i += max(2, round(h / 12))) {
      const span = round(i * 0.21 + random())
      for (let j = -span; j <= span; j++) {
        rect(bg, color, x + j, y - h + i + abs(j) * 0.6, 1, 1 + random() * 1.4 + (span - abs(j)) * 0.64)
      }
    }
  }

  // Crestas de nieve, con la ladera iluminada mirando al centro del valle.
  function peak(x, h, slope, side) {
    let edge = 0
    const tilt = random() * 0.38 - 0.19
    for (let i = 0; i <= h; i++) {
      edge = edge * 0.8 + random() * 2 - 1
      const y = horizon - h + i
      const span = i / slope + abs(edge)
      const ridge = round(tilt * i + edge)
      for (let j = -round(span); j <= span; j++) {
        const d = j * side
        const sun = d > ridge
        const fold = sin(d * 0.73 - i * 0.43) + cos(d * 0.36 - i * 0.37) + sin(d * 0.16 - i * 0.21)
        const snow = i - abs(j) * slope * 0.54 < h * 0.18 + fold * 3 + random() * 3
        let color = sun ? '#4843aa' : '#242669'
        if (fold > 0.6) color = sun ? '#6354c4' : '#3a3892'
        if (fold < -0.85) color = sun ? '#353089' : '#1c1c58'
        if (snow) color = sun ? (fold > 0 ? '#ffb1b8' : '#ce86d2') : fold > 1 ? '#a284ed' : '#6963cd'
        if (span - abs(j) < 1.4 && i < h * 0.47) color = sun ? '#ffd0bd' : '#9382eb'
        rect(bg, color, x + j + round(tilt * i), y)
      }
    }
  }

  function cabin(x, y) {
    const wall = '#47213d'
    rect(bg, ink, x - 13, y, 28, 4)
    rect(bg, wall, x - 10, y - 9, 21, 9)
    for (let i = 1; i < 9; i += 2) rect(bg, '#2b1835', x - 10, y - i, 21)
    for (let i = 0; i < 10; i++) {
      rect(bg, '#170f28', x - 13 + i, y - 9 - i, 27 - i * 2)
      rect(bg, '#584689', x - 13 + i, y - 9 - i, 8)
      rect(bg, '#b185bc', x - 13 + i, y - 9 - i, 2)
      rect(bg, '#ef9d9a', x + 12 - i, y - 9 - i, 2)
    }
    rect(bg, '#211530', x - 7, y - 20, 3, 6)
    rect(bg, '#c181a4', x - 8, y - 21, 5)
    chimney = [x - 6, y - 22]
    for (const dx of [-8, -3, 3, 7]) {
      rect(bg, '#e9714b', x + dx - 1, y - 7, 4, 5)
      rect(bg, '#ffcb75', x + dx, y - 7, 2, 4)
      rect(bg, '#713145', x + dx - 1, y - 5, 4)
    }
    rect(bg, '#ffb55b', x + 2, y - 13, 2, 2)
    rect(bg, '#a15861', x - 11, y, 23)
  }

  function landscape() {
    const bottom = banner ? banner.clientHeight : gallery.offsetTop
    if (!sky.clientWidth || !bottom) return
    const mobile = sky.clientWidth <= 700 && !banner
    scale = min(4, max(2, round(sky.clientWidth / 480)))
    width = Math.ceil(sky.clientWidth / scale)
    const base = round(bottom / scale)
    horizon = base - (mobile ? 14 : 9)
    const height = base + 44
    if (
      canvas.isConnected &&
      canvas.width === width &&
      canvas.height === height &&
      canvas.offsetWidth === width * scale
    )
      return
    seed = 43
    canvas.width = still.width = width
    canvas.height = still.height = height
    canvas.style.width = width * scale + 'px'
    canvas.style.height = height * scale + 'px'

    const dusk = bg.createLinearGradient(0, 0, 0, horizon)
    for (const [stop, color] of [
      [0, '#040314'],
      [0.49, '#090729'],
      [0.69, '#1c1248'],
      [0.84, '#462986'],
      [0.94, '#9952bb'],
      [1, '#ffb080'],
    ]) {
      dusk.addColorStop(stop, color)
    }
    rect(bg, dusk, 0, 0, width, height)
    const radius = banner ? 8 : mobile ? 10 : 14
    const mx = round(width * (mobile || sky.clientWidth > 930 ? 0.83 : 0.89))
    const my = banner ? round(base * 0.22) : mobile ? round(92 / scale) : round(base * 0.4)
    moon = [mx, my]
    const halo = bg.createRadialGradient(mx, my, 0, mx, my, radius * 3.5)
    halo.addColorStop(0, '#d6a5ff60')
    halo.addColorStop(1, '#7744f000')
    rect(bg, halo, 0, 0, width, horizon)
    for (let y = -radius; y <= radius; y++) {
      for (let x = -radius; x <= radius; x++) {
        const r = x * x + y * y
        if (r <= radius ** 2 && (x - radius * 0.46) ** 2 + (y + radius * 0.24) ** 2 > (radius * 0.92) ** 2) {
          rect(bg, r > (radius - 1) ** 2 ? '#dfb2ff' : '#fff1df', mx + x, my + y)
        }
      }
    }
    stars = []
    for (let i = 0; i < width * 0.42; i++) {
      const x = round(random() * width)
      const y = round(random() * horizon * 0.76)
      if (y * scale < (banner ? 4 : mobile ? 65 : 87) || (!mobile && y > base * 0.5)) continue
      if (abs(x - width / 2) < width * (mobile ? 0.43 : 0.29) && y > base * 0.23) continue
      if (abs(x - mx) < radius + 3 && abs(y - my) < radius + 3) continue
      if (i % 5) rect(bg, ['#615992', '#9484ce', '#474078'][i % 3], x, y)
      else stars.push([x, y, i])
    }

    rect(bg, ink, 0, horizon, width, height - horizon)
    for (const side of [1, -1]) {
      const at = (v) => round(width * (side === 1 ? v : 1 - v))
      const h = round(base * (mobile ? 0.19 : 0.43))
      for (let x = 0; x <= width / 2; x++) {
        const z = x / width
        const y = round(h * (0.51 - z) * 0.98 + 2 * sin(x / 6) + sin(x / 3) + random() * 2)
        rect(bg, '#9c69ca', at(z), horizon, 1, -y)
        rect(bg, '#6447ae', at(z), horizon, 1, -round(y * 0.7))
      }
      const slope = h / (width * 0.2)
      peak(at(side === 1 ? 0.277 : 0.244), round(h * (side === 1 ? 0.47 : 0.55)), slope, side)
      peak(at(side === 1 ? 0.17 : 0.14), round(h * 0.77), slope * 0.92, side)
      peak(at(0.075), round(h * (side === 1 ? 1 : 0.85)), slope, side)
      peak(at(-0.02), round(h * 0.82), slope * 1.2, side)
      for (let layer = 0; layer < 3; layer++) {
        const color = ['#272061', '#171445', '#0c0b29'][layer]
        const length = width * (0.46 - layer * 0.068)
        for (let i = 0; i < length; i++) {
          const y = min(
            horizon,
            horizon + layer * 3 - (1 - i / length) * h * (0.62 - layer * 0.14) + 2 * sin(i * 0.095 + layer),
          )
          const x = at(i / width)
          rect(bg, color, x, y, 1, base + 27 - y)
          if (random() < 0.25) pine(x, y + 1, round(2 + random() * (layer + 1) * 3), color)
        }
      }
      const house = max(22, round(width * 0.086))
      for (let i = 0; i < width * 0.32; i++) {
        const y = base - 10 + round((i / width) * 90 + 2 * sin(i * 0.13))
        const x = at(i / width)
        rect(bg, ink, x, y, 1, height - y)
        if (side === 1 && abs(i - house) < 14) continue
        if (random() < 0.13) pine(x, y + 1, round((0.33 - i / width) * h * (0.6 + random() * 1.7)), ink)
      }
      if (side === 1) cabin(house, base - 6)
    }
    // Los reflejos se recortan entre ambas orillas.
    ripples = []
    for (let y = 0; y < base - horizon + 1; y++) {
      const span = round(width * 0.056 + y * 1.25 + 2 * sin(y * 1.6))
      rect(bg, y < 4 ? '#b675cd' : y < 10 ? '#7554c3' : '#362c81', width / 2 - span, horizon + y, span * 2)
      for (let i = 0; i < span / 4; i++) {
        const x = (random() - 0.5) * 2 * (span - 6)
        const color = abs(x) < 4 + random() * 8 ? '#ffbe98' : random() < 0.5 ? '#5646a7' : '#e98dcc'
        ripples.push([width / 2 + x, horizon + y, color, random() * 6])
      }
    }
    if (!canvas.isConnected) sky.append(canvas)
    frame()
  }

  function frame() {
    if (!canvas.isConnected) return
    const t = reduced.matches ? 0 : performance.now() / 1000
    ctx.drawImage(still, 0, 0)
    for (const [x, y, i] of stars) {
      const brightness = sin(t * 1.6 + i)
      if (brightness > 0.45 && i % 3 === 0) {
        rect(ctx, '#9b92ef', x - 1, y, 3)
        rect(ctx, '#9b92ef', x, y - 1, 1, 3)
      }
      rect(ctx, brightness > 0 ? '#fffaff' : '#8c7cce', x, y)
    }
    const phase = (t + 0.6) % 9
    if (phase < 1.6) {
      const x = round(width * 0.24 - phase * 40)
      const y = round((banner ? 10 : 84) / scale + phase * 20)
      for (let i = 0; i < 20; i++) {
        ctx.globalAlpha = (1 - i / 20) * min(1, phase * 4, (1.6 - phase) * 3)
        rect(ctx, i < 3 ? '#ffefdf' : '#af97ff', x + i, y - i / 2)
      }
      ctx.globalAlpha = 1
    }
    for (const [x, y, color, p] of ripples) rect(ctx, color, x + 2 * sin(t + p), y, 3 + 2 * cos(t * 2 + p))
    for (let i = 0; i < 8; i++) {
      const rise = (i * 3 + t * 4) % 24
      ctx.globalAlpha = 0.68 - rise / 36
      rect(
        ctx,
        '#ddaeeb',
        chimney[0] + sin(rise * 0.4 - t) * rise * 0.17 + rise * 0.35,
        chimney[1] - rise,
        2 + rise / 5,
        3,
      )
    }
    ctx.globalAlpha = 1
    // Luciérnagas entre los abetos.
    for (let i = 0; i < 17; i++) {
      const light = sin(t * 1.2 + i * 11)
      if (light < 0.3) continue
      const x = (i % 2 ? 0.82 : 0) * width + ((i * 37) % (width * 0.18)) + sin(i + t) * 3
      const y = horizon - ((i * 13) % 18) + cos(t + i) * 2
      ctx.globalAlpha = light - 0.28
      rect(ctx, '#ffb96c', x, y)
    }
    ctx.globalAlpha = 1
    const [x, y] = moon
    for (const [dx, dy, w] of [
      [-25, 4, 19],
      [7, 10, 26],
      [28, 1, 10],
    ]) {
      const a = x + dx + 8 * sin(t * 0.17 + dy)
      rect(ctx, '#6952a6', a, y + dy, w)
      rect(ctx, '#433478', a - w * 0.23, y + dy + 1, w * 1.45)
      rect(ctx, '#584092', a + w * 0.4, y + dy - 1, w * 0.38)
    }
  }

  function schedule() {
    clearInterval(timer)
    if (visible && !document.hidden && !reduced.matches) timer = setInterval(frame, 100)
    else if (reduced.matches) frame()
  }
  landscape()
  new ResizeObserver(landscape).observe(sky.parentElement)
  new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting
    schedule()
  }).observe(sky)
  reduced.addEventListener('change', schedule)
  document.addEventListener('visibilitychange', schedule)
})()
