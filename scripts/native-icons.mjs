import { Resvg } from '@resvg/resvg-js'
import { writeFileSync } from 'node:fs'
import * as icons from 'lucide'

// Deterministic alpha masks. The desktop paints these at its current theme and DPI.
const names = [
  'PanelLeft',
  'Command',
  'Search',
  'Network',
  'Columns2',
  'Users',
  'FolderOpen',
  'Settings',
  'Files',
  'FilePlus2',
  'RefreshCw',
  'ArrowUpDown',
  'ChevronsDownUp',
  'ChevronDown',
  'ChevronRight',
  'Ellipsis',
  'Trash2',
  'FileText',
  'X',
  'Plus',
  'PanelRight',
  'PencilLine',
  'CodeXml',
  'BookOpen',
  'Link2',
  'Check',
  'ImagePlus',
]
const masks = names.map((name) => {
  const shapes = icons[name]
    .map(
      ([tag, attrs]) =>
        '<' +
        tag +
        ' ' +
        Object.entries(attrs)
          .map(([k, v]) => k + '="' + v + '"')
          .join(' ') +
        '/>',
    )
    .join('')
  const svg =
    '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">' +
    shapes +
    '</svg>'
  return new Resvg(svg).render().pixels.filter((_, i) => i % 4 === 3)
})
writeFileSync('native/icons.bin', Buffer.concat(masks))
