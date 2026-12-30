// Run with node --test --test-concurrency=1 tests/native-mcp.mjs after npm run desktop.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { lstat, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const binary = resolve(process.env.STRATANOTE_MCP_BINARY ||
  fileURLToPath(new URL('../native/target/stage/Stratanote.exe', import.meta.url)))

async function cleanup(root) {
  for (let p = root; p !== dirname(p); p = dirname(p)) {
    assert.ok(!(await lstat(p)).isSymbolicLink(), 'Unexpected link in scratch path')
  }
  async function inspect(dir) {
    for (const entry of await readdir(dir, { withFileTypes: true })) {
      assert.ok(!entry.isSymbolicLink(), 'Unexpected link in fixture')
      if (entry.isDirectory()) await inspect(join(dir, entry.name))
    }
  }
  await inspect(root)
  await rm(root, { recursive: true })
}

async function fixture(t) {
  const root = await mkdtemp(join(await realpath(tmpdir()), 'stratanote-native-mcp-'))
  const children = new Set()
  t.after(async () => {
    for (const child of children) {
      if (child.exitCode === null && child.signalCode === null && child.pid) {
        const done = once(child, 'close')
        child.kill()
        await done
      }
    }
    await cleanup(root)
  })
  const vault = join(root, 'Field notes')
  const other = join(root, 'Read only')
  const profile = join(root, 'Profile')
  for (const dir of [vault, other, profile]) await mkdir(dir)
  const policy = join(root, 'policy.json')
  await writeFile(policy, JSON.stringify({ projects: [
    { id: 'demo', root: vault, access: 'manage' },
    { id: 'other', root: other, access: 'read' },
  ] }))

  async function connect() {
    const child = spawn(binary, ['--mcp', policy], {
      cwd: root,
      windowsHide: true,
      env: {
        SystemRoot: process.env.SystemRoot,
        USERPROFILE: profile, LOCALAPPDATA: profile, APPDATA: profile, TEMP: profile, TMP: profile,
        STRATANOTE_TEST_VAULT: vault,
      },
    })
    children.add(child)
    await once(child, 'spawn')
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
    let seq = 0
    const send = (msg) => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...msg }) + '\n')
    async function request(method, params = {}) {
      const id = ++seq
      send({ id, method, params })
      const line = await lines.next()
      assert.ok(!line.done, 'Native MCP process closed during ' + method)
      const res = JSON.parse(line.value)
      assert.equal(res.jsonrpc, '2.0')
      assert.equal(res.id, id)
      assert.equal(res.error, undefined, JSON.stringify(res.error))
      return res.result
    }
    const hello = await request('initialize', {
      protocolVersion: '2025-06-18', clientInfo: { name: 'fixture', version: '1' }, capabilities: {},
    })
    assert.equal(hello.protocolVersion, '2025-06-18')
    assert.ok(hello.capabilities.tools)
    send({ method: 'notifications/initialized' })
    const { tools } = await request('tools/list')
    const names = new Set(tools.map(tool => tool.name))
    assert.equal(names.size, tools.length)
    async function call(name, args = {}, denied = false) {
      assert.ok(names.has(name), 'Tool missing from tools/list: ' + name)
      const input = name === 'list_projects' ? args : { project: 'demo', ...args }
      const result = await request('tools/call', { name, arguments: input })
      const content = result.content[0].text
      if (denied) {
        assert.equal(result.isError, true, name + ' should be rejected')
        return
      }
      assert.ok(!result.isError, name + ': ' + content)
      return JSON.parse(content)
    }
    async function close() {
      const done = once(child, 'close')
      child.stdin.end()
      assert.equal((await done)[0], 0)
      children.delete(child)
    }
    return { call, names, deny: (name, args) => call(name, args, true), close }
  }
  return { vault, other, connect, policy }
}

const options = { timeout: 20_000, skip: process.platform !== 'win32' }

test('MCP limits tools to configured projects and prevents writes to read-only notes', options, async t => {
  const { other, connect } = await fixture(t)
  const path = 'Reference.md'
  await writeFile(join(other, path), 'Read only')
  const { call, deny, close } = await connect()
  const { projects } = await call('list_projects')
  assert.deepEqual(projects.map(p => [p.id, p.access]).sort(), [['demo', 'manage'], ['other', 'read']])
  assert.deepEqual((await call('list_notes')).notes, [])
  const project = 'other'
  const note = await call('read_note', { project, path })
  assert.equal(note.text, 'Read only')
  await deny('list_notes', { project: 'unknown' })
  await deny('read_note', { path })
  await deny('write_note', { project, path, rev: note.rev, text: 'changed' })
  await deny('trash_note', { project, path, rev: note.rev })
  await deny('create_note', { project, path: 'extra.md', text: '' })
  await deny('position_node', { project, path, x: 1, y: 2 })
  for (const escape of ['../Read only/Reference.md', '..\\Read only\\Reference.md', join(other, path)]) {
    await deny('read_note', { path: escape })
  }
  await deny('create_note', { path: '../Read only/extra.md', text: 'outside' })
  assert.deepEqual(await readdir(other), [path])
  assert.equal(await readFile(join(other, path), 'utf8'), 'Read only')
  await close()
})

test('two MCP agents must reconcile edits and can undo a revision after restarting', options, async t => {
  const { vault, connect } = await fixture(t)
  const first = await connect()
  const second = await connect()
  const path = 'Draft.md'
  const text = '# First\n\nCafé ☕'
  await first.call('create_note', { path, text })
  const initial = await second.call('read_note', { path })
  assert.equal(initial.text, text)
  assert.ok(initial.rev)
  await first.call('write_note', { path, rev: initial.rev, text: 'Second' })
  await second.deny('write_note', { path, text: 'No revision' })
  await second.deny('write_note', { path, rev: initial.rev, text: 'Stale' })
  await second.deny('trash_note', { path, rev: initial.rev })
  await second.deny('move_note', { path, rev: initial.rev, to: 'Replaced.md' })
  assert.equal(await readFile(join(vault, path), 'utf8'), 'Second')
  await first.close()
  await second.close()
  const { call, close } = await connect()
  const { versions } = await call('history', { path })
  assert.ok(versions.some(v => v.rev === initial.rev))
  const current = await call('read_note', { path })
  assert.notEqual(current.rev, initial.rev)
  await call('undo_note', { path, rev: current.rev, targetRev: initial.rev })
  assert.equal(await readFile(join(vault, path), 'utf8'), text)
  await close()
})

test('links follow a move, pins survive restart and trash is recoverable', options, async t => {
  const { vault, connect } = await fixture(t)
  const first = await connect()
  const path = 'Plan.md'
  const target = 'Summit.md'
  const to = 'Trails/Route.md'
  await first.call('create_note', { path, text: 'Plan' })
  await first.call('create_note', { path: target, text: 'A route' })
  const plan = await first.call('read_note', { path })
  await first.call('link_notes', { path, rev: plan.rev, to: target })
  assert.match(await readFile(join(vault, path), 'utf8'), /\[\[.*Summit/)
  const note = await first.call('read_note', { path: target })
  await first.call('move_note', { path: target, rev: note.rev, to })
  assert.match(await readFile(join(vault, path), 'utf8'), /\[\[Trails\/Route/)
  await first.call('position_node', { path: to, x: -37.5, y: 98 })
  await first.close()
  const { call, close } = await connect()
  const graph = await call('get_graph')
  assert.equal(graph.edges.length, 1)
  assert.deepEqual(graph.pins[to], [-37.5, 98])
  const moved = await call('read_note', { path: to })
  await call('trash_note', { path: to, rev: moved.rev })
  assert.deepEqual((await call('list_notes')).notes.map(n => n.path), [path])
  const item = (await call('list_trash')).items.find(entry => entry.path === to)
  assert.ok(item)
  await call('restore_note', { id: item.id })
  assert.equal(await readFile(join(vault, to), 'utf8'), 'A route')
  await close()
})

test('folders, search, versions, layout and permission changes are applied immediately', options, async t => {
  const { vault, connect, policy } = await fixture(t)
  const { call, deny, close, names } = await connect()
  assert.ok(!names.has('invite_friend'))
  await call('create_folder', { path: 'Work/Winter' })
  assert.deepEqual((await call('list_folders')).folders, ['Work', 'Work/Winter'])
  const path = 'Work/Winter/Field.md'
  await call('create_note', { path, text: 'Summit' })
  await deny('create_note', { path, text: 'overwrite' })
  await deny('remove_empty_folder', { path: 'Work/Winter' })
  await deny('create_folder', { path: '../Elsewhere' })
  await deny('create_folder', { path: '.stratanote' })
  await deny('list_notes', { root: vault })
  const { notes } = await call('list_notes', { query: 'sUMmit' })
  assert.equal(notes[0].path, path)
  await call('write_note', { path, rev: notes[0].rev, text: 'Camp' })
  const old = await call('read_version', { path, targetRev: notes[0].rev })
  assert.equal(old.text, 'Summit')
  await call('position_node', { path, x: 12, y: -41 })
  await call('set_graph_view', { x: 8, y: -8, zoom: 0.75 })
  assert.deepEqual((await call('get_graph')).camera, [8, -8, 0.75])
  await deny('set_graph_view', { x: 1, y: 2, zoom: 0 })
  await call('fit_graph')
  await call('unpin_node', { path })
  const graph = await call('get_graph')
  assert.equal(graph.camera, null)
  assert.deepEqual(graph.pins, {})
  const { rev } = await call('read_note', { path })
  await call('move_note', { path, rev, to: 'Camp.md' })
  await call('remove_empty_folder', { path: 'Work/Winter' })
  assert.deepEqual((await call('list_folders')).folders, ['Work'])
  await writeFile(policy, JSON.stringify({ projects: [{ id: 'demo', root: vault, access: 'read' }] }))
  await deny('create_note', { path: 'Restricted.md', text: 'Denied' })
  await writeFile(policy, JSON.stringify({ projects: [] }))
  await deny('list_notes', {})
  await close()
})

test('owner tools require both an explicit management policy and a connected notebook', options, async t => {
  const { vault, other, connect, policy } = await fixture(t)
  await writeFile(policy, JSON.stringify({ projects: [
    { id: 'demo', root: vault, access: 'manage', sharing: true },
    { id: 'other', root: other, access: 'edit' },
  ] }))
  const { call, deny, names, close } = await connect()
  assert.equal(names.size, 25)
  await deny('sync_status', {})
  await deny('list_access', {})
  await deny('list_access', { project: 'other' })
  await deny('revoke_access', { id: 'not-a-member' })
  await call('create_note', { path: 'Sample.md', text: 'hello' })
  const { rev } = await call('read_note', { path: 'Sample.md' })
  await deny('invite_friend', { path: 'Sample.md', rev, role: 'edit' })
  await deny('invite_friend', { path: 'Sample.md', rev, role: 'owner' })
  await deny('invite_friend', { path: 'Sample.md', rev, role: 'edit', endpoint: 'other' })
  await close()
})
