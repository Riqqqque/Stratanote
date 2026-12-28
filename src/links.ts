import { parser } from '@lezer/markdown'

const fold = (s: string) => s.toLowerCase()
const stem = (path: string) => path.replace(/\.md$/i, '')
const basename = (path: string) => path.slice(path.lastIndexOf('/') + 1)
const destination = (inner: string) => inner.split(/[|#]/, 1)[0].trim().replaceAll('\\', '/')
const pathKey = (path: string) => 'path:' + fold(stem(path))
const titleKey = (name: string) => 'title:' + fold(name)

/** Qualified paths start at the vault root. Only ./ and ../ are source relative. */
export function creationPath(from: string, inner: string): string | null {
  const name = destination(inner)
  if (!name || name.endsWith('/') || /(?:^|\/)\.{1,2}$/.test(name)) return null
  const parts = /^\.{1,2}\//.test(name) ? from.split('/').slice(0, -1) : []
  for (const part of name.split('/')) {
    if (part === '..') {
      if (!parts.pop()) return null
    } else if (part && part !== '.') {
      if (part.startsWith('.') || /[<>:"?*\[\]]|[. ]$/.test(part)) return null
      parts.push(part)
    }
  }
  return parts.length ? stem(parts.join('/')) + '.md' : null
}

function keyFor(from: string, inner: string): string | null {
  const name = destination(inner)
  if (!name) return inner.trimStart().startsWith('#') ? pathKey(from) : null
  if (!name.includes('/')) return titleKey(stem(name))
  const path = creationPath(from, name)
  return path && pathKey(path)
}

// Support plain scalar, flow list and block list aliases without interpreting YAML tags.
function aliases(header: string): string[] {
  const names: string[] = []
  let list = false
  for (const line of header.split(/\r?\n/)) {
    const field = /^alias(?:es)?:\s*(.*)$/i.exec(line)
    if (field) {
      const value = field[1].trim()
      list = !value
      if (value.startsWith('[') && value.endsWith(']')) names.push(...value.slice(1, -1).split(','))
      else if (value) names.push(value)
    } else if (list && /^\s*-\s+/.test(line)) names.push(line.replace(/^\s*-\s+/, ''))
    else if (line.trim()) list = false
  }
  return names
    .map((n) =>
      n
        .trim()
        .replace(/^(['"])(.*)\1$/, '$2')
        .trim(),
    )
    .filter(Boolean)
}

type Link = { start: number; end: number; name: string; key: string }
type Entry = { keys: Set<string>; links: Link[]; searchable: string }

function parse(path: string, text: string): Entry {
  const header = /^\uFEFF?---[ \t]*\r?\n[\s\S]*?^---[ \t]*(?:\r?\n|$)/m.exec(text)
  const meta = header?.index === 0 ? header[0] : ''
  const keys = new Set([pathKey(path), titleKey(basename(stem(path))), ...aliases(meta).map(titleKey)])
  const links: Link[] = []
  const entry = { keys, links, searchable: fold(path + '\n' + text) }
  if (!text.includes('[[')) return entry

  const ignored: [number, number][] = []
  if (/[`~<]|^ {4}|^\t/m.test(text)) {
    parser.parse(text.slice(meta.length)).iterate({
      enter(node) {
        if (
          ['CodeBlock', 'FencedCode', 'InlineCode', 'Comment', 'CommentBlock', 'HTMLBlock'].includes(
            node.name,
          )
        ) {
          ignored.push([node.from + meta.length, node.to + meta.length])
          return false
        }
      },
    })
  }
  let i = 0
  for (const match of text.matchAll(/\[\[([^\[\]\r\n]+)\]\]/g)) {
    const offset = match.index!
    if (offset < meta.length) continue
    while (i < ignored.length && ignored[i][1] <= offset) i++
    if (i < ignored.length && ignored[i][0] < offset + match[0].length) continue
    let pos = offset
    while (text[pos - 1] === '\\') pos--
    if ((offset - pos) % 2) continue
    const raw = match[1].split(/[|#]/, 1)[0]
    const name = raw.trim()
    const key = keyFor(path, name)
    if (!key || !name) continue
    const start = offset + 2 + raw.indexOf(name)
    links.push({ start, end: start + name.length, name, key })
  }
  return entry
}

type Registry = Map<string, Set<string>>

function register(map: Registry, key: string, path: string) {
  let set = map.get(key)
  if (!set) map.set(key, (set = new Set()))
  set.add(path)
}

function unregister(map: Registry, key: string, path: string) {
  const paths = map.get(key)
  if (paths?.delete(path) && !paths.size) map.delete(key)
}

export class Index {
  readonly notes = new Map<string, string>()
  private entries = new Map<string, Entry>()
  // Keep references by lookup key. Adding a duplicate or deleting its namesake
  // changes resolution immediately, without reparsing any referring notes.
  private targets: Registry = new Map()
  private sources: Registry = new Map()

  set(path: string, text: string) {
    if (this.notes.get(path) === text) return
    const entry = parse(path, text)
    // Keep insertion order stable for the graph when only prose changes.
    this.detach(path)
    this.notes.set(path, text)
    this.entries.set(path, entry)
    for (const key of entry.keys) register(this.targets, key, path)
    for (const link of entry.links) register(this.sources, link.key, path)
  }

  remove(path: string) {
    this.detach(path)
    this.entries.delete(path)
    this.notes.delete(path)
  }

  private detach(path: string) {
    const entry = this.entries.get(path)
    if (!entry) return
    for (const key of entry.keys) unregister(this.targets, key, path)
    for (const link of entry.links) unregister(this.sources, link.key, path)
  }

  resolve(from: string, target: string): string[] {
    const key = keyFor(from, target)
    return key ? [...(this.targets.get(key) ?? [])].sort() : []
  }

  backlinks(path: string): string[] {
    const result = new Set<string>()
    for (const key of this.entries.get(path)?.keys ?? []) {
      if (this.targets.get(key)?.size !== 1) continue
      for (const source of this.sources.get(key) ?? []) result.add(source)
    }
    return [...result].sort()
  }

  mention(source: string, path: string) {
    const hit = this.entries.get(source)?.links.find(({ key }) => {
      const targets = this.targets.get(key)
      return targets?.size === 1 && targets.has(path)
    })
    if (!hit) return
    const text = this.notes.get(source)!
    const line = text.lastIndexOf('\n', hit.start) + 1
    const end = text.indexOf('\n', hit.end)
    const start = Math.max(line, hit.start - 78)
    const stop = Math.min(end === -1 ? text.length : end, hit.end + 78)
    return {
      before: (start > line ? '…' : '') + text.slice(start, hit.start),
      link: hit.name,
      after: text.slice(hit.end, stop) + (stop < (end === -1 ? text.length : end) ? '…' : ''),
    }
  }

  edges(): [string, string][] {
    const result: [string, string][] = []
    for (const [path, entry] of this.entries) {
      const seen = new Set<string>()
      for (const { key, name } of entry.links) {
        const paths = this.targets.get(key)
        if (paths && paths.size > 1) continue
        // A graph node can be opened from any active note. Preserve the
        // actual creation path of relative links independently of selection.
        const dest =
          paths?.values().next().value ??
          '?' + (/^\.{1,2}[\\/]/.test(name) ? '/' + stem(creationPath(path, name)!) : name)
        if (!seen.has(dest)) result.push([path, dest])
        seen.add(dest)
      }
    }
    return result
  }

  search(query: string): string[] {
    const terms = fold(query.trim()).split(/\s+/)
    const result: string[] = []
    for (const [path, entry] of this.entries) {
      if (terms.every((term) => entry.searchable.includes(term))) result.push(path)
    }
    return result.sort()
  }

  /** Plan a single batch. The caller updates this index only after storage succeeds. */
  rename(from: string, to: string): Map<string, string | null> {
    const original = this.notes.get(from)
    if (original === undefined) throw new Error('Note no longer exists')
    if (from === to) return new Map()
    if (this.targets.has(pathKey(to))) throw new Error('A note with this path already exists')
    if (/[#|\[\]]/.test(to) || creationPath('', '/' + to) !== to) throw new Error('Invalid note path')

    const oldKeys = this.entries.get(from)!.keys
    const newKeys = parse(to, original).keys
    const after = (key: string | null) => {
      if (!key) return []
      const paths = [...(this.targets.get(key) ?? [])].filter((path) => path !== from)
      if (newKeys.has(key)) paths.push(to)
      return paths
    }
    const affected = new Set([from])
    for (const key of [...oldKeys, ...newKeys]) {
      for (const source of this.sources.get(key) ?? []) affected.add(source)
    }
    const changes = new Map<string, string | null>([[from, null]])
    for (const source of affected) {
      const moved = source === from ? to : source
      const text = this.notes.get(source)!
      let result = '',
        last = 0
      for (const { key, name, start, end } of this.entries.get(source)!.links) {
        const before = this.targets.get(key)
        if (before?.size !== 1) continue
        const old = before.values().next().value!
        const dest = old === from ? to : old
        const candidates = after(keyFor(moved, name))
        if (candidates.length === 1 && candidates[0] === dest) continue
        // An explicit / prefix distinguishes a root note from duplicate basenames.
        let replacement = stem(dest)
        if (!dest.includes('/') && after(titleKey(replacement)).length !== 1) replacement = '/' + replacement
        if (/\.md$/i.test(name) || /\.md$/i.test(replacement)) replacement += '.md'
        result += text.slice(last, start) + replacement
        last = end
      }
      if (last || source === from) changes.set(moved, result + text.slice(last))
    }
    return changes
  }
}
