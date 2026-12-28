import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { changed, plan, start, stop } from '../src/sync'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const p = 'Daily/Walk.md'
const owner = {
  root: 'synthetic',
  endpoint: 'https://notes.example.org',
  token: 'synthetic-owner',
  id: 'owner-id',
}
const file = (text: string | null, rev = 1, path = p) => ({ path, text, rev })
const snapshot = (...notes: ReturnType<typeof file>[]) => ({ id: owner.id, kind: 'owner' as const, notes })
const key = 'stratanote.sync.v1:' + owner.root
const config = { sealed: 'protected', base: [], paused: false }
const local = new Map<string, string>()
const remote = new Map<string, ReturnType<typeof file>>()
const store = new Map<string, string>()
const api = {
  root: owner.root,
  notes: () => local,
  flush: vi.fn(async () => {}),
  apply: vi.fn(async (delta: Map<string, string | null>, expected: Map<string, string | null>) => {
    for (const [path, value] of expected)
      if ((local.get(path) ?? null) !== value) throw Error('Local conflict')
    for (const [path, text] of delta) {
      if (text === null) local.delete(path)
      else local.set(path, text)
    }
  }),
  status: vi.fn(),
}
const fetchVault = vi.fn(async () => snapshot(...remote.values()))
const post = vi.fn(async (changes: ReturnType<typeof file>[]) => {
  for (const item of changes) if ((remote.get(item.path)?.rev ?? 0) !== item.rev) throw { status: 409 }
  for (const item of changes) remote.set(item.path, { ...item, rev: item.rev + 1 })
  return snapshot(...remote.values())
})
beforeEach(() => {
  vi.clearAllMocks()
  store.clear()
  local.clear()
  remote.clear()
  vi.stubGlobal('window', globalThis)
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
    removeItem: (k: string) => store.delete(k),
  })
  vi.mocked(invoke).mockImplementation(async (op, params: any) => {
    if (op === 'unprotect') {
      expect(params.text).toBe(config.sealed)
      return JSON.stringify(owner)
    }
    expect(op).toBe('request')
    expect(params.endpoint).toBe(owner.endpoint)
    expect(params.token).toBe(owner.token)
    if (params.action === 'vault') return fetchVault()
    if (params.action === 'reconcile') {
      expect(params.body.ownerId).toBe(owner.id)
      return post(params.body.changes)
    }
    throw Error('Unexpected command')
  })
})
afterEach(() => {
  stop()
  vi.unstubAllGlobals()
})
const sync = async () => {
  api.status.mockClear()
  await start(api)
  await vi.waitFor(() => expect(api.status.mock.calls.length).toBeGreaterThan(1), { interval: 5 })
}
it('never contacts a server unless the selected folder is connected and active', async () => {
  changed()
  await start(api)
  store.set(key, JSON.stringify({ ...config, paused: true }))
  await start(api)
  changed()
  await new Promise((r) => setTimeout(r, 20))
  expect(fetchVault).not.toHaveBeenCalled()
  expect(post).not.toHaveBeenCalled()
})
it('previews both directions, then reconnects with account binding and without caching plaintext notes', async () => {
  store.set(key, JSON.stringify(config))
  local.set(p, 'local private note')
  remote.set('Other.md', file('remote body', 1, 'Other.md'))
  const preview = await plan(local, snapshot(...remote.values()), new Map())
  expect(preview.push).toEqual([file('local private note', 0)])
  expect(preview.pull).toEqual(new Map([['Other.md', 'remote body']]))
  expect(post).not.toHaveBeenCalled()
  await sync()
  expect(local.get('Other.md')).toBe('remote body')
  expect(remote.get(p)?.text).toBe('local private note')
  const cache = store.get(key)!
  for (const text of ['remote body', 'local private note', owner.token]) expect(cache).not.toContain(text)
  stop()
  local.set(p, 'local edit')
  remote.set('Other.md', file('remote edit', 2, 'Other.md'))
  await sync()
  expect(remote.get(p)?.text).toBe('local edit')
  expect(local.get('Other.md')).toBe('remote edit')
  expect(api.status).toHaveBeenLastCalledWith('Vault synchronized')
})
it('retains offline changes and detects concurrent edits after restart', async () => {
  store.set(key, JSON.stringify(config))
  local.set(p, 'base')
  remote.set(p, file('base'))
  await sync()
  local.set(p, 'local edit')
  fetchVault.mockRejectedValueOnce({ error: 'Server unreachable' })
  await sync()
  expect(api.status).toHaveBeenLastCalledWith('Offline · vault sync will retry')
  remote.set(p, file('their edit', 2))
  await sync()
  expect(api.status).toHaveBeenLastCalledWith('Vault sync · review 1 changes')
  expect(local.get(p)).toBe('local edit')
  expect(remote.get(p)?.text).toBe('their edit')
  expect(post).not.toHaveBeenCalled()
  expect(api.apply).not.toHaveBeenCalled()
})
it('preserves both copies on conflict resolution, rejects stale decisions', async () => {
  local.set(p, 'my text')
  const state = snapshot(file('their text', 7))
  const preview = await plan(local, state, new Map())
  const item = preview.review[0]
  expect(item.path).toBe(p)
  const mine = await plan(local, state, new Map(), { item, useLocal: true })
  expect(mine.push).toEqual([file('my text', 7)])
  const theirs = await plan(local, state, new Map(), { item, useLocal: false })
  expect(theirs.pull.get(p)).toBe('their text')
  expect([...theirs.pull.values()]).toContain('my text')
  expect(theirs.expected.get(p)).toBe('my text')
  expect([...theirs.expected.values()]).toContain(null)
  await expect(plan(local, snapshot(file('newer', 8)), new Map(), { item, useLocal: true })).rejects.toThrow()
  local.set(p, 'newer local text')
  await expect(plan(local, state, new Map(), { item, useLocal: false })).rejects.toThrow()
})
it('reviews deletions on either side before changing files or revoking grants', async () => {
  local.set(p, '')
  const server = snapshot(file(''))
  const { next } = await plan(local, server, new Map())
  local.clear()
  const deleted = await plan(local, server, next)
  expect(deleted.push).toEqual([])
  expect(deleted.pull.size).toBe(0)
  expect(deleted.review).toHaveLength(1)
  expect((await plan(local, server, next, { item: deleted.review[0], useLocal: true })).push).toEqual([
    file(null),
  ])
  local.set(p, '')
  const tombstone = snapshot(file(null, 2))
  const removed = await plan(local, tombstone, next)
  expect(removed.pull.size).toBe(0)
  expect(removed.push).toEqual([])
  expect(removed.review).toHaveLength(1)
  const confirmed = await plan(local, tombstone, next, { item: removed.review[0], useLocal: false })
  expect(confirmed.pull).toEqual(new Map([[p, null]]))
  expect(confirmed.expected).toEqual(new Map([[p, '']]))
})
it('refuses missing, rolled back or ambiguous server data and changed identities', async () => {
  local.set(p, 'base')
  const { next } = await plan(local, snapshot(file('base', 3)), new Map())
  await expect(plan(local, snapshot(), next)).rejects.toThrow('history')
  await expect(plan(local, snapshot(file('base', 2)), next)).rejects.toThrow('history')
  await expect(plan(local, snapshot(file('other', 3)), next)).rejects.toThrow('history')
  await expect(plan(local, snapshot(file('base', 3, p.toLowerCase())), next)).rejects.toThrow('Case')
  await expect(plan(local, snapshot(file('x', 1, '../escape.md')), new Map())).rejects.toThrow('Invalid')
  store.set(key, JSON.stringify(config))
  fetchVault.mockResolvedValueOnce({ ...snapshot(), id: 'another-owner' })
  await sync()
  expect(post).not.toHaveBeenCalled()
  expect(api.apply).not.toHaveBeenCalled()
  expect(api.status).toHaveBeenLastCalledWith(expect.stringContaining('owner has changed'))
})
it('stops in-flight work before it can apply changes to a different folder', async () => {
  store.set(key, JSON.stringify(config))
  let release!: (s: ReturnType<typeof snapshot>) => void
  fetchVault.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        release = resolve
      }),
  )
  local.set('Private.md', 'keep local')
  await start(api)
  await vi.waitFor(() => expect(fetchVault).toHaveBeenCalledOnce(), { interval: 5 })
  stop()
  release(snapshot(file('remote')))
  await new Promise((r) => setTimeout(r, 10))
  expect(api.apply).not.toHaveBeenCalled()
  expect(post).not.toHaveBeenCalled()
  expect(local.size).toBe(1)
})
it('does not retry a stale remote revision as a blind write', async () => {
  store.set(key, JSON.stringify(config))
  local.set(p, 'local')
  post.mockImplementationOnce(async () => {
    remote.set(p, file('competing'))
    throw { status: 409 }
  })
  await sync()
  expect(api.status).toHaveBeenLastCalledWith(expect.stringContaining('Revision changed'))
  await sync()
  expect(post).toHaveBeenCalledOnce()
  expect(api.status).toHaveBeenLastCalledWith('Vault sync · review 1 changes')
})
it('keeps local changes that arrive after a pull was planned', async () => {
  store.set(key, JSON.stringify(config))
  remote.set(p, file('incoming'))
  api.apply.mockImplementationOnce(async (_delta, expected) => {
    expect(expected.get(p)).toBeNull()
    local.set(p, 'edited during sync')
    throw Error('Local conflict')
  })
  await sync()
  expect(api.status).toHaveBeenLastCalledWith('Local conflict')
  await sync()
  expect(api.status).toHaveBeenLastCalledWith('Vault sync · review 1 changes')
  expect(local.get(p)).toBe('edited during sync')
  expect(remote.get(p)?.text).toBe('incoming')
})

it('requires review before stale text is sent to a path deleted and reused while offline', async () => {
  local.set(p, 'base')
  const { next } = await plan(local, snapshot(file('base', 1)), new Map())
  local.set(p, 'private offline change')
  const reused = { ...file('base', 3), born: 3 }
  const result = await plan(local, snapshot(reused), next)
  expect(result.review).toHaveLength(1)
  expect(result.push).toEqual([])
})
it('syncs two devices through the actual loopback service and protects uninvited notes', async () => {
  const { createService } = await import('../sharing/server.mjs')
  const { mkdtempSync, realpathSync, unlinkSync, rmdirSync, lstatSync, readdirSync } = await import('node:fs')
  const { tmpdir } = await import('node:os')
  const { listenLocal } = await import('./loopback.mjs')
  const { join, dirname } = await import('node:path')
  const temp = realpathSync(tmpdir())
  const dir = mkdtempSync(join(temp, 'stratanote-two-vaults-'))
  const { ownerToken, server } = createService({ dir })
  const controller = new AbortController()
  vi.resetModules()
  const other = await import('../src/sync')
  const a = new Map([
      [p, 'first draft'],
      ['Personal.md', 'local only for owner'],
    ]),
    b = new Map<string, string>()
  function device(root: string, notes: Map<string, string>) {
    store.set('stratanote.sync.v1:' + root, JSON.stringify({ ...config, sealed: root }))
    return {
      root,
      flush: async () => {},
      notes: () => notes,
      status: vi.fn(),
      apply: async (delta: Map<string, string | null>, expected: Map<string, string | null>) => {
        for (const [path, value] of expected)
          if ((notes.get(path) ?? null) !== value) throw Error('Local conflict')
        for (const [path, text] of delta)
          if (text === null) notes.delete(path)
          else notes.set(path, text)
      },
    }
  }
  try {
    await listenLocal(server)
    const origin = 'http://127.0.0.1:' + server.address().port
    async function rpc(action: string, body = {}, token = ownerToken) {
      const result = await fetch(origin + '/api/' + action, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token },
        body: JSON.stringify(body),
        signal: controller.signal,
        redirect: 'error',
      })
      const data = await result.json()
      if (!result.ok) throw { ...data, status: result.status }
      return data
    }
    const { id } = await rpc('vault')
    vi.mocked(invoke).mockImplementation(async (op, args: any) => {
      if (op === 'unprotect')
        return JSON.stringify({ endpoint: origin, token: ownerToken, root: args.text, id })
      if (op !== 'request' || args.endpoint !== origin) throw Error('Only the isolated server is allowed')
      return rpc(args.action, args.body, args.token)
    })
    const first = device('first', a),
      second = device('second', b)
    await start(first)
    await vi.waitFor(() => expect(first.status).toHaveBeenLastCalledWith('Vault synchronized'), {
      interval: 10,
    })
    await other.start(second)
    await vi.waitFor(() => expect(b).toEqual(a), { interval: 10 })
    const { link } = await rpc('invite', { paths: [p], role: 'edit' })
    const code = new URLSearchParams(new URL(link).hash.slice(1)).get('invite')
    const { token } = await rpc('join', { code, name: 'Editor' })
    const invited = await rpc('snapshot', {}, token)
    expect(invited.notes.map((note: { path: string }) => note.path)).toEqual([p])
    await rpc('write', { path: p, text: 'friend edit', rev: 1 }, token)
    await vi.waitFor(
      () => {
        expect(a.get(p)).toBe('friend edit')
        expect(b.get(p)).toBe('friend edit')
      },
      { timeout: 2400, interval: 25 },
    )
    other.stop()
    b.set(p, 'unsent offline draft')
    a.set(p, 'owner edit')
    a.set('Owner.md', 'not invited')
    changed()
    await vi.waitFor(
      async () => {
        const guest = await rpc('snapshot', {}, token)
        expect(guest.notes.map((note: { text: string }) => note.text)).toEqual(['owner edit'])
      },
      { timeout: 2300, interval: 25 },
    )
    await other.start(second)
    await vi.waitFor(() => expect(second.status).toHaveBeenLastCalledWith('Vault sync · review 1 changes'), {
      interval: 10,
    })
    expect(b.get(p)).toBe('unsent offline draft')
    expect(b.get('Owner.md')).toBe('not invited')
    expect(a.get(p)).toBe('owner edit')
  } finally {
    stop()
    other.stop()
    controller.abort()
    server.closeAllConnections()
    await new Promise<void>((resolve) => server.close(() => resolve()))
    expect(dirname(dir)).toBe(temp)
    for (let current = dir; dirname(current) !== current; current = dirname(current))
      expect(lstatSync(current).isSymbolicLink()).toBe(false)
    for (const name of readdirSync(dir)) {
      expect(['owner.key', 'state.json']).toContain(name)
      const path = join(dir, name)
      expect(lstatSync(path).isFile()).toBe(true)
      unlinkSync(path)
    }
    rmdirSync(dir)
  }
}, 9000)

it('rearms idle notifications without downloading unchanged snapshots, and wakes on a local event', async () => {
  vi.useFakeTimers()
  try {
    let waits = 0,
      downloads = 0
    store.set(key, JSON.stringify(config))
    vi.mocked(invoke).mockImplementation(async (op, args: any) => {
      if (op === 'unprotect') return JSON.stringify(owner)
      if (args.action === 'vault') {
        downloads++
        return { ...snapshot(), cursor: 'same' }
      }
      if (args.action === 'wait') {
        waits++
        return new Promise((resolve) => setTimeout(() => resolve({ changed: false }), 8000))
      }
      throw Error('Unexpected request')
    })
    await start(api)
    await vi.advanceTimersByTimeAsync(9000)
    expect(waits).toBe(2)
    expect(downloads).toBe(1)
    changed()
    await vi.advanceTimersByTimeAsync(700)
    expect(downloads).toBe(2)
    stop()
    await vi.advanceTimersByTimeAsync(20000)
    expect(waits).toBe(2)
  } finally {
    vi.useRealTimers()
  }
})
