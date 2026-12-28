import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { constants, homedir, setPriority } from 'node:os'
import { dirname, join, resolve } from 'node:path'

const args = process.argv.slice(2)
const verifyOnly = args.length === 1 && args[0] === '--verify-inputs'
if (args.length && !verifyOnly) throw Error('Usage: node scripts/native.mjs [--verify-inputs]')
if (!verifyOnly && (process.platform !== 'win32' || process.arch !== 'x64')) {
  throw Error('Build the Windows x64 package with x64 Node on Windows.')
}

process.chdir(resolve(import.meta.dirname, '..'))
setPriority(process.pid, constants.priority.PRIORITY_BELOW_NORMAL)
const manifest = ['--locked', '--manifest-path', 'native/Cargo.toml']
const env = {
  ...process.env,
  CARGO_TARGET_DIR: resolve('native/target'),
  RAYON_NUM_THREADS: '2',
}
const sha = (data) => createHash('sha256').update(data).digest('hex')
const font = readFileSync('native/fonts/Inter.ttf')
if (sha(font) !== 'df4b75635557028bb5340a6be55909af9bb9dc69cc9867f011dc642ec3e0f4d8') {
  throw Error('Unexpected Inter.ttf. Rebuild with scripts/native-font.py and review the font digest.')
}

if (!verifyOnly) {
  // rustc embeds dependency source paths in panic messages, even with strip.
  // Keep the build machine's profile and checkout out of distributed files.
  const flags = env.CARGO_ENCODED_RUSTFLAGS?.split('\x1f') ?? env.RUSTFLAGS?.split(/\s+/) ?? []
  for (const [prefix, alias] of [
    [homedir(), '/profile'],
    [env.CARGO_HOME, '/cargo'],
    [process.cwd(), '/source'],
  ]) {
    if (prefix) flags.push('--remap-path-prefix=' + prefix + '=' + alias)
  }
  env.CARGO_ENCODED_RUSTFLAGS = flags.filter(Boolean).join('\x1f')
  execFileSync(process.execPath, ['scripts/icon.mjs'], {
    env,
    stdio: 'inherit',
  })
  execFileSync(process.execPath, ['scripts/native-icons.mjs'], {
    env,
    stdio: 'inherit',
  })
  execFileSync('cargo', ['build', '--release', ...manifest, '-j', '2'], {
    env,
    stdio: 'inherit',
  })
}

// Resolve the same locked Windows dependency tree as the executable. Avoid
// absolute registry paths, machine names and unrelated desktop runtimes.
const metadata = JSON.parse(
  execFileSync(
    'cargo',
    [
      'metadata',
      ...manifest,
      '--offline',
      '--format-version',
      '1',
      '--filter-platform',
      'x86_64-pc-windows-msvc',
    ],
    { env, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  ),
)
const crates = metadata.packages.filter((p) => p.id !== metadata.resolve.root)
const notices = []
function collect(dir, pkg, use) {
  const files = readdirSync(dir, { withFileTypes: true })
    .filter(
      (file) =>
        file.isFile() && /^(?:licen[cs]e|copying|unlicense|notice|copyright)(?:[-._]|$)/i.test(file.name),
    )
    .map((file) => file.name)
    .sort()
  if (!files.length) throw Error('Check license files for ' + pkg.name)
  const texts = files.map((file) => readFileSync(join(dir, file), 'utf8').replaceAll('\r\n', '\n').trim())
  if (texts.some((text) => !text)) throw Error('Empty license file for ' + pkg.name)
  notices.push([pkg.name + ' ' + pkg.version + ' (' + pkg.license + ') — ' + use, ...texts].join('\n\n'))
}
for (const pkg of crates) collect(dirname(pkg.manifest_path), pkg, 'Rust dependency')
for (const [name, use] of [
  ['@fontsource-variable/inter', 'Inter Variable typeface'],
  ['lucide', 'Interface icons'],
  ['d3-force', 'Graph layout algorithm'],
  ['d3-quadtree', 'Graph layout algorithm'],
]) {
  const dir = join('node_modules', name)
  collect(dir, JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8')), use)
}
const resources = new Map([
  ['fonts/Inter.ttf', font],
  ['licenses/Inter.txt', readFileSync('node_modules/@fontsource-variable/inter/LICENSE')],
  [
    'licenses/ThirdParty.txt',
    Buffer.from(notices.sort().join('\n\n--------------------------------\n\n') + '\n'),
  ],
  ['sharing/mcp.mjs', readFileSync('sharing/mcp.mjs')],
])
console.log(
  'Verified Inter and collected notices for ' +
    crates.length +
    ' crates and 4 font, icon and graph packages.',
)

if (!verifyOnly) {
  const exe = readFileSync('native/target/release/Stratanote.exe')
  for (const prefix of [homedir(), process.cwd()]) {
    if (exe.includes(prefix) || exe.includes(Buffer.from(prefix, 'utf16le')))
      throw Error('Local build paths found in Windows binary.')
  }
  const pe = exe.readUInt32LE(0x3c)
  if (
    exe.toString('ascii', 0, 2) !== 'MZ' ||
    exe.readUInt32LE(pe) !== 0x4550 ||
    exe.readUInt16LE(pe + 4) !== 0x8664 ||
    exe.readUInt16LE(pe + 24 + 68) !== 2
  ) {
    throw Error('Expected a Windows x64 GUI executable.')
  }
  resources.set('Stratanote.exe', exe)
  const stage = 'native/target/stage'
  mkdirSync(stage, { recursive: true })
  // Never clean unknown files from an existing stage or include them in a package.
  function checkContents(relative = '') {
    for (const entry of readdirSync(join(stage, relative), {
      withFileTypes: true,
    })) {
      const name = relative + entry.name
      if (entry.isDirectory() && ['fonts', 'licenses', 'sharing'].includes(name)) checkContents(name + '/')
      else if (!entry.isFile() || !resources.has(name)) throw Error('Unexpected staging entry: ' + name)
    }
  }
  checkContents()
  for (const [name, data] of resources) {
    const path = join(stage, name)
    mkdirSync(dirname(path), { recursive: true })
    writeFileSync(path, data)
    if (!readFileSync(path).equals(data)) throw Error('Staging verification failed for ' + name)
    console.log(sha(data) + '  ' + path)
  }
}
