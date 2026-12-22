import { alpha, Box, useTheme } from '@mui/material'
import { type ReactNode, useMemo } from 'react'

import { useNewYearDecor } from '@/hooks/use-new-year-decor'
import { useProviderTheme } from '@/hooks/use-provider-theme'
import { useVisibility } from '@/hooks/use-visibility'

import { NewYearContext, newYearPalette } from './palette'
import { NewYearBackdrop } from './scene'

export const NewYearHome = ({ children }: { children: ReactNode }) => {
  const on = useNewYearDecor()
  const theme = useTheme()
  const visible = useVisibility()
  const { hasBackground } = useProviderTheme()
  const mode = theme.palette.mode
  const palette = useMemo(() => (on ? newYearPalette(mode) : null), [on, mode])
  const scenery = palette !== null && !hasBackground
  const play = visible ? 'running' : 'paused'

  return (
    <NewYearContext value={palette}>
      <Box
        sx={[
          { position: 'relative', height: '100%', isolation: 'isolate' },
          scenery && {
            '--clod-surface': alpha(
              theme.palette.background.paper,
              mode === 'dark' ? 0.62 : 0.6,
            ),
            '--clod-surface-blur': 'blur(3px)',
          },
          palette !== null && {
            '@keyframes clodNyBulb': {
              '0%, 100%': { opacity: 1 },
              '50%': { opacity: 0.2 },
            },
            '@keyframes clodNySpark': {
              '0%, 100%': { opacity: 1 },
              '50%': { opacity: 0.45 },
            },
            // Ступени по 0,1 с, как и задержки (`tenths`): плавный ход
            // перерисовывал бы Главную на каждый кадр.
            '& .clod-ny-bulb': {
              animation: 'clodNyBulb 2.8s steps(14) infinite',
              animationPlayState: play,
            },
            '& .clod-ny-spark': {
              animation: 'clodNySpark 3.2s steps(16) infinite',
              animationPlayState: play,
            },
            '@media (prefers-reduced-motion: reduce)': {
              '& .clod-ny-bulb, & .clod-ny-spark': { animation: 'none' },
            },
          },
        ]}
      >
        {scenery ? <NewYearBackdrop palette={palette} /> : null}
        {children}
      </Box>
    </NewYearContext>
  )
}
