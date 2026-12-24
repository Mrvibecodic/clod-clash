import { useState } from 'react'

import { useVisibility } from './use-visibility'

/**
 * Данные для экрана: пока окно свёрнуто, они стоят на месте и список под ними
 * не перерисовывается, а поток копит дальше. С возвратом — сразу свежие.
 */
export const useHeldOffScreen = <T>(live: T): T => {
  const onScreen = useVisibility()
  const [held, setHeld] = useState<{ data: T } | null>(null)

  if (onScreen) {
    if (held) setHeld(null)
    return live
  }
  if (!held) {
    setHeld({ data: live })
    return live
  }
  return held.data
}
