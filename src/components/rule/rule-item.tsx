import { alpha, Box, type Theme } from '@mui/material'
import { useTranslation } from 'react-i18next'
import { Rule } from 'tauri-plugin-mihomo-api'

import { CodeChip, TypeChip } from '@/components/base'
import { RuleTarget } from '@/components/rule/rule-target'
import { ruleCode } from '@/utils/core-rules'
import { enumText } from '@/utils/plugin-enum'
import { pressable } from '@/utils/pressable'
import { ruleTypeName } from '@/utils/rule-labels'

interface Props {
  value: Rule & { lineNo: number }
  own: boolean
  onEdit?: () => void
}

const rowSx = ({ palette }: Theme) => ({
  display: 'grid',
  gridTemplateColumns: '40px 150px minmax(0, 1fr) auto',
  alignItems: 'center',
  columnGap: 1.25,
  minHeight: 44,
  boxSizing: 'border-box',
  py: 0.5,
  pl: 0.5,
  pr: 1.5,
  borderRadius: '10px',
  bgcolor: alpha(palette.text.primary, 0.045),
  transition: 'background-color 120ms cubic-bezier(0.2, 0, 0, 1)',
  '&:hover': { bgcolor: alpha(palette.text.primary, 0.08) },
  '&[data-own="true"]': {
    bgcolor: alpha(palette.text.primary, 0.07),
    boxShadow: `inset 3px 0 0 ${palette.success.main}`,
  },
  '&[data-editable="true"]': {
    cursor: 'pointer',
    '&:hover': { bgcolor: alpha(palette.text.primary, 0.1) },
  },
})

const ownChipSx = ({ palette }: Theme) => ({
  flex: 'none',
  px: 0.75,
  borderRadius: '5px',
  fontSize: 11,
  fontWeight: 600,
  lineHeight: 1.6,
  color: 'success.main',
  bgcolor: alpha(palette.success.main, 0.14),
})

const RuleItem = ({ value, own, onEdit }: Props) => {
  const { t } = useTranslation()
  const code = ruleCode(enumText(value.type))
  const setSize = code === 'RULE-SET' && value.size >= 0 ? value.size : null

  return (
    <div style={{ padding: '3px 0' }}>
      <Box
        sx={rowSx}
        data-own={own}
        data-editable={Boolean(onEdit)}
        onClick={onEdit}
        {...(onEdit ? pressable(onEdit) : {})}
      >
        <Box
          sx={{
            textAlign: 'right',
            fontSize: 12.5,
            color: 'text.disabled',
            fontVariantNumeric: 'tabular-nums',
          }}
        >
          {value.lineNo}
        </Box>

        <TypeChip
          title={ruleTypeName(t, code)}
          sx={{ justifySelf: 'start', maxWidth: '100%' }}
        >
          {code}
        </TypeChip>

        <Box
          sx={{ minWidth: 0, display: 'flex', alignItems: 'center', gap: 1 }}
        >
          <Box
            component="span"
            title={value.payload || undefined}
            sx={{
              minWidth: 0,
              fontFamily: 'monospace',
              fontSize: 13.5,
              whiteSpace: 'nowrap',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              userSelect: 'text',
            }}
          >
            {value.payload || '—'}
          </Box>
          {setSize !== null ? (
            <CodeChip title={t('rules.page.list.setSize')}>{setSize}</CodeChip>
          ) : null}
          {own ? (
            <Box
              component="span"
              sx={ownChipSx}
              title={onEdit ? t('rules.page.list.ownHint') : undefined}
            >
              {t('rules.page.list.own')}
            </Box>
          ) : null}
        </Box>

        <RuleTarget policy={value.proxy} />
      </Box>
    </div>
  )
}

export default RuleItem
