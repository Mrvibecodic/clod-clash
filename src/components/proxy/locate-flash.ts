import { alpha, type Theme } from '@mui/material'
import { useSyncExternalStore } from 'react'

const FLASH_MS = 1600

let flash: { group: string; name: string; id: number } | null = null
let timer: ReturnType<typeof setTimeout> | undefined
const listeners = new Set<() => void>()

const notify = () => listeners.forEach((listener) => listener())

const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

/** Мигнуть узлом, к которому только что прокрутили «К выбранному узлу». */
export const flashLocated = (group: string, name: string) => {
  clearTimeout(timer)
  flash = { group, name, id: (flash?.id ?? 0) + 1 }
  notify()
  timer = setTimeout(() => {
    flash = null
    notify()
  }, FLASH_MS)
}

/** Номер идущей на этом узле вспышки; `undefined` — вспышки нет. */
export const useLocateFlash = (group: string, name: string) =>
  useSyncExternalStore(subscribe, () =>
    flash?.group === group && flash.name === name ? flash.id : undefined,
  )

// Две одинаковые анимации по очереди: повторное нажатие перезапускает вспышку.
export const locateFlashSx =
  (id: number | undefined) =>
  ({ palette: { primary } }: Theme) =>
    id === undefined
      ? {}
      : {
          animation: `${id % 2 ? 'clodLocateA' : 'clodLocateB'} 1.2s ease-out`,
          '@keyframes clodLocateA': {
            from: { outline: `2px solid ${alpha(primary.main, 0.9)}` },
            to: { outline: `2px solid ${alpha(primary.main, 0)}` },
          },
          '@keyframes clodLocateB': {
            from: { outline: `2px solid ${alpha(primary.main, 0.9)}` },
            to: { outline: `2px solid ${alpha(primary.main, 0)}` },
          },
          outlineOffset: -2,
        }
