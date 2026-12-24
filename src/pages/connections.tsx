import {
  CheckRounded,
  DeleteForeverRounded,
  ExpandMoreRounded,
  InsightsRounded,
  TableChartRounded,
  TableRowsRounded,
  ViewColumnRounded,
} from '@mui/icons-material'
import {
  Box,
  Button,
  Fab,
  IconButton,
  MenuItem,
  Tooltip,
  useMediaQuery,
  Zoom,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import { memo, useCallback, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { closeAllConnections } from 'tauri-plugin-mihomo-api'

import {
  BaseEmpty,
  BasePage,
  BaseSearchBox,
  BaseSegmented,
  BaseStyledSelect,
  type SearchState,
  VirtualList,
} from '@/components/base'
import {
  ConnectionDetail,
  ConnectionDetailRef,
} from '@/components/connection/connection-detail'
import { ConnectionRowItem } from '@/components/connection/connection-row-item'
import {
  getConnectionStartTime,
  useConnectionRowViews,
} from '@/components/connection/connection-row-view'
import {
  buildConnectionGroups,
  connectionGroupKey,
  groupFallbackKey,
} from '@/components/connection/connection-stats'
import { ConnectionSummary } from '@/components/connection/connection-summary'
import {
  ConnectionTable,
  type ConnectionTableCollapsed,
  type ConnectionTableSorting,
} from '@/components/connection/connection-table'
import { connTextSx } from '@/components/connection/connection-text'
import { CoreStatus } from '@/components/home/core-status'
import { useConnectionData } from '@/hooks/use-connection-data'
import { useConnectionSetting } from '@/hooks/use-connection-setting'
import { useHeldOffScreen } from '@/hooks/use-held-off-screen'
import { useSystemState } from '@/hooks/use-system-state'
import { useVisibility } from '@/hooks/use-visibility'
import { NARROW_QUERY } from '@/pages/_theme'
import { showNotice } from '@/services/notice-service'
import { emptyState } from '@/utils/empty-state'
import { hostForDisplay } from '@/utils/idn'
import parseTraffic from '@/utils/parse-traffic'
import { pressable } from '@/utils/pressable'

type OrderFunc = (list: IConnectionsItem[]) => IConnectionsItem[]

const ORDER_OPTIONS = [
  {
    id: 'default',
    labelKey: 'connections.components.order.default',
    fn: (list: IConnectionsItem[]) => {
      // Дата разбирается один раз на соединение, а не в каждом сравнении
      const startedAt = new Map(
        list.map((connection) => [
          connection,
          getConnectionStartTime(connection),
        ]),
      )
      return list.sort(
        (a, b) => (startedAt.get(b) ?? 0) - (startedAt.get(a) ?? 0),
      )
    },
  },
  {
    id: 'uploadSpeed',
    labelKey: 'connections.components.order.uploadSpeed',
    fn: (list: IConnectionsItem[]) =>
      list.sort((a, b) => (b.curUpload ?? 0) - (a.curUpload ?? 0)),
  },
  {
    id: 'downloadSpeed',
    labelKey: 'connections.components.order.downloadSpeed',
    fn: (list: IConnectionsItem[]) =>
      list.sort((a, b) => (b.curDownload ?? 0) - (a.curDownload ?? 0)),
  },
] as const

type OrderKey = (typeof ORDER_OPTIONS)[number]['id']

const GROUP_OPTIONS = [
  { id: 'none', labelKey: 'connections.components.group.none' },
  { id: 'process', labelKey: 'connections.components.group.process' },
  { id: 'chain', labelKey: 'connections.components.group.chain' },
  { id: 'rule', labelKey: 'connections.components.group.rule' },
] as const satisfies readonly { id: IConnectionGroupBy; labelKey: string }[]

const orderFunctionMap = ORDER_OPTIONS.reduce<Record<OrderKey, OrderFunc>>(
  (acc, option) => {
    acc[option.id] = option.fn
    return acc
  },
  {} as Record<OrderKey, OrderFunc>,
)

const EMPTY_CONNECTIONS: IConnectionsItem[] = []

const ListGroupHead = ({
  group,
  folded,
  onToggle,
}: {
  group: ReturnType<typeof buildConnectionGroups>[number]
  folded: boolean
  onToggle: (key: string) => void
}) => (
  <Box
    {...pressable(() => onToggle(group.key))}
    aria-expanded={!folded}
    onClick={() => onToggle(group.key)}
    sx={{
      display: 'flex',
      alignItems: 'center',
      gap: 1,
      px: 0.5,
      pt: 1.25,
      pb: 0.75,
      fontSize: 13,
      cursor: 'pointer',
      userSelect: 'none',
    }}
  >
    <ExpandMoreRounded
      sx={{
        fontSize: 18,
        color: 'text.secondary',
        transform: folded ? 'rotate(-90deg)' : 'none',
        transition: 'transform 150ms',
      }}
    />
    <Box
      component="span"
      title={group.label}
      sx={{
        fontWeight: 700,
        minWidth: 0,
        overflow: 'hidden',
        textOverflow: 'ellipsis',
        whiteSpace: 'nowrap',
      }}
    >
      {group.label}
    </Box>
    <Box component="span" sx={{ color: 'text.secondary', fontWeight: 600 }}>
      {group.rows.length}
    </Box>
    <Box
      component="span"
      sx={{
        ml: 'auto',
        pl: 1.5,
        flex: 'none',
        color: 'text.secondary',
        fontSize: 12.5,
        whiteSpace: 'nowrap',
        fontVariantNumeric: 'tabular-nums',
      }}
    >
      ↓ {parseTraffic(group.download)} · ↑ {parseTraffic(group.upload)}
    </Box>
  </Box>
)

const selectLabel = (label: string, value: string) => (
  <>
    <Box component="span" sx={{ color: 'text.secondary', mr: 0.75 }}>
      {label}:
    </Box>
    {value}
  </>
)

const menuCheck = (on: boolean) =>
  on ? (
    <CheckRounded
      fontSize="small"
      sx={{ ml: 'auto', pl: 1.5, color: 'primary.main' }}
    />
  ) : null

const SELECT_SX = {
  width: 'auto',
  minWidth: 200,
  maxWidth: '100%',
  fontSize: 14,
}

const menuItemSx = { display: 'flex', alignItems: 'center', fontSize: 14 }

type ConnectionsViewProps = Pick<
  ReturnType<typeof useConnectionData>,
  'clearClosedConnections'
> & {
  connections: ReturnType<typeof useConnectionData>['response']['data']
}

const ConnectionsView = memo(function ConnectionsView({
  connections,
  clearClosedConnections,
}: ConnectionsViewProps) {
  const { t } = useTranslation()
  const [match, setMatch] = useState<(input: string) => boolean>(
    () => () => true,
  )
  const [hasSearch, setHasSearch] = useState(false)
  const [curOrderOpt, setCurOrderOpt] = useState<OrderKey>('default')
  const [connectionsType, setConnectionsType] = useState<'active' | 'closed'>(
    'active',
  )

  const [setting, setSetting] = useConnectionSetting()
  const { isCoreDown } = useSystemState()

  const narrow = useMediaQuery(NARROW_QUERY, { noSsr: true })
  const isTableLayout = setting.layout === 'table' && !narrow
  const groupBy = setting.groupBy ?? 'none'
  const [tableSorting, setTableSorting] = useState<ConnectionTableSorting>(null)
  const [tableCollapsed, setTableCollapsed] =
    useState<ConnectionTableCollapsed>(null)
  const [detailId, setDetailId] = useState<string | null>(null)
  const summaryVisible = setting.summary ?? true

  const [isColumnManagerOpen, setIsColumnManagerOpen] = useState(false)
  const [tableShown, setTableShown] = useState(isTableLayout)
  if (tableShown !== isTableLayout) {
    setTableShown(isTableLayout)
    if (!isTableLayout) setIsColumnManagerOpen(false)
  }

  const selectedConnections =
    connectionsType === 'active'
      ? (connections?.activeConnections ?? EMPTY_CONNECTIONS)
      : (connections?.closedConnections ?? EMPTY_CONNECTIONS)

  const filterConn = useMemo(() => {
    const orderFunc = orderFunctionMap[curOrderOpt]

    if (isTableLayout && !hasSearch) return selectedConnections
    if (!hasSearch) return orderFunc([...selectedConnections])

    const matchConns = selectedConnections.filter((conn) => {
      const { host, destinationIP, process } = conn.metadata
      return (
        match(host || '') ||
        match(hostForDisplay(host || '')) ||
        match(destinationIP || '') ||
        match(process || '')
      )
    })

    return orderFunc(matchConns)
  }, [selectedConnections, isTableLayout, hasSearch, match, curOrderOpt])

  const displayRows = useConnectionRowViews(
    isTableLayout ? EMPTY_CONNECTIONS : filterConn,
  )

  const [listCollapsed, setListCollapsed] = useState<{
    groupBy: IConnectionGroupBy
    keys: ReadonlySet<string>
  }>()
  const directLabel = t('shared.labels.direct')
  const otherGroupLabel = t(groupFallbackKey(groupBy))
  const listItems = useMemo(() => {
    if (isTableLayout || groupBy === 'none') return null
    const collapsed =
      listCollapsed?.groupBy === groupBy ? listCollapsed.keys : undefined
    const views = new Map(displayRows.map((row) => [row.id, row]))
    const groups = buildConnectionGroups(
      filterConn,
      (row) => connectionGroupKey(groupBy, row, directLabel),
      otherGroupLabel,
    )
    return groups.flatMap((group) => {
      const folded = collapsed?.has(group.key) ?? false
      const head = { kind: 'group' as const, group, folded }
      if (folded) return [head]
      return [
        head,
        ...group.rows.flatMap((row) => {
          const view = views.get(row.id)
          return view ? [{ kind: 'row' as const, view }] : []
        }),
      ]
    })
  }, [
    isTableLayout,
    groupBy,
    listCollapsed,
    displayRows,
    filterConn,
    directLabel,
    otherGroupLabel,
  ])
  const toggleListGroup = useCallback(
    (key: string) =>
      setListCollapsed((current) => {
        const keys = new Set(current?.groupBy === groupBy ? current.keys : [])
        if (!keys.delete(key)) keys.add(key)
        return { groupBy, keys }
      }),
    [groupBy],
  )

  const detailRef = useRef<ConnectionDetailRef>(null!)

  const selectConnectionsType = useCallback(
    (type: 'active' | 'closed') => {
      if (type === connectionsType) return
      detailRef.current?.close()
      setIsColumnManagerOpen(false)
      setConnectionsType(type)
    },
    [connectionsType],
  )

  const showDetailById = useCallback((id: string) => {
    detailRef.current?.open(id)
  }, [])

  const onCloseAll = useLockFn(async () => {
    try {
      await closeAllConnections()
    } catch (err) {
      showNotice.error(err)
    }
  })

  const handleSearch = useCallback(
    (match: (content: string) => boolean, state: SearchState) => {
      setMatch(() => match)
      setHasSearch(state.text.length > 0)
    },
    [],
  )
  const hasTableData = filterConn.length > 0
  const empty = emptyState({
    coreDown: isCoreDown,
    searching: hasSearch,
    hasData: selectedConnections.length > 0,
  })

  return (
    <BasePage
      full
      title={t('connections.page.title')}
      contentStyle={{
        height: '100%',
        display: 'flex',
        flexDirection: 'column',
        overflow: 'hidden',
        borderRadius: '8px',
        minHeight: 0,
      }}
      header={
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 2 }}>
          <Box
            sx={{
              display: 'flex',
              flexDirection: { xs: 'column', md: 'row' },
              alignItems: 'flex-end',
              columnGap: 3,
              mx: 1,
              fontSize: { xs: 12, md: 13 },
              lineHeight: 1.35,
              whiteSpace: 'nowrap',
            }}
          >
            <span>
              <Box component="span" sx={{ color: 'text.secondary', mr: 0.75 }}>
                {t('shared.labels.downloaded')}
              </Box>
              <b>{parseTraffic(connections.downloadTotal)}</b>
            </span>
            <span>
              <Box component="span" sx={{ color: 'text.secondary', mr: 0.75 }}>
                {t('shared.labels.uploaded')}
              </Box>
              <b>{parseTraffic(connections.uploadTotal)}</b>
            </span>
          </Box>
          <IconButton
            color="inherit"
            size="small"
            onClick={() =>
              setSetting((o) => ({
                ...(o ?? { layout: 'table' }),
                summary: !(o?.summary ?? true),
              }))
            }
          >
            <InsightsRounded
              titleAccess={t('connections.components.summary.toggle')}
              sx={{ opacity: summaryVisible ? 1 : 0.45 }}
            />
          </IconButton>
          {narrow ? null : (
            <IconButton
              color="inherit"
              size="small"
              onClick={() =>
                setSetting((o) =>
                  o?.layout !== 'table'
                    ? { ...o, layout: 'table' }
                    : { ...o, layout: 'list' },
                )
              }
            >
              {isTableLayout ? (
                <TableRowsRounded titleAccess={t('shared.actions.listView')} />
              ) : (
                <TableChartRounded
                  titleAccess={t('shared.actions.tableView')}
                />
              )}
            </IconButton>
          )}
          <Button
            size="small"
            variant="outlined"
            color="error"
            onClick={onCloseAll}
          >
            <span style={{ whiteSpace: 'nowrap' }}>
              {t('shared.actions.closeAll')}
            </span>
          </Button>
        </Box>
      }
    >
      {summaryVisible && hasTableData && (
        <ConnectionSummary
          connections={filterConn}
          closed={connectionsType === 'closed'}
        />
      )}
      <Box
        sx={{
          pt: 1,
          mb: 0.5,
          mx: '10px',
          minHeight: '36px',
          display: 'flex',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 1,
          userSelect: 'text',
          position: 'sticky',
          top: 0,
          zIndex: 2,
        }}
      >
        <BaseSegmented
          value={connectionsType}
          onChange={selectConnectionsType}
          options={[
            {
              value: 'active',
              label: (
                <>
                  {t('connections.components.actions.active')}
                  <Box component="span" sx={{ ml: 0.75, opacity: 0.7 }}>
                    {connections?.activeConnections.length}
                  </Box>
                </>
              ),
            },
            {
              value: 'closed',
              label: (
                <>
                  {t('connections.components.actions.closed')}
                  <Box component="span" sx={{ ml: 0.75, opacity: 0.7 }}>
                    {connections?.closedConnections.length}
                  </Box>
                </>
              ),
            },
          ]}
        />
        <BaseStyledSelect
          sx={SELECT_SX}
          value={groupBy}
          renderValue={(value) =>
            selectLabel(
              t('connections.components.group.label'),
              t(
                GROUP_OPTIONS.find((option) => option.id === value)?.labelKey ??
                  GROUP_OPTIONS[0].labelKey,
              ),
            )
          }
          onChange={(e) =>
            setSetting((o) => ({
              ...(o ?? { layout: 'table' }),
              groupBy: e.target.value as IConnectionGroupBy,
            }))
          }
        >
          {GROUP_OPTIONS.map((option) => (
            <MenuItem key={option.id} value={option.id} sx={menuItemSx}>
              {t(option.labelKey)}
              {menuCheck(option.id === groupBy)}
            </MenuItem>
          ))}
        </BaseStyledSelect>
        {isTableLayout ? null : (
          <BaseStyledSelect
            sx={SELECT_SX}
            value={curOrderOpt}
            renderValue={(value) =>
              selectLabel(
                t('connections.components.order.label'),
                t(
                  ORDER_OPTIONS.find((option) => option.id === value)
                    ?.labelKey ?? ORDER_OPTIONS[0].labelKey,
                ),
              )
            }
            onChange={(e) => setCurOrderOpt(e.target.value as OrderKey)}
          >
            {ORDER_OPTIONS.map((option) => (
              <MenuItem key={option.id} value={option.id} sx={menuItemSx}>
                {t(option.labelKey)}
                {menuCheck(option.id === curOrderOpt)}
              </MenuItem>
            ))}
          </BaseStyledSelect>
        )}
        <Box
          sx={{
            flex: '1 1 220px',
            display: 'flex',
            alignItems: 'center',
            '& > *': {
              flex: 1,
            },
          }}
        >
          <BaseSearchBox onSearch={handleSearch} />
        </Box>
        {isTableLayout && hasTableData && (
          <Tooltip title={t('connections.components.columnManager.title')}>
            <IconButton
              size="small"
              aria-label={t('connections.components.columnManager.title')}
              onClick={() => setIsColumnManagerOpen(true)}
              sx={{ flex: '0 0 auto' }}
            >
              <ViewColumnRounded fontSize="small" />
            </IconButton>
          </Tooltip>
        )}
      </Box>

      {!hasTableData ? (
        empty === 'coreDown' ? (
          <Box sx={{ m: 'auto', px: 2 }}>
            <CoreStatus />
          </Box>
        ) : (
          <BaseEmpty
            textKey={
              empty === 'notFound' ? 'shared.statuses.notFound' : undefined
            }
          />
        )
      ) : isTableLayout ? (
        <ConnectionTable
          connections={filterConn}
          groupBy={groupBy}
          sorting={tableSorting}
          onSortingChange={setTableSorting}
          collapsed={tableCollapsed}
          onCollapsedChange={setTableCollapsed}
          onShowDetail={showDetailById}
          selectedId={detailId}
          columnManagerOpen={isColumnManagerOpen}
          onCloseColumnManager={() => setIsColumnManagerOpen(false)}
        />
      ) : (
        <Box
          sx={[
            connTextSx,
            { flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column' },
          ]}
        >
          <VirtualList
            key={`${connectionsType}:${groupBy}`}
            count={listItems ? listItems.length : displayRows.length}
            estimateSize={58}
            renderItem={(i) => {
              const item = listItems?.[i]
              if (item?.kind === 'group') {
                return (
                  <ListGroupHead
                    group={item.group}
                    folded={item.folded}
                    onToggle={toggleListGroup}
                  />
                )
              }
              const row = item ? item.view : displayRows[i]
              return (
                <ConnectionRowItem
                  row={row}
                  closed={connectionsType === 'closed'}
                  selected={row.id === detailId}
                  onShowDetail={showDetailById}
                />
              )
            }}
            style={{
              flex: 1,
              padding: '0 10px',
              WebkitOverflowScrolling: 'touch',
              overscrollBehavior: 'contain',
            }}
          />
        </Box>
      )}
      <ConnectionDetail
        ref={detailRef}
        activeConnections={connections.activeConnections}
        closedConnections={connections.closedConnections}
        onOpenChange={setDetailId}
      />
      <Zoom
        in={connectionsType === 'closed' && filterConn.length > 0}
        unmountOnExit
      >
        <Fab
          size="medium"
          variant="extended"
          sx={{
            position: 'absolute',
            right: 16,
            bottom: isTableLayout ? 70 : 16,
            textTransform: 'none',
          }}
          color="primary"
          onClick={() => clearClosedConnections()}
        >
          <DeleteForeverRounded sx={{ mr: 1 }} fontSize="small" />
          {t('shared.actions.clear')}
        </Fab>
      </Zoom>
    </BasePage>
  )
})

const ConnectionsPage = () => {
  const pageVisible = useVisibility({ keepWhileMinimized: true })
  const { response, clearClosedConnections } = useConnectionData({
    enabled: pageVisible,
  })
  const connections = useHeldOffScreen(response.data)

  return (
    <ConnectionsView
      connections={connections}
      clearClosedConnections={clearClosedConnections}
    />
  )
}

export default ConnectionsPage
