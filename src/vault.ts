import { Index } from './links'
export type Change = { path: string; before: string | null; after: string | null }
type Draft = { before: string | null; text: string }
export class Workspace {
  index = new Index()
  disk = new Map<string, string>()
  dirty = new Set<string>()
  revision = 0
  private saving?: Promise<void>
  get savingNow() {
    return !!this.saving
  }
  private key: string
  constructor(
    public root: string,
    private apply: (changes: Change[]) => Promise<void>,
    public shared = false,
  ) {
    this.key = 'draft:' + root + '\0'
  }
  reconcile(notes: Map<string, string>) {
    for (const p of this.disk.keys())
      if (!notes.has(p) && !this.dirty.has(p)) {
        this.index.remove(p)
        this.disk.delete(p)
      }
    for (const [p, t] of notes)
      if (!this.dirty.has(p) && this.disk.get(p) !== t) {
        this.index.set(p, t)
        this.disk.set(p, t)
      }
  }
  recover() {
    if (this.shared) return
    for (const k of Object.keys(localStorage).filter((k) => k.startsWith(this.key))) {
      const path = k.slice(this.key.length)
      const { before, text }: Draft = JSON.parse(localStorage.getItem(k)!)
      if (this.disk.get(path) === text) {
        localStorage.removeItem(k)
        continue
      }
      if (before === null) this.disk.delete(path)
      else this.disk.set(path, before)
      this.edit(path, text)
    }
  }
  edit(path: string, text: string) {
    this.revision++
    this.index.set(path, text)
    this.dirty.add(path)
    if (!this.shared)
      localStorage.setItem(this.key + path, JSON.stringify({ before: this.disk.get(path) ?? null, text }))
  }
  flush(): Promise<void> {
    if (this.saving) return this.saving
    const run = async () => {
      while (this.dirty.size) {
        const changes = [...this.dirty].map((path) => ({
          path,
          before: this.disk.get(path) ?? null,
          after: this.index.notes.get(path)!,
        }))
        await this.apply(changes)
        for (const { path, after } of changes) {
          this.revision++
          this.disk.set(path, after)
          const now = this.index.notes.get(path)!
          if (now === after) {
            this.dirty.delete(path)
            if (!this.shared) localStorage.removeItem(this.key + path)
          } else this.edit(path, now)
        }
      }
    }
    if (!this.dirty.size) return Promise.resolve()
    this.saving = run().finally(() => {
      this.saving = undefined
    })
    return this.saving
  }
  async change(delta: Map<string, string | null>) {
    await this.flush()
    const changes = [...delta].map(([path, after]) => ({ path, after, before: this.disk.get(path) ?? null }))
    await this.apply(changes)
    this.revision++
    for (const { path, after } of changes) {
      if (after === null) {
        this.index.remove(path)
        this.disk.delete(path)
      } else {
        this.index.set(path, after)
        this.disk.set(path, after)
      }
    }
  }
  async copyDrafts() {
    const changes = [...this.dirty].map((path) => ({
      path: path.replace(/\.md$/i, ' (recovered ' + Date.now() + ').md'),
      before: null,
      after: this.index.notes.get(path)!,
    }))
    await this.apply(changes)
    for (const p of this.dirty) {
      localStorage.removeItem(this.key + p)
      this.disk.delete(p)
      this.index.remove(p)
    }
    this.dirty.clear()
    return changes[0]?.path
  }
}
