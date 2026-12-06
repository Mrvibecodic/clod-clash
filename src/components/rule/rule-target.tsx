import { ArrowForwardRounded } from '@mui/icons-material'
import { Box } from '@mui/material'
import { useTranslation } from 'react-i18next'

import { outboundClass } from '@/components/connection/connection-text'
import { policyName } from '@/utils/rule-labels'

const NO_FLAGS: string[] = []

const policyColor = (policy: string) => {
  const policyClass = outboundClass(policy)
  return policyClass === 'cc-direct'
    ? 'success.main'
    : policyClass === 'cc-reject'
      ? 'error.main'
      : 'text.primary'
}

export const RuleTarget = ({
  policy,
  flags = NO_FLAGS,
}: {
  policy: string
  flags?: string[]
}) => {
  const { t } = useTranslation()
  return (
    <Box
      title={policyName(t, policy)}
      sx={{
        justifySelf: 'end',
        maxWidth: 200,
        display: 'flex',
        alignItems: 'center',
        gap: 0.75,
        fontSize: 13,
        color: 'text.secondary',
        whiteSpace: 'nowrap',
        overflow: 'hidden',
      }}
    >
      <ArrowForwardRounded sx={{ fontSize: 14, color: 'text.disabled' }} />
      <Box
        component="span"
        sx={{
          fontWeight: 600,
          color: policyColor(policy),
          overflow: 'hidden',
          textOverflow: 'ellipsis',
        }}
      >
        {policyName(t, policy)}
      </Box>
      {flags.length > 0 ? (
        <Box component="span" sx={{ color: 'text.disabled', fontSize: 11.5 }}>
          · {flags.join(' · ')}
        </Box>
      ) : null}
    </Box>
  )
}
