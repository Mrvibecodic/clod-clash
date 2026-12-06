import { useSortable } from '@dnd-kit/sortable'
import { CSS } from '@dnd-kit/utilities'
import {
  ArrowForwardRounded,
  DeleteRounded,
  DragIndicatorRounded,
  EditRounded,
  UndoRounded,
} from '@mui/icons-material'
import { alpha, Box, IconButton, Tooltip } from '@mui/material'
import { useTranslation } from 'react-i18next'

import { TypeChip } from '@/components/base'
import { outboundClass } from '@/components/connection/connection-text'
import { seqActionLabelKey } from '@/components/profile/seq-action-label'
import { splitRule } from '@/utils/rule-edit'
import { policyName, ruleTypeName } from '@/utils/rule-labels'

interface Props {
  type: 'prepend' | 'original' | 'delete' | 'append'
  ruleRaw: string
  onDelete: () => void
  /** Нет — правило не открывается в форме (свои правила другого вида). */
  onEdit?: () => void
  selected?: boolean
}

export const RuleItem = (props: Props) => {
  const { type, ruleRaw, onDelete, onEdit, selected = false } = props
  const { t } = useTranslation()
  const sortable = type === 'prepend' || type === 'append'
  const {
    type: ruleType,
    content: ruleContent,
    policy: proxyPolicy,
    noResolve,
  } = splitRule(ruleRaw)

  const $sortable = useSortable({ id: ruleRaw })

  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = sortable
    ? $sortable
    : {
        attributes: {},
        listeners: {},
        setNodeRef: undefined,
        transform: null,
        transition: undefined,
        isDragging: false,
      }

  const deleted = type === 'delete'
  const policyClass = outboundClass(proxyPolicy)
  const policyColor =
    policyClass === 'cc-direct'
      ? 'success.main'
      : policyClass === 'cc-reject'
        ? 'error.main'
        : 'text.primary'
  const actionLabel = t(seqActionLabelKey(deleted, sortable))
  const editLabel = t('rules.modals.editor.list.actions.edit')

  return (
    <Box
      ref={setNodeRef}
      data-selected={selected}
      onClick={onEdit}
      sx={({ palette }) => ({
        display: 'grid',
        gridTemplateColumns: `18px 136px minmax(0, 1fr) auto ${onEdit ? 72 : 34}px`,
        alignItems: 'center',
        columnGap: 1.25,
        minHeight: 44,
        my: 0.5,
        pl: 1,
        pr: 0.75,
        borderRadius: '10px',
        bgcolor: deleted
          ? alpha(palette.error.main, 0.12)
          : alpha(palette.text.primary, sortable ? 0.07 : 0.04),
        boxShadow: sortable
          ? `inset 3px 0 0 ${palette.success.main}`
          : undefined,
        transform: CSS.Transform.toString(transform),
        transition: [
          transition,
          'background-color 120ms cubic-bezier(0.2, 0, 0, 1)',
        ]
          .filter(Boolean)
          .join(', '),
        ...(onEdit
          ? {
              cursor: 'pointer',
              '&:hover': { bgcolor: alpha(palette.text.primary, 0.1) },
            }
          : {}),
        '&[data-selected="true"]': {
          bgcolor: alpha(palette.primary.main, 0.14),
          boxShadow: `inset 3px 0 0 ${palette.primary.main}`,
        },
        zIndex: isDragging ? 1 : undefined,
        position: 'relative',
      })}
    >
      {sortable ? (
        <Box
          {...attributes}
          {...listeners}
          onClick={(e) => e.stopPropagation()}
          sx={{ display: 'flex', cursor: 'grab', color: 'text.disabled' }}
        >
          <DragIndicatorRounded sx={{ fontSize: 18 }} />
        </Box>
      ) : (
        <span />
      )}

      <TypeChip
        title={ruleTypeName(t, ruleType)}
        sx={{ justifySelf: 'start', maxWidth: '100%' }}
      >
        {ruleType}
      </TypeChip>

      <Box
        sx={{
          minWidth: 0,
          display: 'flex',
          alignItems: 'center',
          gap: 1,
        }}
      >
        <Box
          component="span"
          title={ruleContent || '-'}
          sx={{
            minWidth: 0,
            fontFamily: 'monospace',
            fontSize: 13.5,
            whiteSpace: 'nowrap',
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            textDecoration: deleted ? 'line-through' : undefined,
            color: deleted ? 'text.secondary' : 'text.primary',
          }}
        >
          {ruleContent || '—'}
        </Box>
        {deleted ? (
          <Box
            component="span"
            sx={({ palette }) => ({
              flex: 'none',
              px: 0.75,
              borderRadius: '5px',
              fontSize: 11,
              fontWeight: 600,
              color: 'error.main',
              bgcolor: alpha(palette.error.main, 0.14),
            })}
          >
            {t('rules.modals.editor.list.willDelete')}
          </Box>
        ) : null}
      </Box>

      <Box
        title={proxyPolicy}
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
            color: policyColor,
            overflow: 'hidden',
            textOverflow: 'ellipsis',
          }}
        >
          {policyName(t, proxyPolicy)}
        </Box>
        {noResolve ? (
          <Box component="span" sx={{ color: 'text.disabled', fontSize: 11.5 }}>
            · no-resolve
          </Box>
        ) : null}
      </Box>

      <Box sx={{ display: 'flex', justifyContent: 'flex-end' }}>
        {onEdit ? (
          <Tooltip title={editLabel}>
            <IconButton
              size="small"
              aria-label={editLabel}
              onClick={(e) => {
                e.stopPropagation()
                onEdit()
              }}
              sx={{ color: selected ? 'primary.main' : 'text.secondary' }}
            >
              <EditRounded fontSize="small" />
            </IconButton>
          </Tooltip>
        ) : null}
        <Tooltip title={actionLabel}>
          <IconButton
            size="small"
            aria-label={actionLabel}
            onClick={(e) => {
              e.stopPropagation()
              onDelete()
            }}
            sx={{ color: deleted ? 'error.main' : 'text.secondary' }}
          >
            {deleted ? (
              <UndoRounded fontSize="small" />
            ) : (
              <DeleteRounded fontSize="small" />
            )}
          </IconButton>
        </Tooltip>
      </Box>
    </Box>
  )
}
