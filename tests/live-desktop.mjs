// Launches one instrumented, isolated desktop client and a loopback-only owner.
import { once } from 'node:events'
import { listenLocal } from './loopback.mjs'
import { spawn } from 'node:child_process'
import { mkdtempSync, rmSync, lstatSync, readdirSync } from 'node:fs'
import { join, resolve, dirname, parse } from 'node:path'
import { tmpdir } from 'node:os'
import assert from 'node:assert/strict'
import { createService } from '../sharing/server.mjs'

const path = 'Team/Shared.md'
const directory = mkdtempSync(join(tmpdir(), 'stratanote-desktop-sharing-'))
const { server, ownerToken } = createService({
  dir: directory,
  owner: 'Fixture owner',
  notes: [
    { path, text: 'Team note' },
    { path: 'Secret.md', text: 'Private marker' },
  ],
})
await listenLocal(server)
const origin = 'http://127.0.0.1:' + server.address().port
async function request(action, body = {}) {
  const res = await fetch(origin + '/api/' + action, {
    method: 'POST',
    headers: { Authorization: 'Bearer ' + ownerToken, 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(11000),
  })
  assert.equal(res.status, 200, action)
  return res.json()
}
async function owner() {
  let state = await request('snapshot')
  const limit = Date.now() + 12000
  while (Date.now() < limit) {
    const note = state.notes.find((n) => n.path === path)
    if (note.text === 'Team note from desktop') {
      assert.equal(note.author, 'Desk')
      await request('write', { path, rev: note.rev, text: 'Owner response' })
      return
    }
    await request('wait', { cursor: state.cursor })
    state = await request('snapshot')
  }
  throw Error('Desktop edit not received')
}
try {
  const { link } = await request('invite', { paths: [path], role: 'edit', ttl: 90 })
  const desktop = spawn(
    'powershell.exe',
    ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', resolve('tests/desktop.ps1')],
    { env: { ...process.env, STRATANOTE_LIVE_FIXTURE: link }, windowsHide: true, stdio: 'inherit' },
  )
  const results = await Promise.allSettled([owner(), once(desktop, 'exit')])
  for (const r of results) if (r.status === 'rejected') throw r.reason
  assert.equal(results[1].value[0], 0)
} finally {
  server.closeAllConnections()
  await new Promise((resolve) => server.close(resolve))
  for (let p = directory; p !== parse(p).root; p = dirname(p))
    if (lstatSync(p).isSymbolicLink()) throw Error('Unexpected link in fixture path')
  for (const entry of readdirSync(directory, { withFileTypes: true }))
    if (!entry.isFile()) throw Error('Unexpected item in fixture')
  rmSync(directory, { recursive: true })
}
