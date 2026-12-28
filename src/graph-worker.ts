import { forceLink, forceManyBody, forceSimulation, forceX, forceY } from 'd3-force'

export interface LayoutInput {
  id: number
  points: [number, number, boolean][]
  pairs: [number, number][]
  cold: boolean
}
export interface LayoutFrame {
  id: number
  xy: Float32Array
  done: boolean
}

// Keep note names and text in the UI. The worker needs only positions and indices.
const simulation = forceSimulation().stop()
self.onmessage = ({ data: { id, points, pairs, cold } }: MessageEvent<LayoutInput>) => {
  const nodes = points.map(([x, y, pinned]) => ({
    x,
    y,
    fx: pinned ? x : null,
    fy: pinned ? y : null,
  }))
  const links = pairs.map(([source, target]) => ({ source, target }))
  simulation
    .stop()
    .force('link', null)
    .nodes(nodes)
    .force('link', forceLink(links).distance(106).strength(0.44))
    .force('charge', forceManyBody().strength(-530).distanceMax(520))
    .force('x', forceX().strength(0.033))
    .force('y', forceY().strength(0.033))
    .alpha(cold ? 1 : 0.23)
    .alphaDecay(0.074)
    .alphaMin(0.004)
  function emit(done: boolean) {
    const xy = new Float32Array(nodes.length * 2)
    nodes.forEach(({ x, y }, i) => {
      xy[2 * i] = x
      xy[2 * i + 1] = y
    })
    const frame: LayoutFrame = { id, xy, done }
    self.postMessage(frame, { transfer: [xy.buffer] })
  }
  simulation
    .on('tick', () => emit(false))
    .on('end', () => emit(true))
    .restart()
}
