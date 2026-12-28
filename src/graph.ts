import type { LayoutFrame, LayoutInput } from './graph-worker'
import './graph.css'

type Edge = [string, string]
interface Dot {
  path: string
  label: string
  x: number
  y: number
  pinned: boolean
  neighbors: Set<string>
}

const name = (path: string) => path.replace(/^\?/, '').replace(/\.md$/i, '')
const title = (path: string) => name(path).split('/').pop()!
const radius = (n: Dot, zoom: number) =>
  Math.max(1.5, Math.min(16, (4.2 + Math.sqrt(n.neighbors.size) * 1.45) * Math.pow(zoom, 0.65)))

export class Graph {
  private panel = document.createElement('section')
  private canvas = document.createElement('canvas')
  private ctx = this.canvas.getContext('2d')!
  private abort = new AbortController()
  private observer = new ResizeObserver(() => this.resize())
  private worker?: Worker
  private generation = 0
  private pending = false
  private frame = 0
  private width = 0
  private height = 0
  private active = ''
  private paths: string[] = []
  private edges: Edge[] = []
  private cache = new Map<string, Dot>()
  private nodes: Dot[] = []
  private pairs: [number, number][] = []
  private local = false
  private fit = true
  private cx = 0
  private cy = 0
  private zoom = 1
  private hover?: Dot
  private drag?: {
    pointer: number
    dot?: Dot
    x: number
    y: number
    moved: boolean
  }
  private filter: HTMLInputElement
  private localButton: HTMLButtonElement
  private globalButton: HTMLButtonElement
  private status: HTMLElement

  constructor(
    host: HTMLElement,
    private open: (path: string) => void,
  ) {
    this.panel.className = 'note-graph'
    this.panel.setAttribute('aria-label', 'Note graph')
    this.panel.innerHTML = `
      <div class="graph-tools">
        <div class="graph-scope">
          <button type="button" aria-pressed="true">Global</button>
          <button type="button" aria-pressed="false" title="Show the active note and its direct connections">Local</button>
        </div>
        <label>
          <svg viewBox="0 0 20 20"><circle cx="8.5" cy="8.5" r="5.8"/><path d="m13 13 4.5 4.5"/></svg>
          <input type="search" placeholder="Filter notes…" aria-label="Filter graph by note path" spellcheck="false">
        </label>
        <button type="button" aria-label="Fit graph" title="Fit graph (Home)">
          <svg viewBox="0 0 20 20"><path d="M3 7V3h4m6 0h4v4m0 6v4h-4m-6 0H3v-4"/><circle cx="10" cy="10" r="2"/></svg>
        </button>
      </div>
      <output></output>`
    const [global, local, fit] = this.panel.querySelectorAll('button')
    this.globalButton = global
    this.localButton = local
    this.filter = this.panel.querySelector('input')!
    this.status = this.panel.querySelector('output')!
    global.onclick = () => this.scope(false)
    local.onclick = () => this.scope(true)
    fit.onclick = () => this.reset()
    this.filter.oninput = () => this.rebuild(true)
    this.filter.onkeydown = (e) => {
      if (e.key === 'Enter' && this.nodes.length === 1) this.open(this.nodes[0].path)
      else if (e.key === 'Enter' && this.nodes.length) {
        this.canvas.focus()
        this.select(this.nodes[0])
      }
      if (e.key === 'Escape') {
        this.filter.value = ''
        this.rebuild(true)
        this.canvas.focus()
      }
    }
    const c = this.canvas
    c.tabIndex = 0
    c.setAttribute(
      'aria-label',
      'Graph. Use brackets to select, Enter to open, arrows to pan, plus and minus to zoom, Home to fit.',
    )
    c.onkeydown = (e) => this.key(e)
    c.onpointerdown = (e) => {
      if (e.button !== 0 || this.drag) return
      c.focus()
      c.setPointerCapture(e.pointerId)
      this.drag = {
        pointer: e.pointerId,
        dot: this.hit(e.offsetX, e.offsetY),
        x: e.offsetX,
        y: e.offsetY,
        moved: false,
      }
    }
    c.onpointermove = (e) => this.move(e)
    c.onpointerleave = () => {
      if (!this.drag) this.select()
    }
    c.onlostpointercapture = () => {
      this.drag = undefined
    }
    c.onpointerup = (e) => {
      const d = this.drag
      if (d?.pointer !== e.pointerId) return
      this.drag = undefined
      this.select(this.hit(e.offsetX, e.offsetY))
      if (!d.moved && d.dot) this.open(d.dot.path)
    }
    c.onwheel = (e) => {
      e.preventDefault()
      this.scale(Math.exp(Math.max(-0.4, Math.min(0.4, -e.deltaY * 0.0016))), e.offsetX, e.offsetY)
    }
    this.panel.append(c)
    host.append(this.panel)
    document.addEventListener('visibilitychange', () => this.resize(), {
      signal: this.abort.signal,
    })
    this.observer.observe(c)
    this.resize()
  }

  update(paths: string[], edges: Edge[], active: string) {
    const changed =
      paths.length !== this.paths.length ||
      edges.length !== this.edges.length ||
      paths.some((path, i) => path !== this.paths[i]) ||
      edges.some(([a, b], i) => this.edges[i][0] !== a || this.edges[i][1] !== b)
    const focusChanged = this.active !== active
    this.active = active
    this.localButton.disabled = !active
    if (!active && this.local) this.scope(false)
    if (!changed && !focusChanged) return
    this.paths = paths.slice()
    this.edges = edges.slice()
    if (changed || this.local) this.rebuild(this.local && focusChanged)
    else this.draw()
  }

  destroy() {
    this.abort.abort()
    this.observer.disconnect()
    this.worker?.terminate()
    cancelAnimationFrame(this.frame)
    this.panel.remove()
  }

  private scope(local: boolean) {
    this.local = local
    this.globalButton.setAttribute('aria-pressed', String(!local))
    this.localButton.setAttribute('aria-pressed', String(local))
    this.rebuild(true)
  }

  private rebuild(reset: boolean) {
    const all = new Set(this.paths)
    const nearby = new Set([this.active])
    for (const [a, b] of this.edges) {
      all.add(a)
      all.add(b)
      if (a === this.active) nearby.add(b)
      if (b === this.active) nearby.add(a)
    }
    for (const path of this.cache.keys()) if (!all.has(path)) this.cache.delete(path)
    const query = this.filter.value.trim().toLowerCase()
    const visible = [...all].filter(
      (path) => (!this.local || nearby.has(path)) && name(path).toLowerCase().includes(query),
    )
    const ids = new Map(visible.map((path, i) => [path, i]))
    const titles = new Map<string, number>()
    visible.forEach((p) => titles.set(title(p), (titles.get(title(p)) ?? 0) + 1))
    const cold = !this.cache.size
    this.nodes = visible.map((path, i) => {
      const r = 42 * Math.sqrt(i)
      const dot = this.cache.get(path) ?? {
        path,
        label: '',
        x: r * Math.cos(i * 2.4),
        y: r * Math.sin(i * 2.4),
        pinned: false,
        neighbors: new Set<string>(),
      }
      dot.label = titles.get(title(path))! > 1 ? name(path) : title(path)
      dot.neighbors.clear()
      this.cache.set(path, dot)
      return dot
    })
    this.pairs = []
    for (const [a, b] of this.edges) {
      const i = ids.get(a),
        j = ids.get(b)
      if (i === undefined || j === undefined || this.nodes[i].neighbors.has(b)) continue
      this.nodes[i].neighbors.add(b)
      this.nodes[j].neighbors.add(a)
      this.pairs.push([i, j])
    }
    this.select()
    this.drag = undefined
    this.fit ||= reset || cold
    this.generation++
    this.pending = this.nodes.length > 1
    if (this.pending && this.width) this.start(cold || reset)
    else if (this.worker) {
      this.worker.terminate()
      this.worker = undefined
    }
    this.draw()
  }

  private start(cold: boolean) {
    if (!this.worker) {
      this.worker = new Worker(new URL('./graph-worker.ts', import.meta.url), {
        type: 'module',
      })
      this.worker.onmessage = ({ data }: MessageEvent<LayoutFrame>) => {
        if (data.id !== this.generation) return
        this.nodes.forEach((n, i) => {
          if (!n.pinned) {
            n.x = data.xy[2 * i]
            n.y = data.xy[2 * i + 1]
          }
        })
        this.pending = !data.done
        if (data.done) {
          this.worker?.terminate()
          this.worker = undefined
        }
        this.draw()
      }
    }
    const input: LayoutInput = {
      id: this.generation,
      cold,
      points: this.nodes.map((n) => [n.x, n.y, n.pinned]),
      pairs: this.pairs.filter(([a, b]) => a !== b),
    }
    this.worker.postMessage(input)
  }

  private resize() {
    const hidden = document.hidden || !this.canvas.clientHeight || !this.canvas.clientWidth
    const wasHidden = !this.width
    this.width = hidden ? 0 : this.canvas.clientWidth
    this.height = hidden ? 0 : this.canvas.clientHeight
    if (hidden) {
      this.worker?.terminate()
      this.worker = undefined
      return
    }
    const scale = devicePixelRatio || 1
    this.canvas.width = this.width * scale
    this.canvas.height = this.height * scale
    this.ctx.setTransform(scale, 0, 0, scale, 0, 0)
    if (wasHidden && this.pending) this.start(true)
    this.draw()
  }

  private reset() {
    this.fit = true
    this.select()
    this.draw()
  }

  private scale(factor: number, x = this.width / 2, y = this.height / 2) {
    this.fit = false
    const zoom = Math.min(6, Math.max(Math.min(this.zoom, 0.025), this.zoom * factor))
    this.cx += (x - this.width / 2) * (1 / this.zoom - 1 / zoom)
    this.cy += (y - this.height / 2) * (1 / this.zoom - 1 / zoom)
    this.zoom = zoom
    this.select(this.hit(x, y))
    this.draw()
  }

  private hit(x: number, y: number) {
    let closest: Dot | undefined
    let best = Infinity
    for (const dot of this.nodes) {
      const dx = (dot.x - this.cx) * this.zoom + this.width / 2 - x
      const dy = (dot.y - this.cy) * this.zoom + this.height / 2 - y
      const distance = dx * dx + dy * dy
      if (distance < best && distance < Math.max(8, radius(dot, this.zoom) + 3) ** 2) {
        closest = dot
        best = distance
      }
    }
    return closest
  }

  private select(dot?: Dot) {
    if (this.hover === dot) return
    this.hover = dot
    this.canvas.style.cursor = dot ? 'pointer' : ''
    this.draw()
  }

  private move(e: PointerEvent) {
    const x = e.offsetX,
      y = e.offsetY
    const d = this.drag
    if (!d) return this.select(this.hit(x, y))
    if (d.pointer !== e.pointerId) return
    if (!d.moved && Math.hypot(d.x - x, d.y - y) < 4) return
    d.moved = true
    this.fit = false
    if (d.dot) {
      d.dot.pinned = true
      d.dot.x = this.cx + (x - this.width / 2) / this.zoom
      d.dot.y = this.cy + (y - this.height / 2) / this.zoom
    } else {
      this.cx += (d.x - x) / this.zoom
      this.cy += (d.y - y) / this.zoom
    }
    this.select(d.dot)
    d.x = x
    d.y = y
    this.draw()
  }

  private key(e: KeyboardEvent) {
    if (e.ctrlKey || e.altKey || e.metaKey) return
    const step = (e.shiftKey ? 120 : 40) / this.zoom
    switch (e.key) {
      case 'ArrowLeft':
        this.cx -= step
        break
      case 'ArrowRight':
        this.cx += step
        break
      case 'ArrowUp':
        this.cy -= step
        break
      case 'ArrowDown':
        this.cy += step
        break
      case '+':
      case '=':
        return this.scale(1.2)
      case '-':
        return this.scale(1 / 1.2)
      case 'Home':
        return this.reset()
      case 'Enter':
        if (this.hover) this.open(this.hover.path)
        return
      case 'Escape':
        return this.select()
      case '[':
      case ']': {
        const count = this.nodes.length
        if (!count) return
        const index = this.hover ? this.nodes.indexOf(this.hover) : e.key === ']' ? -1 : 0
        const n = this.nodes[(index + (e.key === ']' ? 1 : -1) + count) % count]
        this.select(n)
        if (
          Math.abs(n.x - this.cx) * this.zoom > this.width / 2 - 30 ||
          Math.abs(n.y - this.cy) * this.zoom > this.height / 2 - 30
        ) {
          this.cx = n.x
          this.cy = n.y
        }
        break
      }
      default:
        return
    }
    e.preventDefault()
    this.fit = false
    this.draw()
  }

  async settled() {
    const start = performance.now()
    while ((this.pending || this.frame) && performance.now() - start < 10000)
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()))
    if (this.pending) throw Error('Graph layout timeout')
  }
  draw() {
    if (!this.frame && this.width)
      this.frame = requestAnimationFrame(() => {
        this.frame = 0
        if (this.width) this.paint()
      })
  }

  private paint() {
    const palette = graphColors[document.documentElement.dataset.theme ?? ''] ?? graphColors.charcoal
    const { ctx, width, height, nodes, hover, pairs } = this
    ctx.clearRect(0, 0, width, height)
    const summary = hover
      ? (hover.path.startsWith('?') ? 'Unresolved · ' : '') + name(hover.path)
      : nodes.length +
        (nodes.length === 1 ? ' node' : ' nodes') +
        ' · ' +
        pairs.length +
        (pairs.length === 1 ? ' link' : ' links')
    if (this.status.textContent !== summary) this.status.textContent = summary
    ctx.textAlign = 'center'
    ctx.font = '13px "Inter Variable", "Segoe UI", sans-serif'
    if (!nodes.length) {
      ctx.fillStyle = palette[0]
      ctx.fillText(
        this.filter.value ? 'No matching notes' : 'Create a note to start your graph',
        width / 2,
        height / 2,
      )
      return
    }
    if (this.fit) {
      let left = Infinity,
        top = Infinity,
        right = -Infinity,
        bottom = -Infinity
      for (const { x, y } of nodes) {
        left = Math.min(left, x)
        right = Math.max(right, x)
        top = Math.min(top, y)
        bottom = Math.max(bottom, y)
      }
      this.cx = (left + right) / 2
      this.cy = (top + bottom) / 2
      this.zoom = Math.min(
        1.65,
        Math.max(40, width - 132) / Math.max(1, right - left),
        Math.max(40, height - 106) / Math.max(1, bottom - top),
      )
    }

    const z = this.zoom
    const sx = (n: Dot) => (n.x - this.cx) * z + width / 2
    const sy = (n: Dot) => (n.y - this.cy) * z + height / 2
    const focus = hover?.path || this.active
    const edgeLayer = (highlight: boolean) => {
      ctx.beginPath()
      for (const [i, j] of pairs) {
        const a = nodes[i],
          b = nodes[j]
        if ((a.path === focus || b.path === focus) !== highlight) continue
        if (i === j) {
          const r = radius(a, z) + 2
          ctx.moveTo(sx(a) + r, sy(a) - r)
          ctx.arc(sx(a), sy(a) - r, r, 0, Math.PI * 2)
        } else {
          ctx.moveTo(sx(a), sy(a))
          ctx.lineTo(sx(b), sy(b))
        }
      }
      ctx.lineWidth = highlight ? 1.2 : 0.85
      ctx.strokeStyle = highlight ? (hover ? palette[1] : palette[2]) : hover ? palette[3] : palette[4]
      ctx.stroke()
    }
    edgeLayer(false)
    if (focus) edgeLayer(true)

    const labels: Dot[] = []
    const circles = [new Path2D(), new Path2D(), new Path2D(), new Path2D()]
    const prominent = (dot: Dot) => dot.path === focus || hover?.neighbors.has(dot.path)
    for (const dot of nodes) {
      const x = sx(dot),
        y = sy(dot)
      if (x < -18 || x > width + 18 || y < -18 || y > height + 18) continue
      const r = radius(dot, z)
      const layer = dot.path === focus ? 3 : hover && !prominent(dot) ? 0 : dot.path.startsWith('?') ? 1 : 2
      circles[layer].moveTo(x + r, y)
      circles[layer].arc(x, y, r, 0, Math.PI * 2)
      if (prominent(dot) || (!hover && (z >= 0.42 || dot.neighbors.size * z > 1.5))) labels.push(dot)
    }
    circles.forEach((path, i) => {
      ctx.fillStyle = [palette[5], palette[6], palette[7], palette[8]][i]
      ctx.fill(path)
      if (i === 1 || i === 3) {
        ctx.strokeStyle = i === 1 ? palette[9] : palette[10]
        ctx.lineWidth = 1
        ctx.stroke(path)
      }
    })

    // Prioritize hovered nodes and hubs, then reserve screen space only for visible labels.
    labels.sort(
      (a, b) => Number(b.path === focus) - Number(a.path === focus) || b.neighbors.size - a.neighbors.size,
    )
    const occupied = new Set<number>()
    const cell = 16
    const columns = Math.ceil(width / cell) + 1
    ctx.font = (z < 0.65 ? '11' : z > 1.3 ? '14' : '13') + 'px "Inter Variable", "Segoe UI", sans-serif'
    ctx.strokeStyle = palette[6]
    ctx.lineWidth = 3
    ctx.lineJoin = 'round'
    for (const dot of labels) {
      const label = dot.label.length > 25 ? dot.label.slice(0, 24) + '…' : dot.label
      const half = ctx.measureText(label).width / 2 + 4
      const x = Math.max(half, Math.min(width - half, sx(dot)))
      const y = sy(dot) + radius(dot, z) + 17
      const a = Math.floor((x - half) / cell),
        b = Math.ceil((x + half) / cell)
      const row = Math.floor((y - 13) / cell) * columns
      let overlap = false
      for (let i = row + a; i <= row + b; i++) {
        if (occupied.has(i) || occupied.has(i + columns)) {
          overlap = true
          break
        }
      }
      if (overlap) continue
      for (let i = row + a; i <= row + b; i++) {
        occupied.add(i)
        occupied.add(i + columns)
      }
      ctx.fillStyle = dot.path === focus ? palette[11] : dot.path.startsWith('?') ? palette[12] : palette[13]
      ctx.strokeText(label, x, y)
      ctx.fillText(label, x, y)
    }
  }
}

const graphColors: Record<string, string[]> = {
  charcoal: [
    '#99999f',
    '#8563d5',
    '#605286',
    '#2c2c2e',
    '#424246',
    '#454548',
    '#1e1e1e',
    '#aaaab1',
    '#9e80f9',
    '#82828d',
    '#c0acff',
    '#e2d8ff',
    '#9f9fa5',
    '#ceced2',
  ],
  mint: [
    '#93a4ad',
    '#60a5fa',
    '#335e92',
    '#18181b',
    '#353539',
    '#353538',
    '#000000',
    '#a5b5bc',
    '#60a5fa',
    '#85959f',
    '#bedbff',
    '#d4e7ff',
    '#9baab5',
    '#d0d8df',
  ],
  paper: [
    '#606774',
    '#7552bc',
    '#a793dc',
    '#eeeeef',
    '#ced2d8',
    '#d2d4da',
    '#fffefa',
    '#657183',
    '#7153ba',
    '#778291',
    '#5c419a',
    '#4c3288',
    '#5c6570',
    '#303848',
  ],
}
