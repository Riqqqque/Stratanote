import { Compartment, EditorSelection, EditorState, Prec, type Range, type Text } from '@codemirror/state'
import {
  Decoration,
  EditorView,
  ViewPlugin,
  WidgetType,
  keymap,
  placeholder,
  type ViewUpdate,
} from '@codemirror/view'
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands'
import { syntaxTree } from '@codemirror/language'
import { markdown, markdownLanguage } from '@codemirror/lang-markdown'
import {
  acceptCompletion,
  autocompletion,
  pickedCompletion,
  type CompletionContext,
  type Completion,
} from '@codemirror/autocomplete'
import './editor.css'

const wiki = /\[\[([^\[\]\n|]+)(?:\|([^\[\]\n]*))?\]\]/g
const code = ['InlineCode', 'FencedCode', 'CodeBlock', 'HTMLBlock', 'Comment', 'CommentBlock']
const headers = new WeakMap<Text, number>()

function headerEnd(doc: Text) {
  let end = headers.get(doc)
  if (end !== undefined) return end
  end = 0
  if (/^\uFEFF?---[ \t]*$/.test(doc.line(1).text)) {
    for (let i = 2; i <= doc.lines; i++) {
      const line = doc.line(i)
      if (/^---[ \t]*$/.test(line.text)) {
        end = line.to + 1
        break
      }
    }
  }
  headers.set(doc, end)
  return end
}

function inCode(state: EditorState, position: number) {
  if (position < headerEnd(state.doc)) return true
  let node = syntaxTree(state).resolveInner(position, 1)
  while (!code.includes(node.name)) {
    if (!node.parent) return false
    node = node.parent
  }
  return true
}

function complete(paths: () => string[]) {
  return (context: CompletionContext) => {
    const { state, pos } = context
    const line = state.doc.lineAt(pos)
    const opening = /(?<!\\)\[\[([^\[\]|#]*)$/.exec(line.text.slice(0, pos - line.from))
    if (!opening || inCode(state, pos - 1)) return null
    const titles = new Map<string, number>()
    const names = paths().map((path) => {
      const name = path.replace(/\.md$/i, '')
      const title = name.substring(name.lastIndexOf('/') + 1).toLowerCase()
      titles.set(title, (titles.get(title) ?? 0) + 1)
      return name
    })
    return {
      from: pos - opening[1].length,
      validFor: /^[^\[\]|#\n]*$/,
      options: names.map((name) => ({
        label: name,
        type: 'text',
        apply(view: EditorView, option: Completion, from: number, to: number) {
          const tail = view.state.doc.lineAt(to)
          const suffix = tail.text.slice(to - tail.from)
          let path = (titles.get(name.toLowerCase()) ?? 0) > 1 ? '/' + name : name
          if (/\.md$/i.test(path)) path += '.md'
          const insert = path + (/^[|#]/.test(suffix) ? '' : ']]')
          view.dispatch({
            changes: { from, to: to + (/^\]{1,2}/.exec(suffix)?.[0].length ?? 0), insert },
            selection: { anchor: from + insert.length },
            annotations: pickedCompletion.of(option),
            userEvent: 'input.complete',
          })
        },
      })),
    }
  }
}

class Task extends WidgetType {
  constructor(readonly checked: boolean) {
    super()
  }
  eq(other: Task) {
    return this.checked === other.checked
  }
  toDOM(view: EditorView) {
    const box = document.createElement('input')
    box.type = 'checkbox'
    box.disabled = view.state.readOnly
    box.checked = this.checked
    box.className = 'sn-task'
    box.setAttribute('aria-label', 'Mark task complete')
    box.addEventListener('change', () => {
      const from = view.posAtDOM(box)
      if (!/^\[[xX ]\]$/.test(view.state.doc.sliceString(from, from + 3))) return
      view.dispatch({
        changes: { from, to: from + 3, insert: box.checked ? '[x]' : '[ ]' },
        userEvent: 'input',
      })
    })
    return box
  }
}

function decorate(view: EditorView, source: boolean) {
  const { state, visibleRanges } = view
  const { doc, selection } = state
  const tree = syntaxTree(state)
  const ranges: Range<Decoration>[] = []
  const mark = (from: number, to: number, name: string, attributes?: Record<string, string>) => {
    if (to > from) ranges.push(Decoration.mark({ class: 'sn-' + name, attributes }).range(from, to))
  }
  const replace = (from: number, to: number, widget?: WidgetType) => {
    if (to > from) ranges.push(Decoration.replace({ widget }).range(from, to))
  }
  let previous = -1
  for (const range of visibleRanges) {
    for (let start = doc.lineAt(range.from).from; start <= range.to;) {
      const line = doc.lineAt(start)
      start = line.to + 1
      if (previous === line.from) continue
      previous = line.from
      const editing =
        source || (view.hasFocus && selection.ranges.some((r) => r.from <= line.to && r.to >= line.from))
      const styleLine = (name: string) => {
        ranges.push(Decoration.line({ class: 'sn-' + name }).range(line.from))
      }
      if (!source && !editing && !line.length && doc.length) styleLine('gap')
      if (line.from < headerEnd(doc)) {
        if (!source) styleLine('code-block')
        continue
      }
      for (const m of line.text.matchAll(wiki)) {
        const from = line.from + m.index!
        const to = from + m[0].length
        const target = m[1].trim()
        if (!target || line.text[m.index! - 1] === '\\' || inCode(state, from)) continue
        const label = m[2] || m[1]
        const left = m[2] ? to - 2 - label.length : from + 2
        const right = left + label.length
        mark(left, right, 'wiki', { 'data-note': target, title: target })
        if (!editing) {
          replace(from, left)
          replace(right, to)
        } else {
          mark(from, left, 'syntax')
          mark(right, to, 'syntax')
        }
      }
      if (source) continue
      tree.iterate({
        from: line.from,
        to: line.to,
        enter({ name, from, to }) {
          if (to <= line.from || from > line.to) return false
          if (name === 'Blockquote') styleLine('quote')
          if (name === 'FencedCode' || name === 'CodeBlock') {
            styleLine('code-block')
            return false
          }
          if (/^(ATX|Setext)Heading\d$/.test(name)) styleLine('h' + name.slice(-1))
          const first = Math.max(line.from, from),
            last = Math.min(line.to, to)
          switch (name) {
            case 'StrongEmphasis':
              mark(first, last, 'bold')
              break
            case 'Emphasis':
              mark(first, last, 'italic')
              break
            case 'Strikethrough':
              mark(first, last, 'strike')
              break
            case 'InlineCode':
              mark(first, last, 'code')
              break
            case 'URL':
              mark(first, last, 'url')
              break
            case 'HorizontalRule':
              if (!editing) styleLine('rule')
              break
            case 'TaskMarker':
              if (!editing)
                replace(first, last, new Task(doc.sliceString(first, last).toLowerCase() === '[x]'))
              break
            case 'ListMark':
              if (!editing && /^[-+*]$/.test(doc.sliceString(first, last))) {
                const task = /^\s+\[[ xX]\]/.test(line.text.slice(last - line.from))
                if (task) replace(first, last)
                else mark(first, last, 'bullet')
              } else mark(first, last, 'syntax')
              break
            case 'HeaderMark':
            case 'QuoteMark':
            case 'EmphasisMark':
            case 'StrikethroughMark':
            case 'CodeMark':
              if (editing) mark(first, last, 'syntax')
              else {
                const space = /^(HeaderMark|QuoteMark)$/.test(name) && line.text[last - line.from] === ' '
                replace(first, last + (space ? 1 : 0))
              }
          }
        },
      })
    }
  }
  return Decoration.set(ranges, true)
}

function preview(source: boolean) {
  const plugin = ViewPlugin.fromClass(
    class {
      constructor(view: EditorView) {
        this.decorations = decorate(view, source)
      }
      decorations: ReturnType<typeof decorate>
      update(update: ViewUpdate) {
        if (
          update.docChanged ||
          update.viewportChanged ||
          update.selectionSet ||
          update.focusChanged ||
          syntaxTree(update.state) !== syntaxTree(update.startState)
        ) {
          this.decorations = decorate(update.view, source)
        }
      }
    },
    { decorations: (v) => v.decorations },
  )
  return [plugin, EditorView.editorAttributes.of({ class: source ? 'sn-source' : 'sn-live' })]
}

function wrap(delimiter: string) {
  return (view: EditorView) => {
    const { from, to } = view.state.selection.main
    const length = delimiter.length
    const middle = view.state.sliceDoc(from, to)
    const wrapped =
      from >= length &&
      view.state.sliceDoc(from - length, from) === delimiter &&
      view.state.sliceDoc(to, to + length) === delimiter
    const move = wrapped ? -length : length
    view.dispatch({
      changes: wrapped
        ? { from: from - length, to: to + length, insert: middle }
        : { from, to, insert: delimiter + middle + delimiter },
      selection: EditorSelection.single(from + move, to + move),
      userEvent: 'input.format',
    })
    return true
  }
}

export class Editor {
  private view: EditorView
  private path = ''
  private lock = new Compartment()
  private mode = new Compartment()
  private rendering = preview(false)
  private states = new Map<string, EditorState>()
  private extensions
  private crlf = false

  constructor(
    host: HTMLElement,
    changed: (text: string) => void,
    link: (target: string) => void,
    paths: () => string[],
  ) {
    host.classList.add('sn-editor')
    this.extensions = [
      this.lock.of([]),
      EditorState.changeFilter.of((tr) => !tr.startState.readOnly || !tr.docChanged),
      history(),
      EditorView.lineWrapping,
      EditorView.contentAttributes.of({ 'aria-label': 'Markdown note', spellcheck: 'false' }),
      placeholder('Start writing, or type [[ to link a note…'),
      markdown({ base: markdownLanguage }),
      autocompletion({ override: [complete(paths)], icons: false, activateOnTypingDelay: 60 }),
      Prec.highest(
        keymap.of([
          { key: 'Tab', run: acceptCompletion },
          { key: 'Mod-b', run: wrap('**') },
          { key: 'Mod-i', run: wrap('*') },
          {
            key: 'Mod-Enter',
            run: ({ state }) => {
              const pos = state.selection.main.head
              const line = state.doc.lineAt(pos)
              for (const m of line.text.matchAll(wiki)) {
                const from = line.from + m.index!
                if (from <= pos && pos <= from + m[0].length && !inCode(state, from)) {
                  link(m[1].trim())
                  return true
                }
              }
              return false
            },
          },
        ]),
      ),
      keymap.of([...defaultKeymap, ...historyKeymap]),
      EditorView.domEventHandlers({
        mousedown(event) {
          if (event.button !== 0 || event.shiftKey || !(event.target instanceof Element)) return false
          const target = event.target.closest<HTMLElement>('[data-note]')?.dataset.note
          if (!target) return false
          event.preventDefault()
          link(target)
          return true
        },
      }),
      EditorView.updateListener.of((u) => {
        if (u.docChanged) changed(u.state.doc.sliceString(0, undefined, this.crlf ? '\r\n' : '\n'))
      }),
    ]
    this.view = new EditorView({ parent: host, state: this.state('') })
  }

  private state(doc: string) {
    return EditorState.create({ doc, extensions: [this.extensions, this.mode.of(this.rendering)] })
  }

  load(path: string, text: string) {
    const normalized = text.replace(/\r\n?/g, '\n')
    this.crlf = text.includes('\r\n')
    if (this.path === path && this.view.state.doc.toString() === normalized) return
    if (this.path) this.states.set(this.path, this.view.state)
    let state = this.states.get(path)
    this.states.delete(path)
    if (!state || state.doc.toString() !== normalized) state = this.state(normalized)
    else if (this.mode.get(state) !== this.rendering) {
      state = state.update({ effects: this.mode.reconfigure(this.rendering) }).state
    }
    this.path = path
    this.view.setState(state)
  }

  readonly(on: boolean) {
    if (this.view.state.readOnly !== on)
      this.view.dispatch({
        effects: this.lock.reconfigure([EditorState.readOnly.of(on), EditorView.editable.of(!on)]),
      })
  }
  focus() {
    this.view.focus()
  }
  forget(path: string) {
    this.states.delete(path)
    if (this.path === path) this.path = ''
  }
  source(on: boolean) {
    this.rendering = preview(on)
    this.view.dispatch({ effects: this.mode.reconfigure(this.rendering) })
  }
}
