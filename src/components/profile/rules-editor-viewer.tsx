import {
  DndContext,
  DragEndEvent,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
} from '@dnd-kit/core'
import { SortableContext, sortableKeyboardCoordinates } from '@dnd-kit/sortable'
import { AddRounded, CheckRounded } from '@mui/icons-material'
import {
  Autocomplete,
  Box,
  Button,
  Checkbox,
  createFilterOptions,
  Dialog,
  DialogActions,
  DialogContent,
  DialogTitle,
  FormControlLabel,
  Stack,
  TextField,
  ToggleButton,
  ToggleButtonGroup,
  Typography,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import {
  type KeyboardEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import { useTranslation } from 'react-i18next'
import { getConnections } from 'tauri-plugin-mihomo-api'

import {
  BaseLoadingOverlay,
  BaseSearchBox,
  FormField,
  MonacoEditor,
  StickyVirtualList,
  type StickyVirtualListHandle,
} from '@/components/base'
import { EditorModeSwitch } from '@/components/profile/editor-mode-switch'
import { ReadFailureNote } from '@/components/profile/read-failure-note'
import { RuleItem } from '@/components/profile/rule-item'
import { isEditableRule, RULE_TYPES } from '@/components/profile/rule-shapes'
import { seenConnections } from '@/hooks/use-connection-data'
import { useSeqDocument } from '@/hooks/use-seq-document'
import { NARROW } from '@/pages/_theme'
import { readProfileFile } from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import type { TranslationKey } from '@/types/generated/i18n-keys'
import { dismissUnlessDirty } from '@/utils/dialog-dismiss'
import type { EditorReadFailure } from '@/utils/editor-save'
import { processNames } from '@/utils/process-names'
import { readEachFile } from '@/utils/profile-files'
import { BUILTIN_RULE_POLICIES } from '@/utils/proxy-groups'
import {
  buildRule,
  isDuplicateRule,
  placeRule,
  type RuleEdit,
  type RulePosition,
  ruleForm,
  ruleValue,
  splitRule,
} from '@/utils/rule-edit'
import { isBuiltinPolicy, policyName, ruleTypeName } from '@/utils/rule-labels'
import { applySeq } from '@/utils/seq-apply'
import { EMPTY_SEQ_LISTS } from '@/utils/seq-unsaved'
import { parseYamlSafe } from '@/utils/yaml'

interface Props {
  groupsUid: string
  mergeUid: string
  profileUid: string
  property: string
  open: boolean
  /** Своё правило, которое открыть сразу в форме. */
  editRule?: RuleEdit
  /** Новое правило, заранее набранное в форме. */
  draftRule?: string
  onClose: () => void
}

const isRule = (item: unknown) => typeof item === 'string'

const SUB_RULE = 'SUB-RULE'
const PROCESS_NAME = 'PROCESS-NAME'

// Значение правила, открытого на правку, — среди вариантов, даже если списка
// ещё нет или в нём такого имени уже нет.
const withCurrent = (options: string[], value: string) =>
  !value || options.includes(value) ? options : [...options, value]

type RuleType = (typeof RULE_TYPES)[number]
type Section = 'prepend' | 'original' | 'append'
// Заголовки разделов — отдельные строки списка: они залипают вверху, пока
// раздел на экране.
type Entry =
  | { kind: 'header'; section: Section }
  | { kind: 'prepend' }
  | { kind: 'rule'; rule: string }
  | { kind: 'append' }

const CodeHint = ({ children }: { children: ReactNode }) => (
  <Box
    component="span"
    sx={{
      flex: 'none',
      fontFamily: 'monospace',
      fontSize: 12,
      color: 'text.secondary',
      whiteSpace: 'nowrap',
    }}
  >
    {children}
  </Box>
)

const SectionHeader = ({
  title,
  count,
  hint,
}: {
  title: string
  count: number
  hint: string
}) => (
  <Stack
    direction="row"
    sx={{ alignItems: 'baseline', gap: 1, pt: 1.25, pb: 0.5, px: 0.25 }}
  >
    <Typography sx={{ fontSize: 12.5, fontWeight: 700 }}>{title}</Typography>
    <Typography sx={{ fontSize: 12.5, fontWeight: 600 }} color="text.secondary">
      {count}
    </Typography>
    <Typography sx={{ fontSize: 12.5, ml: 'auto' }} color="text.secondary">
      {hint}
    </Typography>
  </Stack>
)

export const RulesEditorViewer = (props: Props) => {
  const {
    groupsUid,
    mergeUid,
    profileUid,
    property,
    open,
    editRule,
    draftRule,
    onClose,
  } = props
  const { t } = useTranslation()

  const {
    loading,
    ready,
    text,
    setText,
    visualization,
    toggleVisualization,
    prependSeq,
    setPrependSeq,
    appendSeq,
    setAppendSeq,
    deleteSeq,
    setDeleteSeq,
    baseline,
    reset,
    dirty,
    save,
  } = useSeqDocument<string>(property, open, { isItem: isRule })
  const [match, setMatch] = useState(() => (_: string) => true)
  const [searching, setSearching] = useState(false)

  const [opened] = useState(() => {
    const raw = editRule?.rule ?? draftRule
    const form = raw ? ruleForm(raw, RULE_TYPES) : null
    return form ? { form, edit: editRule } : null
  })
  const [ruleType, setRuleType] = useState<RuleType>(
    opened?.form.shape ?? RULE_TYPES[0],
  )
  const [ruleContent, setRuleContent] = useState(opened?.form.content ?? '')
  const [noResolve, setNoResolve] = useState(opened?.form.noResolve ?? false)
  // Цель SUB-RULE — подправило подписки, у остальных — группа или встроенная
  // политика. Выбор у каждой своей: смена типа не теряет ни один из них.
  const openedSubRule = opened?.form.shape.name === SUB_RULE
  const [groupTarget, setGroupTarget] = useState<string>(
    (!openedSubRule && opened?.form.policy) || BUILTIN_RULE_POLICIES[0],
  )
  const [subRuleTarget, setSubRuleTarget] = useState<string>(
    (openedSubRule && opened?.form.policy) || '',
  )
  const [position, setPosition] = useState<RulePosition>(
    opened?.edit?.position ?? 'prepend',
  )
  const [editing, setEditing] = useState<RuleEdit | null>(opened?.edit ?? null)
  // Место для новых правил, выбранное до правки: правка его не меняет.
  const [addPosition, setAddPosition] = useState<RulePosition>('prepend')
  const [tried, setTried] = useState(false)
  const [proxyPolicyList, setProxyPolicyList] = useState<string[]>([])
  const [ruleList, setRuleList] = useState<string[]>([])
  const [ruleSetList, setRuleSetList] = useState<string[]>([])
  const [subRuleList, setSubRuleList] = useState<string[]>([])
  const [processList, setProcessList] = useState<string[]>([])
  const [processListOpen, setProcessListOpen] = useState(false)
  const [profileLoaded, setProfileLoaded] = useState(false)
  const [readFailure, setReadFailure] = useState<EditorReadFailure | null>(null)

  const filteredPrependSeq = useMemo(
    () => prependSeq.filter((rule) => match(rule)),
    [prependSeq, match],
  )
  const filteredRuleList = useMemo(
    () => ruleList.filter((rule) => match(rule)),
    [ruleList, match],
  )
  const filteredAppendSeq = useMemo(
    () => appendSeq.filter((rule) => match(rule)),
    [appendSeq, match],
  )

  const entries = useMemo(() => {
    const list: Entry[] = []
    if (!searching || filteredPrependSeq.length > 0) {
      list.push({ kind: 'header', section: 'prepend' }, { kind: 'prepend' })
    }
    if (filteredRuleList.length > 0) {
      list.push({ kind: 'header', section: 'original' })
      for (const rule of filteredRuleList) list.push({ kind: 'rule', rule })
    }
    if (filteredAppendSeq.length > 0) {
      list.push({ kind: 'header', section: 'append' }, { kind: 'append' })
    }
    return list
  }, [searching, filteredPrependSeq, filteredRuleList, filteredAppendSeq])

  const filterRuleTypes = useMemo(
    () =>
      createFilterOptions<RuleType>({
        stringify: (option) =>
          `${ruleTypeName(t, option.name)} ${option.name} ${t(
            `rules.modals.editor.ruleGroups.${option.group}`,
          )}`,
      }),
    [t],
  )
  const filterPolicies = useMemo(
    () =>
      createFilterOptions<string>({
        stringify: (option) => `${policyName(t, option)} ${option}`,
      }),
    [t],
  )

  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: { distance: 8 },
    }),
    useSensor(KeyboardSensor, {
      coordinateGetter: sortableKeyboardCoordinates,
    }),
  )
  const reorder = (list: string[], startIndex: number, endIndex: number) => {
    const result = Array.from(list)
    const [removed] = result.splice(startIndex, 1)
    result.splice(endIndex, 0, removed)
    return result
  }
  const onPrependDragEnd = async (event: DragEndEvent) => {
    const { active, over } = event
    if (over) {
      if (active.id !== over.id) {
        const activeIndex = prependSeq.indexOf(active.id.toString())
        const overIndex = prependSeq.indexOf(over.id.toString())
        setPrependSeq(reorder(prependSeq, activeIndex, overIndex))
      }
    }
  }
  const onAppendDragEnd = async (event: DragEndEvent) => {
    const { active, over } = event
    if (over) {
      if (active.id !== over.id) {
        const activeIndex = appendSeq.indexOf(active.id.toString())
        const overIndex = appendSeq.indexOf(over.id.toString())
        setAppendSeq(reorder(appendSeq, activeIndex, overIndex))
      }
    }
  }

  const stopEditing = () => {
    if (editing) setPosition(addPosition)
    setEditing(null)
    setRuleContent('')
    setTried(false)
  }

  const startEditing = (kind: RulePosition, item: string) => {
    const form = ruleForm(item, RULE_TYPES)
    if (!form || isEdited(kind, item)) return
    // Набранное в форме не пропадает: встаёт в список, как по кнопке формы.
    if (pendingRule) {
      if (ruleError) {
        setTried(true)
        return
      }
      setPrependSeq(nextPrepend)
      setAppendSeq(nextAppend)
    }
    if (!editing) setAddPosition(position)
    setRuleType(form.shape)
    setRuleContent(form.content)
    if (form.shape.name === SUB_RULE) setSubRuleTarget(form.policy)
    else setGroupTarget(form.policy)
    setNoResolve(form.noResolve)
    setPosition(kind)
    setEditing({ position: kind, rule: item })
    setTried(false)
  }

  const isEdited = (kind: RulePosition, item: string) =>
    editing?.position === kind && editing.rule === item

  const renderSortable = (
    kind: RulePosition,
    items: string[],
    onDragEnd: (event: DragEndEvent) => void,
    onRemove: (item: string) => void,
  ) => (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      onDragEnd={onDragEnd}
    >
      <SortableContext items={items}>
        {items.map((item) => (
          <RuleItem
            key={item}
            type={kind}
            ruleRaw={item}
            selected={isEdited(kind, item)}
            onEdit={
              isEditableRule(item) ? () => startEditing(kind, item) : undefined
            }
            onDelete={() => {
              if (isEdited(kind, item)) stopEditing()
              onRemove(item)
            }}
          />
        ))}
      </SortableContext>
    </DndContext>
  )

  const sectionCount: Record<Section, number> = {
    prepend: prependSeq.length,
    original: ruleList.length,
    append: appendSeq.length,
  }

  const renderHeader = (entry: Entry) =>
    entry.kind === 'header' ? (
      <SectionHeader
        title={t(`rules.modals.editor.list.sections.${entry.section}`)}
        count={sectionCount[entry.section]}
        hint={t(`rules.modals.editor.list.hints.${entry.section}`)}
      />
    ) : null

  const renderItem = (entry: Entry): ReactNode => {
    if (entry.kind === 'prepend') {
      return filteredPrependSeq.length > 0 ? (
        renderSortable(
          'prepend',
          filteredPrependSeq,
          onPrependDragEnd,
          (item) => setPrependSeq(prependSeq.filter((v) => v !== item)),
        )
      ) : (
        <Box
          sx={{
            my: 0.5,
            px: 1.5,
            py: 1.25,
            border: '1px dashed',
            borderColor: 'divider',
            borderRadius: '10px',
            fontSize: 13,
            color: 'text.secondary',
          }}
        >
          {t('rules.modals.editor.list.emptyPrepend')}
        </Box>
      )
    }
    if (entry.kind === 'append') {
      return renderSortable(
        'append',
        filteredAppendSeq,
        onAppendDragEnd,
        (item) => setAppendSeq(appendSeq.filter((v) => v !== item)),
      )
    }
    if (entry.kind !== 'rule') return null
    const deleted = deleteSeq.includes(entry.rule)
    return (
      <RuleItem
        type={deleted ? 'delete' : 'original'}
        ruleRaw={entry.rule}
        onDelete={() =>
          setDeleteSeq((prev) =>
            deleted
              ? prev.filter((v) => v !== entry.rule)
              : [...prev, entry.rule],
          )
        }
      />
    )
  }

  const fetchProfile = useCallback(async () => {
    const {
      texts: [data, groupsData, mergeData],
      failure,
    } = await readEachFile([profileUid, groupsUid, mergeUid], readProfileFile)
    setReadFailure(failure)

    const origin = parseYamlSafe(data) as {
      rules?: string[]
      'proxy-groups'?: IProxyGroupConfig[]
      'rule-providers'?: Record<string, unknown>
      'sub-rules'?: Record<string, unknown>
    } | null
    const merge = parseYamlSafe(mergeData) as {
      'rule-providers'?: Record<string, unknown>
      'sub-rules'?: Record<string, unknown>
    } | null
    const groups = applySeq(
      origin?.['proxy-groups'] || [],
      parseYamlSafe(groupsData),
    )
    const ruleSet = Object.assign(
      {},
      origin?.['rule-providers'] || {},
      merge?.['rule-providers'] || {},
    )
    const subRule = Object.assign(
      {},
      origin?.['sub-rules'] || {},
      merge?.['sub-rules'] || {},
    )
    // Группы подписки — первыми: список политик показывает их под своим
    // заголовком, а встроенные — под своим.
    setProxyPolicyList(
      groups
        .map((group: any) => group.name as string)
        .concat(BUILTIN_RULE_POLICIES),
    )
    setRuleSetList(Object.keys(ruleSet))
    setSubRuleList(Object.keys(subRule))
    setRuleList(origin?.rules || [])
    setProfileLoaded(true)
  }, [groupsUid, mergeUid, profileUid])

  useEffect(() => {
    if (!open) return
    fetchProfile()
  }, [fetchProfile, open])

  // Программы — из соединений, которые окно уже видело, и из идущих сейчас.
  const processRule = ruleType.name === PROCESS_NAME
  useEffect(() => {
    if (!open || !processRule) return
    let cancelled = false
    const seen = seenConnections()
    getConnections()
      .then((live) => live.connections ?? [])
      .catch(() => [])
      .then((live) => {
        if (!cancelled) setProcessList(processNames([...seen, ...live]))
      })
    return () => {
      cancelled = true
    }
  }, [open, processRule])

  // Открыли с правилом — список прокручивается к его разделу.
  const listRef = useRef<StickyVirtualListHandle>(null)
  const scrollToRef = useRef(opened?.edit?.position)
  useEffect(() => {
    const target = scrollToRef.current
    if (!target || !ready || !profileLoaded) return
    const index = entries.findIndex((entry) => entry.kind === target)
    if (index < 0) return
    scrollToRef.current = undefined
    listRef.current?.scrollToIndex(index, { align: 'start' })
  }, [ready, profileLoaded, entries])

  const subRule = ruleType.name === SUB_RULE
  const proxyPolicy = subRule
    ? subRuleTarget || (subRuleList[0] ?? '')
    : groupTarget
  const setProxyPolicy = subRule ? setSubRuleTarget : setGroupTarget

  const required = ruleType.required ?? true
  const value = ruleValue(ruleType, ruleContent)
  const rawRule = buildRule(ruleType, ruleContent, proxyPolicy, noResolve)
  const contentError =
    required && !value
      ? t('rules.modals.editor.form.validation.conditionRequired')
      : ruleType.validator && !ruleType.validator(value)
        ? t(
            ruleType.invalidKey ??
              'rules.modals.editor.form.validation.invalidRule',
          )
        : isDuplicateRule(
              { prepend: prependSeq, append: appendSeq },
              rawRule,
              editing,
            )
          ? t('rules.modals.editor.form.validation.duplicate')
          : null
  // Подправило, на которое правило уже ссылалось, не отвергается, даже если
  // список подписки не прочитался.
  const targetError =
    subRule &&
    !subRuleList.includes(proxyPolicy) &&
    (!editing || proxyPolicy !== splitRule(editing.rule).policy)
      ? subRuleList.length > 0
        ? t('rules.modals.editor.form.validation.subRuleTarget')
        : t('rules.modals.editor.form.validation.noSubRules')
      : null
  const ruleError = contentError ?? targetError
  const showError = tried && contentError !== null
  const showTargetError = tried && targetError !== null
  // Правка, которую не довели кнопкой формы, сохраняется вместе со списком.
  const edited =
    editing !== null &&
    (rawRule !== editing.rule || position !== editing.position)
  const pendingRule =
    visualization && (editing ? edited : required && value !== '')
  const withPending = pendingRule && ruleError === null
  const placed = useMemo(
    () =>
      withPending
        ? placeRule(
            { prepend: prependSeq, append: appendSeq },
            rawRule,
            position,
            editing,
          )
        : { prepend: prependSeq, append: appendSeq },
    [withPending, rawRule, position, editing, prependSeq, appendSeq],
  )
  const nextPrepend = placed.prepend
  const nextAppend = placed.append

  const addRule = () => {
    if (editing && !edited) {
      stopEditing()
      return
    }
    setTried(true)
    if (ruleError) return
    setPrependSeq(nextPrepend)
    setAppendSeq(nextAppend)
    stopEditing()
  }

  // Что изменилось относительно файла на диске: добавленное (и возвращённое
  // из удалённых) против убранного (и помеченного на удаление).
  const changes = useMemo(() => {
    if (!ready) return null
    const disk = baseline ?? EMPTY_SEQ_LISTS
    const missing = (from: string[], to: string[]) =>
      from.filter((item) => !to.includes(item)).length
    return {
      added:
        missing(nextPrepend, disk.prepend) +
        missing(nextAppend, disk.append) +
        missing(disk.delete, deleteSeq) +
        (pendingRule && !withPending ? 1 : 0),
      removed:
        missing(disk.prepend, nextPrepend) +
        missing(disk.append, nextAppend) +
        missing(deleteSeq, disk.delete),
      onDisk: baseline !== null,
    }
  }, [
    ready,
    baseline,
    nextPrepend,
    nextAppend,
    deleteSeq,
    pendingRule,
    withPending,
  ])
  const unchanged = visualization && changes !== null && !dirty && !pendingRule

  const handleSave = useLockFn(async () => {
    try {
      if (pendingRule && ruleError) {
        setTried(true)
        return
      }
      if (await save({ prepend: nextPrepend, append: nextAppend })) onClose()
    } catch (err: any) {
      showNotice.error(err)
    }
  })

  const policyLabel = (policy: string) =>
    subRule ? policy : policyName(t, policy)
  const policyHint = (policy: string) =>
    !policy
      ? ''
      : subRule
        ? t('rules.modals.editor.form.policyGroups.subRule')
        : isBuiltinPolicy(policy)
          ? policy
          : t('rules.modals.editor.form.policyGroups.group')

  const contentField = processRule ? (
    <Autocomplete
      key="process"
      size="small"
      fullWidth
      freeSolo
      options={processList}
      // Значение — только текст поля: выбранная раньше подсказка не
      // выделяется сама при наборе похожего имени.
      value={null}
      inputValue={ruleContent}
      onInputChange={(_, next) => setRuleContent(next)}
      open={processListOpen}
      onOpen={() => setProcessListOpen(true)}
      onClose={() => setProcessListOpen(false)}
      // Enter без выделенной подсказки добавляет правило, как в обычном поле.
      onKeyDown={(
        e: KeyboardEvent<HTMLDivElement> & {
          defaultMuiPrevented?: boolean
        },
      ) => {
        if (
          e.key === 'Enter' &&
          !(e.target as HTMLElement).getAttribute('aria-activedescendant')
        ) {
          e.defaultMuiPrevented = true
          e.preventDefault()
          setProcessListOpen(false)
          addRule()
        }
      }}
      renderInput={(params) => (
        <TextField
          {...params}
          error={showError}
          placeholder={ruleType.example}
          slotProps={{
            ...params.slotProps,
            htmlInput: {
              ...params.slotProps.htmlInput,
              autoCorrect: 'off',
              autoCapitalize: 'off',
              spellCheck: false,
            },
          }}
        />
      )}
    />
  ) : ruleType.name === 'RULE-SET' ? (
    <Autocomplete
      key="rule-set"
      size="small"
      fullWidth
      options={withCurrent(
        ruleSetList,
        editing && splitRule(editing.rule).type === ruleType.name
          ? ruleContent
          : '',
      )}
      value={ruleContent || null}
      onChange={(_, next) => next && setRuleContent(next)}
      renderInput={(params) => (
        <TextField
          {...params}
          error={showError}
          placeholder={ruleType.example}
        />
      )}
    />
  ) : (
    <TextField
      autoComplete="new-password"
      size="small"
      fullWidth
      slotProps={{
        htmlInput: {
          autoCorrect: 'off',
          autoCapitalize: 'off',
          spellCheck: false,
        },
      }}
      value={ruleContent}
      error={showError}
      placeholder={ruleType.example}
      onChange={(e) => setRuleContent(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter') {
          e.preventDefault()
          addRule()
        }
      }}
    />
  )

  return (
    <Dialog
      open={open}
      onClose={dismissUnlessDirty(dirty || pendingRule, onClose)}
      maxWidth="xl"
      fullWidth
      disableEnforceFocus={!visualization}
    >
      <DialogTitle>
        <Box
          sx={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
          }}
        >
          {t('rules.modals.editor.title')}
          <EditorModeSwitch
            visualization={visualization}
            disabled={!ready}
            onToggle={() => {
              if (editing) stopEditing()
              toggleVisualization()
            }}
          />
        </Box>
      </DialogTitle>

      <DialogContent
        dividers
        sx={{
          display: 'flex',
          width: 'auto',
          height: 'calc(100vh - 185px)',
          position: 'relative',
          p: 0,
          [NARROW]: { flexDirection: 'column' },
        }}
      >
        <BaseLoadingOverlay isLoading={loading} />
        {visualization ? (
          <>
            <Stack
              sx={{
                width: 360,
                flex: 'none',
                gap: 1.5,
                px: 2.5,
                py: 2,
                borderRight: 1,
                borderColor: 'divider',
                overflowY: 'auto',
                [NARROW]: {
                  width: 'auto',
                  maxHeight: '45%',
                  borderRight: 0,
                  borderBottom: 1,
                  borderColor: 'divider',
                },
                // Полоса прокрутки, если появится, не сдвигает поля.
                scrollbarGutter: 'stable',
              }}
            >
              <FormField
                sx={{ py: 0 }}
                label={t('rules.modals.editor.form.labels.type')}
              >
                <Autocomplete
                  size="small"
                  fullWidth
                  disableClearable
                  options={RULE_TYPES}
                  value={ruleType}
                  groupBy={(option) =>
                    t(`rules.modals.editor.ruleGroups.${option.group}`)
                  }
                  getOptionLabel={(option) => ruleTypeName(t, option.name)}
                  isOptionEqualToValue={(option, current) =>
                    option.name === current.name
                  }
                  filterOptions={filterRuleTypes}
                  renderOption={(optionProps, option) => {
                    const { key, ...rest } = optionProps
                    return (
                      <Box component="li" key={key} {...rest} sx={{ gap: 1 }}>
                        <Box sx={{ flex: 1, minWidth: 0 }}>
                          {ruleTypeName(t, option.name)}
                        </Box>
                        <CodeHint>{option.name}</CodeHint>
                      </Box>
                    )
                  }}
                  renderInput={(params) => (
                    <TextField
                      {...params}
                      slotProps={{
                        ...params.slotProps,
                        input: {
                          ...params.slotProps.input,
                          endAdornment: (
                            <>
                              <CodeHint>{ruleType.name}</CodeHint>
                              {params.slotProps.input.endAdornment}
                            </>
                          ),
                        },
                      }}
                    />
                  )}
                  onChange={(_, next) => {
                    setRuleType(next)
                    setTried(false)
                  }}
                />
              </FormField>

              {required ? (
                <FormField
                  sx={{ py: 0 }}
                  label={t('rules.modals.editor.form.labels.content')}
                >
                  {contentField}
                  {/* Подсказка и ошибка лежат в одной ячейке, видна одна из
                      них: высота не меняется, поля ниже не сдвигаются. */}
                  <Box
                    sx={{
                      display: 'grid',
                      mt: 0.75,
                      fontSize: 12.5,
                      '& > *': { gridArea: '1 / 1' },
                    }}
                  >
                    <Typography
                      component="div"
                      color="text.secondary"
                      sx={{
                        fontSize: 'inherit',
                        visibility: showError ? 'hidden' : 'visible',
                      }}
                    >
                      {t(
                        `rules.modals.editor.ruleHelp.${ruleType.name}` as TranslationKey,
                      )}{' '}
                      {t('rules.modals.editor.form.example', {
                        example: ruleType.example,
                      })}
                    </Typography>
                    <Typography
                      component="div"
                      color="error"
                      role={showError ? 'alert' : undefined}
                      sx={{
                        fontSize: 'inherit',
                        visibility: showError ? 'visible' : 'hidden',
                      }}
                    >
                      {contentError}
                    </Typography>
                  </Box>
                </FormField>
              ) : (
                <Typography color="text.secondary" sx={{ fontSize: 12.5 }}>
                  {t(
                    `rules.modals.editor.ruleHelp.${ruleType.name}` as TranslationKey,
                  )}
                </Typography>
              )}

              <FormField
                sx={{ py: 0 }}
                label={t('rules.modals.editor.form.labels.proxyPolicy')}
              >
                <Autocomplete
                  size="small"
                  fullWidth
                  disableClearable
                  options={withCurrent(
                    subRule ? subRuleList : proxyPolicyList,
                    proxyPolicy,
                  )}
                  value={proxyPolicy}
                  groupBy={(option) =>
                    subRule
                      ? t('rules.modals.editor.form.policyGroups.subRules')
                      : isBuiltinPolicy(option)
                        ? t('rules.modals.editor.form.policyGroups.builtin')
                        : t('rules.modals.editor.form.policyGroups.groups')
                  }
                  getOptionLabel={policyLabel}
                  filterOptions={filterPolicies}
                  renderOption={(optionProps, option) => {
                    const { key, ...rest } = optionProps
                    return (
                      <Box component="li" key={key} {...rest} sx={{ gap: 1 }}>
                        <Box sx={{ flex: 1, minWidth: 0 }}>
                          {policyLabel(option)}
                        </Box>
                        <CodeHint>{policyHint(option)}</CodeHint>
                      </Box>
                    )
                  }}
                  renderInput={(params) => (
                    <TextField
                      {...params}
                      error={showTargetError}
                      slotProps={{
                        ...params.slotProps,
                        input: {
                          ...params.slotProps.input,
                          endAdornment: (
                            <>
                              <CodeHint>{policyHint(proxyPolicy)}</CodeHint>
                              {params.slotProps.input.endAdornment}
                            </>
                          ),
                        },
                      }}
                    />
                  )}
                  onChange={(_, next) => setProxyPolicy(next)}
                />
                {showTargetError ? (
                  <Typography
                    component="div"
                    color="error"
                    role="alert"
                    sx={{ mt: 0.75, fontSize: 12.5 }}
                  >
                    {targetError}
                  </Typography>
                ) : null}
              </FormField>

              {ruleType.noResolve ? (
                <FormControlLabel
                  sx={{ mx: 0, gap: 1 }}
                  control={
                    <Checkbox
                      size="small"
                      sx={{ p: 0 }}
                      checked={noResolve}
                      onChange={(_, checked) => setNoResolve(checked)}
                    />
                  }
                  label={
                    <Box component="span" sx={{ fontSize: 13.5 }}>
                      {t('rules.modals.editor.form.toggles.noResolve')}{' '}
                      <CodeHint>no-resolve</CodeHint>
                    </Box>
                  }
                />
              ) : null}

              <FormField
                sx={{ py: 0 }}
                label={t('rules.modals.editor.form.labels.position')}
              >
                <ToggleButtonGroup
                  exclusive
                  fullWidth
                  size="small"
                  color="primary"
                  value={position}
                  sx={{ '& .MuiToggleButton-root': { textTransform: 'none' } }}
                  onChange={(_, next: RulePosition | null) =>
                    next && setPosition(next)
                  }
                >
                  <ToggleButton value="prepend">
                    {t('rules.modals.editor.form.position.prepend')}
                  </ToggleButton>
                  <ToggleButton value="append">
                    {t('rules.modals.editor.form.position.append')}
                  </ToggleButton>
                </ToggleButtonGroup>
                <Typography
                  variant="caption"
                  component="div"
                  noWrap
                  color="text.secondary"
                  sx={{ mt: 0.75, fontSize: 12.5 }}
                >
                  {position === 'prepend'
                    ? t('rules.modals.editor.form.position.prependHint')
                    : t('rules.modals.editor.form.position.appendHint')}
                </Typography>
              </FormField>

              <Box
                sx={{
                  px: 1.25,
                  py: 0.75,
                  border: '1px dashed',
                  borderColor: 'divider',
                  borderRadius: '8px',
                  fontFamily: 'monospace',
                  fontSize: 12.5,
                  wordBreak: 'break-all',
                }}
              >
                <Typography
                  component="div"
                  color="text.secondary"
                  sx={{ fontSize: 11.5, fontWeight: 600, mb: 0.25 }}
                >
                  {editing
                    ? t('rules.modals.editor.form.previewEdit')
                    : t('rules.modals.editor.form.preview')}
                </Typography>
                {required && !value ? (
                  <>
                    {ruleType.name},
                    <Box component="span" sx={{ color: 'text.disabled' }}>
                      {t('rules.modals.editor.form.previewValue')}
                    </Box>
                    ,{proxyPolicy}
                  </>
                ) : (
                  rawRule
                )}
              </Box>

              <Button
                fullWidth
                variant="contained"
                startIcon={editing ? <CheckRounded /> : <AddRounded />}
                onClick={addRule}
              >
                {editing
                  ? t('rules.modals.editor.form.actions.saveEdit')
                  : t('rules.modals.editor.form.actions.add')}
              </Button>
              {editing ? (
                <Button fullWidth onClick={stopEditing} sx={{ mt: -0.5 }}>
                  {t('rules.modals.editor.form.actions.cancelEdit')}
                </Button>
              ) : null}
            </Stack>

            <Stack sx={{ flex: 1, minWidth: 0, pt: 2 }}>
              <Stack
                direction="row"
                sx={{ alignItems: 'center', gap: 1.25, px: 2.5, pb: 1 }}
              >
                <Box sx={{ flex: 1, minWidth: 0 }}>
                  <BaseSearchBox
                    placeholder={t('rules.modals.editor.list.search')}
                    onSearch={(next, state) => {
                      setMatch(() => next)
                      setSearching(state.text.length > 0)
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
                  {t('rules.modals.editor.list.total', {
                    count:
                      prependSeq.length + ruleList.length + appendSeq.length,
                  })}
                </Typography>
              </Stack>
              {entries.length === 0 ? (
                <Typography
                  color="text.secondary"
                  sx={{ textAlign: 'center', fontSize: 13, py: 3 }}
                >
                  {t('rules.modals.editor.list.notFound')}
                </Typography>
              ) : null}
              <Box sx={{ flex: 1, minHeight: 0 }}>
                <StickyVirtualList
                  ref={listRef}
                  items={entries}
                  isGroupItem={(entry) => entry.kind === 'header'}
                  getItemKey={(entry, index) =>
                    entry.kind === 'header'
                      ? `header:${entry.section}`
                      : entry.kind === 'rule'
                        ? `rule:${index}:${entry.rule}`
                        : entry.kind
                  }
                  estimateGroupItemHeight={36}
                  estimateItemHeight={52}
                  renderGroupItem={(entry) => (
                    <Box
                      sx={{
                        bgcolor: 'background.paper',
                        backgroundImage: 'var(--Paper-overlay)',
                      }}
                    >
                      {renderHeader(entry)}
                    </Box>
                  )}
                  renderItem={renderItem}
                  style={{
                    boxSizing: 'border-box',
                    padding: '0 20px 12px',
                    scrollbarGutter: 'stable',
                  }}
                />
              </Box>
            </Stack>
          </>
        ) : (
          <MonacoEditor
            height="100%"
            language="yaml"
            value={text}
            options={{
              padding: {
                top: 33, // Верхний отступ, чтобы не перекрывать snippets
              },
            }}
            onChange={(value) => setText(value ?? '')}
          />
        )}
      </DialogContent>

      <DialogActions sx={{ px: 3, py: 1.5 }}>
        <Box
          sx={{ flex: 1, minWidth: 0, fontSize: 13, color: 'text.secondary' }}
        >
          <ReadFailureNote failure={readFailure} />
          {visualization && changes ? (
            dirty || pendingRule ? (
              <>
                <Box
                  component="span"
                  sx={{ color: 'text.primary', fontWeight: 600 }}
                >
                  {changes.added || changes.removed || !changes.onDisk
                    ? t('rules.modals.editor.footer.unsaved', {
                        added: changes.added,
                        removed: changes.removed,
                      })
                    : t('rules.modals.editor.footer.reordered')}
                </Box>
                <Button
                  size="small"
                  sx={{ ml: 1 }}
                  onClick={() => {
                    reset()
                    stopEditing()
                  }}
                >
                  {t('rules.modals.editor.footer.reset')}
                </Button>
              </>
            ) : (
              t('rules.modals.editor.footer.noChanges')
            )
          ) : null}
        </Box>
        <Button onClick={onClose} variant="outlined">
          {t('shared.actions.cancel')}
        </Button>

        <Button
          onClick={handleSave}
          variant="contained"
          disabled={!ready || unchanged}
        >
          {t('shared.actions.save')}
        </Button>
      </DialogActions>
    </Dialog>
  )
}
