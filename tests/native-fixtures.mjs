// Keep the old and native builds on the very same files. Never reuse a populated run.
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const run = join(root, 'artifacts', 'native', 'run')
const screenshots = process.argv[2] === '--screenshots-only'
if (process.argv.length > (screenshots ? 3 : 2)) throw Error('Unexpected fixture option')
for (let path = run; path !== dirname(path); path = dirname(path)) {
  if (existsSync(path) && lstatSync(path).isSymbolicLink()) throw Error('Unexpected link at ' + path)
}
mkdirSync(run, { recursive: true })
if (readdirSync(run).length) throw Error('Expected an empty scratch directory at ' + run)

function write(folder, name, text) {
  if (!/^[\w -]+(?:\/[\w -]+)*$/.test(name)) throw Error('Unexpected sample path')
  const file = join(run, folder, name + '.md')
  mkdirSync(dirname(file), { recursive: true })
  writeFileSync(file, text, { flag: 'wx' })
  return Buffer.byteLength(text)
}

// Read the actual example without asking either app to create a personal vault.
const source = readFileSync(join(root, 'native/src/storage.rs'), 'utf8')
const sample = source.match(/let sample = \[([\s\S]*?)\];/)?.[1] ?? ''
const entries = sample.matchAll(/\(\s*("(?:[^"\\]|\\.)*")\s*,\s*("(?:[^"\\]|\\.)*")\s*,?\s*\)/g)
let count = 0
let bytes = 0
for (const [, path, contents] of entries) {
  const name = JSON.parse(path)
  const body = JSON.parse(contents)
  bytes += write(
    'Example',
    name,
    body.startsWith('#') ? body : '# ' + name.split('/').at(-1) + '\n\n' + body + '\n',
  )
  count++
}
if (count !== 12) throw Error('Check sample extraction, expected 12 notes')
console.log('Example', count, 'notes,', bytes, 'bytes')

// Identical text, links and directory layout to the previous 1,000-note benchmark.
for (const n of screenshots ? [] : [1000, 10000]) {
  const folder = 'Bench' + n
  bytes = 0
  for (let i = 0; i < n; i++) {
    const links = [1, 13, 107].map((step) => '[[Entry ' + ((i + step) % n) + ']]').join(' ')
    const text =
      '# Entry ' +
      i +
      '\n\n' +
      'Below the canyon, a small stream winds through the willows before meeting the river. '.repeat(12) +
      '\n\n' +
      links
    bytes += write(folder, 'Part ' + Math.floor(i / 50) + '/Entry ' + i, text)
  }
  if (n === 1000 && bytes !== 1075560) throw Error('1,000-note baseline changed')
  console.log(folder, n, 'notes,', bytes, 'bytes,', 3 * n, 'links')
}
