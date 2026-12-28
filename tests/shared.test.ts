import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))

const key = 'stratanote.shared.v1'
const path = 'Team/Guide.md'
const note = {
  path,
  text: 'original',
  rev: 1,
  at: 0,
  author: 'Alex',
  authorId: 'alice',
  kind: 'owner',
}
const snapshot = {
  id: 'bob',
  name: 'Bob',
  kind: 'friend',
  role: 'edit',
  notes: [note],
  allowAgentEdits: true,
}
const cache = {
  endpoint: 'https://notes.example.org',
  sealed: 'protected',
  snapshot,
}
const api = {
  enter: vi.fn(async () => {}),
  refresh: vi.fn(async () => {}),
  status: vi.fn(),
  leave: vi.fn(async () => {}),
  flush: vi.fn(async () => {}),
}
let store: Map<string, string>
let remote = note
let offline = false
let revoked = false
let cursor: string | undefined
let removed = false
let notify: (() => void) | undefined
const write = vi.fn(async ({ rev, text }: { rev: number; text: string }) => {
  expect(rev).toBe(remote.rev)
  remote = { ...remote, text, rev: rev + 1 }
  return { note: remote }
})

beforeEach(() => {
  vi.resetModules()
  vi.clearAllMocks()
  vi.useFakeTimers()
  store = new Map([[key, JSON.stringify(cache)]])
  remote = note
  offline = false
  revoked = false
  cursor = undefined
  removed = false
  notify = undefined
  vi.stubGlobal('window', globalThis)
  vi.stubGlobal('document', { querySelector: () => null })
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
    removeItem: (k: string) => store.delete(k),
  })
  vi.mocked(invoke).mockImplementation(async (op, args: any) => {
    if (op === 'unprotect') return 'unsealed'
    expect(op).toBe('request')
    expect(args.token).toBe('unsealed')
    if (offline) throw { error: 'Server unreachable' }
    if (revoked) throw { error: 'Identity expired or revoked', status: 401 }
    if (args.action === 'snapshot') return { ...snapshot, cursor, notes: removed ? [] : [remote] }
    if (args.action === 'wait')
      return new Promise((resolve) => {
        notify = () => resolve({ changed: true })
      })
    if (args.action === 'write') return write(args.body)
    throw Error(args.action)
  })
})
afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

it('replays offline drafts after restart without persisting the bearer token', async () => {
  offline = true
  const app = await import('../src/shared')
  expect(await app.start(api)).toBe(true)
  await app.save(path, 'original', 'draft')
  await vi.advanceTimersByTimeAsync(400)
  expect(api.status).toHaveBeenLastCalledWith('Offline · saved locally')
  expect([...store.values()].join('')).not.toContain('unsealed')
  vi.clearAllTimers()
  vi.resetModules()
  offline = false
  await (await import('../src/shared')).start(api)
  expect(api.enter).toHaveBeenLastCalledWith(
    expect.any(String),
    expect.any(String),
    new Map([[path, 'draft']]),
    true,
  )
  await vi.advanceTimersByTimeAsync(5)
  expect(remote.text).toBe('draft')
  expect(store.size).toBe(1)
  expect(api.status).toHaveBeenLastCalledWith('Synchronized')
})

it('keeps the draft when a second person edited while offline', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, 'original', 'my draft')
  remote = { ...note, rev: 2, text: 'their edit' }
  await vi.advanceTimersByTimeAsync(3100)
  expect(write).not.toHaveBeenCalled()
  expect(api.refresh).toHaveBeenLastCalledWith(new Map([[path, 'my draft']]))
  expect(api.status).toHaveBeenLastCalledWith('Conflict · open sharing')
  expect(store.size).toBe(2)
})

it('rebases rapid typing only over acknowledged edits from this session', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, 'original', 'first')
  write.mockImplementationOnce(async ({ rev, text }) => {
    await app.save(path, 'first', 'second')
    remote = { ...note, rev: rev + 1, text }
    return { note: remote }
  })
  await vi.advanceTimersByTimeAsync(2300)
  expect(write).toHaveBeenLastCalledWith({ path, rev: 2, text: 'second' })
  expect(remote.text).toBe('second')
  expect(store.size).toBe(1)
})

it('removes views and cache on revocation and rejects unshared writes', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await expect(app.save('Private.md', '', 'bad')).rejects.toThrow('No edit access')
  await app.save(path, 'original', 'draft')
  revoked = true
  await vi.advanceTimersByTimeAsync(500)
  expect(api.leave).toHaveBeenCalledOnce()
  expect(store.size).toBe(0)
  expect(write).not.toHaveBeenCalled()
  await expect(app.save(path, 'draft', 'edit')).rejects.toThrow('No edit access')
})

it('checks revocation before reopening a cached shared workspace online', async () => {
  revoked = true
  expect(await (await import('../src/shared')).start(api)).toBe(false)
  expect(api.enter).not.toHaveBeenCalled()
  expect(store.size).toBe(0)
})

it('parks offline drafts while local notes are open, then resumes explicitly', async () => {
  const app = await import('../src/shared')
  offline = true
  await app.start(api)
  await app.save(path, 'original', 'draft')
  await app.pause()
  expect(api.leave).toHaveBeenCalledOnce()
  await expect(app.save(path, 'draft', 'local vault edit')).rejects.toThrow('No edit access')
  await vi.advanceTimersByTimeAsync(2000)
  expect(write).not.toHaveBeenCalled()
  expect(await app.start(api)).toBe(false)
  expect(api.enter).toHaveBeenCalledOnce()
  offline = false
  expect(await app.start(api, true)).toBe(true)
  expect(api.enter).toHaveBeenLastCalledWith(
    expect.any(String),
    expect.any(String),
    new Map([[path, 'draft']]),
    true,
  )
  await vi.advanceTimersByTimeAsync(1)
  expect(remote.text).toBe('draft')
  expect(store.size).toBe(1)
})

it('keeps the original workspace if the local flush fails on resume', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await app.pause()
  api.flush.mockRejectedValueOnce(Error('Unsaved local edits'))
  await expect(app.start(api, true)).rejects.toThrow('Unsaved local edits')
  expect(api.enter).toHaveBeenCalledOnce()
  expect(await app.start(api)).toBe(false)
})

it('does not retry a stale edit that collided between snapshot and write', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, 'original', 'my draft')
  write.mockImplementationOnce(async () => {
    remote = { ...note, rev: 2, text: 'other writer' }
    throw { status: 409, note: remote }
  })
  await vi.advanceTimersByTimeAsync(2500)
  expect(write).toHaveBeenCalledOnce()
  expect(api.status).toHaveBeenLastCalledWith('Conflict · open sharing')
  expect(api.refresh).toHaveBeenLastCalledWith(new Map([[path, 'my draft']]))
})

it('receives remote changes promptly but still sends local edits while waiting', async () => {
  cursor = 'one'
  const app = await import('../src/shared')
  await app.start(api)
  await vi.advanceTimersByTimeAsync(1)
  expect(notify).toBeDefined()
  remote = { ...note, rev: 2, text: 'updated' }
  cursor = 'two'
  notify!()
  await vi.advanceTimersByTimeAsync(2)
  expect(api.refresh).toHaveBeenCalledWith(new Map([[path, 'updated']]))
  await app.save(path, 'updated', 'local edit')
  await vi.advanceTimersByTimeAsync(275)
  expect(write).toHaveBeenCalledWith({ path, rev: 2, text: 'local edit' })
  await app.pause()
  const previous = vi.mocked(invoke).mock.calls.length
  notify!()
  await vi.advanceTimersByTimeAsync(500)
  expect(invoke).toHaveBeenCalledTimes(previous)
})

it('merges non-overlapping offline line changes across restart without sending the base', async () => {
  const initial = 'first\nsecond\nthird'
  remote = { ...note, text: initial }
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, initial, 'local\nsecond\nthird')
  await app.pause()
  remote = { ...note, rev: 2, text: 'first\nsecond\nremote' }
  await app.start(api, true)
  await vi.advanceTimersByTimeAsync(800)
  expect(write).toHaveBeenCalledTimes(1)
  expect(write).toHaveBeenCalledWith({
    path,
    rev: 2,
    text: 'local\nsecond\nremote',
  })
  expect(remote.rev).toBe(3)
})

it('never auto-merges an offline draft into a restored note with the same path', async () => {
  const initial = 'first\nsecond\nthird'
  remote = { ...note, text: initial }
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, initial, 'local\nsecond\nthird')
  await app.pause()
  removed = true
  await app.start(api, true)
  await vi.advanceTimersByTimeAsync(1)
  expect(api.status).toHaveBeenLastCalledWith('Removed note · recover draft in sharing')
  expect([...store.values()].join('')).toContain('local')
  removed = false
  remote = Object.assign({ ...note, rev: 3, text: 'first\nsecond\nremote' }, { born: 3 })
  await vi.advanceTimersByTimeAsync(2200)
  expect(write).not.toHaveBeenCalled()
  expect(api.status).toHaveBeenLastCalledWith('Conflict · open sharing')
})

it('merges separated replacement ranges in either order and rejects ambiguous concurrent insertions', async () => {
  const { mergeLines } = await import('../src/shared')
  const lines = ['alpha\r\n', 'beta\r\n', 'gamma\r\n', 'delta']
  for (let i = 0; i < lines.length; i++)
    for (let j = 0; j < lines.length; j++) {
      const local = lines.with(i, 'one\r\n').join('')
      const other = lines.with(j, 'two\r\n').join('')
      const expected = i === j ? undefined : lines.with(i, 'one\r\n').with(j, 'two\r\n').join('')
      expect(mergeLines(lines.join(''), local, other)).toBe(expected)
    }
  expect(mergeLines('', 'one', 'two')).toBeUndefined()
  expect(mergeLines('line\n', 'line\na', 'line\nb')).toBeUndefined()
  expect(mergeLines('a\na\nb', 'a\nb', 'other\na\nb')).toBeUndefined()
  expect(mergeLines('a\nb\nc', 'b\nc', 'a\nb\nend')).toBe('b\nend')
})

it('requires review when a restored server reused a revision number for different text', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, 'original', 'draft')
  remote = { ...note, text: 'restored backup' }
  await vi.advanceTimersByTimeAsync(2000)
  expect(write).not.toHaveBeenCalled()
  expect(api.status).toHaveBeenLastCalledWith('Conflict · open sharing')
  expect(api.refresh).toHaveBeenLastCalledWith(new Map([[path, 'draft']]))
})

it('saves the final editor keystroke before a removed path disappears from the snapshot', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  api.flush.mockImplementationOnce(async () => app.save(path, 'original', 'last edit before removal'))
  removed = true
  await vi.advanceTimersByTimeAsync(10)
  expect(api.status).toHaveBeenLastCalledWith('Removed note · recover draft in sharing')
  expect(JSON.parse(store.get(key)!).removed).toEqual([path])
  expect([...store.values()].join('')).toContain('last edit before removal')
  expect(write).not.toHaveBeenCalled()
  await app.pause()
})

it('keeps an acknowledged draft until the refreshed cache is durable across offline restart', async () => {
  const app = await import('../src/shared')
  await app.start(api)
  await app.save(path, 'original', 'saved while connection dropped')
  const storage = localStorage.setItem
  localStorage.setItem = (k, v) => {
    if (k === key) throw Error('Storage quota exceeded')
    storage(k, v)
  }
  await vi.advanceTimersByTimeAsync(500)
  expect(remote.text).toBe('saved while connection dropped')
  localStorage.setItem = storage
  offline = true
  vi.clearAllTimers()
  vi.resetModules()
  expect(await (await import('../src/shared')).start(api)).toBe(true)
  expect(api.enter).toHaveBeenLastCalledWith(
    expect.any(String),
    expect.any(String),
    new Map([[path, 'saved while connection dropped']]),
    true,
  )
})
