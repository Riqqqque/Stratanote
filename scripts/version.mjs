import { readFileSync, writeFileSync } from 'node:fs'
const target = process.argv[2]
const args = process.argv.slice(3)
if (args.length > 1 || (args.length && args[0] !== '--dry-run')) {
  throw Error('Expected a version followed by an optional --dry-run')
}
const pattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/
if (!pattern.test(target)) throw Error('Use a stable version, for example npm run version:prepare -- 0.2.0')
const source = JSON.parse(readFileSync('package.json')).version
const old = source.split('.').map(Number)
const next = target.split('.').map(Number)
const i = next.findIndex((v, i) => v !== old[i])
if (!next.every((part) => part <= 65535)) throw Error('Windows version components must fit in 16 bits')
if (i < 0 || next[i] < old[i]) throw Error('Version must increase')
const files = [
  ['package.json', /"version": "[^"]+"/, 1],
  ['package-lock.json', /"version": "[^"]+"/g, 2],
  ['src-tauri/tauri.conf.json', /"version": "[^"]+"/, 1],
  ['src-tauri/Cargo.toml', /^version\s*=\s*"[^"]+"/m, 1],
  ['src-tauri/Cargo.lock', /name = "stratanote"\r?\nversion = "[^"]+"/, 1],
  ['native/Cargo.toml', /^version\s*=\s*"[^"]+"/m, 1],
  ['native/Cargo.lock', /name = "stratanote-native"\r?\nversion = "[^"]+"/, 1],
]
const plan = files.map(([file, re, count]) => {
  const data = readFileSync(file, 'utf8')
  let seen = 0
  const updated = data.replace(re, (match) => {
    if (seen >= count) return match
    if (!match.endsWith('"' + source + '"')) throw Error('Version mismatch in ' + file)
    seen++
    return match.replace(source, target)
  })
  if (seen !== count) throw Error('Missing version in ' + file)
  if (file === 'package-lock.json') {
    const lock = JSON.parse(updated)
    if (lock.version !== target || lock.packages[''].version !== target) {
      throw Error('Could not identify both project versions in package-lock.json')
    }
  }
  return [file, updated, data]
})
if (args.includes('--dry-run')) {
  console.log('Would update ' + source + ' to ' + target + ' in ' + plan.length + ' files. No files changed.')
} else {
  const changed = []
  try {
    for (const [file, updated, original] of plan) {
      if (readFileSync(file, 'utf8') !== original) throw Error(file + ' changed during version preparation')
      writeFileSync(file, updated)
      changed.push([file, updated, original])
    }
  } catch (e) {
    for (const [file, updated, original] of changed.reverse()) {
      try {
        if (readFileSync(file, 'utf8') === updated) writeFileSync(file, original)
        else console.warn('Review a concurrent edit in ' + file)
      } catch {
        console.warn('Could not restore ' + file)
      }
    }
    throw e
  }
  console.log(source + ' -> ' + target + ' in ' + plan.length + ' files. No commit, tag or upload.')
}
