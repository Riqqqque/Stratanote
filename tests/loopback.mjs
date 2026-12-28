import { randomInt } from 'node:crypto'
import { once } from 'node:events'

// OS-assigned test ports can fall in the ranges Fetch refuses (e.g. 6665–6669).
// Bind a high loopback port directly. Reopens must use the original exact port.
export async function listenLocal(server, fixed = 0) {
  for (let attempt = 0; ; attempt++) {
    try {
      server.listen(fixed || randomInt(49152, 65536), '127.0.0.1')
      await once(server, 'listening')
      return
    } catch (error) {
      if (fixed || attempt >= 7 || !['EADDRINUSE', 'EACCES'].includes(error.code)) throw error
    }
  }
}
