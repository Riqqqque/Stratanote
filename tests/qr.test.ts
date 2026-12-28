import { it, expect } from 'vitest'
import qr from 'qrcode'
import read from 'jsqr'
it('round-trips an invitation including the server origin and fragment offline', () => {
  const url = 'https://notes.example.org/#invite=' + 'aB-3'.repeat(11)
  const { modules } = qr.create(url)
  const width = (modules.size + 8) * 5
  const data = new Uint8ClampedArray(width * width * 4).fill(255)
  for (let i = 0; i < width * width; i++) {
    const x = Math.floor((i % width) / 5) - 4,
      y = Math.floor(i / width / 5) - 4
    if (x >= 0 && y >= 0 && x < modules.size && y < modules.size && modules.get(y, x))
      data.fill(0, i * 4, i * 4 + 3)
  }
  expect(read(data, width, width)?.data).toBe(url)
})
