import {
  AddRoadRounded,
  ArrowForwardRounded,
  CloseRounded,
} from '@mui/icons-material'
import {
  alpha,
  Box,
  Button,
  IconButton,
  Menu,
  MenuItem,
  Snackbar,
  type Theme,
  useTheme,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import {
  Fragment,
  useCallback,
  useEffect,
  useImperativeHandle,
  useState,
  type ReactNode,
  type Ref,
} from 'react'
import { useTranslation } from 'react-i18next'
import { closeConnection } from 'tauri-plugin-mihomo-api'

import { RulesEditorViewer } from '@/components/profile/rules-editor-viewer'
import { useProfiles } from '@/hooks/use-profiles'
import { useClashConfigData } from '@/providers/app-data-context'
import { showNotice } from '@/services/notice-service'
import { connectionRules } from '@/utils/connection-rule'
import { hostForDisplay } from '@/utils/idn'
import parseTraffic, { parseSpeed } from '@/utils/parse-traffic'
import { nodeName } from '@/utils/proxy-label'

import { HostText, RuleText, SpeedText } from './connection-parts'
import { RelativeTime } from './connection-relative-time'
import { getConnectionHostParts } from './connection-row-view'
import { connTextSx, outboundClass } from './connection-text'

export interface ConnectionDetailRef {
  open: (id: string) => void
  close: () => void
}

interface Props {
  ref?: Ref<ConnectionDetailRef>
  activeConnections: IConnectionsItem[]
  closedConnections: IConnectionsItem[]
  onOpenChange?: (id: string | null) => void
}

export function ConnectionDetail({
  ref,
  activeConnections,
  closedConnections,
  onOpenChange,
}: Props) {
  const [detailId, setDetailId] = useState<string | null>(null)
  const theme = useTheme()
  const { current } = useProfiles()
  // Подписка запоминается при открытии: смена текущей не подменяет файл под
  // открытым редактором.
  const [ruleDraft, setRuleDraft] = useState<{
    profile: IProfileItem
    rule: string
  } | null>(null)
  const ruleProfile = current?.option?.rules ? current : undefined
  const { clashConfig } = useClashConfigData()
  const globalMode = clashConfig?.mode?.toLowerCase() === 'global'

  const active = detailId
    ? activeConnections.find((item) => item.id === detailId)
    : undefined
  const detail =
    active ??
    (detailId
      ? closedConnections.find((item) => item.id === detailId)
      : undefined)
  const closed = active === undefined
  const openId = detail ? detail.id : null

  useEffect(() => {
    onOpenChange?.(openId)
  }, [onOpenChange, openId])

  const onClose = useCallback(() => {
    setDetailId(null)
  }, [])

  useImperativeHandle(ref, () => ({
    open: (id: string) => setDetailId(id),
    close: onClose,
  }))

  return (
    <>
      <Snackbar
        anchorOrigin={{ vertical: 'bottom', horizontal: 'right' }}
        open={detail !== undefined}
        // Закрывают крестик и Esc: щелчок по другой строке открывает её.
        onClose={(_, reason) => {
          if (reason !== 'clickaway') onClose()
        }}
        sx={{
          '.MuiSnackbarContent-root': {
            width: 420,
            maxWidth: '100%',
            boxSizing: 'border-box',
            maxHeight: 'min(560px, calc(100vh - 96px))',
            overflowY: 'auto',
            alignItems: 'flex-start',
            px: 2,
            py: 1.25,
            borderRadius: '12px',
            backgroundColor: theme.palette.background.paper,
            backgroundImage: 'var(--Paper-overlay)',
            color: theme.palette.text.primary,
          },
          '.MuiSnackbarContent-message': { width: '100%', py: 0.5 },
        }}
        message={
          detail ? (
            <InnerConnectionDetail
              data={detail}
              closed={closed}
              onClose={onClose}
              globalMode={globalMode}
              onMakeRule={
                ruleProfile
                  ? (rule) => {
                      // Всплывашка лежит выше окон и закрыла бы кнопки редактора.
                      onClose()
                      setRuleDraft({ profile: ruleProfile, rule })
                    }
                  : undefined
              }
            />
          ) : null
        }
      />
      {ruleDraft ? (
        <RulesEditorViewer
          groupsUid={ruleDraft.profile.option?.groups ?? ''}
          mergeUid={ruleDraft.profile.option?.merge ?? ''}
          profileUid={ruleDraft.profile.uid}
          property={ruleDraft.profile.option?.rules ?? ''}
          open={true}
          draftRule={ruleDraft.rule}
          onClose={() => setRuleDraft(null)}
        />
      ) : null}
    </>
  )
}

interface InnerProps {
  data: IConnectionsItem
  closed: boolean
  onClose?: () => void
  globalMode: boolean
  /** Своих правил у подписки нет — создавать правило негде. */
  onMakeRule?: (rule: string) => void
}

const SectionTitle = ({ children }: { children: ReactNode }) => (
  <Box sx={{ mt: 1.75, mb: 0.75, fontSize: 12.5, fontWeight: 700 }}>
    {children}
  </Box>
)

const TrafficTile = ({
  label,
  total,
  speed,
  up,
}: {
  label: string
  total: number
  speed: number
  up?: boolean
}) => (
  <Box
    sx={({ palette }) => ({
      flex: 1,
      minWidth: 0,
      px: 1.5,
      py: 1,
      borderRadius: '8px',
      bgcolor: alpha(palette.text.primary, 0.045),
    })}
  >
    <Box
      sx={{
        fontSize: 11.5,
        fontWeight: 700,
        letterSpacing: '0.4px',
        textTransform: 'uppercase',
        color: 'text.secondary',
      }}
    >
      {label}
    </Box>
    <Box
      sx={{ fontSize: 17, fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}
    >
      {parseTraffic(total)}
    </Box>
    <Box sx={{ fontSize: 12.5, fontVariantNumeric: 'tabular-nums' }}>
      <SpeedText value={speed} text={parseSpeed(speed)} up={up} arrow />
    </Box>
  </Box>
)

const stepSx = ({ palette }: Theme) => ({
  display: 'inline-flex',
  alignItems: 'center',
  minWidth: 0,
  maxWidth: '100%',
  px: 1,
  py: 0.5,
  borderRadius: '8px',
  fontSize: 13,
  overflowWrap: 'anywhere',
  bgcolor: alpha(palette.text.primary, 0.07),
  '&.cc-step-last': {
    fontWeight: 600,
    bgcolor: alpha(palette.primary.main, 0.14),
  },
})

const InnerConnectionDetail = ({
  data,
  closed,
  onClose,
  globalMode,
  onMakeRule,
}: InnerProps) => {
  const { t } = useTranslation()
  const [ruleMenu, setRuleMenu] = useState<HTMLElement | null>(null)
  const rules = onMakeRule ? connectionRules(data, globalMode) : []
  const makeRule = (rule: string) => {
    setRuleMenu(null)
    onMakeRule?.(rule)
  }
  const { metadata } = data
  const steps = [...data.chains].reverse()
  const directLabel = t('shared.labels.direct')
  const Destination = metadata.destinationIP
    ? metadata.destinationIP
    : metadata.remoteDestination

  const information: { label: string; value: ReactNode; mono?: boolean }[] = [
    {
      label: t('connections.components.fields.process'),
      value: metadata.process,
    },
    {
      label: t('connections.components.fields.processPath'),
      value: metadata.processPath,
      mono: true,
    },
    {
      label: t('connections.components.fields.source'),
      value: `${metadata.sourceIP}:${metadata.sourcePort}`,
      mono: true,
    },
    {
      label: t('connections.components.fields.destination'),
      value: Destination,
      mono: true,
    },
    {
      label: t('connections.components.fields.destinationPort'),
      value: metadata.destinationPort,
      mono: true,
    },
  ]

  const onDelete = useLockFn(async () => {
    try {
      await closeConnection(data.id)
      onClose?.()
    } catch (err) {
      showNotice.error(err)
    }
  })

  return (
    <Box sx={[connTextSx, { userSelect: 'text', color: 'text.primary' }]}>
      <Box sx={{ display: 'flex', alignItems: 'flex-start', gap: 1 }}>
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <Box
            title={t('connections.components.fields.type')}
            sx={{ fontSize: 12, fontWeight: 600, color: 'text.secondary' }}
          >
            {metadata.network.toUpperCase()} · {metadata.type} ·{' '}
            <span title={t('connections.components.fields.time')}>
              <RelativeTime start={data.start} />
            </span>
          </Box>
          <Box
            className="cc-mono"
            title={t('connections.components.fields.host')}
            sx={{ fontSize: 15, fontWeight: 600, wordBreak: 'break-all' }}
          >
            <HostText {...getConnectionHostParts(metadata)} />
          </Box>
        </Box>
        <IconButton
          size="small"
          onClick={onClose}
          title={t('shared.actions.close')}
          aria-label={t('shared.actions.close')}
          sx={{ mt: -0.5, mr: -0.75 }}
        >
          <CloseRounded fontSize="small" />
        </IconButton>
      </Box>

      <SectionTitle>{t('connections.components.detail.traffic')}</SectionTitle>
      <Box sx={{ display: 'flex', gap: 1 }}>
        <TrafficTile
          label={t('shared.labels.downloaded')}
          total={data.download}
          speed={data.curDownload ?? 0}
        />
        <TrafficTile
          label={t('shared.labels.uploaded')}
          total={data.upload}
          speed={data.curUpload ?? 0}
          up
        />
      </Box>

      <SectionTitle>{t('connections.components.detail.route')}</SectionTitle>
      <Box
        sx={{
          display: 'flex',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 0.75,
        }}
      >
        {steps.map((step, i) => (
          <Fragment key={step}>
            {i > 0 ? (
              <ArrowForwardRounded
                sx={{ fontSize: 14, color: 'text.disabled' }}
              />
            ) : null}
            <Box
              component="span"
              className={`${i === steps.length - 1 ? 'cc-step-last' : ''} ${outboundClass(step)}`}
              sx={stepSx}
            >
              {nodeName(step, directLabel)}
            </Box>
          </Fragment>
        ))}
      </Box>

      <SectionTitle>{t('connections.components.fields.rule')}</SectionTitle>
      <RuleText
        rule={data.rule}
        payload={data.rulePayload}
        fallback={t('connections.components.rule.fallback')}
        wrap
      />

      <SectionTitle>{t('connections.components.detail.details')}</SectionTitle>
      <Box
        sx={{
          display: 'grid',
          gridTemplateColumns: 'minmax(110px, auto) minmax(0, 1fr)',
          gap: '6px 12px',
          fontSize: 13,
        }}
      >
        {information.map((each) => (
          <Fragment key={each.label}>
            <Box sx={{ color: 'text.secondary' }}>{each.label}</Box>
            <Box
              className={each.mono ? 'cc-mono' : undefined}
              sx={{ wordBreak: 'break-all' }}
            >
              {each.value || '—'}
            </Box>
          </Fragment>
        ))}
      </Box>

      {rules.length > 0 || !closed ? (
        <Box
          sx={{ mt: 2, display: 'flex', justifyContent: 'flex-end', gap: 1 }}
        >
          {rules.length > 0 ? (
            <Button
              variant="outlined"
              size="small"
              startIcon={<AddRoadRounded />}
              onClick={(event) =>
                rules.length === 1
                  ? makeRule(rules[0].rule)
                  : setRuleMenu(event.currentTarget)
              }
            >
              {t('connections.components.actions.makeRule')}
            </Button>
          ) : null}
          {!closed && (
            <Button
              variant="outlined"
              color="error"
              size="small"
              title={t('connections.components.actions.closeConnection')}
              onClick={onDelete}
            >
              {t('connections.components.actions.closeConnection')}
            </Button>
          )}
        </Box>
      ) : null}
      <Menu
        anchorEl={ruleMenu}
        open={!!ruleMenu}
        onClose={() => setRuleMenu(null)}
        anchorOrigin={{ vertical: 'top', horizontal: 'left' }}
        transformOrigin={{ vertical: 'bottom', horizontal: 'left' }}
        // Карточка — всплывашка, она выше обычных меню.
        sx={{ zIndex: ({ zIndex }) => zIndex.snackbar + 1 }}
      >
        {rules.map((item) => (
          <MenuItem
            key={item.kind}
            dense
            onClick={() => makeRule(item.rule)}
            sx={{ gap: 2, justifyContent: 'space-between' }}
          >
            <span>{t(`connections.components.ruleFrom.${item.kind}`)}</span>
            <Box
              component="span"
              className="cc-mono"
              sx={{
                maxWidth: 220,
                overflow: 'hidden',
                textOverflow: 'ellipsis',
                whiteSpace: 'nowrap',
                fontSize: 12.5,
                color: 'text.secondary',
              }}
            >
              {item.kind === 'domain' ? hostForDisplay(item.value) : item.value}
            </Box>
          </MenuItem>
        ))}
      </Menu>
    </Box>
  )
}
