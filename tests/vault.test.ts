import { Workspace, type Change } from '../src/vault'
import { it, expect, beforeEach, vi } from 'vitest'
let files: Map<string, string>
let vault: Workspace
async function commit(changes: Change[]) {
  for (const c of changes) if ((files.get(c.path) ?? null) !== c.before) throw Error('Conflict')
  for (const c of changes)
    if (c.after === null) files.delete(c.path)
    else files.set(c.path, c.after)
}
function reopen() {
  vault = new Workspace('isolated', commit)
  vault.reconcile(files)
  vault.recover()
}
beforeEach(() => {
  const store: Record<string, string> = {}
  vi.stubGlobal(
    'localStorage',
    Object.assign(store, {
      setItem: (k: string, v: string) => (store[k] = v),
      getItem: (k: string) => store[k],
      removeItem: (k: string) => delete store[k],
    }),
  )
  files = new Map([
    ['A.md', 'First'],
    ['B.md', '[[A]]'],
  ])
  reopen()
})
it('journals rapid edits and restores after process loss before debounce', async () => {
  for (let i = 0; i < 500; i++) vault.edit('A.md', 'Draft ' + i)
  reopen()
  expect(vault.index.notes.get('A.md')).toBe('Draft 499')
  await vault.flush()
  reopen()
  expect(files.get('A.md')).toBe('Draft 499')
  expect(vault.dirty.size).toBe(0)
})
it('serializes overlapping flushes while edits continue', async () => {
  const calls: Change[][] = []
  const s = new Workspace('race', async (changes) => {
    calls.push(changes)
    await commit(changes)
  })
  s.reconcile(files)
  s.edit('A.md', 'new')
  const first = s.flush()
  s.edit('A.md', 'latest')
  await Promise.all([first, s.flush()])
  expect(files.get('A.md')).toBe('latest')
  expect(calls[1][0].before).toBe('new')
})
it('preserves an external edit and lets user recover a separate copy', async () => {
  vault.edit('A.md', 'draft')
  files.set('A.md', 'outside')
  reopen()
  await expect(vault.flush()).rejects.toThrow('Conflict')
  const path = await vault.copyDrafts()
  reopen()
  expect(files.get(path!)).toBe('draft')
  expect(files.get('A.md')).toBe('outside')
  expect(vault.dirty.size).toBe(0)
})
it('rebuilds backlinks after moving, deleting and reopening', async () => {
  await vault.change(vault.index.rename('A.md', 'Folder/New.md'))
  reopen()
  expect(vault.index.backlinks('Folder/New.md')).toEqual(['B.md'])
  await vault.change(new Map([['Folder/New.md', null]]))
  reopen()
  expect(vault.index.edges()[0][1].startsWith('?')).toBe(true)
})
it('never includes personal notes in a shared workspace', () => {
  const shared = new Workspace('separate', commit, true)
  shared.reconcile(new Map([['B.md', '[[A]]']]))
  expect(shared.index.resolve('B.md', 'A')).toEqual([])
  expect(shared.index.search('First')).toEqual([])
})
