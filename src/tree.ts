type Row = { path: string; depth: number; folder: boolean }
const collate = new Intl.Collator(undefined, { numeric: true })

export function treeRows(paths: string[], collapsed: Set<string>, search: boolean, descending: boolean) {
  const ordered = paths.map((path) => ({ path, parts: path.split('/') }))
  ordered.sort(({ parts: a }, { parts: b }) => {
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      if ((i === a.length - 1) !== (i === b.length - 1)) return i === a.length - 1 ? 1 : -1
      if (a[i] !== b[i]) {
        // A collator can tie different spellings (e.g. "01" and "1"). Keep folders contiguous.
        return (collate.compare(a[i], b[i]) || (a[i] < b[i] ? -1 : 1)) * (descending ? -1 : 1)
      }
    }
    return 0
  })
  const rows: Row[] = []
  const folders = new Set<string>()
  files: for (const { path, parts } of ordered) {
    if (!search)
      for (let i = 0; i < parts.length - 1; i++) {
        const folder = parts.slice(0, i + 1).join('/')
        if (!folders.has(folder)) {
          folders.add(folder)
          rows.push({ path: folder, depth: i, folder: true })
        }
        if (collapsed.has(folder)) continue files
      }
    rows.push({ path, depth: parts.length - 1, folder: false })
  }
  return rows
}

// The 30 px button plus a 1 px margin above and below each row.
export const rowHeight = 32
export function visibleRows(length: number, top: number, height: number) {
  if (length <= 150) return [0, length]
  const first = Math.max(0, Math.min(length - Math.ceil(height / rowHeight), Math.floor(top / rowHeight)))
  return [Math.max(0, first - 10), Math.min(length, first + Math.ceil(height / rowHeight) + 11)]
}
