import { Resvg } from '@resvg/resvg-js'
import ico from 'png-to-ico'
import { readFileSync, writeFileSync } from 'node:fs'
const dir = 'src-tauri/icons/'
const svg = readFileSync(dir + 'mark.svg')
const sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
const png = sizes.map((value) => new Resvg(svg, { fitTo: { mode: 'width', value } }).render().asPng())
writeFileSync(dir + 'icon.ico', await ico(png))
writeFileSync(dir + 'icon.png', png.at(-1))
