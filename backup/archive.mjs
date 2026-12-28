import { createCipheriv, createDecipheriv, createHmac, randomBytes, scrypt } from 'node:crypto'
import { link, lstat, open, readdir, readFile, unlink } from 'node:fs/promises'
import { dirname, isAbsolute, join, normalize } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { promisify } from 'node:util'

// One archive per destination. The only mutable state is the set of objects.
// An encrypted version is published last so an interrupted upload is resumable.
const HEADER = 'stratanote-1.key'
const MAGIC = Buffer.from('Stratanote backup 1')
const VERSION = /^version-([0-9a-f]{32})\.sn$/
const DATA = /^data-[0-9a-f]{64}\.sn$/
const derive = promisify(scrypt)

export function isArchiveKey(name) {
  return typeof name === 'string' && (name === HEADER || VERSION.test(name) || DATA.test(name))
}

function requireKey(name) {
  if (!isArchiveKey(name)) throw Error('Invalid archive key.')
}

async function retry(operation) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await operation()
    } catch (error) {
      if (attempt >= 3 || !(error?.retryable || ['EBUSY', 'EAGAIN', 'ETIMEDOUT'].includes(error?.code)))
        throw error
      await delay(Math.min(5000, Math.max(200 * 2 ** attempt, Number(error.retryAfterMs) || 0)))
    }
  }
}

export function directoryStore(folder) {
  if (!isAbsolute(folder)) throw Error('Select an absolute backup folder.')
  const root = normalize(folder)
  const ancestors = [root]
  while (dirname(ancestors[0]) !== ancestors[0]) ancestors.unshift(dirname(ancestors[0]))

  async function checkRoot() {
    for (const directory of ancestors) {
      const stat = await lstat(directory)
      if (stat.isSymbolicLink() || !stat.isDirectory())
        throw Error('Select a real folder without links or junctions.')
    }
  }

  async function checkFile(name) {
    const stat = await lstat(join(root, name))
    if (!stat.isFile() || stat.isSymbolicLink()) throw Error('Unexpected link or directory in backup.')
  }

  return {
    async list() {
      await checkRoot()
      const names = (await readdir(root)).filter(isArchiveKey)
      for (const name of names) await checkFile(name)
      return names
    },
    async get(name) {
      requireKey(name)
      await checkRoot()
      try {
        await checkFile(name)
        return await readFile(join(root, name))
      } catch (error) {
        if (error.code === 'ENOENT') return null
        throw error
      }
    },
    async put(name, bytes) {
      requireKey(name)
      await checkRoot()
      const temp = join(root, '.upload-' + randomBytes(16).toString('hex'))
      const file = await open(temp, 'wx', 0o600)
      try {
        try {
          await file.writeFile(bytes)
          await file.sync()
        } finally {
          await file.close()
        }
        // A hard link publishes only complete files and never replaces an existing version.
        await link(temp, join(root, name))
      } finally {
        await unlink(temp)
      }
    },
  }
}

function seal(key, name, data) {
  const nonce = randomBytes(12)
  const cipher = createCipheriv('aes-256-gcm', key, nonce)
  cipher.setAAD(Buffer.from(name))
  return Buffer.concat([nonce, cipher.update(data), cipher.final(), cipher.getAuthTag()])
}

function unseal(key, name, data) {
  if (!Buffer.isBuffer(data) || data.length < 28) throw Error('Backup object is missing or incomplete.')
  try {
    const cipher = createDecipheriv('aes-256-gcm', key, data.subarray(0, 12), { authTagLength: 16 })
    cipher.setAAD(Buffer.from(name))
    cipher.setAuthTag(data.subarray(-16))
    return Buffer.concat([cipher.update(data.subarray(12, -16)), cipher.final()])
  } catch {
    throw Error('Could not verify backup. Check the passphrase and archive integrity.')
  }
}

async function publish(store, key, bytes) {
  try {
    await retry(() => store.put(key, bytes))
  } catch (error) {
    // A successful upload may have lost its acknowledgement. Read it back.
    if (error.code !== 'EEXIST') throw error
  }
  const stored = await retry(async () => {
    const object = await store.get(key)
    if (object == null) throw Object.assign(Error('Backup upload was not visible.'), { retryable: true })
    return object
  })
  if (!bytes.equals(stored)) throw Error('Upload verification failed. Use one writer per backup destination.')
}

async function withArchive(store, password, create, operation) {
  if (typeof password !== 'string' || !password.isWellFormed() || password.trim().length < 12)
    throw Error('Use a backup passphrase of at least 12 characters.')
  const names = new Set((await retry(() => store.list())).filter(isArchiveKey))
  const header = await retry(() => store.get(HEADER))
  if (header == null && (names.size || !create))
    throw Error('Backup header missing. Check the archive folder.')
  if (header != null && header.length !== 16 + 28 + MAGIC.length) throw Error('Invalid backup header.')
  const salt = header == null ? randomBytes(16) : header.subarray(0, 16)
  const keys = await derive(password, salt, 64, { N: 65536, r: 8, p: 2, maxmem: 96 * 1024 * 1024 })
  try {
    const key = keys.subarray(0, 32)
    if (header == null) await publish(store, HEADER, Buffer.concat([salt, seal(key, HEADER, MAGIC)]))
    else if (!unseal(key, HEADER, header.subarray(16)).equals(MAGIC))
      throw Error('Unsupported archive format.')
    const dataKey = (bytes) =>
      'data-' + createHmac('sha256', keys.subarray(32)).update(bytes).digest('hex') + '.sn'
    return await operation({ key, dataKey, names })
  } finally {
    keys.fill(0)
  }
}

function validatePaths(notes) {
  if (!Array.isArray(notes)) throw Error('Expected a collection of Markdown notes.')
  const files = new Set()
  const directories = new Set()
  for (const { path } of notes) {
    if (typeof path !== 'string' || !path.isWellFormed() || !/\.md$/i.test(path))
      throw Error('Invalid note path.')
    const parts = path.toLowerCase().split('/')
    let name = ''
    for (const part of parts) {
      if (
        !part ||
        /^[.]|[. ]$|[\p{Cc}\\:*?"<>|]/u.test(part) ||
        /^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9¹²³])$/.test(part.split('.')[0].trimEnd())
      )
        throw Error('Invalid note path.')
      if (name) directories.add(name)
      name = name ? name + '/' + part : part
      if (files.has(name)) throw Error('Duplicate or conflicting backup paths.')
    }
    if (directories.has(name)) throw Error('Conflicting backup paths.')
    files.add(name)
  }
}

export async function backup(store, passphrase, notes) {
  validatePaths(notes)
  if (notes.some(({ text }) => typeof text !== 'string' || !text.isWellFormed()))
    throw Error('Expected UTF-8 Markdown text.')
  return withArchive(store, passphrase, true, async ({ key, dataKey, names }) => {
    const entries = []
    let written = 0
    for (const { path, text } of notes) {
      const bytes = Buffer.from(text)
      const object = dataKey(bytes)
      if (!names.has(object)) {
        await publish(store, object, seal(key, object, bytes))
        names.add(object)
        written++
      }
      entries.push({ path, object })
    }
    const id = randomBytes(16).toString('hex')
    const at = Date.now()
    const version = 'version-' + id + '.sn'
    await publish(store, version, seal(key, version, Buffer.from(JSON.stringify({ at, entries }))))
    return { id, at, count: entries.length, written, reused: entries.length - written }
  })
}

function manifest(key, name, data) {
  const bytes = unseal(key, name, data)
  const { at, entries } = JSON.parse(bytes.toString('utf8'))
  validatePaths(entries)
  if (!Number.isSafeInteger(at) || entries.some((e) => typeof e.object !== 'string' || !DATA.test(e.object)))
    throw Error('Invalid version manifest.')
  return { at, entries }
}

export async function history(store, passphrase) {
  return withArchive(store, passphrase, false, async ({ key, names }) => {
    const versions = []
    for (const name of names) {
      const match = VERSION.exec(name)
      if (!match) continue
      // Preserve access to unaffected revisions if a version is damaged.
      // Provider failures must still be reported to the caller.
      const bytes = await retry(() => store.get(name))
      try {
        const { at, entries } = manifest(key, name, bytes)
        versions.push({ id: match[1], at, count: entries.length })
      } catch {
        versions.push({ id: match[1], at: 0, count: 0, damaged: true })
      }
    }
    return versions.sort((a, b) => b.at - a.at)
  })
}

export async function restore(store, passphrase, id) {
  if (typeof id !== 'string' || !/^[0-9a-f]{32}$/.test(id)) throw Error('Choose a backup version.')
  return withArchive(store, passphrase, false, async ({ key, dataKey }) => {
    const name = 'version-' + id + '.sn'
    const { at, entries } = manifest(key, name, await retry(() => store.get(name)))
    const texts = new Map()
    const notes = []
    for (const { path, object } of entries) {
      if (!texts.has(object)) {
        const bytes = unseal(key, object, await retry(() => store.get(object)))
        if (dataKey(bytes) !== object) throw Error('Backup object does not match its version.')
        texts.set(object, new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes))
      }
      notes.push({ path, text: texts.get(object) })
    }
    return { id, at, notes }
  })
}
