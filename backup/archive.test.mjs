import assert from 'node:assert/strict'
import { test } from 'node:test'
import { randomBytes } from 'node:crypto'
import { mkdtemp, readdir, rmdir, symlink, unlink } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { backup, directoryStore, history, isArchiveKey, restore } from './archive.mjs'

const passphrase = randomBytes(32).toString('base64url')
const sample = [
  { path: 'Field/Creek.md', text: '\uFEFFThe creek is frozen.\r\n[[氷]]' },
  { path: '氷.MD', text: '' },
]
function memoryStore() {
  const files = new Map()
  return {
    files,
    async list() {
      return [...files.keys()]
    },
    async get(name) {
      return files.get(name) ?? null
    },
    async put(name, bytes) {
      if (files.has(name)) throw Object.assign(Error('exists'), { code: 'EEXIST' })
      files.set(name, Buffer.from(bytes))
    },
  }
}

test('directory archive restores independent versions after rename, deletion and loss of the latest local file', async (t) => {
  const folder = await mkdtemp(join(tmpdir(), 'stratanote-archive-'))
  t.after(async () => {
    for (const name of await readdir(folder)) {
      assert.ok(isArchiveKey(name))
      await unlink(join(folder, name))
    }
    await rmdir(folder)
  })
  const store = directoryStore(folder)
  const first = await backup(store, passphrase, sample)
  assert.equal(first.written, 2)
  const next = [
    { path: 'Moved.md', text: sample[0].text },
    { path: 'Recent.md', text: 'Rain' },
  ]
  const second = await backup(store, passphrase, next)
  assert.equal(second.written, 1)
  assert.equal(second.reused, 1)
  const empty = await backup(store, passphrase, [])
  assert.equal(empty.count, 0)
  assert.deepEqual(
    (await history(store, passphrase)).map((v) => v.id),
    [empty.id, second.id, first.id],
  )
  for (const [id, notes] of [
    [first.id, sample],
    [second.id, next],
    [empty.id, []],
  ]) {
    assert.deepEqual((await restore(directoryStore(folder), passphrase, id)).notes, notes)
  }
  const names = await store.list()
  assert.equal(names.length, 7)
  for (const name of names) {
    assert.ok(isArchiveKey(name))
    const data = await store.get(name)
    assert.ok(!data.includes('Field/Creek.md') && !data.includes('creek is frozen'))
    await assert.rejects(store.put(name, Buffer.from('overwrite')), { code: 'EEXIST' })
  }
})

test('archive detects missing objects, corrupted data and wrong passphrases', async () => {
  const store = memoryStore()
  const first = await backup(store, passphrase, sample)
  await assert.rejects(backup(store, passphrase + 'wrong', sample), /passphrase/)
  const [a, b] = (await store.list()).filter((n) => n.startsWith('data-'))
  const copy = store.files.get(a)
  store.files.set(a, store.files.get(b))
  await assert.rejects(restore(store, passphrase, first.id), /integrity/)
  store.files.delete(a)
  await assert.rejects(restore(store, passphrase, first.id), /missing/)
  const repair = await backup(store, passphrase, sample)
  assert.equal(repair.written, 1)
  assert.notDeepEqual(store.files.get(a), copy)
  assert.deepEqual((await restore(store, passphrase, first.id)).notes, sample)
  store.files.set('version-' + first.id + '.sn', store.files.get('version-' + repair.id + '.sn'))
  await assert.rejects(restore(store, passphrase, first.id), /integrity/)
  const versions = await history(store, passphrase)
  assert.equal(versions[0].id, repair.id)
  assert.ok(versions[1].damaged)
  assert.deepEqual((await restore(store, passphrase, versions[0].id)).notes, sample)
  store.files.delete('stratanote-1.key')
  await assert.rejects(backup(store, passphrase, sample), /header missing/)
})

test('retry recovers a lost acknowledgement and interrupted uploads never publish a partial manifest', async () => {
  const store = memoryStore()
  let lost = false
  const unstable = {
    ...store,
    async put(name, bytes) {
      await store.put(name, bytes)
      if (!lost) {
        lost = true
        throw Object.assign(Error('transient'), { retryable: true })
      }
      if (name.startsWith('data-')) throw Error('offline')
    },
  }
  await assert.rejects(backup(unstable, passphrase, sample), /offline/)
  assert.equal(lost, true)
  assert.deepEqual(await history(store, passphrase), [])
  const recovered = await backup(store, passphrase, sample)
  assert.equal(recovered.reused, 1)
  assert.deepEqual((await restore(store, passphrase, recovered.id)).notes, sample)
})

test('invalid inputs cannot produce any archive entries', async () => {
  const store = memoryStore()
  for (const path of [
    'secret',
    '/x.md',
    '../parent.md',
    'a/.hidden.md',
    'x\\y.md',
    'a:/x.md',
    'LPT1.md',
    '.md',
    'AUX.md',
    'x./a.md',
  ]) {
    await assert.rejects(backup(store, passphrase, [{ path, text: 'value' }]), /Invalid note path/)
  }
  for (const path of ['field/creek.md', 'FIELD/creek.md/child.md', 'Field.md/x.md/../x.md']) {
    await assert.rejects(backup(store, passphrase, [...sample, { path, text: '' }]))
  }
  await assert.rejects(backup(store, passphrase, [{ path: 'a.md', text: '\uD800' }]), /UTF-8/)
  await assert.rejects(backup(store, 'short', sample), /passphrase/)
  await assert.rejects(restore(store, passphrase, '../evil'), /Choose a backup version/)
  await assert.rejects(directoryStore(tmpdir()).get('../test'), /Invalid archive key/)
  assert.deepEqual(await store.list(), [])
})

test('rejects a mismatched upload before publishing its version', async () => {
  const store = memoryStore()
  const truncated = {
    ...store,
    async put(name, data) {
      await store.put(name, name.startsWith('data-') ? data.subarray(0, 10) : data)
    },
  }
  await assert.rejects(backup(truncated, passphrase, sample), /Upload verification failed/)
  assert.ok(!(await store.list()).some((name) => name.startsWith('version-')))
})

test('reject junctions including ancestors of the backup folder', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'stratanote-archive-link-'))
  const target = await mkdtemp(join(dir, 'target-'))
  const alias = join(dir, 'alias')
  t.after(async () => {
    await unlink(alias).catch((e) => {
      if (e.code !== 'ENOENT') throw e
    })
    await rmdir(target)
    await rmdir(dir)
  })
  await symlink(target, alias, 'junction')
  await assert.rejects(directoryStore(alias).list(), /junctions/)
  await assert.rejects(directoryStore(join(alias, 'sub')).list(), /junctions/)
})
