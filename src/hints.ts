// Use a single tooltip outside the scrollable rails and tabs.
export function installHints() {
  const tip = document.createElement('div')
  tip.id = 'hint'
  tip.hidden = true
  tip.setAttribute('role', 'tooltip')
  document.body.append(tip)
  let timer = 0,
    current: HTMLElement | undefined
  function hide() {
    clearTimeout(timer)
    tip.hidden = true
    current?.removeAttribute('aria-describedby')
    current = undefined
  }
  function show(event: Event) {
    const button = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-hint]') : null
    if (!button || button === current || button.closest('dialog')) return
    hide()
    current = button
    timer = window.setTimeout(
      () => {
        if (!button.isConnected || document.querySelector('dialog[open]')) return hide()
        const [text, keys] = button.dataset.hint!.split(' · ')
        tip.textContent = text
        if (keys) {
          const k = document.createElement('kbd')
          k.textContent = keys
          tip.append(k)
        }
        tip.hidden = false
        button.setAttribute('aria-describedby', 'hint')
        const r = button.getBoundingClientRect()
        const side = button.closest('#rail')
        const x = side ? r.right + 9 : r.left + (r.width - tip.offsetWidth) / 2
        const y = side ? r.top + (r.height - tip.offsetHeight) / 2 : r.bottom + 6
        tip.style.left = Math.max(8, Math.min(innerWidth - tip.offsetWidth - 8, x)) + 'px'
        tip.style.top = (y + tip.offsetHeight > innerHeight - 6 ? r.top - tip.offsetHeight - 6 : y) + 'px'
      },
      event.type === 'focusin' ? 180 : 420,
    )
  }
  document.addEventListener('pointerover', show)
  document.addEventListener('focusin', (e) => {
    if ((e.target as Element)?.matches(':focus-visible')) show(e)
  })
  document.addEventListener('pointerout', (e) => {
    if (current && !current.contains(e.relatedTarget as Node | null)) hide()
  })
  for (const type of ['focusout', 'pointerdown', 'keydown', 'scroll'])
    document.addEventListener(type, hide, true)
  window.addEventListener('blur', hide)
  window.addEventListener('resize', hide)
  new MutationObserver(() => {
    if (current && !current.isConnected) hide()
  }).observe(document.getElementById('rail')!, { childList: true })
}
