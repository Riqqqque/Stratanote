import { describe, expect, it } from 'vitest'
import { creationPath, Index } from '../src/links'

function vault(notes: Record<string, string>) {
  const index = new Index()
  for (const [path, text] of Object.entries(notes)) index.set(path, text)
  return index
}

function apply(index: Index, changes: Map<string, string | null>) {
  for (const [path, text] of changes) {
    if (text === null) index.remove(path)
    else index.set(path, text)
  }
}

describe('wikilinks', () => {
  it('resolves relative, qualified and explicit root links without guessing duplicate titles', () => {
    const index = vault({ 'Lake.md': '', 'World/Lake.md': '', 'Area/Here.md': '' })
    const resolve = (target: string) => index.resolve('Area/Here.md', target)
    expect(resolve('LAKE')).toEqual(['Lake.md', 'World/Lake.md'])
    expect(resolve('/Lake#North|Home')).toEqual(['Lake.md'])
    expect(resolve('../World/Lake.md')).toEqual(['World/Lake.md'])
    expect(resolve('World\\LAKE.md|a lake')).toEqual(['World/Lake.md'])
    expect(resolve('./Here')).toEqual(['Area/Here.md'])
    expect(resolve('#Today')).toEqual(['Area/Here.md'])
    expect(resolve('../../Lake')).toEqual([])
  })

  it('normalizes creation destinations and rejects invalid or escaping paths', () => {
    expect(creationPath('Trip/Today.md', ' ./Friday #Travel|Plans')).toBe('Trip/Friday.md')
    expect(creationPath('A/B.md', '../Trip/Hello.md')).toBe('Trip/Hello.md')
    expect(creationPath('A/B.md', '/Hello')).toBe('Hello.md')
    for (const invalid of ['../../Oops', '#Here', 'C:\\file', 'dir/', '.hidden/B', '..', 'X?']) {
      expect(creationPath('A/B.md', invalid)).toBeNull()
    }
  })

  it('updates backlinks and graph immediately when titles become missing, unique or ambiguous', () => {
    const index = vault({ 'One.md': '[[Lake|the lake]] [[Lake]] [[Lake#North]]' })
    expect(index.edges()).toEqual([['One.md', '?Lake']])
    index.set('Lake.md', '')
    expect(index.edges()).toEqual([['One.md', 'Lake.md']])
    expect(index.backlinks('Lake.md')).toEqual(['One.md'])
    index.set('World/Lake.md', '')
    expect(index.edges()).toEqual([])
    expect(index.backlinks('Lake.md')).toEqual([])
    index.remove('Lake.md')
    expect(index.edges()).toEqual([['One.md', 'World/Lake.md']])
    index.set('One.md', 'No links')
    expect(index.backlinks('World/Lake.md')).toEqual([])
    expect(index.edges()).toEqual([])
  })

  it('updates simple alias lists and refuses conflicting aliases', () => {
    const index = vault({
      'Source.md': '[[Iris]] [[Water Lily]]',
      'Flowers.md': '---\r\naliases: [Iris, "Water Lily"]\r\n---\r\n',
      'Other.md': "---\naliases:\n  - 'Iris'\n---\n",
    })
    expect(index.resolve('Source.md', 'iris')).toEqual(['Flowers.md', 'Other.md'])
    expect(index.backlinks('Flowers.md')).toEqual(['Source.md'])
    index.set('Flowers.md', '---\nalias: Blossom\n---')
    expect(index.resolve('Source.md', 'Iris')).toEqual(['Other.md'])
    expect(index.resolve('Source.md', 'Water Lily')).toEqual([])
    expect(index.resolve('Source.md', 'blossom')).toEqual(['Flowers.md'])
  })

  it('keeps distinct relative graph destinations and stable order on prose edits', () => {
    const index = vault({ 'X/A.md': '[[./Target]]', 'Y/B.md': '[[./Target]]' })
    const edges = [
      ['X/A.md', '?/X/Target'],
      ['Y/B.md', '?/Y/Target'],
    ]
    expect(index.edges()).toEqual(edges)
    index.set('X/A.md', 'New text [[./Target]]')
    expect(index.edges()).toEqual(edges)
    expect([...index.notes.keys()]).toEqual(['X/A.md', 'Y/B.md'])
  })

  it('preserves frontmatter, escaped links, comments, inline and fenced code on rename', () => {
    const untouched = [
      '---',
      'sample: "[[Old]]"',
      '---',
      '\\[[Old]] and `[[Old]]`',
      '',
      '<!-- [[Old]] -->',
      '',
      '~~~md',
      '[[Old]]',
      '~~~',
      '',
      '    [[Old]]',
      '',
    ].join('\r\n')
    const index = vault({ 'Old.md': '', 'Page.md': untouched + '\r\n[[ Old #North|Morning ]]' })
    const changes = index.rename('Old.md', 'New.md')
    expect(changes.get('Page.md')).toBe(untouched + '\r\n[[ New #North|Morning ]]')
    expect(changes.get('Old.md')).toBeNull()
    expect(changes.get('New.md')).toBe('')
    expect(index.notes.has('Old.md')).toBe(true)
    expect(index.notes.has('New.md')).toBe(false)
  })

  it('protects existing links against new ambiguity and rewrites moved relative links and self references', () => {
    const index = vault({
      'A/Old.md': '[[./Map|map]] [[Old]] [[Home]]',
      'A/Map.md': '',
      'B/Map.md': '',
      'Home.md': '',
      'Hub.md': '[[A/Old.md#Route|route]] [[Home]] [[Map]] [[Unknown]]',
    })
    const changes = index.rename('A/Old.md', 'B/Home.md')
    expect(changes.get('B/Home.md')).toBe('[[A/Map|map]] [[B/Home]] [[/Home]]')
    expect(changes.get('Hub.md')).toBe('[[B/Home.md#Route|route]] [[/Home]] [[Map]] [[Unknown]]')
    apply(index, changes)
    expect(index.backlinks('B/Home.md')).toEqual(['B/Home.md', 'Hub.md'])
    expect(index.backlinks('A/Map.md')).toEqual(['B/Home.md'])
    expect(index.backlinks('Home.md')).toEqual(['B/Home.md', 'Hub.md'])
    expect(index.backlinks('B/Map.md')).toEqual([])
  })

  it('refuses collisions, missing sources and names that break wikilinks', () => {
    const index = vault({ 'A.md': 'first', 'B.md': 'second' })
    expect(() => index.rename('A.md', 'b.md')).toThrow()
    expect(() => index.rename('C.md', 'B.md')).toThrow()
    expect(() => index.rename('A.md', 'Hash#Tag.md')).toThrow()
    expect(index.rename('A.md', 'A.md').size).toBe(0)
    expect(index.notes.get('B.md')).toBe('second')
  })

  it('matches all search terms across path and text after rapid edits', () => {
    const index = vault({ 'Trip/One.md': 'Paris', 'Two.md': 'Paris' })
    for (let i = 0; i < 100; i++) index.set('Trip/One.md', 'CAFÉ ' + i)
    expect(index.search(' trip  café 99 ')).toEqual(['Trip/One.md'])
    expect(index.search('Paris')).toEqual(['Two.md'])
    index.remove('Two.md')
    expect(index.search('Paris')).toEqual([])
  })

  it('matches a fresh rebuild after each update in a mixed edit sequence', () => {
    const index = new Index()
    const paths = ['A.md', 'B.md', 'Area/A.md', 'Area/C.md', 'D.md']
    const bodies = ['[[A]]', '[[B|bee]] [[./A]]', '[[Area/C]] [[D]]', '---\naliases: [A]\n---\n[[/A]]']
    for (let i = 0; i < 80; i++) {
      const path = paths[(i * 3) % paths.length]
      if (i % 7 === 0) index.remove(path)
      else index.set(path, bodies[i % bodies.length])
      const rebuilt = vault(Object.fromEntries(index.notes))
      expect(index.edges().sort()).toEqual(rebuilt.edges().sort())
      for (const name of paths) expect(index.backlinks(name)).toEqual(rebuilt.backlinks(name))
    }
  })
})

it('locates the actual backlink by alias and keeps long excerpts centered on the match', () => {
  const index = vault({
    'Road.md': '---\naliases: [Trail]\n---\n',
    'Source.md': '[[Other]]\n`[[Road]]`\n' + 'x'.repeat(200) + ' [[Trail|path]] ' + 'y'.repeat(200),
  })
  const excerpt = index.mention('Source.md', 'Road.md')!
  expect(excerpt.link).toBe('Trail')
  expect(excerpt.before.startsWith('…')).toBe(true)
  expect(excerpt.after.endsWith('…')).toBe(true)
  expect(excerpt.after).toContain('|path]]')
  index.set('Trail.md', 'Ambiguous')
  expect(index.mention('Source.md', 'Road.md')).toBeUndefined()
})
