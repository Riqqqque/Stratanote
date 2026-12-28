import { invoke } from '@tauri-apps/api/core'
import './sync.css'

type Text = string | null
type Api = {
  root: string
  notes(): Map<string, string>
  flush(): Promise<void>
  apply(delta: Map<string, Text>, expected: Map<string, Text>): Promise<void>
  status(message: string): void
}
type Credentials = { endpoint: string; token: string }
type Binding = Credentials & { root: string; id: string }
type Note = { path: string; text: Text; rev: number; born?: number }
type Snapshot = { id: string; kind: 'owner'; notes: Note[]; cursor?: string }
type Base = Map<string, { rev: number; hash: Text }>
type Review = { path: string; local: Text; remote: Note }
type Resolution = { item: Review; useLocal: boolean }
type Settings = { sealed: string; base: [string, { rev: number; hash: Text }][]; paused: boolean }
type Session = {
  api: Api
  binding: Binding
  config: Settings
  base: Base
  review: Review[]
  status: string
  busy: boolean
  waiting: boolean
  timer?: number
  pending: boolean
  refresh?: () => void
}

const key = (root: string) => 'stratanote.sync.v1:' + root
const encoder = new TextEncoder()
let session: Session | undefined
let dialog: HTMLDialogElement | undefined
let generation = 0

function endpoint(address: string) {
  const url = new URL(address.trim())
  const local = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname)
  if (url.href !== url.origin + '/' || !(url.protocol === 'https:' || (url.protocol === 'http:' && local)))
    throw Error('Enter an HTTPS origin, or a loopback address for local testing.')
  return url.origin
}
async function hash(text: Text) {
  if (text === null) return null
  const digest = await crypto.subtle.digest('SHA-256', encoder.encode(text))
  return Array.from(new Uint8Array(digest), (x) => x.toString(16).padStart(2, '0')).join('')
}
function request<T>({ endpoint, token }: Credentials, action: string, body: object = {}) {
  return invoke<T>('request', { endpoint, token, action, body })
}

function checked(snapshot: Snapshot, id?: string) {
  if (snapshot.kind !== 'owner' || !snapshot.id || (id !== undefined && snapshot.id !== id))
    throw Error('This server or owner has changed. Disconnect and review the vault again.')
  const paths = new Set<string>()
  for (const { path, text, rev } of snapshot.notes) {
    if (
      typeof path !== 'string' ||
      !path.toLowerCase().endsWith('.md') ||
      paths.has(path.toLowerCase()) ||
      path
        .split('/')
        .some((part) => !part || part.startsWith('.') || /[<>:"\\|?*\p{Cc}]|[. ]$/u.test(part)) ||
      (text !== null && typeof text !== 'string') ||
      !Number.isSafeInteger(rev) ||
      rev < 1
    )
      throw Error('Invalid or duplicate note from sync server.')
    paths.add(path.toLowerCase())
  }
  return snapshot
}

// Only a fingerprint and revision of the last common version persist locally.
// Missing files are never interpreted as permission to delete the other copy.
export async function plan(
  local: Map<string, string>,
  snapshot: Snapshot,
  base: Base,
  decision?: Resolution,
) {
  const remote = new Map(checked(snapshot).notes.map((n) => [n.path, n]))
  const names = new Map(snapshot.notes.map((n) => [n.path.toLowerCase(), n.path]))
  for (const path of local.keys()) {
    const other = names.get(path.toLowerCase())
    if (other && other !== path)
      throw Error('Case conflict. Match the capitalization of ' + other + ' before syncing.')
  }
  for (const [path, last] of base) {
    if ((remote.get(path)?.rev ?? 0) < last.rev)
      throw Error('Server history missing or older for ' + path + '. Review the server before reconnecting.')
  }
  const next = new Map(base)
  const push: Note[] = []
  const pull = new Map<string, Text>(),
    expected = new Map<string, Text>()
  const review: Review[] = []
  let decided = false
  for (const path of new Set([...remote.keys(), ...local.keys()])) {
    const here = local.get(path) ?? null
    const there = remote.get(path)
    const last = base.get(path)
    if (!there) {
      push.push({ path, text: here, rev: 0 })
      continue
    }
    if (here === there.text) {
      if (last?.rev !== there.rev) next.set(path, { rev: there.rev, hash: await hash(here) })
      continue
    }
    const accept = async () => {
      pull.set(path, there.text)
      expected.set(path, here)
      next.set(path, { rev: there.rev, hash: await hash(there.text) })
    }
    if (!last && here === null) {
      await accept()
      continue
    }
    if (last && here !== null && there.text !== null && (there.born ?? 1) <= last.rev) {
      const serverHash = await hash(there.text)
      if (there.rev === last.rev && serverHash !== last.hash)
        throw Error('Unexpected change to server history for ' + path)
      if (serverHash === last.hash) {
        push.push({ path, rev: there.rev, text: here })
        continue
      }
      if ((await hash(here)) === last.hash) {
        await accept()
        continue
      }
    }
    const item = { path, local: here, remote: there }
    if (decision?.item.path !== path) {
      review.push(item)
      continue
    }
    const previous = decision.item
    if (previous.local !== here || previous.remote.rev !== there.rev || previous.remote.text !== there.text)
      throw Error('The note changed during review. Refresh and compare again.')
    decided = true
    if (decision.useLocal) push.push({ path, text: here, rev: there.rev })
    else {
      if (here !== null && there.text !== null) {
        const copy = path.slice(0, -3) + ' (local copy ' + Date.now() + ').md'
        if (local.has(copy) || names.has(copy.toLowerCase())) throw Error('Copy path already exists. Retry.')
        pull.set(copy, here)
        expected.set(copy, null)
      }
      await accept()
    }
  }
  if (decision && !decided) throw Error('The conflict changed. Refresh and compare again.')
  return { push, pull, expected, review, next }
}

function assertActive(s: Session) {
  if (session !== s || s.config.paused) throw Error('Vault sync stopped.')
}
function report(s: Session, text: string) {
  if (session !== s) return
  s.api.status(text)
  s.status = text
  s.refresh?.()
}
function schedule(s: Session, ms: number) {
  if (session !== s || s.config.paused) return
  if (s.busy) {
    s.pending = true
    return
  }
  window.clearTimeout(s.timer)
  s.timer = window.setTimeout(() => void run(s), ms)
}
export function changed() {
  if (session && !session.config.paused) {
    if (session.status === 'Vault synchronized') report(session, 'Vault changes pending')
    schedule(session, 650)
  }
}

async function watch(s: Session, cursor?: string) {
  if (s.waiting) return
  if (!cursor) return schedule(s, 3500)
  s.waiting = true
  try {
    while (session === s && !s.config.paused) {
      const result = await request<{ changed: boolean }>(s.binding, 'wait', { cursor, vault: true })
      if (result.changed !== false) {
        schedule(s, 120)
        break
      }
      // An expired long poll is not a change. Bound retries on early proxy responses.
      await new Promise((resolve) => window.setTimeout(resolve, 250))
    }
  } catch {
    schedule(s, 3500)
  } finally {
    s.waiting = false
  }
}
function failure(e: unknown) {
  const error = e as { status?: number; error?: string }
  if (error?.status === 409) return 'Revision changed. Refresh before deciding.'
  if (error?.status === 401 || error?.status === 403) return 'Owner access required. Check the connection.'
  if (error?.error === 'Server unreachable') return 'Offline · vault sync will retry'
  return error?.error || (e instanceof Error ? e.message : String(e))
}
function persist(s: Session, base: Base) {
  const update = { ...s.config, base: [...base] }
  localStorage.setItem(key(s.api.root), JSON.stringify(update))
  s.config = update
  s.base = base
}
function* batches(changes: Note[], ownerId: string) {
  const limit = 16 * 1024 * 1024 - encoder.encode(JSON.stringify({ ownerId, changes: [] })).length
  let packet: Note[] = [],
    size = 0
  for (const n of changes) {
    const bytes = encoder.encode(JSON.stringify(n)).length
    if (bytes > limit) throw Error('Note exceeds the server request size: ' + n.path)
    if (size + bytes > limit) {
      yield packet
      packet = []
      size = 0
    }
    packet.push(n)
    size += bytes + 1
  }
  if (packet.length) yield packet
}
async function run(s: Session, decision?: Resolution) {
  if (session !== s || s.config.paused) return
  if (s.busy) {
    s.pending = true
    return
  }
  window.clearTimeout(s.timer)
  s.busy = true
  try {
    const remote = checked(await request<Snapshot>(s.binding, 'vault'), s.binding.id)
    assertActive(s)
    await s.api.flush()
    assertActive(s)
    const local = new Map(s.api.notes())
    const { push, pull, expected, review, next } = await plan(local, remote, s.base, decision)
    assertActive(s)
    for (const part of batches(push, s.binding.id)) {
      const current = s.api.notes()
      if (part.some((n) => (current.get(n.path) ?? null) !== n.text))
        throw Error('Local changes pending. Retrying.')
      const changes = part.map(({ path, rev, text }) => ({ path, rev, text }))
      const response = checked(
        await request<Snapshot>(s.binding, 'reconcile', { ownerId: s.binding.id, changes }),
        s.binding.id,
      )
      assertActive(s)
      const result = new Map(response.notes.map((n) => [n.path, n]))
      for (const n of part) {
        const saved = result.get(n.path)
        if (!saved || saved.rev !== n.rev + 1 || saved.text !== n.text)
          throw Error('Sync could not confirm ' + n.path)
        next.set(n.path, { rev: saved.rev, hash: await hash(n.text) })
      }
      assertActive(s)
    }
    if (pull.size) await s.api.apply(pull, expected)
    assertActive(s)
    // A retained conflict copy is a new local note, outside this snapshot.
    if ([...pull.keys()].some((path) => !next.has(path))) s.pending = true
    s.review = review
    if (push.length || pull.size || [...next].some(([p, n]) => n !== s.base.get(p))) {
      persist(s, next)
    }
    report(
      s,
      review.length
        ? 'Vault sync · review ' + review.length + ' changes'
        : s.pending
          ? 'Vault changes pending'
          : 'Vault synchronized',
    )
    void watch(s, remote.cursor)
  } catch (e) {
    if (session !== s || s.config.paused) return
    const status = (e as { status?: number })?.status
    if (status === 401 || status === 403) {
      s.config.paused = true
      report(s, failure(e))
      return
    }
    report(s, failure(e))
    window.clearTimeout(s.timer)
    s.timer = window.setTimeout(() => void run(s), 10000)
  } finally {
    s.busy = false
    if (s.pending) {
      s.pending = false
      schedule(s, 650)
    }
  }
}

export function stop() {
  generation++
  if (session) window.clearTimeout(session.timer)
  session = undefined
  dialog?.close()
  dialog = undefined
}
function activate(api: Api, binding: Binding, config: Settings) {
  const s: Session = {
    api,
    binding,
    config,
    base: new Map(config.base),
    review: [],
    busy: false,
    pending: false,
    waiting: false,
    status: '',
  }
  session = s
  report(s, config.paused ? 'Vault sync paused' : 'Checking vault…')
  schedule(s, 0)
  return s
}
export async function start(api: Api) {
  stop()
  const ticket = generation
  const raw = localStorage.getItem(key(api.root))
  if (!raw) return
  try {
    const config = JSON.parse(raw) as Settings
    const binding = JSON.parse(await invoke<string>('unprotect', { text: config.sealed })) as Binding
    if (ticket !== generation) return
    if (
      binding.root !== api.root ||
      !binding.id ||
      !binding.token ||
      endpoint(binding.endpoint) !== binding.endpoint
    )
      throw Error('Invalid owner connection.')
    activate(api, binding, config)
  } catch {
    if (ticket === generation) api.status('Vault sync unavailable · reconnect in settings')
  }
}

function el<K extends keyof HTMLElementTagNameMap>(tag: K, text = '') {
  const node = document.createElement(tag)
  node.textContent = text
  return node
}
export async function settings(api: Api) {
  if (dialog?.open || !api.root) return
  if (session && session.api.root !== api.root) stop()
  const d = (dialog = el('dialog'))
  d.className = 'sn-vault-sync'
  d.setAttribute('aria-label', 'Vault sync')
  const title = el('h2', 'Vault sync'),
    body = el('section'),
    error = el('p')
  error.setAttribute('role', 'alert')
  let busy = false
  function action(label: string, fn: () => unknown, primary = false) {
    const button = el('button', label)
    if (primary) button.className = 'primary'
    button.onclick = async () => {
      if (busy || dialog !== d) return
      error.textContent = ''
      busy = true
      d.setAttribute('aria-busy', 'true')
      try {
        await fn()
      } catch (e) {
        error.textContent = failure(e)
      } finally {
        busy = false
        d.removeAttribute('aria-busy')
      }
    }
    return button
  }
  const close = el('button', '×')
  close.setAttribute('aria-label', 'Close')
  close.onclick = () => d.close()
  title.append(close)
  d.append(title, body, error)
  document.body.append(d)
  d.addEventListener(
    'close',
    () => {
      if (dialog === d) {
        dialog = undefined
        if (session) session.refresh = undefined
      }
      d.remove()
    },
    { once: true },
  )
  function page(...items: HTMLElement[]) {
    body.replaceChildren(...items)
    body.scrollTop = 0
  }
  function disconnect() {
    localStorage.removeItem(key(api.root))
    api.status('')
    stop()
  }
  function review(s: Session, item: Review) {
    const choose = async (useLocal: boolean) => {
      if (s.busy) throw Error('A sync is running. Try again shortly.')
      await run(s, { item, useLocal })
      if (session === s) home()
    }
    page(
      el('strong', item.path),
      el('label', 'This device'),
      el('pre', item.local ?? 'Deleted on this device'),
      el('label', 'Server · revision ' + item.remote.rev),
      el('pre', item.remote.text ?? 'Deleted on the server'),
      el('p', 'Server changes create a new revision. Removing a server note also revokes its grants.'),
      action(item.local === null ? 'Remove server note' : 'Use local text on server', () => choose(true)),
      action(
        item.remote.text === null
          ? 'Move local note to Trash'
          : item.local === null
            ? 'Restore from server'
            : 'Use server text and keep a synced local copy',
        () => choose(false),
      ),
      action('Back', home),
    )
  }
  function home() {
    const s = session
    if (!s) {
      if (localStorage.getItem(key(api.root))) {
        page(
          el(
            'p',
            'The saved owner connection could not be opened. Disconnect to set it up again. Local and server notes will remain.',
          ),
          action('Disconnect', disconnect),
        )
        return
      }
      const origin = el('input'),
        token = el('input')
      origin.type = 'url'
      origin.placeholder = 'https://notes.example.org'
      token.type = 'password'
      token.autocomplete = 'off'
      token.placeholder = 'Server owner key'
      const address = el('label', 'Trusted sync server'),
        secret = el('label', 'Owner key')
      address.append(origin)
      secret.append(token)
      page(
        el(
          'p',
          'Connect this folder to your own Stratanote server. The next step checks access and previews changes without uploading files.',
        ),
        address,
        secret,
        action(
          'Review vault',
          async () => {
            const credentials = { endpoint: endpoint(origin.value), token: token.value.trim() }
            if (!credentials.token) throw Error('Enter the server owner key.')
            const snapshot = checked(await request<Snapshot>(credentials, 'vault'))
            if (dialog !== d || !d.open) return
            await api.flush()
            if (dialog !== d || !d.open) return
            const input = new Map(api.notes())
            const preview = await plan(input, snapshot, new Map())
            if (dialog !== d || !d.open) return
            token.value = ''
            const list = el('ul')
            for (const change of preview.push) list.append(el('li', 'Upload · ' + change.path))
            for (const path of preview.pull.keys()) list.append(el('li', 'Download · ' + path))
            for (const item of preview.review) list.append(el('li', 'Review · ' + item.path))
            page(
              el('strong', api.root.split(/[\\/]/).pop() + ' ↔ ' + credentials.endpoint),
              el(
                'p',
                'All current and future Markdown notes in this folder will sync. The server stores plaintext and revision history. Existing friend and agent grants still apply. Newly uploaded notes stay private to the owner until invited.',
              ),
              el(
                'p',
                input.size +
                  ' local notes · ' +
                  preview.push.length +
                  ' uploads · ' +
                  preview.pull.size +
                  ' downloads · ' +
                  preview.review.length +
                  ' conflicts',
              ),
              list,
              action(
                'Enable two-way sync',
                async () => {
                  await api.flush()
                  if (dialog !== d || !d.open) return
                  const current = api.notes()
                  if (current.size !== input.size || [...input].some(([p, t]) => current.get(p) !== t))
                    throw Error('Local notes changed. Go back and review again.')
                  const binding = { ...credentials, root: api.root, id: snapshot.id }
                  const sealed = await invoke<string>('protect', { text: JSON.stringify(binding) })
                  if (dialog !== d || !d.open) return
                  const config = { sealed, base: [], paused: false }
                  localStorage.setItem(key(api.root), JSON.stringify(config))
                  activate(api, binding, config)
                  home()
                },
                true,
              ),
              action('Back', home),
            )
          },
          true,
        ),
      )
      return
    }
    const status = el('p', s.status),
      list = el('div')
    s.refresh = () => {
      status.textContent = s.status
      list.replaceChildren(...s.review.map((item) => action('Review · ' + item.path, () => review(s, item))))
    }
    s.refresh()
    page(
      el('strong', s.binding.endpoint),
      status,
      ...(!s.config.paused ? [list, action('Sync now', () => run(s), true)] : []),
      action(s.config.paused ? 'Resume sync' : 'Pause sync', () => {
        const config = { ...s.config, paused: !s.config.paused }
        localStorage.setItem(key(api.root), JSON.stringify(config))
        window.clearTimeout(s.timer)
        activate(api, s.binding, config)
        home()
      }),
      action('Disconnect…', () => {
        page(
          el(
            'p',
            'Forget this connection and local sync history? Files on both sides will remain and existing grants will continue.',
          ),
          action('Disconnect', disconnect),
          action('Back', home),
        )
      }),
    )
  }
  home()
  d.showModal()
}
