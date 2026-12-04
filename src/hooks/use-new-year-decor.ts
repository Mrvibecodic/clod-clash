import { useNow } from '@/hooks/use-now'
import { useVerge } from '@/hooks/use-verge'
import { newYearDecorOn } from '@/utils/new-year'

const MINUTE = 60_000

export const useNewYearDecor = () => {
  const { verge } = useVerge()
  return newYearDecorOn(verge, useNow(MINUTE))
}
