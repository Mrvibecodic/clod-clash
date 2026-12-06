import { EditNoteRounded } from '@mui/icons-material'
import { Box, Button, CircularProgress, Typography } from '@mui/material'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  BaseEmpty,
  BasePage,
  BaseSearchBox,
  VirtualList,
  type VirtualListHandle,
} from '@/components/base'
import { CoreStatus } from '@/components/home/core-status'
import { ScrollTopButton } from '@/components/layout/scroll-top-button'
import { isEditableRule } from '@/components/profile/rule-shapes'
import { RulesEditorViewer } from '@/components/profile/rules-editor-viewer'
import { ProviderButton } from '@/components/rule/provider-button'
import RuleItem from '@/components/rule/rule-item'
import { useProfiles } from '@/hooks/use-profiles'
import { useSystemState } from '@/hooks/use-system-state'
import { useVisibility } from '@/hooks/use-visibility'
import { useAppRefreshers, useRulesData } from '@/providers/app-data-context'
import { readProfileFile } from '@/services/cmds'
import { ownRuleRows, ownRulesOf, ruleCode } from '@/utils/core-rules'
import { emptyState } from '@/utils/empty-state'
import { errorReason } from '@/utils/error-explanation'
import { enumText } from '@/utils/plugin-enum'
import type { OwnRules, RuleEdit } from '@/utils/rule-edit'
import { policyName, ruleTypeName } from '@/utils/rule-labels'
import { parseYamlSafe } from '@/utils/yaml'

const NO_OWN_RULES: OwnRules = { prepend: [], append: [] }

const RulesPage = () => {
  const { t } = useTranslation()
  const { rules = [], rulesLoaded, rulesError } = useRulesData()
  const { isCoreDown } = useSystemState()
  const [searching, setSearching] = useState(false)
  const { refreshRules, refreshRuleProviders } = useAppRefreshers()
  const [match, setMatch] = useState(() => (_: string) => true)
  const virtuosoRef = useRef<VirtualListHandle>(null)
  const [showScrollTop, setShowScrollTop] = useState(false)
  const pageVisible = useVisibility()
  const { current } = useProfiles()
  const ownRulesUid = current?.option?.rules
  const [ownRules, setOwnRules] = useState<{ uid: string; own: OwnRules }>()
  // Подписка запоминается при открытии: смена текущей не подменяет файл под
  // открытым редактором.
  const [editor, setEditor] = useState<{
    profile: IProfileItem
    edit?: RuleEdit
  } | null>(null)

  // Правила перечитываются, когда окно показано: в трее список никому не нужен
  useEffect(() => {
    if (!pageVisible) return

    refreshRules()
    refreshRuleProviders()
  }, [refreshRules, refreshRuleProviders, pageVisible])

  // Свои правила перечитываются вместе со списком ядра: метки — к тому же
  // конфигу, что и строки.
  useEffect(() => {
    if (!ownRulesUid) return
    let cancelled = false
    readProfileFile(ownRulesUid)
      .then((text) => {
        if (!cancelled) {
          setOwnRules({
            uid: ownRulesUid,
            own: ownRulesOf(parseYamlSafe(text)),
          })
        }
      })
      .catch(() => {
        if (!cancelled) setOwnRules({ uid: ownRulesUid, own: NO_OWN_RULES })
      })
    return () => {
      cancelled = true
    }
  }, [ownRulesUid, rules])

  const ownRows = useMemo(
    () =>
      ownRulesUid && ownRules?.uid === ownRulesUid
        ? ownRuleRows(
            rules.map((rule) => ({
              type: enumText(rule.type),
              payload: rule.payload ?? '',
              proxy: rule.proxy,
            })),
            ownRules.own,
          )
        : new Map<number, RuleEdit>(),
    [rules, ownRules, ownRulesUid],
  )

  const searchable = useMemo(
    () =>
      rules.map((item, index) => {
        const type = enumText(item.type)
        const code = ruleCode(type)
        const payload = item.payload ?? ''
        return {
          // UI-only derived data; keep app context/SWR data immutable
          rule: { ...item, lineNo: index + 1 },
          // Адрес — ещё и отдельно: выражение с ^…$ находит его целиком.
          texts: [
            `${code},${payload},${policyName(t, item.proxy)}`,
            `${type},${payload},${policyName(t, item.proxy)}`,
            payload,
            ruleTypeName(t, code),
          ],
        }
      }),
    [rules, t],
  )

  const filteredRules = useMemo(
    () =>
      searchable
        .filter(({ texts }) => texts.some((text) => match(text)))
        .map(({ rule }) => rule),
    [searchable, match],
  )

  const empty = emptyState({
    coreDown: isCoreDown,
    failed: Boolean(rulesError),
    loading: !rulesLoaded,
    searching,
    hasData: rules.length > 0,
  })

  const handleScroll = useCallback((e: Event) => {
    setShowScrollTop((e.target as HTMLElement).scrollTop > 100)
  }, [])

  const scrollToTop = () => {
    virtuosoRef.current?.scrollTo({ top: 0, behavior: 'smooth' })
  }

  return (
    <BasePage
      full
      title={t('rules.page.title')}
      contentStyle={{
        height: '100%',
        display: 'flex',
        flexDirection: 'column',
        overflow: 'auto',
      }}
      header={
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 1 }}>
          <ProviderButton />
          {ownRulesUid && current ? (
            <Button
              variant="outlined"
              size="small"
              startIcon={<EditNoteRounded />}
              onClick={() => setEditor({ profile: current })}
            >
              {t('rules.page.actions.myRules')}
            </Button>
          ) : null}
        </Box>
      }
    >
      <Box
        sx={{
          pt: 1,
          mb: 0.5,
          mx: '10px',
          height: '36px',
          display: 'flex',
          alignItems: 'center',
          gap: 1.25,
        }}
      >
        <Box sx={{ flex: 1, minWidth: 0 }}>
          <BaseSearchBox
            onSearch={(match, state) => {
              setMatch(() => match)
              setSearching(state.text !== '')
            }}
          />
        </Box>
        {/* Ширина не зависит от числа: поле поиска не дёргается. */}
        <Typography
          color="text.secondary"
          sx={{
            flex: 'none',
            minWidth: 84,
            textAlign: 'right',
            fontSize: 12.5,
            whiteSpace: 'nowrap',
            fontVariantNumeric: 'tabular-nums',
          }}
        >
          {t('rules.modals.editor.list.total', { count: rules.length })}
        </Typography>
      </Box>

      {filteredRules && filteredRules.length > 0 ? (
        <>
          <VirtualList
            ref={virtuosoRef}
            count={filteredRules.length}
            estimateSize={50}
            renderItem={(i) => {
              const rule = filteredRules[i]
              const own = ownRows.get(rule.lineNo - 1)
              return (
                <RuleItem
                  value={rule}
                  own={own !== undefined}
                  onEdit={
                    own && current && isEditableRule(own.rule)
                      ? () => setEditor({ profile: current, edit: own })
                      : undefined
                  }
                />
              )
            }}
            style={{ flex: 1, padding: '0 10px' }}
            onScroll={handleScroll}
          />
          <ScrollTopButton onClick={scrollToTop} show={showScrollTop} />
        </>
      ) : empty === 'coreDown' ? (
        <Box sx={{ m: 'auto', px: 2 }}>
          <CoreStatus />
        </Box>
      ) : empty === 'failed' ? (
        <BaseEmpty
          textKey="rules.page.loadFailed"
          extra={
            <>
              <Typography
                variant="caption"
                sx={{ mt: 0.5, mb: 1, textAlign: 'center' }}
              >
                {errorReason(rulesError, t)}
              </Typography>
              <Button
                size="small"
                onClick={() => void refreshRules().catch(() => {})}
              >
                {t('shared.actions.retry')}
              </Button>
            </>
          }
        />
      ) : empty === 'loading' ? (
        <Box sx={{ m: 'auto' }}>
          <CircularProgress size={24} />
        </Box>
      ) : (
        <BaseEmpty
          textKey={
            empty === 'notFound'
              ? 'rules.modals.editor.list.notFound'
              : undefined
          }
        />
      )}
      {editor ? (
        <RulesEditorViewer
          groupsUid={editor.profile.option?.groups ?? ''}
          mergeUid={editor.profile.option?.merge ?? ''}
          profileUid={editor.profile.uid}
          property={editor.profile.option?.rules ?? ''}
          open={true}
          editRule={editor.edit}
          onClose={() => setEditor(null)}
        />
      ) : null}
    </BasePage>
  )
}

export default RulesPage
