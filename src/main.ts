import '@fontsource-variable/inter'
import './style.css'
import './themes.css'
import { Updates } from './updates'
import logo from '../src-tauri/icons/mark.svg'
import { installHints } from './hints'
import { Settings, Ellipsis } from 'lucide'
import { invoke } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import {
  createElement,
  PanelLeft,
  PanelRight,
  FolderOpen,
  Files,
  Search,
  FilePlus2,
  Network,
  Columns2,
  Trash2,
  FileText,
  X,
  Plus,
  ChevronRight,
  ChevronDown,
  PencilLine,
  CodeXml,
  BookOpen,
  RefreshCw,
  Users,
  ArrowUpDown,
  ChevronsDownUp,
  Link2,
  Command,
  type IconNode,
} from 'lucide'
import { Editor } from './editor'
import { Graph } from './graph'
import { treeRows, visibleRows, rowHeight } from './tree'
import { creationPath } from './links'
import { Workspace, type Change } from './vault'
const el = (id: string) => document.getElementById(id)!
const dialog = el('modal') as HTMLDialogElement,
  query = el('query') as HTMLInputElement
const stem = (p: string) => p.replace(/\.md$/i, ''),
  title = (p: string) => stem(p).split('/').pop()!
const make = (tag: string, cls = '', text = '') => {
  const e = document.createElement(tag)
  e.className = cls
  e.textContent = text
  return e
}
const icon = (i: IconNode) => createElement(i, { width: 17, height: 17, 'stroke-width': 1.7 })
const paths = () => [...ws.index.notes.keys()]
const apply = (changes: Change[]) => invoke<void>('apply', { changes })
let ws = new Workspace('', apply),
  active = '',
  tabs: string[] = [],
  graph: Graph | undefined,
  mode: 'note' | 'split' | 'graph' = 'note',
  source = false,
  editable = true,
  busy = false,
  descending = false,
  search = false,
  timer = 0,
  redraw = 0,
  vaultName = '',
  test: string | null = null
let collapsed = new Set<string>()
let sync: typeof import('./sync') | undefined
let backingUp = false
function localApi(session: Workspace) {
  const current = () => {
    if (ws !== session || session.shared || !session.root) throw Error('Local workspace changed.')
  }
  return {
    root: session.root,
    notes() {
      current()
      return session.index.notes
    },
    async flush() {
      current()
      if (busy) throw Error('Local file operation in progress. Sync will retry.')
      await flush()
      current()
    },
    async apply(delta: Map<string, string | null>, expected: Map<string, string | null>) {
      current()
      if (busy || backingUp) throw Error('Wait for the current file operation.')
      await exclusive(async () => {
        await flush()
        current()
        for (const [p, text] of expected)
          if ((session.index.notes.get(p) ?? null) !== text)
            throw Error('Changed during sync. Refresh and review ' + p)
        await session.change(delta)
        reconcile(new Map(session.disk))
      })
    },
    status(message: string) {
      if (session === ws) el('sync').textContent = message
    },
  }
}
async function openSync(settings: boolean) {
  const session = ws
  if (!session.root || session.shared) return
  const module = await import('./sync')
  if (session !== ws) return
  sync = module
  if (settings) await module.settings(localApi(session))
  else await module.start(localApi(session))
}
async function openBackups() {
  const current = ws
  const { backups } = await import('./backup')
  if (ws !== current || current.shared) return
  backups(
    current.root,
    flush,
    (message) => {
      el('backup').textContent = message
      localStorage.setItem('backup:' + current.root, message)
    },
    (running) => {
      backingUp = running
    },
  )
}
const safe = (fn: () => unknown) => {
  try {
    Promise.resolve(fn()).catch(error)
  } catch (e) {
    error(e)
  }
}
function button(name: string, i: IconNode | null, fn: () => unknown, label = '', cls = '') {
  const b = document.createElement('button')
  if (label) b.title = name
  else b.dataset.hint = name
  b.setAttribute('aria-label', name)
  b.className = cls
  if (i) b.append(icon(i))
  if (label) b.append(make('span', '', label))
  b.onclick = () => safe(fn)
  return b
}
function error(e: unknown) {
  const n = el('notice')
  n.hidden = false
  n.replaceChildren(make('span', '', String(e instanceof Error ? e.message : e)))
  if (ws.dirty.size && !ws.shared)
    n.append(
      button(
        'Save separate copies',
        null,
        () =>
          exclusive(async () => {
            clearTimeout(timer)
            if (ws.savingNow) await ws.flush()
            const path = await ws.copyDrafts()
            await reload(true)
            if (path) open(path)
          }),
        'Keep drafts as copies',
      ),
    )
  n.append(button('Dismiss', X, () => (n.hidden = true)))
}
async function exclusive(fn: () => Promise<void>) {
  if (busy) return
  busy = true
  el('app').inert = true
  try {
    await fn()
    el('notice').hidden = true
  } finally {
    el('app').inert = false
    busy = false
  }
}
function modal(name: string) {
  dialog.replaceChildren(
    make('h2', '', name),
    button('Close', X, () => dialog.close(), '', 'close'),
  )
  if (!dialog.open) dialog.showModal()
}
function ask(name: string, value: string, submit: (s: string) => unknown) {
  modal(name)
  const form = document.createElement('form'),
    input = document.createElement('input')
  input.value = value
  input.placeholder = 'Folder/Note name'
  input.required = true
  form.onsubmit = (e) => {
    e.preventDefault()
    if (input.value.trim()) {
      dialog.close()
      safe(() => submit(input.value.trim()))
    }
  }
  const ok = button('Confirm', null, () => {}, 'Confirm', 'primary')
  ok.type = 'submit'
  form.append(input, ok)
  dialog.append(form)
  input.focus()
  input.select()
}
function choose(name: string, values: string[], fn: (p: string) => unknown) {
  modal(name)
  const input = document.createElement('input'),
    list = make('div', 'list')
  input.placeholder = 'Type a note name…'
  dialog.append(input, list)
  let cursor = 0
  const update = () => {
    const rows = values.filter((p) => p.toLowerCase().includes(input.value.toLowerCase())).slice(0, 100)
    cursor = Math.max(0, Math.min(cursor, rows.length - 1))
    list.replaceChildren(
      ...rows.map((p, i) =>
        button(
          p,
          FileText,
          () => {
            dialog.close()
            return fn(p)
          },
          stem(p),
          i === cursor ? 'selected' : '',
        ),
      ),
    )
    list.children[cursor]?.scrollIntoView({ block: 'nearest' })
  }
  input.oninput = () => {
    cursor = 0
    update()
  }
  input.onkeydown = (e) => {
    if (e.key === 'Enter') (list.children[cursor] as HTMLElement)?.click()
    if (['ArrowUp', 'ArrowDown'].includes(e.key)) {
      e.preventDefault()
      cursor += e.key === 'ArrowUp' ? -1 : 1
      update()
    }
  }
  update()
  input.focus()
}
const switcher = () => choose('Quick switcher', paths(), open)
function status() {
  el('saved').textContent = ws.dirty.size ? 'Unsaved changes' : ws.root && !ws.shared ? 'Saved locally' : ''
  const t = ws.index.notes.get(active) ?? ''
  el('count').textContent =
    active && mode !== 'graph' ? (t.match(/\S+/g)?.length ?? 0) + ' words' : paths().length + ' notes'
}
async function flush() {
  clearTimeout(timer)
  await ws.flush()
  status()
}
function changed(text: string) {
  if (!editable || !active) return
  try {
    ws.edit(active, text)
    sync?.changed()
  } catch (e) {
    error(e)
  }
  el('saved').textContent = 'Saving…'
  clearTimeout(timer)
  if (ws.shared) safe(flush)
  else timer = window.setTimeout(() => safe(flush), 320)
  clearTimeout(redraw)
  redraw = window.setTimeout(() => {
    status()
    connections()
    if (search) tree()
  }, 90)
}
const editor = new Editor(el('cm'), changed, (t) => safe(() => follow(t)), paths)
function open(p: string) {
  if (!ws.index.notes.has(p)) return
  if (!tabs.includes(p)) tabs.push(p)
  if (active !== p) el('paper').scrollTop = 0
  active = p
  if (!ws.shared)
    try {
      localStorage.setItem('active:' + ws.root, p)
    } catch {}
  if (mode === 'graph') mode = 'note'
  render()
}
function close(p: string) {
  tabs = tabs.filter((t) => t !== p)
  editor.forget(p)
  if (p === active) active = tabs.at(-1) ?? ''
  if (!active && mode === 'split') mode = 'graph'
  render()
}
async function follow(t: string) {
  const matches = ws.index.resolve(active, t)
  if (matches.length === 1) return open(matches[0])
  if (matches.length) return choose('Choose a matching note', matches, open)
  if (ws.shared) throw Error('This link is outside the available shared notes.')
  const p = creationPath(active, t)
  if (!p) throw Error('Invalid link target')
  return create(p)
}
function create(p?: string): void | Promise<void> {
  if (!ws.root) return select('pick')
  if (ws.shared) return
  if (!p) return ask('New note', '', (s) => create(s))
  return exclusive(async () => {
    const path = creationPath('', p!.replaceAll('\\', '/'))
    if (!path || /[#|\[\]]/.test(p!)) throw Error('Use a valid note name or folder/name')
    if (paths().some((x) => x.toLowerCase() === path.toLowerCase()))
      throw Error('A note with that name already exists')
    await ws.change(new Map([[path, '']]))
    open(path)
    sync?.changed()
  }).then(() => editor.focus())
}
function guardTarget(p: string) {
  const session = ws,
    expected = ws.index.notes.get(p)
  return () => {
    if (expected === undefined || session !== ws || expected !== ws.index.notes.get(p))
      throw Error('This note changed while the dialog was open. Review it before trying again.')
  }
}
function rename(p = active) {
  if (!p || ws.shared) return
  const checkTarget = guardTarget(p)
  ask('Rename or move note', stem(p), (s) =>
    exclusive(async () => {
      const to = stem(s.replaceAll('\\', '/')) + '.md'
      if (p === to) return
      await flush()
      checkTarget()
      await ws.change(ws.index.rename(p, to))
      tabs = tabs.map((t) => (t === p ? to : t))
      editor.forget(p)
      if (p === active) {
        active = to
        localStorage.setItem('active:' + ws.root, to)
      }
      sync?.changed()
      render()
    }),
  )
}
function remove(p = active) {
  if (!p || ws.shared) return
  const checkTarget = guardTarget(p)
  modal('Move “' + title(p) + '” to Trash?')
  dialog.append(
    button(
      'Move to Trash',
      Trash2,
      () => {
        dialog.close()
        return exclusive(async () => {
          checkTarget()
          await ws.change(new Map([[p, null]]))
          sync?.changed()
          close(p)
        })
      },
      'Move to Trash',
      'primary',
    ),
  )
}
async function trash() {
  if (!ws.root || ws.shared) return
  const items = await invoke<{ id: string; path: string }[]>('trash')
  modal('Trash')
  if (!items.length) dialog.append(make('p', '', 'Trash is empty.'))
  for (const { id, path } of items)
    dialog.append(
      button(
        'Restore ' + path,
        RefreshCw,
        () => {
          dialog.close()
          return exclusive(async () => {
            await flush()
            await invoke('restore', { id })
            sync?.changed()
            await reload(true)
            open(path)
          })
        },
        path,
        'row',
      ),
    )
}
function reset(next: Workspace, name: string, canEdit = true) {
  clearTimeout(timer)
  clearTimeout(redraw)
  sync?.stop()
  sync = undefined
  dialog.close()
  dialog.replaceChildren()
  for (const p of tabs) editor.forget(p)
  editor.load('', '')
  graph?.destroy()
  graph = undefined
  ws = next
  vaultName = name
  editable = canEdit
  active = ''
  tabs = []
  mode = 'note'
  query.value = ''
  search = false
  collapsed.clear()
  el('sync').textContent = ''
  el('backup').textContent =
    next.root && !next.shared ? (localStorage.getItem('backup:' + next.root) ?? '') : ''
  el('notice').hidden = true
  el('back').hidden = true
}
function reconcile(notes: Map<string, string>) {
  ws.reconcile(notes)
  tabs = tabs.filter((p) => {
    if (ws.index.notes.has(p)) return true
    editor.forget(p)
    return false
  })
  if (!ws.index.notes.has(active)) active = ''
  const last = ws.shared ? '' : (localStorage.getItem('active:' + ws.root) ?? '')
  if (!active)
    active =
      tabs.at(-1) ??
      (ws.index.notes.has(last)
        ? last
        : ws.index.notes.has('Field notes.md')
          ? 'Field notes.md'
          : (paths()[0] ?? ''))
  if (active && !tabs.includes(active)) tabs.push(active)
  render()
}
let scanRequest = 0
async function reload(duringOperation = false) {
  const before = ws,
    revision = ws.revision,
    request = ++scanRequest
  const notes = await invoke<{ path: string; text: string }[]>('scan')
  if (request !== scanRequest || ws !== before || revision !== ws.revision || (busy && !duringOperation))
    return
  reconcile(new Map(notes.map((n) => [n.path, n.text])))
  sync?.changed()
}
function select(mode: string) {
  if (ws.shared) return
  return exclusive(async () => {
    await flush()
    const root = await invoke<string | null>('open_vault', { mode })
    if (!root) return render()
    reset(new Workspace(root, apply), root.split(/[\\/]/).pop() || root)
    render()
    await reload(true)
    ws.recover()
    if (ws.dirty.size) {
      open([...ws.dirty][0])
      await flush()
    }
    if (localStorage.getItem('stratanote.sync.v1:' + root)) safe(() => openSync(false))
  })
}
const api = {
  enter: async (id: string, name: string, notes: Map<string, string>, canEdit: boolean) => {
    await flush()
    const shared = await import('./shared')
    reset(
      new Workspace(
        id,
        async (changes) => {
          for (const c of changes) await shared.save(c.path, c.before ?? '', c.after!)
        },
        true,
      ),
      name,
      canEdit,
    )
    reconcile(notes)
  },
  refresh: async (notes: Map<string, string>) => {
    if (ws.shared) reconcile(notes)
  },
  status: (s: string) => (el('sync').textContent = s),
  leave: async () => {
    reset(new Workspace('', apply), '')
    render()
    await select('last')
  },
  flush,
}
const share = async () => {
  await flush()
  await (await import('./shared')).sharing(api)
}
const treeHost = el('tree')
let paintRows = () => {}
treeHost.onscroll = () => paintRows()
new ResizeObserver(() => paintRows()).observe(treeHost)

function tree() {
  const node = treeHost
  const rows = treeRows(search ? ws.index.search(query.value) : paths(), collapsed, search, descending)
  const makeRow = (i: number) => {
    const { path: p, depth, folder } = rows[i]
    if (folder) {
      const b = button(
        p,
        collapsed.has(p) ? ChevronRight : ChevronDown,
        () => {
          if (collapsed.has(p)) collapsed.delete(p)
          else collapsed.add(p)
          tree()
          node
            .querySelector<HTMLElement>('[data-position="' + i + '"] .folder')
            ?.focus({ preventScroll: true })
        },
        p.split('/').pop()!,
        'row folder',
      )
      b.setAttribute('aria-expanded', String(!collapsed.has(p)))
      b.style.paddingLeft = 6 + depth * 15 + 'px'
      return b
    }
    const b = button(
      p,
      null,
      () => open(p),
      search ? stem(p) : title(p),
      'row' + (p === active ? ' selected' : ''),
    )
    b.style.paddingLeft = search ? '10px' : 24 + depth * 15 + 'px'
    if (ws.shared) return b
    const row = make('div', 'file-row')
    const options = () => {
      modal(stem(p))
      dialog.append(
        button('Rename', PencilLine, () => rename(p), 'Rename or move', 'row'),
        button('Delete', Trash2, () => remove(p), 'Move to Trash', 'row'),
      )
    }
    b.oncontextmenu = (e) => {
      e.preventDefault()
      options()
    }
    const more = button('Note actions', Ellipsis, options, '', 'more')
    more.setAttribute('aria-label', 'Actions for ' + stem(p))
    row.append(b, more)

    return row
  }
  let start = -1,
    end = -1
  const rendered = new Map<number, HTMLElement>()
  const top = make('div'),
    bottom = make('div')
  let initial = true
  const originalTop = node.scrollTop
  paintRows = () => {
    const [a, b] = visibleRows(rows.length, node.scrollTop, node.clientHeight)
    if (start === a && end === b) return
    start = a
    end = b
    top.style.height = a * rowHeight + 'px'
    bottom.style.height = (rows.length - b) * rowHeight + 'px'
    if (initial) {
      node.replaceChildren(top, bottom)
      if (!rows.length && search) node.append(make('p', '', 'No matching notes'))
    }
    for (const [i, row] of rendered)
      if (i < a || i >= b) {
        row.remove()
        rendered.delete(i)
      }
    let before: HTMLElement = bottom
    for (let i = b - 1; i >= a; i--) {
      let row = rendered.get(i)
      if (!row) {
        row = make('div', 'tree-item')
        row.dataset.position = String(i)
        row.style.height = rowHeight + 'px'
        row.append(makeRow(i))
        node.insertBefore(row, before)
        rendered.set(i, row)
      }
      before = row
    }
    if (initial) node.scrollTop = originalTop
    initial = false
  }
  node.onkeydown = (e) => {
    if (e.ctrlKey || e.altKey || e.shiftKey) return
    const index = (e.target as HTMLElement).closest<HTMLElement>('[data-position]')?.dataset.position
    if (index === undefined) return
    const next = (
      {
        ArrowUp: Number(index) - 1,
        ArrowDown: Number(index) + 1,
        Home: 0,
        End: rows.length - 1,
      } as Record<string, number>
    )[e.key]
    if (next === undefined || !Number.isInteger(next) || next < 0 || next >= rows.length) return
    e.preventDefault()
    if (!rendered.has(next)) {
      node.scrollTop = next * rowHeight
      paintRows()
    }
    rendered.get(next)?.querySelector('button')?.focus()
  }
  paintRows()
}
query.oninput = () => {
  treeHost.scrollTop = 0
  tree()
}
function connections() {
  if (graph) {
    const edges = ws.index.edges()
    graph.update(paths(), ws.shared ? edges.filter(([, to]) => !to.startsWith('?')) : edges, active)
  }
  if (el('back').hidden) return
  const refs = ws.index.backlinks(active)
  el('backTitle').replaceChildren(
    icon(Link2),
    make('strong', '', 'Linked mentions'),
    make('span', '', String(refs.length)),
    button('Close backlinks', X, toggleBack),
  )
  el('refs').replaceChildren(
    ...refs.map((p) => {
      const b = button(p, null, () => open(p), title(p), 'mention')
      const excerpt = ws.index.mention(p, active)
      if (excerpt) {
        const snippet = make('small')
        snippet.append(excerpt.before, make('mark', '', excerpt.link), excerpt.after)
        b.append(snippet)
      }
      return b
    }),
  )
  if (!refs.length) el('refs').append(make('p', '', 'No linked mentions'))
}
function toggleBack() {
  el('back').hidden = !el('back').hidden
  el('tabs').lastElementChild?.setAttribute('aria-pressed', String(!el('back').hidden))
  connections()
}
function pane(s: boolean) {
  search = s
  el('side').hidden = false
  render()
  if (s) query.focus()
}
function graphMode(split = false) {
  mode = split && active ? (mode === 'split' ? 'note' : 'split') : mode === 'graph' ? 'note' : 'graph'
  render()
}
function render() {
  const shared = ws.shared
  const canCreate = !!ws.root && !shared
  const rail = el('rail')
  rail.replaceChildren(
    button('Toggle sidebar · Ctrl+\\', PanelLeft, () => (el('side').hidden = !el('side').hidden)),
    button('Quick switcher · Ctrl+O', Command, switcher),
    button('Search · Ctrl+Shift+F', Search, () => pane(true)),
    button('Graph view · Ctrl+G', Network, () => graphMode()),
    button('Split graph · Ctrl+Shift+G', Columns2, () => graphMode(true)),
    make('div', 'spacer'),
    button('Shared notes', Users, share),
  )
  if (!shared) rail.append(button('Open folder', FolderOpen, () => select('pick')))
  rail.append(button('Settings · Ctrl+,', Settings, settings, '', updates.staged ? 'pending' : ''))
  el('tools').replaceChildren(
    button('Files', Files, () => pane(false), '', search ? '' : 'selected'),
    button('Search', Search, () => pane(true), '', search ? 'selected' : ''),
  )
  rail.children[3].setAttribute('aria-pressed', String(mode === 'graph'))
  rail.children[4].setAttribute('aria-pressed', String(mode === 'split'))
  const actions = el('actions')
  actions.hidden = !ws.root
  actions.replaceChildren()
  if (canCreate)
    actions.append(
      button('New note · Ctrl+N', FilePlus2, () => create()),
      button('Reload from disk', RefreshCw, () =>
        exclusive(async () => {
          await flush()
          await reload(true)
        }),
      ),
    )
  actions.append(
    button('Reverse sort', ArrowUpDown, () => {
      descending = !descending
      tree()
    }),
    button('Collapse or expand folders', ChevronsDownUp, () => {
      collapsed = collapsed.size
        ? new Set()
        : new Set(
            paths()
              .filter((p) => p.includes('/'))
              .map((p) => p.split('/')[0]),
          )
      tree()
    }),
  )
  query.hidden = !search
  tree()
  const vault = el('vault')
  vault.replaceChildren(
    button(
      shared ? 'Shared notes' : 'Open folder',
      shared ? Users : FolderOpen,
      shared ? share : () => select('pick'),
      vaultName || 'Open folder',
    ),
  )
  if (canCreate) vault.append(button('Trash', Trash2, trash))
  const strip = el('tabs')
  strip.replaceChildren()
  for (const p of tabs) {
    const tab = make('div', 'tab' + (active === p && mode !== 'graph' ? ' current' : ''))
    tab.append(
      button(p, FileText, () => open(p), title(p)),
      button('Close ' + title(p), X, () => close(p)),
    )
    strip.append(tab)
  }
  if (mode === 'graph') strip.append(button('Close graph', X, () => graphMode(), 'Graph view', 'current'))
  if (canCreate) strip.append(button('New note', Plus, () => create()))
  strip.append(make('div', 'spacer'), button('Backlinks · Ctrl+Alt+B', PanelRight, toggleBack))
  strip.lastElementChild?.setAttribute('aria-pressed', String(!el('back').hidden))
  strip.querySelector('.current')?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  const bar = el('bar')
  bar.replaceChildren(
    make(
      'span',
      'crumb',
      mode === 'graph' ? 'Graph view' : stem(active).replaceAll('/', '   /   ') || 'Stratanote',
    ),
  )
  if (active && mode !== 'graph') {
    if (canCreate) bar.append(button('Rename or move · F2', PencilLine, () => rename()))
    bar.append(
      button(
        source ? 'Live preview · Ctrl+E' : 'Markdown source · Ctrl+E',
        source ? BookOpen : CodeXml,
        () => {
          source = !source
          editor.source(source)
          render()
        },
      ),
    )
  }
  if (active)
    bar.append(
      button(mode === 'split' ? 'Close split · Ctrl+Shift+G' : 'Split graph · Ctrl+Shift+G', Columns2, () =>
        graphMode(true),
      ),
    )
  const paper = el('paper')
  paper.hidden = !active || mode === 'graph'
  if (active) {
    const text = ws.index.notes.get(active)!
    el('title').textContent = title(active)
    el('title').hidden = /^#\s/.test(text)
    el('title').ondblclick = () => rename()
    editor.load(active, text)
    editor.readonly(!editable)
  }
  const empty = el('empty')
  empty.hidden = !!active || mode === 'graph'
  empty.replaceChildren()
  if (!empty.hidden) {
    const mark = document.createElement('img')
    mark.src = logo
    mark.alt = ''
    empty.append(mark, make('h1', '', 'Stratanote'))
    if (!ws.root)
      empty.append(
        button('Open folder', FolderOpen, () => select('pick'), 'Open folder'),
        button('Open example vault', BookOpen, () => select('example'), 'Open example vault'),
        button('Join shared notes', Users, share, 'Join shared notes'),
      )
    else if (canCreate) empty.append(button('New note', FilePlus2, () => create(), 'New note'))
    if (paths().length) empty.append(button('Quick switcher', Search, switcher, 'Open note'))
  }
  el('splitGrip').hidden = mode !== 'split'
  el('graph').hidden = mode === 'note'
  if (mode === 'note') {
    graph?.destroy()
    graph = undefined
  } else
    graph ??= new Graph(el('graph'), (p) => safe(() => (p.startsWith('?') ? follow(p.slice(1)) : open(p))))
  connections()
  status()
}
for (const id of ['sideGrip', 'splitGrip']) {
  const g = el(id)
  g.onpointerdown = (e) => g.setPointerCapture(e.pointerId)
  g.onpointermove = (e) => {
    if (!g.hasPointerCapture(e.pointerId)) return
    if (id === 'sideGrip') el('side').style.width = Math.max(145, Math.min(410, e.clientX - 41)) + 'px'
    else {
      const r = el('pages').getBoundingClientRect()
      el('graph').style.width = Math.max(265, Math.min(r.width - 255, r.right - e.clientX)) + 'px'
    }
  }
}
document.addEventListener(
  'keydown',
  (e) => {
    if (document.querySelector('dialog[open]') || busy) return
    const key = (e.ctrlKey ? 'c' : '') + (e.shiftKey ? 's' : '') + (e.altKey ? 'a' : '') + e.key.toLowerCase()
    const shortcuts: Record<string, () => unknown> = {
      'c,': settings,
      cn: () => create(),
      co: switcher,
      csf: () => pane(true),
      cg: () => graphMode(),
      csg: () => graphMode(true),
      cab: toggleBack,
      cs: flush,
      f2: () => rename(),
      cw: () => (mode === 'graph' ? graphMode() : close(active)),
      'c\\': () => (el('side').hidden = !el('side').hidden),
      ce: () => {
        source = !source
        editor.source(source)
        render()
      },
      cdelete: () => remove(),
      f5: () =>
        ws.root &&
        !ws.shared &&
        exclusive(async () => {
          await flush()
          await reload(true)
        }),
    }
    if (shortcuts[key]) {
      e.preventDefault()
      safe(shortcuts[key])
    }
  },
  true,
)
const win = getCurrentWindow()
function theme(value: string) {
  document.documentElement.dataset.theme = value
  graph?.draw()
  safe(() => win.setTheme(value === 'paper' ? 'light' : 'dark'))
}
const updates = new Updates(() => {
  const state = document.getElementById('releaseStatus')
  if (state && dialog.open) showUpdates(state)
  el('rail').lastElementChild?.classList.toggle('pending', !!updates.staged)
})
function showUpdates(state: HTMLElement) {
  state.replaceChildren(make('small', '', updates.progress))
  const check = button('Check for updates', RefreshCw, () => updates.check(), 'Check for updates')
  check.disabled = !updates.configured || updates.working
  state.append(check)
  if (updates.staged)
    state.append(
      button(
        'Install and restart',
        null,
        () => {
          dialog.close()
          return exclusive(async () => {
            await flush()
            await updates.install(true)
          })
        },
        'Install and restart',
        'primary',
      ),
    )
}
function settings() {
  modal('Settings')
  const label = make('label', 'settings-row', 'Color theme')
  const choice = document.createElement('select')
  for (const [key, name] of [
    ['mint', 'Midnight · dark'],
    ['charcoal', 'Charcoal · dark'],
    ['paper', 'Paper · light'],
  ])
    choice.add(new Option(name, key))
  choice.value = document.documentElement.dataset.theme!
  choice.onchange = () => {
    localStorage.setItem('theme', choice.value)
    theme(choice.value)
  }
  label.append(choice)
  const auto = make('label', 'settings-row', 'Automatically update when I quit')
  const enabled = document.createElement('input')
  enabled.type = 'checkbox'
  enabled.checked = updates.enabled
  enabled.disabled = !updates.configured
  enabled.onchange = () => updates.toggle(enabled.checked)
  auto.prepend(enabled)
  const release = make('div')
  release.id = 'releaseStatus'
  showUpdates(release)
  dialog.append(label)
  if (!ws.shared) {
    dialog.append(make('hr'))
    if (ws.root)
      dialog.append(
        button(
          'Vault sync',
          RefreshCw,
          () => {
            dialog.close()
            return openSync(true)
          },
          'Vault sync',
          'row',
        ),
      )
    dialog.append(
      button(
        'Backups and export',
        FolderOpen,
        () => {
          dialog.close()
          return openBackups()
        },
        'Backups and export',
        'row',
      ),
    )
  }
  dialog.append(make('hr'), make('strong', '', 'Stratanote ' + __VERSION__), auto, release)
}

win.onCloseRequested(async (e) => {
  e.preventDefault()
  if (backingUp) {
    error('A backup operation is still running. Close after it finishes.')
    return
  }
  if (!busy)
    safe(() =>
      exclusive(async () => {
        await flush()
        await updates.install(false)
        await win.destroy()
      }),
    )
})
window.addEventListener('blur', () => {
  if (!busy) safe(flush)
})
window.addEventListener('focus', () => {
  if (ws.root && !ws.shared && !busy && !ws.dirty.size) safe(reload)
})
async function boot() {
  theme(localStorage.getItem('theme') || 'mint')
  render()
  test = await invoke<string | null>('fixture')
  if (test === null) safe(() => updates.start())
  if (test !== null) {
    await updates.start()
    theme(test.includes('paper') ? 'paper' : test.includes('charcoal') ? 'charcoal' : 'mint')
    await select('test')
    if (import.meta.env.VITE_DESKTOP_TESTS === '1' && test.startsWith('check-')) {
      try {
        await win.setTitle('Stratanote ready ' + (await (await import('../tests/desktop')).run(test)))
      } catch (e) {
        await win.setTitle('Stratanote failed ' + String(e).slice(0, 120))
      }
      return
    }
    if (test.includes('vault-sync')) await openSync(true)
    if (test.includes('backup')) await openBackups()
    if (test.includes('settings')) settings()
    if (test.includes('welcome')) {
      reset(new Workspace('', apply), '')
      render()
    }
    if (test.includes('split')) graphMode(true)
    if (test.includes('graph')) graphMode()
    if (test.split('-').includes('back')) toggleBack()
    if (test.includes('sharing')) await share()
    if (test.includes('hint')) (el('rail').children[4] as HTMLElement).focus()
    if (test.includes('row')) (document.querySelector('.file-row .more') as HTMLElement)?.focus()
    if (test.includes('source')) {
      source = true
      editor.source(true)
    }
    const faces = await document.fonts.load('14px "Inter Variable"', 'Stratanote')
    await win.setTitle(
      'Stratanote ready ' +
        paths().length +
        ' Inter ' +
        faces[0]?.status +
        ' ' +
        getComputedStyle(el('cm')).fontSize +
        ' H1 ' +
        (document.querySelector('.sn-h1')
          ? getComputedStyle(document.querySelector('.sn-h1')!).fontSize
          : '-'),
    )
    if (test.includes('bench')) {
      const samples: number[] = []
      for (let i = 0; i < 101; i++) {
        const start = performance.now()
        ws.index.search('canyon ' + (i % 10))
        samples.push(performance.now() - start)
      }
      samples.sort((a, b) => a - b)
      const start = performance.now()
      graphMode(true)
      await new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      )
      const first = performance.now() - start
      await graph?.settled()
      await win.setTitle(
        'Stratanote ready ' +
          paths().length +
          ' search median/p95 ' +
          samples[50].toFixed(2) +
          '/' +
          samples[95].toFixed(2) +
          ' graph two frames/settled ' +
          first.toFixed(1) +
          '/' +
          (performance.now() - start).toFixed(1),
      )
    }
  } else {
    if (localStorage.getItem('stratanote.shared.v1')) {
      let resumed = false
      try {
        await exclusive(async () => {
          resumed = await (await import('./shared')).start(api)
        })
      } catch (e) {
        await select('last')
        error(e)
        return
      }
      if (resumed) return
    }
    await select('last')
  }
}
installHints()
safe(boot)
