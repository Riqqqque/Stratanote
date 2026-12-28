import { test } from 'node:test'
import assert from 'node:assert/strict'
import { backup, restore } from './archive.mjs'
import { driveStore, webdavStore, exportGitHub } from './providers.mjs'

const header = 'stratanote-1.key'
const drive = { token: 'fake-test-token', folderId: 'folder-a' }
const dav = { endpoint: 'https://dav.example.org/store', username: 'test', password: 'test-only' }
const notes = [
  { path: 'Ideas/Notes.md', text: 'Private example' },
  { path: 'Empty.md', text: '' },
]
const github = { token: 'test-only', repo: 'sample/private', notes }
const privateRepo = { id: 42, private: true, visibility: 'private', full_name: 'sample/private' }
const json = (data) => Response.json(data)

function offline(t, respond) {
  const calls = []
  t.mock.method(globalThis, 'fetch', async (url, init) => {
    const request = { url: new URL(url), ...init }
    calls.push(request)
    return await respond(request, calls.length)
  })
  return calls
}

test('Drive paginates the selected folder and downloads only named archive files', async (t) => {
  const calls = offline(t, ({ url }) => {
    if (url.searchParams.get('alt') === 'media') return new Response('opaque')
    if (!url.searchParams.has('pageToken'))
      return json({ nextPageToken: 'p+2', files: [{ name: 'Extra.md' }] })
    return json({ files: [{ name: header, id: 'abc' }] })
  })
  const store = driveStore(drive)
  assert.deepEqual(await store.list(), [header])
  assert.equal(await store.get('version-' + '1'.repeat(32) + '.sn'), null)
  assert.deepEqual(await store.get(header), Buffer.from('opaque'))
  await assert.rejects(store.put(header, Buffer.from('overwrite')), { code: 'EEXIST' })
  await assert.rejects(store.get('../anything'), /Invalid/)
  assert.equal(calls.length, 3)
  assert.equal(calls[0].url.searchParams.get('q'), "'folder-a' in parents and trashed = false")
  assert.equal(calls[1].url.searchParams.get('pageToken'), 'p+2')
  assert.equal(calls[2].url.pathname, '/drive/v3/files/abc')
  for (const call of calls) {
    assert.equal(call.redirect, 'manual')
    assert.equal(call.headers.Authorization, 'Bearer ' + drive.token)
    assert.equal(call.url.href.includes(drive.token), false)
  }
})

test('Drive round-trips an encrypted snapshot and handles loss of first upload acknowledgement', async (t) => {
  const objects = new Map()
  const ids = new Map()
  let lost = false
  const calls = offline(t, ({ url, method, body }) => {
    if (url.pathname.endsWith('/generateIds')) return json({ ids: ['file-' + (ids.size + 1)] })
    if (method === 'POST') {
      const { id, name } = JSON.parse(body)
      if (objects.has(id)) return new Response('', { status: 409 })
      ids.set(id, name)
      return new Response(null, { headers: { location: 'https://www.googleapis.com/upload/drive/' + id } })
    }
    if (method === 'PUT') {
      const id = url.pathname.split('/').at(-1)
      objects.set(id, body)
      if (!lost) {
        lost = true
        throw Error('Lost acknowledgement')
      }
      return json({ id })
    }
    if (url.searchParams.get('alt') === 'media')
      return new Response(objects.get(url.pathname.split('/').at(-1)))
    return json({ files: [...objects.keys()].map((id) => ({ id, name: ids.get(id) })) })
  })
  const passphrase = 'test passphrase'
  const result = await backup(driveStore(drive), passphrase, notes)
  const recovered = await restore(driveStore(drive), passphrase, result.id)
  assert.deepEqual(recovered.notes, notes)
  assert.equal(objects.size, 4)
  assert.equal(calls.filter((x) => x.url.pathname.endsWith('generateIds')).length, 4)
  for (const c of calls) {
    assert.equal(c.url.origin, 'https://www.googleapis.com')
    for (const value of ['Private example', 'Ideas/Notes.md', passphrase])
      assert.equal(String(c.body).includes(value), false)
    if (c.method === 'POST') assert.deepEqual(JSON.parse(c.body).parents, [drive.folderId])
  }
})

test('Drive refuses partial or ambiguous listings and untrusted upload locations', async (t) => {
  const calls = offline(
    t,
    (_req, i) =>
      [
        json({ incompleteSearch: true, files: [] }),
        json({
          files: [
            { name: header, id: 'a' },
            { name: header, id: 'b' },
          ],
        }),
        json({ files: [] }),
        json({ ids: ['abc'] }),
        new Response(null, { headers: { location: 'https://other.example.org/upload/drive/abc' } }),
      ][i - 1],
  )
  const store = driveStore(drive)
  await assert.rejects(store.list(), /incomplete/)
  await assert.rejects(store.list(), /Duplicate/)
  await assert.rejects(store.put(header, Buffer.from('fake')), /upload location/)
  assert.equal(calls.length, 5)
})

test('WebDAV handles depth-one DAV responses, conditional PUT, collisions and absence', async (t) => {
  const calls = offline(t, ({ method }, i) => {
    if (method === 'PROPFIND')
      return new Response(
        '<D:multistatus xmlns:D="DAV:"><D:response><D:href>/store/</D:href></D:response>' +
          '<D:response><D:href>https://dav.example.org/store/' +
          header +
          '</D:href></D:response>' +
          '<D:response><D:href>/store/sub/' +
          header +
          '</D:href></D:response></D:multistatus>',
        { status: 207 },
      )
    if (method === 'GET') return i === 2 ? new Response(null, { status: 404 }) : new Response('content')
    return new Response(null, { status: i === 3 ? 201 : 412 })
  })
  const store = webdavStore(dav)
  assert.deepEqual(await store.list(), [header])
  assert.equal(calls[0].headers.Depth, '1')
  assert.equal(await store.get(header), null)
  await store.put(header, Buffer.from('content'))
  assert.deepEqual(await store.get(header), Buffer.from('content'))
  await assert.rejects(store.put(header, Buffer.from('second')), { code: 'EEXIST' })
  assert.equal(calls[2].headers['If-None-Match'], '*')
  assert.equal(calls[2].url.href, dav.endpoint + '/' + header)
  assert.ok(calls.every((c) => c.headers.Authorization.startsWith('Basic ') && c.redirect === 'manual'))
})

test('Rejects invalid configuration and does not disclose credential material in network errors', async (t) => {
  const calls = offline(t, (_req, i) => {
    if (i === 1) throw Error('test-only')
    if (i === 2) return new Response('test-only', { status: 429, headers: { 'Retry-After': '2' } })
    if (i === 3) return new Response('test-only', { status: 401 })
    return new Response('test-only', { status: 307, headers: { location: 'https://elsewhere.example.org/' } })
  })
  assert.throws(() => driveStore({ ...drive, folderId: "other' or trashed" }), /folder/)
  for (const endpoint of [
    'http://dav.example.org',
    'https://user:pass@dav.example.org',
    'https://dav.example.org?secret=1',
  ])
    assert.throws(() => webdavStore({ ...dav, endpoint }), /HTTPS/)
  const store = webdavStore(dav)
  await assert.rejects(store.list(), (e) => e.retryable && !e.message.includes('test-only'))
  await assert.rejects(store.list(), (e) => e.retryable && e.retryAfterMs === 2000)
  await assert.rejects(store.list(), (e) => !e.retryable && !e.message.includes('test-only'))
  await assert.rejects(store.list(), /HTTP 307/)
  assert.equal(calls.length, 4)
})

test('GitHub refuses public and internal repos before sending note text', async (t) => {
  const calls = offline(t, (_req, i) => json({ ...privateRepo, visibility: i === 1 ? 'public' : 'internal' }))
  await assert.rejects(exportGitHub({ ...github, notes: [{ path: '../bad.md', text: 'test' }] }), /relative/)
  await assert.rejects(exportGitHub(github), /private/)
  await assert.rejects(exportGitHub(github), /private/)
  assert.equal(calls.length, 2)
  assert.ok(calls.every((c) => c.method === 'GET' && !c.body))
})

test('GitHub exports one Markdown tree on a fresh branch and never moves an existing ref', async (t) => {
  const calls = offline(t, ({ url, body }) => {
    if (url.pathname.endsWith('/git/trees')) return json({ sha: 'tree' })
    if (url.pathname.endsWith('/git/commits')) return json({ sha: 'commit' })
    if (url.pathname.endsWith('/git/refs'))
      return json({ ref: JSON.parse(body).ref, object: { sha: 'commit' } })
    return json(privateRepo)
  })
  const result = await exportGitHub(github)
  assert.equal(result.count, 2)
  assert.match(result.branch, /^stratanote\//)
  assert.match(result.path, /^Stratanote\//)
  assert.deepEqual(
    calls.map((c) => c.method),
    ['GET', 'POST', 'POST', 'GET', 'POST'],
  )
  assert.deepEqual(
    JSON.parse(calls[1].body).tree,
    notes.map((n) => ({ path: result.path + '/' + n.path, type: 'blob', mode: '100644', content: n.text })),
  )
  assert.deepEqual(JSON.parse(calls[2].body).parents, [])
  assert.deepEqual(JSON.parse(calls[4].body), { ref: 'refs/heads/' + result.branch, sha: result.commit })
})

test('GitHub cancels branch creation if visibility changes', async (t) => {
  const calls = offline(t, (_req, i) =>
    json([privateRepo, { sha: 'tree' }, { sha: 'commit' }, { ...privateRepo, private: false }][i - 1]),
  )
  await assert.rejects(exportGitHub(github), /private/)
  assert.equal(calls.length, 4)
})
