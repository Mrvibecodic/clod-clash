import PowerSettingsNewRoundedIcon from '@mui/icons-material/PowerSettingsNewRounded'
import { Box, CircularProgress, Typography, alpha } from '@mui/material'
import { useTranslation } from 'react-i18next'

import { ConnectUptime } from '@/components/home/connect-uptime'
import { ButtonHat, ButtonStars } from '@/components/home/new-year/decor'
import { toneText } from '@/pages/_theme'
import type { ConnectState } from '@/utils/connect-state'

interface Props {
  state: ConnectState
  errorText?: string
  compact?: boolean
  onToggle: () => void
}

const SIZE = 160
const BORDER = 2
const COMPACT_SIZE = 124

/** Ширина ореола вокруг кнопки; Главная держит под него место сверху. */
export const CONNECT_RING = 10

export const ConnectButton = ({
  state,
  errorText,
  compact,
  onToggle,
}: Props) => {
  const { t } = useTranslation()
  const size = compact ? COMPACT_SIZE : SIZE
  const iconSize = compact ? 50 : 64

  const palette = {
    off: 'text.disabled',
    connecting: 'info.main',
    disconnecting: 'info.main',
    on: 'success.main',
    error: 'error.main',
  } as const
  const color = palette[state]

  const bgKey = {
    off: 'primary',
    connecting: 'info',
    disconnecting: 'info',
    on: 'success',
    error: 'error',
  } as const

  const tone = bgKey[state]
  const textTone = tone === 'primary' ? undefined : tone

  const label = {
    off: t('home.components.connect.states.off'),
    connecting: t('home.components.connect.states.connecting'),
    disconnecting: t('home.components.connect.states.disconnecting'),
    on: t('home.components.connect.states.on'),
    error: t('home.components.connect.states.error'),
  }[state]

  return (
    <Box
      data-connect-anchor=""
      sx={{
        position: 'relative',
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        gap: 1,
      }}
    >
      <ButtonStars size={size} />
      <Box
        component="button"
        type="button"
        aria-label={label}
        aria-pressed={state === 'on'}
        onClick={onToggle}
        sx={(theme) => ({
          position: 'relative',
          width: size,
          height: size,
          borderRadius: '50%',
          border: `${BORDER}px solid ${theme.palette.divider}`,
          borderColor: color,
          background:
            state === 'on'
              ? `linear-gradient(160deg, ${alpha(
                  theme.palette.success.main,
                  0.22,
                )}, ${alpha(theme.palette.success.main, 0.1)})`
              : alpha(theme.palette[bgKey[state]].main, 0.06),
          boxShadow:
            state === 'on'
              ? `0 0 0 ${CONNECT_RING}px ${alpha(
                  theme.palette.success.main,
                  0.1,
                )}, 0 14px 34px ${alpha(theme.palette.success.main, 0.28)}`
              : state === 'connecting' || state === 'disconnecting'
                ? `0 0 0 ${CONNECT_RING}px ${alpha(theme.palette.info.main, 0.08)}`
                : 'none',
          color,
          cursor: 'pointer',
          opacity: 1,
          display: 'flex',
          flexDirection: 'column',
          alignItems: 'center',
          justifyContent: 'center',
          transition: theme.transitions.create(
            [
              'transform',
              'opacity',
              'border-color',
              'background',
              'box-shadow',
            ],
            { duration: theme.transitions.duration.short },
          ),
          '&:hover': { transform: 'scale(1.03)' },
          '&:active': { transform: 'scale(0.97)' },
          '@keyframes clodPulse': {
            '0%': { transform: 'scale(1)', opacity: 1 },
            '50%': { transform: 'scale(1.04)', opacity: 0.75 },
            '100%': { transform: 'scale(1)', opacity: 1 },
          },
          animation:
            state === 'connecting' || state === 'disconnecting'
              ? 'clodPulse 1.4s ease-in-out infinite'
              : 'none',
          '@media (prefers-reduced-motion: reduce)': { animation: 'none' },
        })}
      >
        {state === 'connecting' || state === 'disconnecting' ? (
          <CircularProgress size={compact ? 44 : 56} color="inherit" />
        ) : state === 'on' ? (
          <ConnectUptime iconSize={iconSize} compact={compact} />
        ) : (
          <PowerSettingsNewRoundedIcon sx={{ fontSize: iconSize }} />
        )}
        <ButtonHat size={size} border={BORDER} />
      </Box>

      {/* clod: состояние словами во всех состояниях, при подключении —
          «Подключено»; таймер сессии — на самой кнопке. Отступ сверху —
          чтобы строка не липла к ореолу кнопки; снизу пустоты нет: режим
          под ней — часть той же группы. */}
      <Box sx={{ mt: 1.25 }}>
        <Typography
          variant="subtitle1"
          sx={{
            color: textTone ? toneText(textTone) : 'text.secondary',
            fontWeight: 600,
          }}
        >
          {label}
        </Typography>
      </Box>

      {state === 'error' && errorText ? (
        <Typography
          variant="body2"
          color="error"
          sx={{ maxWidth: 320, textAlign: 'center' }}
        >
          {errorText}
        </Typography>
      ) : null}
    </Box>
  )
}
