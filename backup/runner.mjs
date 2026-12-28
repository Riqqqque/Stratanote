// One private request on stdin. No tokens, paths or passphrases in process arguments.
import { backup, history, restore, directoryStore } from './archive.mjs'
import { driveStore, webdavStore, exportGitHub } from './providers.mjs'

async function run({ op, provider, options, passphrase, notes, id }) {
  if (Number(process.versions.node.split('.')[0]) < 24)
    throw Error('Install Node.js 24 or later to use backups.')
  if (provider === 'github') {
    if (op !== 'export') throw Error('Choose a backup destination.')
    return exportGitHub({ ...options, notes })
  }
  const store =
    provider === 'folder'
      ? await directoryStore(options.folder)
      : provider === 'drive'
        ? await driveStore(options)
        : provider === 'webdav'
          ? await webdavStore(options)
          : null
  if (!store) throw Error('Unknown backup destination.')
  if (op === 'backup') return backup(store, passphrase, notes)
  if (op === 'history') return history(store, passphrase)
  if (!/^[0-9a-f]{32}$/.test(id)) throw Error('Select a version first.')
  if (op === 'restore' || op === 'verify') {
    const result = await restore(store, passphrase, id)
    if (op === 'restore') return result
    return { id: result.id, count: result.notes.length }
  }
  throw Error('Unknown action.')
}
try {
  const chunks = []
  for await (const chunk of process.stdin) chunks.push(chunk)
  const result = await run(JSON.parse(Buffer.concat(chunks).toString('utf8')))
  process.stdout.write(JSON.stringify({ result }))
} catch (e) {
  process.stdout.write(JSON.stringify({ error: String(e?.message || 'Backup failed').slice(0, 360) }))
  process.exitCode = 1
}
