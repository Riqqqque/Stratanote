// Remote stores receive opaque encrypted archive objects. Plaintext export has
// a separate entry point and cannot be selected as a backup destination.
import { randomUUID } from 'node:crypto'
import { isArchiveKey } from './archive.mjs'

function requireValue(condition, message) {
  if (!condition) throw new Error(message)
}

function collision() {
  throw Object.assign(new Error('Archive object exists.'), { code: 'EEXIST' })
}

function key(name) {
  requireValue(isArchiveKey(name), 'Invalid archive object name.')
  return name
}

function bearer(token) {
  requireValue(typeof token === 'string' && /^[!-~]+$/.test(token), 'Enter an access token.')
  return 'Bearer ' + token
}

// A remote response body or transport error may contain credentials. Only
// return the provider and HTTP status to the desktop. Never follow redirects.
async function request(provider, url, init, kind = 'json', extra = []) {
  let response, bytes
  try {
    response = await fetch(url, { ...init, redirect: 'manual', signal: AbortSignal.timeout(60000) })
    bytes = Buffer.from(await response.arrayBuffer())
  } catch {
    throw Object.assign(new Error(provider + ' connection failed.'), { retryable: true })
  }
  if (extra.includes(response.status)) return { status: response.status }
  if (!response.ok) {
    const rateLimited =
      response.status === 403 &&
      provider === 'Google Drive' &&
      /"(?:rateLimitExceeded|userRateLimitExceeded)"/.test(bytes.toString())
    const retryable = rateLimited || [408, 429, 500, 502, 503, 504].includes(response.status)
    const hint = response.status === 401 ? ' Renew your credentials and retry.' : ''
    const retryAfterMs = Number(response.headers.get('retry-after')) * 1000
    throw Object.assign(new Error(provider + ' returned HTTP ' + response.status + '.' + hint), {
      retryable,
      retryAfterMs,
    })
  }
  if (kind === 'bytes') return bytes
  if (kind === 'empty') return { status: response.status }
  if (kind === 'location') return response.headers.get('location')
  try {
    return JSON.parse(bytes.toString())
  } catch {
    throw new Error(provider + ' returned invalid JSON.')
  }
}

const google = 'https://www.googleapis.com'
const driveId = (id) => typeof id === 'string' && /^[A-Za-z0-9_-]+$/.test(id)

export function driveStore({ token, folderId }) {
  requireValue(driveId(folderId) && folderId !== 'root', 'Enter a dedicated Google Drive folder ID.')
  const headers = { Authorization: bearer(token) }
  const call = (url, init = {}, kind, extra) =>
    request('Google Drive', url, { ...init, headers: { ...headers, ...init.headers } }, kind, extra)
  let objects
  // Pre-generated IDs make retries of an upload with a lost response safe.
  const pending = new Map()
  async function list() {
    const result = new Map()
    const query = new URLSearchParams({
      q: "'" + folderId + "' in parents and trashed = false",
      fields: 'nextPageToken,incompleteSearch,files(id,name)',
      spaces: 'drive',
      pageSize: '1000',
    })
    const seen = new Set()
    for (;;) {
      const page = await call(google + '/drive/v3/files?' + query)
      requireValue(Array.isArray(page?.files) && !page.incompleteSearch, 'Google Drive listing incomplete.')
      for (const file of page.files) {
        if (!isArchiveKey(file?.name)) continue
        requireValue(driveId(file.id), 'Google Drive returned an invalid file ID.')
        requireValue(
          !result.has(file.name) || result.get(file.name) === file.id,
          'Duplicate archive objects found. Use a dedicated Google Drive folder with one writer.',
        )
        result.set(file.name, file.id)
      }
      if (!page.nextPageToken) break
      requireValue(!seen.has(page.nextPageToken), 'Google Drive repeated a page.')
      seen.add(page.nextPageToken)
      query.set('pageToken', page.nextPageToken)
    }
    objects = result
    return Array.from(objects.keys())
  }

  async function get(name) {
    key(name)
    if (!objects) await list()
    const id = objects.get(name)
    if (!id) return null
    // A 404 on a listed file can indicate lost access. Never initialize a
    // different archive just because a listed key could not be downloaded.
    return call(google + '/drive/v3/files/' + id + '?alt=media', {}, 'bytes')
  }

  async function put(name, bytes) {
    key(name)
    if (!objects) await list()
    if (objects.has(name)) collision()
    if (!pending.has(name)) {
      const ids = await call(google + '/drive/v3/files/generateIds?count=1&space=drive')
      const id = ids?.ids?.[0]
      requireValue(driveId(id), 'Google Drive did not reserve an object ID.')
      pending.set(name, id)
    }
    const id = pending.get(name)
    const location = await call(
      google + '/upload/drive/v3/files?uploadType=resumable&fields=id',
      {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json; charset=UTF-8',
          'X-Upload-Content-Type': 'application/octet-stream',
          'X-Upload-Content-Length': String(bytes.length),
        },
        body: JSON.stringify({ id, name, parents: [folderId], mimeType: 'application/octet-stream' }),
      },
      'location',
      [409],
    )
    if (location?.status !== 409) {
      requireValue(
        typeof location === 'string' && location.startsWith(google + '/upload/drive/'),
        'Invalid Google Drive upload location.',
      )
      const result = await call(
        location,
        {
          method: 'PUT',
          headers: { 'Content-Type': 'application/octet-stream' },
          body: bytes,
        },
        'json',
        [409],
      )
      if (result?.status !== 409) {
        requireValue(result?.id === id, 'Google Drive upload could not be confirmed.')
        pending.delete(name)
        objects.set(name, id)
        return
      }
    }
    pending.delete(name)
    await list()
    requireValue(objects.get(name) === id, 'Google Drive upload conflict. Refresh and retry.')
    collision()
  }
  return { list, get, put }
}

// Extract only direct member hrefs from a Depth: 1 DAV response. No XML
// entity resolution or additional requests based on returned URLs.
function davNames(xml, base) {
  const invalid = 'WebDAV did not return a complete directory listing.'
  requireValue(!/<!DOCTYPE|<!ENTITY/i.test(xml) && /<\/(?:[\w.-]+:)?multistatus\s*>\s*$/i.test(xml), invalid)
  const responses = xml.matchAll(/<(?:[\w.-]+:)?response\b[^>]*>([\s\S]*?)<\/(?:[\w.-]+:)?response\s*>/gi)
  let self = false
  const names = new Set()
  for (const [, response] of responses) {
    const href = /<(?:[\w.-]+:)?href\b[^>]*>([^<]*)<\/(?:[\w.-]+:)?href\s*>/i.exec(response)?.[1]
    requireValue(href && !/<(?:[\w.-]+:)?status\b[^>]*>\s*HTTP\/\S+\s+[45]\d\d/i.test(response), invalid)
    let url
    try {
      url = new URL(href.trim().replaceAll('&amp;', '&'), base)
    } catch {
      throw new Error(invalid)
    }
    if (url.origin !== base.origin) continue
    if (url.pathname.replace(/\/?$/, '/') === base.pathname) self = true
    if (!url.pathname.startsWith(base.pathname)) continue
    const name = url.pathname.slice(base.pathname.length)
    if (isArchiveKey(name)) names.add(name)
  }
  requireValue(self, invalid)
  return [...names]
}

export function webdavStore({ endpoint, username, password }) {
  let base
  try {
    base = new URL(endpoint)
  } catch {
    throw new Error('Enter a WebDAV HTTPS directory URL.')
  }
  requireValue(
    base.protocol === 'https:' && !base.username && !base.password && !base.search && !base.hash,
    'Use an HTTPS WebDAV directory without embedded credentials, query or fragment.',
  )
  requireValue(
    typeof username === 'string' &&
      username &&
      !username.includes(':') &&
      typeof password === 'string' &&
      password,
    'Enter a WebDAV username and app password.',
  )
  if (!base.pathname.endsWith('/')) base.pathname += '/'
  const Authorization = 'Basic ' + Buffer.from(username + ':' + password).toString('base64')
  const call = (name, method, headers, body, kind, extra) =>
    request(
      'WebDAV',
      new URL(name, base),
      { method, headers: { ...headers, Authorization }, body },
      kind,
      extra,
    )
  return {
    async list() {
      const bytes = await call(
        '',
        'PROPFIND',
        { Depth: '1', 'Content-Type': 'application/xml' },
        '<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>',
        'bytes',
      )
      return davNames(bytes.toString(), base)
    },
    async get(name) {
      const result = await call(key(name), 'GET', {}, undefined, 'bytes', [404])
      return result.status === 404 ? null : result
    },
    async put(name, bytes) {
      const result = await call(
        key(name),
        'PUT',
        { 'If-None-Match': '*', 'Content-Type': 'application/octet-stream' },
        bytes,
        'empty',
        [412],
      )
      if (result.status === 412) collision()
      requireValue(result.status === 201, 'WebDAV server did not confirm creation of a new object.')
    },
  }
}

export async function exportGitHub({ token, repo, notes }) {
  requireValue(
    typeof repo === 'string' && /^[\w-]+\/[\w.-]+$/.test(repo) && !/\/\.{1,2}$/.test(repo),
    'Enter the private GitHub repository as owner/repository.',
  )
  requireValue(Array.isArray(notes) && notes.length, 'No Markdown notes selected for export.')
  const headers = {
    Authorization: bearer(token),
    Accept: 'application/vnd.github+json',
    'Content-Type': 'application/json',
    'X-GitHub-Api-Version': '2026-03-10',
    'User-Agent': 'Stratanote',
  }
  const root = 'https://api.github.com/repos/' + repo
  const api = (suffix, data) =>
    request('GitHub', root + suffix, { headers, method: data ? 'POST' : 'GET', body: JSON.stringify(data) })
  const id = new Date().toISOString().replace(/[:.]/g, '-') + '-' + randomUUID()
  const path = 'Stratanote/' + id
  const branch = 'stratanote/' + id
  const names = new Set()
  const tree = notes.map((note) => {
    const name = note?.path
    requireValue(
      typeof note?.text === 'string' &&
        typeof name === 'string' &&
        /\.md$/i.test(name) &&
        name.split('/').every((part) => part && !part.startsWith('.') && !/[\p{Cc}\\]/u.test(part)) &&
        !names.has(name.toLowerCase()),
      'Expected unique relative Markdown paths.',
    )
    names.add(name.toLowerCase())
    return { path: path + '/' + name, mode: '100644', type: 'blob', content: note.text }
  })
  // Recheck visibility before exposing content and before attaching the new
  // commit to a branch. No existing branch is moved, even on a name collision.
  async function checkPrivate() {
    const info = await api('')
    requireValue(
      info?.private === true &&
        info.visibility === 'private' &&
        info.full_name?.toLowerCase() === repo.toLowerCase() &&
        !info.archived &&
        !info.disabled,
      'Export requires an active private GitHub repository.',
    )
    return info.id
  }
  const repositoryId = await checkPrivate()
  requireValue(Number.isSafeInteger(repositoryId), 'GitHub did not confirm the destination repository.')
  const created = await api('/git/trees', { tree })
  requireValue(created?.sha && !created.truncated, 'GitHub did not confirm the export tree.')
  const commit = await api('/git/commits', {
    message: 'Export Markdown notes',
    tree: created.sha,
    parents: [],
  })
  requireValue(commit?.sha, 'GitHub did not confirm the export commit.')
  requireValue((await checkPrivate()) === repositoryId, 'The destination repository changed.')
  const ref = await api('/git/refs', { ref: 'refs/heads/' + branch, sha: commit.sha })
  requireValue(
    ref?.object?.sha === commit.sha && ref.ref === 'refs/heads/' + branch,
    'GitHub did not confirm creation of the export branch.',
  )
  return { path, branch, count: tree.length, commit: commit.sha }
}
