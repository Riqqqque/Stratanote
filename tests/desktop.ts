import { invoke } from '@tauri-apps/api/core'
import { EditorView } from '@codemirror/view'

// Runs only in a marked offscreen WebView. Keep fixtures separate from the example vault.
const marker = 'Stratanote desktop fixture v1'
const body = 'Disposable target'
const home = 'Field notes.md'
const moved = 'Folder/Moved.md'
const linked = marker + ' [[Folder/Moved]]'
const unsaved = ' (crash draft)'
const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))

function check(condition: unknown, stage: string): asserts condition {
  if (!condition) throw new Error(stage)
}
function element<T extends HTMLElement = HTMLElement>(selector: string) {
  const node = document.querySelector<T>(selector)
  check(node, 'Missing ' + selector)
  return node
}
async function until(label: string, predicate: () => boolean) {
  const untilTime = performance.now() + 3500
  while (!predicate()) {
    check(performance.now() < untilTime, 'Timeout at ' + label)
    await wait(25)
  }
}
function key(node: HTMLElement, key: string, ctrlKey = false, shiftKey = false) {
  node.dispatchEvent(
    new KeyboardEvent('keydown', {
      key,
      ctrlKey,
      shiftKey,
      bubbles: true,
      cancelable: true,
    }),
  )
}
function input(selector: string, value: string) {
  const node = element<HTMLInputElement>(selector)
  node.value = value
  node.dispatchEvent(new Event('input', { bubbles: true }))
  return node
}
function type(view: EditorView, insert: string) {
  const from = view.state.doc.length
  view.dispatch({
    changes: { from, insert },
    selection: { anchor: from + insert.length },
    userEvent: 'input.type',
  })
}
async function scan() {
  const files = await invoke<{ path: string; text: string }[]>('scan')
  return new Map(files.map(({ path, text }) => [path, text]))
}
const idle = () => !element('main').inert && !document.querySelector('dialog[open]')

async function graph(view: EditorView) {
  key(view.contentDOM, 'g', true, true)
  const status = () => element('.note-graph output').textContent
  await until('global graph', () => status() === '2 nodes · 1 link')
  element('.graph-scope button:last-child').click()
  check(element('.graph-scope button:last-child').getAttribute('aria-pressed') === 'true', 'Local scope')
  const filter = input('.note-graph input', 'Folder/Moved')
  await until('filter', () => status() === '1 node · 0 links')
  const canvas = element<HTMLCanvasElement>('.note-graph canvas')
  const bounds = canvas.getBoundingClientRect()
  const center = {
    clientX: bounds.x + bounds.width / 2,
    clientY: bounds.y + bounds.height / 2,
  }
  // WebView2 calculates target-relative offsets with the window's view.
  const pointer = {
    ...center,
    view: window,
    bubbles: true,
    pointerType: 'mouse',
  }
  canvas.dispatchEvent(new PointerEvent('pointermove', pointer))
  await until('node hover', () => status() === 'Folder/Moved')
  canvas.dispatchEvent(new WheelEvent('wheel', { ...pointer, deltaY: -100, cancelable: true }))
  key(canvas, 'ArrowRight')
  await wait(45)
  canvas.dispatchEvent(new PointerEvent('pointermove', pointer))
  await until('keyboard pan', () => status() === '1 node · 0 links')
  key(canvas, 'Home')
  key(filter, 'Enter')
  check(view.state.doc.toString() === body, 'Open filtered note')
  key(view.contentDOM, 'g', true, true)
  check(!document.querySelector('.note-graph canvas'), 'Graph closed')
}

async function edit(view: EditorView) {
  type(view, ' TEMP')
  key(view.contentDOM, 'z', true)
  check(view.state.doc.toString() === marker, 'Undo')
  for (const letter of ' [[Targ') type(view, letter)
  await until(
    'wiki completion',
    () => document.querySelector('.cm-tooltip-autocomplete')?.textContent?.includes('Target') ?? false,
  )
  // CodeMirror suppresses accidental acceptance for the first 75 ms of a new list.
  await wait(110)
  key(view.contentDOM, 'Tab')
  check(view.state.doc.toString() === marker + ' [[Target]]', 'Completion insertion')
  await until('autosave', () => element('#saved').textContent === 'Saved locally')
  check((await scan()).get(home) === marker + ' [[Target]]', 'Disk save')
  element('[data-note="Target"]').dispatchEvent(
    new MouseEvent('mousedown', { bubbles: true, cancelable: true }),
  )
  check(view.state.doc.toString() === body, 'Follow link')
  key(view.contentDOM, 'F2')
  input('#modal form input', 'Folder/Moved')
  element<HTMLFormElement>('#modal form').requestSubmit()
  await until('rename', idle)
  const renamed = await scan()
  check(
    renamed.size === 2 && renamed.get(moved) === body && renamed.get(home) === linked,
    'Rename and rewrite',
  )
  key(view.contentDOM, 'Delete', true)
  element('#modal [aria-label="Move to Trash"]').click()
  await until('delete', idle)
  check(!(await scan()).has(moved), 'Delete on disk')
  element('#vault [aria-label="Trash"]').click()
  const restore = '#modal [aria-label="Restore Folder/Moved.md"]'
  await until('trash', () => !!document.querySelector(restore))
  element(restore).click()
  await until('restore', idle)
  check((await scan()).get(moved) === body, 'Restore on disk')
  element('#tree [aria-label="Field notes.md"]').click()
  check(view.state.doc.toString() === linked, 'Open rewritten note')
  await graph(view)
  const hint = element('#rail [data-hint^="Split graph"]')
  hint.dispatchEvent(new PointerEvent('pointerover', { bubbles: true }))
  await until(
    'shortcut hint',
    () => !element('#hint').hidden && element('#hint kbd').textContent === 'Ctrl+Shift+G',
  )
  return 'PASS edit undo wiki rename trash graph hint'
}

async function conflict(view: EditorView) {
  element('#tree [aria-label="Folder/Moved.md"]').click()
  check(view.state.doc.toString() === body, 'Reopened note')
  // Commit an independent disk revision while the first editor still holds its earlier baseline.
  await invoke('apply', {
    changes: [{ path: moved, before: body, after: body + ' outside' }],
  })
  type(view, ' inside')
  const copy = '#notice [aria-label="Save separate copies"]'
  await until('stale write refusal', () => !element('#notice').hidden && !!document.querySelector(copy))
  check((await scan()).get(moved) === body + ' outside', 'Disk version preserved')
  element(copy).click()
  await until('draft copy', idle)
  const files = await scan()
  check(
    files.size === 3 && files.get(moved) === body + ' outside' && files.get(home) === linked,
    'External revision',
  )
  check([...files.values()].includes(body + ' inside'), 'Recovered copy')
  return 'PASS restart conflict copy'
}

export async function run(scene: string) {
  check(scene.startsWith('check-') && (await invoke('fixture')) === scene, 'Synthetic test mode required')
  const files = await scan()
  const view = EditorView.findFromDOM(element('#cm .cm-content'))
  if (scene === 'check-tree') {
    check(view && idle() && files.size === 502 && files.get(home) === marker, 'Large vault fixture')
    const tree = element('#tree')
    check(tree.querySelectorAll('.tree-item').length < 90, 'Bounded row count')
    key(element('#tree [aria-label="Entry 0.md"]'), 'End')
    await until('last row', () => document.activeElement?.getAttribute('aria-label') === 'Target.md')
    check(tree.scrollTop > 14500, 'Scrolled to end')
    key(document.activeElement as HTMLElement, 'Home')
    await until('first row', () => document.activeElement?.getAttribute('aria-label') === 'Entry 0.md')
    tree.scrollTop = 7500
    await until('middle row', () => !!tree.querySelector('[aria-label="Entry 235.md"]'))
    element('#tree [aria-label="Entry 235.md"]').click()
    check(view.state.doc.toString() === 'Number 235', 'Selected an offscreen note')
    key(view.contentDOM, 'f', true, true)
    input('#query', 'Number 498')
    element('#tree [aria-label="Entry 498.md"]').click()
    check(view.state.doc.toString() === 'Number 498', 'Filtered note')
    return 'PASS tree scroll keys search'
  }
  check(view && idle() && files.size === 2, 'Invalid synthetic vault')
  if (scene === 'check-live') {
    const link = files.get('Target.md')!
    check(
      files.get(home) === marker && /^http:\/\/127\.0\.0\.1:\d+\/#invite=[a-zA-Z0-9_-]+$/.test(link),
      'Loopback only',
    )
    element('#rail [aria-label="Shared notes"]').click()
    const action = (label: string) =>
      [...document.querySelectorAll<HTMLButtonElement>('.sn-sharing button')].find(
        (b) => b.textContent === label,
      )
    await until('join view', () => !!action('Review invitation'))
    input('.sn-sharing input[type=url]', link)
    action('Review invitation')!.click()
    await until('preview', () => !!action('Join shared notes'))
    const preview = element('.sn-sharing').textContent
    check(
      preview.includes('Fixture owner') &&
        preview.includes('Can edit') &&
        preview.includes('Team/Shared.md') &&
        !preview.includes('Secret.md'),
      'Preview scope',
    )
    input('.sn-sharing input[type=text]', 'Desk')
    action('Join shared notes')!.click()
    await until('joined', () => idle() && view.state.doc.toString() === 'Team note')
    check(
      !element('#tree').textContent.includes('Secret') && !element('#tree').textContent.includes('Target'),
      'Isolated shared workspace',
    )
    type(view, ' from desktop')
    await until('remote reply', () => view.state.doc.toString() === 'Owner response')
    element('#rail [aria-label="Shared notes"]').click()
    await until('shared actions', () => !!action('Revision history'))
    action('Revision history')!.click()
    await until('history list', () => !!document.querySelector('.share-main button:nth-child(2)'))
    element('.share-main button:nth-child(2)').click()
    await until(
      'attribution',
      () =>
        element('.sn-sharing').textContent.includes('Desk') &&
        element('.sn-sharing').textContent.includes('Fixture owner'),
    )
    check((await scan()).get(home) === marker, 'Local file changed')
    return 'PASS invite preview join live write receive attribution'
  }
  if (scene === 'check-restart') {
    check(files.get(home) === linked && files.get(moved) === body, 'Wrong restart fixture')
    return conflict(view)
  }
  const expected = scene === 'check-recover' ? marker + unsaved : marker
  check(files.get(home) === expected && files.get('Target.md') === body, 'Wrong fixture or draft missing')
  element('#tree [aria-label="Field notes.md"]').click()
  check(view.state.doc.toString() === expected, 'Synthetic editor content')
  if (scene === 'check-draft') {
    type(view, unsaved)
    return 'KILL'
  }
  if (scene === 'check-recover') return 'PASS recovered before debounce'
  check(scene === 'check-edit', 'Unsupported check')
  return edit(view)
}
