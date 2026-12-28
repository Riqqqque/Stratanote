import { invoke } from '@tauri-apps/api/core'

const day = 24 * 60 * 60 * 1000

export class Updates {
  enabled = localStorage.getItem('automaticUpdates') === 'yes'
  configured = false
  staged = ''
  progress = ''
  working = false
  private autoInstall = false
  private checkedAt = 0
  private firstCheck?: ReturnType<typeof setTimeout>
  private periodicCheck?: ReturnType<typeof setInterval>
  constructor(private notify: () => void) {}
  async start() {
    clearTimeout(this.firstCheck)
    clearInterval(this.periodicCheck)
    this.configured = await invoke<boolean>('update_configured')
    if (!this.configured) {
      this.staged = ''
      this.autoInstall = false
      this.progress = 'No signed release channel is configured for this local build.'
      this.notify()
      return
    }
    const run = () => {
      // Do not replace a verified installer while the user is finishing work.
      // Rechecking used to discard it even if the next network request failed.
      if (this.enabled && (!this.staged || this.expired())) void this.check(true)
    }
    this.firstCheck = setTimeout(run, 12000)
    this.periodicCheck = setInterval(run, 6 * 60 * 60 * 1000)
    this.notify()
  }
  private expired() {
    return Date.now() - this.checkedAt >= day
  }
  toggle(on: boolean) {
    if (!this.configured || this.enabled === on) return
    localStorage.setItem('automaticUpdates', on ? 'yes' : 'no')
    this.enabled = on
    if (!on) {
      this.autoInstall = false
      if (this.staged) this.progress = 'Verified ' + this.staged + ' · ready to install.'
    } else if (!this.working) void this.check(true)
    this.notify()
  }
  async check(automatic = false) {
    if (!this.configured || this.working || (automatic && !this.enabled)) return
    clearTimeout(this.firstCheck)
    this.staged = ''
    this.autoInstall = false
    this.checkedAt = Date.now()
    this.working = true
    this.progress = 'Checking GitHub Releases…'
    this.notify()
    try {
      const version = await invoke<string | null>('check_update')
      if (!version) {
        this.progress = 'You’re up to date.'
        return
      }
      if (automatic && !this.enabled) {
        this.progress = 'Automatic updates are off.'
        return
      }
      this.progress = 'Downloading and verifying ' + version + '…'
      this.notify()
      const staged = await invoke<string>('stage_update')
      if (staged !== version) throw new Error('The staged version changed. Check for updates again.')
      this.staged = staged
      this.autoInstall = automatic && this.enabled
      this.progress =
        'Verified ' + this.staged + (this.autoInstall ? ' · installs when you quit.' : ' · ready to install.')
    } catch (e) {
      this.progress = String(e)
    } finally {
      this.working = false
      this.notify()
    }
  }
  async install(restart: boolean) {
    if (!this.configured || this.working || !this.staged || (!restart && !(this.enabled && this.autoInstall)))
      return
    this.autoInstall = false
    this.staged = ''
    if (this.expired()) {
      this.progress = 'This update check has expired. Check again before installing.'
      this.notify()
      if (restart) throw new Error(this.progress)
      return
    }
    this.working = true
    this.progress = 'Starting the verified installer…'
    this.notify()
    try {
      await invoke('install_update', { restart })
    } catch (e) {
      this.progress = String(e)
      throw e
    } finally {
      this.working = false
      this.notify()
    }
  }
}
