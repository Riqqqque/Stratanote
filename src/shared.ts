import { resolveResource } from '@tauri-apps/api/path'
import { invoke } from '@tauri-apps/api/core'
import './shared.css'

type Api = {
  enter(id: string, name: string, notes: Map<string, string>, editable: boolean): Promise<void>
  refresh(notes: Map<string, string>): Promise<void>
  status(text: string): void
  leave(): Promise<void>
  flush(): Promise<void>
}

type Role = 'edit' | 'read'
type Note = {
  path: string
  text: string
  rev: number
  born?: number
  author: string
  authorId: string
  kind: string
  at: number
}
type Snapshot = {
  name: string
  id: string
  role: Role
  kind: 'owner' | 'friend'
  notes: Note[]
  allowAgentEdits: boolean
  cursor?: string
}
type Draft = { rev: number; text: string; base?: string }
type Cache = {
  endpoint: string
  sealed: string
  snapshot: Snapshot
  removed?: string[]
}
type Session = Cache & {
  api: Api
  token: string
  drafts: Map<string, Draft>
  syncing: boolean
  waiting?: boolean
  queued?: boolean
  timer?: number
  due?: number
  status: string
}
type Failure = { status?: number; error?: string; note?: Note }

const key = 'stratanote.shared.v1'
const paused = key + '.paused'
const draftKey = (s: Cache, path: string) => JSON.stringify([key, s.endpoint, s.snapshot.id, path])
let active: Session | undefined

function request<T>(endpoint: string, action: string, body: object, token?: string) {
  return invoke<T>('request', { endpoint, action, body, token: token ?? null })
}

function call<T>(s: Session, action: string, body: object = {}) {
  if (s !== active) throw new Error('This shared session has ended.')
  return request<T>(s.endpoint, action, body, s.token)
}

function message(e: unknown) {
  return (e as Failure)?.error || (e instanceof Error ? e.message : String(e))
}

function notes(s: Session) {
  return new Map(s.snapshot.notes.map((n) => [n.path, s.drafts.get(n.path)?.text ?? n.text]))
}

function report(s: Session, value: string) {
  if (active !== s) return
  s.status = value
  s.api.status(value)
  const element = document.querySelector('.sn-sharing .share-status')
  if (element) element.textContent = value
}

function conflict(s: Session, n: Note) {
  const draft = s.drafts.get(n.path)
  return draft && draft.rev !== n.rev
}

function persist({ endpoint, sealed, snapshot, removed }: Cache) {
  // Keep the previous snapshot if the profile runs out of space.
  localStorage.setItem(key, JSON.stringify({ endpoint, sealed, snapshot, removed }))
}

function drop(s: Session, path: string) {
  localStorage.removeItem(draftKey(s, path))
  s.drafts.delete(path)
}

function journal(s: Session, path: string, draft: Draft) {
  localStorage.setItem(draftKey(s, path), JSON.stringify(draft))
  s.drafts.set(path, draft)
}

// Treat each side's changed lines as one contiguous edit. Two separated
// spans can be replayed against the same base without guessing order.
export function mergeLines(base: string, local: string, remote: string): string | undefined {
  if (local === remote || base === remote) return local
  if (base === local) return remote
  const lines = (s: string) => s.match(/[^\n]*\n|[^\n]+$/g) ?? []
  const original = lines(base)
  function edit(next: string) {
    const after = lines(next)
    let start = 0,
      end = original.length,
      stop = after.length
    while (start < end && start < stop && original[start] === after[start]) start++
    while (end > start && stop > start && original[end - 1] === after[stop - 1]) {
      end--
      stop--
    }
    // An insertion or deletion alongside repeated lines may align at more
    // than one offset. Leave the choice to the person reviewing the draft.
    const ambiguous =
      start > 0 &&
      ((start === stop && original[start - 1] === original[end - 1]) ||
        (start === end && after[start - 1] === after[stop - 1]))
    return { start, end, ambiguous, text: after.slice(start, stop).join('') }
  }
  const [a, b] = [edit(local), edit(remote)].sort((l, r) => l.start - r.start)
  if (
    a.ambiguous ||
    b.ambiguous ||
    a.end > b.start ||
    (a.end === b.start && (a.start === a.end || b.start === b.end))
  )
    return
  return (
    original.slice(0, a.start).join('') +
    a.text +
    original.slice(a.end, b.start).join('') +
    b.text +
    original.slice(b.end).join('')
  )
}

// The editor writes a durable per-note outbox before any network I/O. The
// original revision travels with every retry, including across restarts.
export async function save(path: string, before: string, text: string) {
  const s = active
  const note = s?.snapshot.notes.find((n) => n.path === path)
  if (!s || !note || s.snapshot.role !== 'edit') throw new Error('No edit access to this note.')
  const prev = s.drafts.get(path)
  const base = prev?.text ?? note.text
  const draft = {
    rev: base === before ? (prev?.rev ?? note.rev) : -1,
    text,
    base: prev ? prev.base : before,
  }
  journal(s, path, draft)
  report(s, draft.rev === note.rev ? 'Saved locally · pending sync' : 'Conflict · open sharing')
  schedule(s, 250)
}

function schedule(s: Session, delay: number) {
  if (active !== s) return
  if (s.syncing) {
    s.queued = true
    return
  }
  // Continuous typing must not push back an already scheduled poll.
  const due = performance.now() + delay
  if (s.due !== undefined && s.due <= due) return
  s.due = due
  window.clearTimeout(s.timer)
  s.timer = window.setTimeout(() => void sync(s), delay)
}

// Wait independently from the local write queue. A local save never waits
// for the 8 second server heartbeat, and at most one listener is outstanding.
async function watch(s: Session) {
  if (s !== active || s.waiting || !s.snapshot.cursor) return
  s.waiting = true
  try {
    while (s === active && s.snapshot.cursor) {
      const result = await call<{ changed: boolean }>(s, 'wait', {
        cursor: s.snapshot.cursor,
      })
      if (result.changed) {
        schedule(s, 0)
        return
      }
    }
  } catch (e) {
    if ((e as Failure).status === 401) await disconnect(s, true)
    else schedule(s, 1400)
  } finally {
    s.waiting = false
  }
}

function pendingPaths(cache: Cache) {
  return [...cache.snapshot.notes.map((n) => n.path), ...(cache.removed ?? [])].filter(
    (path) => localStorage.getItem(draftKey(cache, path)) !== null,
  )
}

function clearCache(cache: Cache) {
  for (const path of pendingPaths(cache)) localStorage.removeItem(draftKey(cache, path))
  localStorage.removeItem(key)
  localStorage.removeItem(paused)
}

export async function pause() {
  const s = active
  if (!s) return
  await s.api.flush()
  if (active !== s) return
  localStorage.setItem(paused, '1')
  active = undefined
  window.clearTimeout(s.timer)
  document.querySelector<HTMLDialogElement>('.sn-sharing')?.close()
  await s.api.leave()
}

async function disconnect(s: Session, revoked = false) {
  if (s !== active) return
  if (!revoked) {
    await s.api.flush()
    if (s.drafts.size) throw new Error('Sync or resolve outstanding drafts before leaving.')
    if (active !== s) return
  }
  active = undefined
  window.clearTimeout(s.timer)
  clearCache(s)
  document.querySelector<HTMLDialogElement>('.sn-sharing')?.close()
  await s.api.leave()
  if (revoked) s.api.status('Shared access revoked')
}

async function sync(s: Session) {
  if (active !== s) return
  if (s.syncing) {
    s.queued = true
    return
  }
  window.clearTimeout(s.timer)
  s.due = undefined
  s.syncing = true
  let live = false
  try {
    const next = await call<Snapshot>(s, 'snapshot')
    if (s !== active) return
    if (next.id !== s.snapshot.id || next.role !== s.snapshot.role) {
      await disconnect(s, true)
      return
    }
    const old = new Map(s.snapshot.notes.map((n) => [n.path, n]))
    const acknowledged = new Map<string, Draft>()
    let changed = old.size !== next.notes.length
    const remaining = new Set(next.notes.map((n) => n.path))
    for (let i = 0; i < next.notes.length; i++) {
      const n = next.notes[i]
      const prior = old.get(n.path)
      if (prior?.rev !== n.rev || prior?.text !== n.text) changed = true
      const draft = s.drafts.get(n.path)
      if (!draft) continue
      // An acknowledgement may have been lost across a disconnect.
      if (draft.text === n.text) {
        acknowledged.set(n.path, draft)
        continue
      }
      if (n.rev === draft.rev && draft.base !== undefined && n.text !== draft.base) {
        // A restored server can reuse a revision number for different text.
        journal(s, n.path, { ...draft, rev: -1 })
        changed = true
        continue
      }
      if (draft.rev !== n.rev) {
        if (draft.base !== undefined && draft.rev >= (n.born ?? 1) && draft.rev < n.rev) {
          const merged = mergeLines(draft.base, draft.text, n.text)
          if (merged !== undefined) {
            journal(s, n.path, { rev: n.rev, base: n.text, text: merged })
            // Reflect the merge in the editor before issuing another write.
            changed = true
            s.queued = true
          }
        }
        continue
      }
      try {
        const { note } = await call<{ note: Note }>(s, 'write', {
          path: n.path,
          rev: draft.rev,
          text: draft.text,
        })
        if (s !== active) return
        next.notes[i] = note
        changed = true
        const latest = s.drafts.get(n.path)
        if (latest === draft) acknowledged.set(n.path, draft)
        else if (latest && latest.rev === draft.rev) {
          // A keystroke arrived while this write was in flight.
          journal(s, n.path, { ...latest, rev: note.rev, base: note.text })
        }
      } catch (e) {
        if (s !== active) return
        const failure = e as Failure
        if (failure.status !== 409 || !failure.note) throw e
        next.notes[i] = failure.note
        changed = true
      }
    }
    if (changed || next.cursor !== s.snapshot.cursor || next.allowAgentEdits !== s.snapshot.allowAgentEdits) {
      // A removal can arrive while another note's write is in flight. Flush
      // against the old snapshot while its paths still accept local drafts.
      await s.api.flush()
      if (s !== active) return
      s.removed = [...s.drafts.keys()].filter((p) => !remaining.has(p))
      persist({ ...s, snapshot: next })
      s.snapshot = next
    }
    // The cache must contain the acknowledged version before we release its
    // outbox entry. A later failure must leave offline restarts recoverable.
    for (const [path, draft] of acknowledged) if (s.drafts.get(path) === draft) drop(s, path)
    if (changed) await s.api.refresh(notes(s))
    report(
      s,
      s.removed?.length
        ? 'Removed note · recover draft in sharing'
        : next.notes.some((n) => conflict(s, n))
          ? 'Conflict · open sharing'
          : s.drafts.size
            ? 'Saved locally · pending sync'
            : 'Synchronized',
    )
    live = !!s.snapshot.cursor
  } catch (e) {
    if ((e as Failure).status === 401) await disconnect(s, true)
    else
      report(
        s,
        message(e) === 'Server unreachable'
          ? s.drafts.size
            ? 'Offline · saved locally'
            : 'Offline · cached notes'
          : 'Sync paused · ' + message(e),
      )
  } finally {
    s.syncing = false
    const queued = s.queued
    s.queued = false
    if (queued) schedule(s, 200)
    else if (live) void watch(s)
    else schedule(s, 1400)
  }
}

async function enter(api: Api, cache: Cache, token: string) {
  const { endpoint, snapshot } = cache
  const s: Session = {
    ...cache,
    api,
    token,
    drafts: new Map(),
    syncing: false,
    status: 'Connecting…',
  }
  for (const path of pendingPaths(cache)) {
    const raw = localStorage.getItem(draftKey(cache, path))
    if (raw) s.drafts.set(path, JSON.parse(raw))
  }
  persist(cache)
  active = s
  try {
    await api.enter(
      endpoint + '/' + snapshot.id,
      snapshot.name + ' · Shared',
      notes(s),
      snapshot.role === 'edit',
    )
  } catch (e) {
    active = undefined
    throw e
  }
  report(s, s.status)
  schedule(s, 0)
}

export async function start(api: Api, resume = false): Promise<boolean> {
  if (!resume && localStorage.getItem(paused)) return false
  const raw = localStorage.getItem(key)
  if (!raw) return false
  if (resume) await api.flush()
  const cache: Cache = JSON.parse(raw)
  const token = await invoke<string>('unprotect', { text: cache.sealed })
  try {
    const current = await request<Snapshot>(cache.endpoint, 'snapshot', {}, token)
    if (current.id !== cache.snapshot.id) throw new Error('Shared identity changed.')
    const remaining = new Set(current.notes.map((n) => n.path))
    cache.removed = pendingPaths(cache).filter((p) => !remaining.has(p))
    cache.snapshot = current
  } catch (e) {
    if ((e as Failure).status === 401) {
      clearCache(cache)
      return false
    }
    if (message(e) !== 'Server unreachable') throw e
  }
  await enter(api, cache, token)
  localStorage.removeItem(paused)
  return true
}

async function connect(api: Api, endpoint: string, token: string, owner: boolean) {
  const snapshot = await request<Snapshot>(endpoint, 'snapshot', {}, token)
  if (snapshot.kind !== (owner ? 'owner' : 'friend')) throw new Error('Unexpected identity type.')
  const sealed = await invoke<string>('protect', { text: token })
  await enter(api, { endpoint, sealed, snapshot }, token)
}

function el<K extends keyof HTMLElementTagNameMap>(tag: K, value = '') {
  const node = document.createElement(tag)
  node.textContent = value
  return node
}

function field(label: string, type = 'text', placeholder = '') {
  const node = el('label', label)
  const input = el('input')
  input.type = type
  input.autocomplete = 'off'
  input.placeholder = placeholder
  input.spellcheck = false
  node.append(input)
  return { node, input }
}

function must(value: string, label: string) {
  if (!value.trim()) throw new Error('Enter ' + label + '.')
  return value.trim()
}

function server(value: string, invite = false) {
  const url = new URL(value.trim())
  const loopback = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname)
  if (
    !(url.protocol === 'https:' || (url.protocol === 'http:' && loopback)) ||
    url.username ||
    url.password ||
    url.pathname !== '/' ||
    url.search ||
    (!invite && url.hash)
  ) {
    throw new Error('Use an HTTPS origin or loopback server address.')
  }
  return url
}

function list(paths: string[]) {
  const box = el('div')
  box.className = 'share-list'
  for (const path of paths) box.append(el('div', path))
  return box
}

function details(n: Note) {
  return (
    'Revision ' +
    n.rev +
    ' · ' +
    n.author +
    ' (' +
    n.kind +
    ' ' +
    n.authorId.slice(0, 6) +
    ') · ' +
    new Date(n.at).toLocaleString()
  )
}

export async function sharing(api: Api) {
  if (document.querySelector('.sn-sharing')) return
  const modal = el('dialog')
  modal.className = 'sn-sharing'
  const heading = el('h2')
  heading.id = 'share-heading'
  modal.setAttribute('aria-labelledby', heading.id)
  const top = el('header')
  const main = el('div')
  main.className = 'share-main'
  const feedback = el('div')
  feedback.setAttribute('role', 'alert')
  let busy = false
  function action(label: string, run: () => unknown, style = '') {
    const button = el('button', label)
    button.className = style
    button.type = 'button'
    button.onclick = async () => {
      if (busy) return
      busy = true
      feedback.textContent = ''
      modal.setAttribute('aria-busy', 'true')
      try {
        await run()
      } catch (e) {
        feedback.textContent = message(e)
      } finally {
        busy = false
        modal.removeAttribute('aria-busy')
      }
    }
    return button
  }
  const close = action('×', () => modal.close(), 'share-close')
  close.setAttribute('aria-label', 'Close sharing')
  top.append(heading, close)
  modal.append(top, main, feedback)
  document.body.append(modal)
  modal.addEventListener('cancel', (e) => {
    if (busy) e.preventDefault()
  })
  modal.addEventListener('close', () => modal.remove(), { once: true })

  function page(title: string, ...content: HTMLElement[]) {
    heading.textContent = title
    main.replaceChildren(...content)
    main.scrollTop = 0
    main.querySelector<HTMLElement>('input, select, button')?.focus()
  }
  const back = () => action('Back', home, 'share-muted')

  function receipt(title: string, hint: string, value: string) {
    const area = el('textarea')
    area.value = value
    if (title === 'Invitation link') {
      const code = el('canvas')
      code.style.cssText = 'display:block;margin:8px auto;max-width:100%;height:auto'
      code.setAttribute('aria-label', 'Single-use invitation QR code')
      void import('qrcode')
        .then((qr) => qr.default.toCanvas(code, value, { width: 240, margin: 4 }))
        .then(() => {
          if (area.isConnected) area.after(code)
        })
        .catch(() => {
          if (area.isConnected) feedback.textContent = 'QR unavailable. Copy the invitation link instead.'
        })
    }
    area.readOnly = true
    area.spellcheck = false
    area.setAttribute('aria-label', title)
    page(
      title,
      el('p', hint),
      area,
      action(
        'Copy to clipboard',
        async () => {
          area.select()
          try {
            await navigator.clipboard.writeText(value)
          } catch {
            throw new Error('Press Ctrl+C to copy the selected text.')
          }
          feedback.textContent = 'Copied'
        },
        'share-primary',
      ),
      back(),
    )
  }

  function joinPage() {
    const link = field('Invitation link', 'url', 'Paste your link here')
    const picker = el('input')
    picker.type = 'file'
    picker.accept = 'image/png,image/jpeg,image/webp'
    picker.hidden = true
    const scan = async (file: File) => {
      if (file.size > 12 * 1024 * 1024) throw Error('Choose a QR image smaller than 12 MB.')
      const bitmap = await createImageBitmap(file)
      try {
        const canvas = el('canvas')
        const scale = Math.min(1, 1500 / Math.max(bitmap.width, bitmap.height))
        canvas.width = Math.max(1, Math.round(bitmap.width * scale))
        canvas.height = Math.max(1, Math.round(bitmap.height * scale))
        const ctx = canvas.getContext('2d')!
        ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
        const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height)
        const read = (await import('jsqr')).default
        const result = read(pixels.data, pixels.width, pixels.height)
        if (!result || !new URLSearchParams(server(result.data, true).hash.slice(1)).has('invite'))
          throw Error('No invitation found in this image.')
        link.input.value = result.data
        feedback.textContent = 'Review the scanned address before continuing.'
      } finally {
        bitmap.close()
      }
    }
    picker.onchange = () => {
      const file = picker.files?.[0]
      if (file) void scan(file).catch((e) => (feedback.textContent = message(e)))
      picker.value = ''
    }
    link.input.onpaste = (e) => {
      const file = e.clipboardData?.files[0]
      if (file) {
        e.preventDefault()
        void scan(file).catch((e) => (feedback.textContent = message(e)))
      }
    }
    page(
      'Join shared notes',
      link.node,
      picker,
      action('Scan QR image', () => picker.click()),
      action(
        'Review invitation',
        async () => {
          const url = server(link.input.value, true)
          const code = must(new URLSearchParams(url.hash.slice(1)).get('invite') ?? '', 'a valid invite link')
          type Preview = {
            inviter: string
            paths: string[]
            role: Role
            expires: number
          }
          const p = await request<Preview>(url.origin, 'preview', { code })
          const identity = field('Your display name')
          page(
            'Invitation from ' + p.inviter,
            el('p', url.origin),
            el('strong', (p.role === 'edit' ? 'Can edit' : 'Read only') + ' · ' + p.paths.length + ' notes'),
            list(p.paths),
            el('p', 'Expires ' + new Date(p.expires).toLocaleString()),
            identity.node,
            el('p', 'Shared notes are cached on this device. Your current vault stays separate.'),
            action(
              'Join shared notes',
              async () => {
                const name = must(identity.input.value, 'your display name')
                await api.flush()
                const { token } = await request<{ token: string }>(url.origin, 'join', { code, name })
                // A consumed invitation cannot be used twice. Keep the issued identity
                // in this dialog so a failed first snapshot can be retried.
                const finish = async () => {
                  await connect(api, url.origin, token, false)
                  modal.close()
                }
                page(
                  'Finishing setup',
                  el(
                    'p',
                    'Your invitation was accepted. Keep this window open until the first sync finishes.',
                  ),
                  action('Retry first sync', finish, 'share-primary'),
                )
                await finish()
              },
              'share-primary',
            ),
            back(),
          )
        },
        'share-primary',
      ),
      action('Connect as owner', ownerPage),
    )
  }

  function ownerPage() {
    const origin = field('Server address', 'url', 'https://notes.example.org')
    const token = field('Owner key', 'password')
    page(
      'Connect as owner',
      el('p', 'Start your private sharing server first. Import only the Markdown files you want to share.'),
      origin.node,
      token.node,
      el('p', 'Use the key from owner.key only on your own server. Your personal vault stays separate.'),
      action(
        'Open shared workspace',
        async () => {
          await api.flush()
          await connect(
            api,
            server(origin.input.value).origin,
            must(token.input.value, 'the owner key'),
            true,
          )
          modal.close()
        },
        'share-primary',
      ),
      back(),
    )
  }

  function grantPage(s: Session, agent: boolean) {
    const scope = el('div')
    scope.className = 'share-list'
    const checks = s.snapshot.notes.map((n) => {
      const line = el('label', n.path)
      const box = el('input')
      box.type = 'checkbox'
      line.prepend(box)
      scope.append(line)
      return { path: n.path, rev: n.rev, box }
    })
    const role = el('select')
    role.setAttribute('aria-label', 'Permission')
    role.add(new Option('Read only', 'read'))
    if (s.snapshot.role === 'edit' && (!agent || s.snapshot.allowAgentEdits))
      role.add(new Option('Can edit', 'edit'))
    const agentName = field('Agent name')
    const ttl = el('select')
    ttl.setAttribute('aria-label', 'Invitation lifetime')
    for (const [name, seconds] of [
      ['One hour', '3600'],
      ['One day', '86400'],
      ['One week', '604800'],
    ]) {
      ttl.add(new Option(name, seconds))
    }
    const all = action(
      'Select all',
      () => {
        const on = checks.some((c) => !c.box.checked)
        checks.forEach((c) => {
          c.box.checked = on
        })
        all.textContent = on ? 'Clear selection' : 'Select all'
      },
      'share-muted',
    )
    page(
      agent ? 'Connect AI agent' : 'Invite a friend',
      agent ? agentName.node : el('p', 'This link can be used once.'),
      el('strong', 'Notes to share'),
      all,
      scope,
      role,
      ...(agent ? [] : [ttl]),
      action(
        agent ? 'Create agent configuration' : 'Create invitation',
        async () => {
          const selected = checks.filter((c) => c.box.checked)
          const paths = selected.map((c) => c.path)
          if (!paths.length) throw new Error('Select at least one note.')
          const access = {
            role: role.value,
            paths,
            revisions: Object.fromEntries(selected.map((c) => [c.path, c.rev])),
          }
          if (!agent) {
            const { link } = await call<{ link: string }>(s, 'invite', {
              ...access,
              ttl: Number(ttl.value),
            })
            receipt('Invitation link', 'Send this private link only to the intended recipient.', link)
          } else {
            const { token } = await call<{ token: string }>(s, 'grant', {
              ...access,
              name: must(agentName.input.value, 'an agent name'),
            })
            const config = {
              mcpServers: {
                stratanote: {
                  command: 'node',
                  args: [await resolveResource('sharing/mcp.mjs')],
                  env: {
                    STRATANOTE_ENDPOINT: s.endpoint,
                    STRATANOTE_AGENT_TOKEN: token,
                  },
                },
              },
            }
            receipt(
              'Private MCP configuration',
              'Requires Node 24. Add this entry to your MCP client settings. Keep the token private. You can revoke access under Manage access.',
              JSON.stringify(config, null, 2),
            )
          }
        },
        'share-primary',
      ),
      back(),
    )
  }

  async function membersPage(s: Session) {
    type Member = {
      id: string
      name: string
      kind: string
      role: Role
      paths: string[]
      expires?: number
    }
    const { members } = await call<{ members: Member[] }>(s, 'members')
    page('Manage access', back())
    if (!members.length) main.append(el('p', 'No active grants or invitations.'))
    for (const m of members) {
      const entry = el('details')
      entry.append(
        el('summary', m.name + ' · ' + m.kind + ' ' + m.id.slice(0, 6) + ' · ' + m.role),
        list(m.paths),
      )
      if (m.expires) entry.append(el('p', 'Expires ' + new Date(m.expires).toLocaleString()))
      entry.append(
        action(
          'Revoke access',
          () => {
            page(
              'Revoke access?',
              el('p', m.name + ' will lose access, including dependent agent grants.'),
              action(
                'Revoke',
                async () => {
                  await call(s, 'revoke', { id: m.id })
                  await membersPage(s)
                },
                'share-danger',
              ),
              back(),
            )
          },
          'share-danger',
        ),
      )
      main.append(entry)
    }
  }

  async function history(s: Session, path: string) {
    const { versions } = await call<{ versions: Note[] }>(s, 'history', {
      path,
    })
    const latest = versions.at(-1)
    page(path, back())
    for (const version of versions.reverse()) {
      const entry = el('details')
      entry.append(el('summary', details(version)), el('pre', version.text))
      if (s.snapshot.role === 'edit' && latest && latest.rev !== version.rev) {
        entry.append(
          action('Restore this revision', async () => {
            await api.flush()
            if (s.drafts.has(path)) throw new Error('Sync or resolve your local changes first.')
            await call(s, 'undo', {
              path,
              rev: latest.rev,
              targetRev: version.rev,
            })
            schedule(s, 0)
            await history(s, path)
          }),
        )
      }
      main.append(entry)
    }
  }

  function review(s: Session, n: Note) {
    const draft = s.drafts.get(n.path)!
    const merge = el('textarea')
    merge.value = draft.text
    merge.setAttribute('aria-label', 'Your merged version')
    const apply = async (discard: boolean) => {
      await api.flush()
      if (
        s !== active ||
        draft !== s.drafts.get(n.path) ||
        n.rev !== s.snapshot.notes.find((r) => r.path === n.path)?.rev
      ) {
        throw new Error('This note changed again. Go back and review the latest revision.')
      }
      if (discard) drop(s, n.path)
      else {
        const next = { rev: n.rev, text: merge.value, base: n.text }
        localStorage.setItem(draftKey(s, n.path), JSON.stringify(next))
        s.drafts.set(n.path, next)
      }
      await s.api.refresh(notes(s))
      schedule(s, 0)
      home()
    }
    page(
      'Resolve ' + n.path,
      el('p', details(n)),
      el('pre', n.text),
      el('strong', 'Your draft · edit to merge both versions'),
      merge,
      action('Save merged version', () => apply(false), 'share-primary'),
      action('Discard draft and use server version', () => apply(true), 'share-danger'),
      back(),
    )
  }

  async function trash(s: Session) {
    const { notes } = await call<{
      notes: (Omit<Note, 'text'> & { text: string | null })[]
    }>(s, 'vault')
    const deleted = notes.filter((n) => n.text === null)
    page('Deleted notes', back())
    if (!deleted.length) main.append(el('p', 'No deleted notes.'))
    for (const n of deleted) {
      main.append(
        action(n.path, async () => {
          const { versions } = await call<{ versions: Note[] }>(s, 'history', {
            path: n.path,
          })
          const previous = versions.at(-1)
          if (!previous) throw Error('No earlier version available.')
          page(
            n.path,
            el(
              'p',
              'Restoring creates a new private revision. Old invitations and permissions stay removed.',
            ),
            el('pre', previous.text),
            action(
              'Restore note',
              async () => {
                await call(s, 'reconcile', {
                  changes: [{ path: n.path, rev: n.rev, text: previous.text }],
                })
                await sync(s)
                home()
              },
              'share-primary',
            ),
            back(),
          )
        }),
      )
    }
  }

  function recoverDraft(s: Session, path: string) {
    const draft = s.drafts.get(path)
    if (!draft) return home()
    const field = el('textarea')
    field.value = draft.text
    field.readOnly = true
    field.setAttribute('aria-label', 'Unsynced draft')
    page(
      'Draft of ' + path,
      el('p', 'The shared note was removed. Copy your offline draft before discarding it.'),
      field,
      action(
        'Copy draft',
        async () => {
          field.select()
          try {
            await navigator.clipboard.writeText(draft.text)
          } catch {
            throw new Error('Press Ctrl+C to copy the selected text.')
          }
          feedback.textContent = 'Copied'
        },
        'share-primary',
      ),
      action(
        'Discard offline draft',
        () => {
          if (s.drafts.get(path) !== draft || !s.removed?.includes(path))
            throw Error('The note changed again. Reopen sharing.')
          drop(s, path)
          s.removed = s.removed.filter((p) => p !== path)
          persist(s)
          schedule(s, 0)
          home()
        },
        'share-danger',
      ),
      back(),
    )
  }

  function add(s: Session) {
    const name = field('Shared note path', 'text', 'Projects/Meeting notes.md')
    const area = el('textarea')
    area.setAttribute('aria-label', 'Markdown')
    area.placeholder = 'Write Markdown here'
    page(
      'New shared note',
      name.node,
      area,
      action(
        'Create on server',
        async () => {
          const raw = must(name.input.value, 'a note path')
          const path = /\.md$/i.test(raw) ? raw : raw + '.md'
          await call(s, 'add', { path, text: area.value })
          await sync(s)
          home()
        },
        'share-primary',
      ),
      back(),
    )
  }

  function home() {
    const s = active
    const raw = !s && localStorage.getItem(key)
    if (raw) {
      const cache: Cache = JSON.parse(raw)
      const pending = pendingPaths(cache).length > 0
      const options = pending
        ? [el('p', 'Pending edits are saved on this device. Resume to synchronize.')]
        : [
            action(
              'Disconnect',
              () => {
                page(
                  'Disconnect from shared notes?',
                  el('p', 'Friends will need a new invitation. Agent grants remain active.'),
                  action(
                    'Remove from this device',
                    () => {
                      clearCache(cache)
                      home()
                    },
                    'share-danger',
                  ),
                  back(),
                )
              },
              'share-muted',
            ),
          ]
      page(
        'Shared notes',
        el('p', cache.endpoint + ' · ' + cache.snapshot.name),
        action(
          'Resume shared notes',
          async () => {
            if (await start(api, true)) modal.close()
            else {
              home()
              feedback.textContent = 'Shared access revoked.'
            }
          },
          'share-primary',
        ),
        ...options,
      )
      return
    }
    if (!s) return joinPage()
    const state = el('p', s.status)
    state.className = 'share-status'
    const actions = []
    if (s.snapshot.kind === 'owner')
      actions.push(
        action('Invite a friend', () => grantPage(s, false), 'share-primary'),
        action('New shared note', () => add(s)),
        ...(s.snapshot.cursor ? [action('Deleted notes', () => trash(s))] : []),
      )
    page(
      'Shared notes',
      el('p', s.endpoint + ' · ' + s.snapshot.name + ' · ' + s.snapshot.role),
      state,
      ...(s.removed ?? []).map((path) =>
        action('Recover draft of ' + path, () => recoverDraft(s, path), 'share-danger'),
      ),
      ...s.snapshot.notes
        .filter((n) => conflict(s, n))
        .map((n) => action('Resolve ' + n.path, () => review(s, n), 'share-danger')),
      ...actions,
      action('Connect AI agent', () => grantPage(s, true)),
      action('Manage access', () => membersPage(s)),
      action('Revision history', () => {
        page(
          'Revision history',
          back(),
          ...s.snapshot.notes.map((n) => action(n.path + ' · ' + details(n), () => history(s, n.path))),
        )
      }),
      action('Sync now', () => sync(s)),
      action('Pause sync and return to local vault', pause),
      action(
        'Disconnect',
        () => {
          page(
            'Disconnect from shared notes?',
            el(
              'p',
              'The local cache and sign-in key will be removed. Friends need a new invitation to return. Agent access continues until revoked.',
            ),
            action('Remove from this device', () => disconnect(s), 'share-danger'),
            back(),
          )
        },
        'share-muted',
      ),
    )
  }

  modal.showModal()
  home()
}
