import useSWR from 'swr'

import { useProfiles } from '@/hooks/use-profiles'
import { useVerge } from '@/hooks/use-verge'
import { getProfileBackground } from '@/services/cmds'
import { PICTURE_FRESH_MS } from '@/utils/provider-image'

export const useProviderTheme = () => {
  const { verge } = useVerge()
  const { current } = useProfiles()

  const enabled = verge?.theme_setting?.provider_theme !== false
  const uid = enabled && current?.theme_background ? current.uid : undefined

  // Сменившийся фон перечитывает событие бэкенда `clod://profile-picture`
  // (`use-layout-events`): он шлёт его, когда картинка уже на диске.
  const { data: background } = useSWR(
    uid ? ['profileBackground', uid] : null,
    ([, id]) => getProfileBackground(id as string),
    { revalidateOnFocus: false, dedupingInterval: PICTURE_FRESH_MS },
  )

  if (!enabled) {
    return {
      accent: undefined,
      mode: undefined,
      background: undefined,
      hasBackground: false,
    }
  }
  return {
    accent: current?.theme_accent,
    mode: current?.theme_mode,
    background: uid ? (background ?? undefined) : undefined,
    hasBackground: uid !== undefined,
  }
}
