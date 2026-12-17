import { pageIsUp } from '@/services/cmds'

let removed = false

export const hideInitialOverlay = (): number | undefined => {
  if (removed) return undefined
  removed = true

  pageIsUp().catch((error) => {
    console.error('[Экран загрузки] Бэкенд не узнал об интерфейсе:', error)
  })

  const overlay = document.getElementById('initial-loading-overlay')
  if (!overlay) return undefined

  overlay.dataset.hidden = 'true'

  const timer = window.setTimeout(() => overlay.remove(), 200)
  return timer
}
