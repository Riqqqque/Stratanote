import { invoke } from '@tauri-apps/api/core'
import './backup.css'

type Version = { id: string; at: number; count: number; damaged?: boolean }
type Result = Version & { written: number; reused: number; path: string; branch: string; commit: string }
export function backups(
  root: string,
  flush: () => Promise<void>,
  status: (text: string) => void,
  setBusy: (v: boolean) => void,
) {
  const dialog = document.createElement('dialog')
  dialog.className = 'archive'
  dialog.setAttribute('aria-label', 'Backups and export')
  dialog.innerHTML = `<div class="heading"><h2>Backups and export</h2><button aria-label="Close" data-close>×</button></div>
 <p>Back up the open Markdown folder or recover an earlier version into a new folder. Requires Node.js 24.</p>
 <label>Destination<select name="provider"><option value="folder">Folder or Google Drive for desktop</option><option value="drive">Google Drive API</option><option value="webdav">WebDAV</option><option value="github">Private GitHub export</option></select></label>
 <div data-fields></div>
 <div data-password><label>Backup passphrase<input type="password" name="passphrase" autocomplete="new-password" placeholder="At least 12 characters"></label>
 <p>Keep this passphrase safe. It cannot be reset. Use one dedicated destination per vault.</p></div>
 <div class="controls"><button data-backup class="primary">Back up now</button><button data-history>Version history</button></div>
 <p role="status" aria-live="polite"></p><section></section>`
  document.body.append(dialog)
  const at = <T extends HTMLElement = HTMLElement>(s: string) => dialog.querySelector<T>(s)!
  const provider = at<HTMLSelectElement>('select')
  const feedback = at('[role=status]')
  const fields = at('[data-fields]')
  const list = at('section')
  const pass = at<HTMLInputElement>('[name=passphrase]')
  let busy = false
  function lock(on: boolean) {
    busy = on
    setBusy(on)
    for (const c of dialog.querySelectorAll<HTMLInputElement>('button,input,select')) c.disabled = on
  }
  async function job(fn: () => Promise<string>) {
    if (busy) return
    feedback.classList.remove('failure')
    lock(true)
    feedback.textContent = 'Working…'
    try {
      feedback.textContent = await fn()
    } catch (e) {
      feedback.textContent = String(e)
      feedback.classList.add('failure')
    } finally {
      lock(false)
    }
  }
  const options = () =>
    Object.fromEntries(
      [...fields.querySelectorAll('input')].map((i) => [i.name, i.type === 'checkbox' ? i.checked : i.value]),
    )
  const perform = <T = Result>(op: string, id?: string) =>
    invoke<T>('archive_action', {
      request: {
        op,
        id,
        provider: provider.value,
        root,
        passphrase: pass.value,
        options: options(),
      },
    })
  function clear() {
    list.replaceChildren()
    feedback.textContent = ''
    feedback.classList.remove('failure')
  }
  function field(label: string, name: string, secret = false) {
    const l = document.createElement('label'),
      input = document.createElement('input')
    input.type = secret ? 'password' : 'text'
    input.name = name
    input.spellcheck = false
    input.autocomplete = 'off'
    l.textContent = label
    l.append(input)
    fields.append(l)
    return input
  }
  function configure() {
    clear()
    fields.replaceChildren()
    pass.value = ''
    const github = provider.value === 'github'
    at('[data-password]').hidden = github
    at('[data-history]').hidden = github
    at('[data-backup]').hidden = !root
    at('[data-backup]').textContent = github ? 'Export Markdown' : 'Back up now'
    if (provider.value === 'folder') {
      const path = field('Dedicated backup folder', 'folder')
      path.readOnly = true
      path.placeholder = 'Choose a folder…'
      const select = document.createElement('button')
      select.textContent = 'Choose folder'
      select.onclick = () =>
        void job(async () => {
          const value = await invoke<string | null>('choose_backup_folder')
          if (value) {
            path.value = value
            clear()
          }
          return ''
        })
      path.onclick = () => select.click()
      fields.append(select)
    } else if (provider.value === 'webdav') {
      field('HTTPS collection URL', 'endpoint')
      field('Username', 'username')
      field('App password', 'password', true)
    } else if (github) {
      field('Private repository · owner/repository', 'repo')
      field('Repository access token', 'token', true)
      const warning = document.createElement('label')
      warning.className = 'confirm'
      const ack = document.createElement('input')
      ack.type = 'checkbox'
      ack.name = 'ack'
      warning.append(
        ack,
        'I understand that every Markdown note will be uploaded as plaintext to a new private branch.',
      )
      fields.append(warning)
    } else {
      field('Google Drive folder ID', 'folderId')
      field('OAuth access token', 'token', true)
    }
  }
  provider.onchange = configure
  if (!root) at<HTMLOptionElement>('option[value=github]').disabled = true
  dialog.oninput = clear
  at('[data-close]').onclick = () => dialog.close()
  dialog.oncancel = (e) => {
    if (busy) e.preventDefault()
  }
  dialog.onclose = () => {
    dialog.replaceChildren()
    dialog.remove()
  }
  at('[data-backup]').onclick = () =>
    void job(async () => {
      const github = provider.value === 'github'
      if (github && !at<HTMLInputElement>('[name=ack]').checked)
        throw Error('Confirm the plaintext export first.')
      await flush()
      const result = await perform(github ? 'export' : 'backup')
      list.replaceChildren()
      if (github)
        return (
          'Exported ' +
          result.count +
          ' notes to ' +
          result.branch +
          ' / ' +
          result.path +
          ' · commit ' +
          result.commit
        )
      const message = 'Last backup ' + new Date(result.at).toLocaleString()
      status(message)
      return (
        message +
        ' · ' +
        result.count +
        ' notes, ' +
        result.written +
        ' new objects, ' +
        result.reused +
        ' reused.'
      )
    })
  at('[data-history]').onclick = () =>
    void job(async () => {
      const versions = await perform<Version[]>('history')
      list.replaceChildren()
      for (const v of versions) {
        const row = document.createElement('div')
        row.className = 'version'
        const label = document.createElement('span')
        label.textContent = new Date(v.at).toLocaleString() + ' · ' + v.count + ' notes'
        row.append(label)
        if (v.damaged) {
          label.textContent = 'Damaged version · ' + v.id.slice(0, 8) + ' · unavailable'
          list.append(row)
          continue
        }
        for (const op of ['verify', 'restore']) {
          const button = document.createElement('button')
          button.textContent = op === 'verify' ? 'Verify' : 'Restore…'
          button.onclick = () =>
            void job(async () => {
              const result = await perform(op, v.id)
              return op === 'verify'
                ? 'Verified all ' + result.count + ' notes.'
                : 'Restored and verified ' + result.count + ' notes in ' + result.path
            })
          row.append(button)
        }
        list.append(row)
      }
      return versions.length ? 'Choose a version. Restore requires an empty folder.' : 'No versions yet.'
    })
  configure()
  dialog.showModal()
}
