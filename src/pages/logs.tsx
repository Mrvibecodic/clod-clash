import {
  PlayCircleOutlineRounded,
  PauseCircleOutlineRounded,
  SaveAltRounded,
  SwapVertRounded,
} from '@mui/icons-material'
import { Box, Button, IconButton, MenuItem } from '@mui/material'
import { useLockFn } from 'ahooks'
import dayjs from 'dayjs'
import { memo, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  BaseEmpty,
  BasePage,
  BaseSearchBox,
  BaseStyledSelect,
  type SearchState,
  VirtualList,
  type VirtualListHandle,
} from '@/components/base'
import { CoreStatus } from '@/components/home/core-status'
import LogItem from '@/components/log/log-item'
import { useClashLog } from '@/hooks/use-clash-log'
import { useHeldOffScreen } from '@/hooks/use-held-off-screen'
import { useLogData } from '@/hooks/use-log-data'
import { useSystemState } from '@/hooks/use-system-state'
import { useVisibility } from '@/hooks/use-visibility'
import { saveLogText } from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import { coreLevelHides, emptyState } from '@/utils/empty-state'
import { buildHighlightRegex } from '@/utils/search-matcher'

/**
 * Плавно — только за парой новых строк. Больше разом, смена порядка или
 * фильтра — прыжок: плавная прокрутка не успевала бы за потоком.
 */
const SMOOTH_SCROLL_ROWS = 3

type LogViewProps = Pick<
  ReturnType<typeof useLogData>,
  'clearLogs' | 'allowedTypes'
> & { logData: ILogItem[] | undefined }

const LogView = memo(function LogView({
  logData,
  clearLogs,
  allowedTypes,
}: LogViewProps) {
  const { t } = useTranslation()
  const [clashLog, setClashLog] = useClashLog()
  const enableLog = clashLog.enable
  const logState = clashLog.logFilter
  const logOrder = clashLog.logOrder ?? 'asc'
  const isDescending = logOrder === 'desc'

  const [match, setMatch] = useState(() => (_: string) => true)
  const [searchState, setSearchState] = useState<SearchState>()
  const highlight = useMemo(
    () => buildHighlightRegex(searchState?.text ?? '', searchState),
    [searchState],
  )
  const { isCoreDown } = useSystemState()
  // Уровень ниже уровня журнала ядра до окна не доходит.
  const belowCoreLevel = coreLevelHides(logState, allowedTypes)

  const filterLogs = useMemo(() => {
    if (!logData || logData.length === 0) {
      return []
    }

    return logData.filter((data) => {
      const searchText = `${data.time || ''} ${data.type} ${data.payload}`

      const matchesSearch = match(searchText)

      return (
        (logState == 'all' ? true : data.type.includes(logState)) &&
        matchesSearch
      )
    })
  }, [logData, logState, match])

  const filteredLogs = useMemo(
    () => (isDescending ? [...filterLogs].reverse() : filterLogs),
    [filterLogs, isDescending],
  )

  const empty = emptyState({
    coreDown: isCoreDown,
    belowCoreLevel,
    searching: Boolean(searchState?.text),
    hasData: (logData?.length ?? 0) > 0,
  })

  const scrollRef = useRef({ isNearBottom: true, top: 0 })
  const virtuosoRef = useRef<VirtualListHandle>(null)

  const shownCountRef = useRef(0)

  useEffect(() => {
    const added = filteredLogs.length - shownCountRef.current
    shownCountRef.current = filteredLogs.length
    if (!isDescending && scrollRef.current.isNearBottom) {
      virtuosoRef.current?.scrollToIndex(filteredLogs.length - 1, {
        behavior: added > 0 && added <= SMOOTH_SCROLL_ROWS ? 'smooth' : 'auto',
      })
    }
  }, [isDescending, filteredLogs.length])

  const handleLogLevelChange = (newLevel: LogFilter) => {
    setClashLog((pre) => ({ ...pre!, logFilter: newLevel }))
  }

  const handleToggleLog = async () => {
    setClashLog((pre) => ({ ...pre!, enable: !enableLog }))
  }

  const handleToggleOrder = () => {
    scrollRef.current = { isNearBottom: true, top: 0 }
    setClashLog((pre) => ({
      ...pre!,
      logOrder: pre!.logOrder === 'desc' ? 'asc' : 'desc',
    }))
  }

  const handleExport = useLockFn(async () => {
    if (filteredLogs.length === 0) return
    const filename = `clod-clash-logs-${dayjs().format('YYYYMMDD-HHmmss')}.log`
    try {
      const body = filteredLogs
        .map((item) => `${item.time ?? ''} ${item.type} ${item.payload}`.trim())
        .join('\n')
      const saved = await saveLogText(filename, `${body}\n`)
      if (!saved) return
      showNotice.success('logs.messages.exported')
    } catch (err) {
      showNotice.error(err)
    }
  })

  return (
    <BasePage
      full
      title={t('logs.page.title')}
      contentStyle={{
        height: '100%',
        display: 'flex',
        flexDirection: 'column',
        overflow: 'auto',
      }}
      header={
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 2 }}>
          <IconButton
            title={t(
              enableLog ? 'shared.actions.pause' : 'shared.actions.resume',
            )}
            aria-label={t(
              enableLog ? 'shared.actions.pause' : 'shared.actions.resume',
            )}
            size="small"
            color="inherit"
            onClick={handleToggleLog}
          >
            {enableLog ? (
              <PauseCircleOutlineRounded />
            ) : (
              <PlayCircleOutlineRounded />
            )}
          </IconButton>
          <IconButton
            title={t(
              isDescending
                ? 'logs.actions.showAscending'
                : 'logs.actions.showDescending',
            )}
            aria-label={t(
              isDescending
                ? 'logs.actions.showAscending'
                : 'logs.actions.showDescending',
            )}
            size="small"
            color="inherit"
            onClick={handleToggleOrder}
          >
            <SwapVertRounded
              sx={{
                transform: isDescending ? 'scaleY(-1)' : 'none',
                transition: 'transform 0.2s ease',
              }}
            />
          </IconButton>

          <IconButton
            title={t('logs.actions.export')}
            aria-label={t('logs.actions.export')}
            size="small"
            color="inherit"
            disabled={filteredLogs.length === 0}
            onClick={handleExport}
          >
            <SaveAltRounded />
          </IconButton>

          <Button size="small" variant="contained" onClick={clearLogs}>
            {t('shared.actions.clear')}
          </Button>
        </Box>
      }
    >
      <Box
        sx={{
          pt: 1,
          mb: 0.5,
          mx: '10px',
          height: '39px',
          display: 'flex',
          alignItems: 'center',
        }}
      >
        <BaseStyledSelect
          value={logState}
          onChange={(e) => handleLogLevelChange(e.target.value as LogFilter)}
        >
          <MenuItem value="all">{t('shared.filters.logLevels.all')}</MenuItem>
          <MenuItem value="debug">
            {t('settings.sections.clash.form.options.logLevel.debug')}
          </MenuItem>
          <MenuItem value="info">
            {t('settings.sections.clash.form.options.logLevel.info')}
          </MenuItem>
          <MenuItem value="warn">
            {t('settings.sections.clash.form.options.logLevel.warning')}
          </MenuItem>
          <MenuItem value="err">
            {t('settings.sections.clash.form.options.logLevel.error')}
          </MenuItem>
        </BaseStyledSelect>
        <BaseSearchBox
          onSearch={(matcher, state) => {
            setMatch(() => matcher)
            setSearchState(state)
          }}
        />
      </Box>

      {filteredLogs.length > 0 ? (
        <VirtualList
          // Высоты строк список помнит по номерам: в другом порядке они чужие
          key={isDescending ? 'desc' : 'asc'}
          ref={virtuosoRef}
          count={filteredLogs.length}
          estimateSize={50}
          renderItem={(i) => (
            <LogItem value={filteredLogs[i]} highlight={highlight} />
          )}
          onScroll={(event) => {
            const element = event.currentTarget as HTMLDivElement
            const { scrollHeight, scrollTop: top, clientHeight } = element
            const scroll = scrollRef.current
            // Вниз едет и сам список за новыми строками: от конца уводит
            // только прокрутка вверх
            scroll.isNearBottom =
              scrollHeight - top - clientHeight <= 20 ||
              (scroll.isNearBottom && top >= scroll.top)
            scroll.top = top
          }}
          style={{ flex: 1 }}
        />
      ) : empty === 'coreDown' ? (
        <Box sx={{ m: 'auto', px: 2 }}>
          <CoreStatus />
        </Box>
      ) : (
        <BaseEmpty
          textKey={
            empty === 'belowCoreLevel'
              ? allowedTypes.length === 0
                ? 'logs.messages.coreSilent'
                : 'logs.messages.belowCoreLevel'
              : empty === 'notFound'
                ? 'shared.statuses.notFound'
                : undefined
          }
        />
      )}
    </BasePage>
  )
})

const LogPage = () => {
  const pageVisible = useVisibility({ keepWhileMinimized: true })
  const { response, clearLogs, allowedTypes } = useLogData({
    enabled: pageVisible,
  })
  const logData = useHeldOffScreen(response.data)

  return (
    <LogView
      logData={logData}
      clearLogs={clearLogs}
      allowedTypes={allowedTypes}
    />
  )
}

export default LogPage
