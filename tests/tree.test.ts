import { it, expect } from 'vitest'
import { treeRows, visibleRows, rowHeight } from '../src/tree'
const paths = ['root.md', 'data/2.md', 'data/10.md', 'data/A/X.md', 'maps/Trail.md']
it('keeps folders first, sorts numerically and respects collapsed ancestors except in search', () => {
  const rows = (search = false, descending = false) =>
    treeRows(paths, new Set(['data/A']), search, descending).map((r) => r.path)
  expect(rows()).toEqual(['data', 'data/A', 'data/2.md', 'data/10.md', 'maps', 'maps/Trail.md', 'root.md'])
  expect(rows(false, true)).toEqual([
    'maps',
    'maps/Trail.md',
    'data',
    'data/A',
    'data/10.md',
    'data/2.md',
    'root.md',
  ])
  expect(rows(true)).toEqual(['data/A/X.md', 'data/2.md', 'data/10.md', 'maps/Trail.md', 'root.md'])
  expect(treeRows(paths, new Set(['data']), false, false).map((r) => r.path)).toEqual([
    'data',
    'maps',
    'maps/Trail.md',
    'root.md',
  ])
})
it('keeps equal-sort names in distinct groups', () => {
  expect(treeRows(['1/a.md', '01/b.md', '1/c.md'], new Set(), false, false).map((r) => r.path)).toEqual([
    '01',
    '01/b.md',
    '1',
    '1/a.md',
    '1/c.md',
  ])
})
it('renders every intersecting row with bounded overscan at any scroll position', () => {
  let checks = 0
  for (const n of [0, 1, 150, 151, 1000, 50000])
    for (const h of [32, 117, 639, 1060])
      for (const ratio of [0, 0.01, 0.333, 0.5, 0.77, 1]) {
        const y = Math.max(0, n * rowHeight - h) * ratio
        const [a, b] = visibleRows(n, y, h)
        expect(a).toBeLessThanOrEqual(Math.floor(y / rowHeight))
        expect(b).toBeGreaterThanOrEqual(Math.min(n, Math.ceil((y + h) / rowHeight)))
        expect(a).toBeGreaterThanOrEqual(0)
        expect(b).toBeLessThanOrEqual(n)
        if (n > 150) expect(b - a).toBeLessThanOrEqual(Math.ceil(h / rowHeight) + 21)
        checks++
      }
  expect(checks).toBe(144)
})
