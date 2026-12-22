import { listen } from '@tauri-apps/api/event'
import React, {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useSyncExternalStore,
} from 'react'
import {
  getBaseConfig,
  getRuleProviders,
  getRules,
} from 'tauri-plugin-mihomo-api'

import { useRefreshOnReturn } from '@/hooks/use-refresh-on-return'
import {
  SYSTEM_STATE_POLL_MS,
  SYSTEM_STATE_QUERY,
} from '@/hooks/use-system-state'
import { TUN_STATE_POLL_MS, TUN_STATE_QUERY } from '@/hooks/use-tun-state'
import { useVerge } from '@/hooks/use-verge'
import { router } from '@/pages/_routers'
import {
  calcuProxies,
  getAutotemProxy,
  getProxiesSnapshot,
  getSystemProxy,
} from '@/services/cmds'
import {
  getCacheData,
  revalidateQueries,
  useQuery,
} from '@/services/query-client'
import { type ProxiesStamps, nextProxies } from '@/utils/next-proxies'

import {
  ClashConfigContext,
  ProxiesContext,
  RefreshersContext,
  RulesContext,
  SystemContext,
} from './app-data-context'

/**
 * Стабильная ссылка: хук возврата держит её в зависимостях эффекта, а ключи
 * те же, по которым ниже подписаны запросы. Через `revalidateQueries`, а не
 * через `refetch` конкретного запроса: тогда порядок объявлений неважен —
 * видимость нужна раньше, чем существуют сами запросы.
 */
const refreshOnReturn = () =>
  revalidateQueries([
    // Группы и узлы перечитываются ниже — при появлении на экране.
    ['getClashConfig'],
    ['getSystemProxy'],
    ['getAutotemProxy'],
    // Профили сюда же: у них нет ни опроса, ни обновления по фокусу
    // (`use-profiles`), а карточка подписки живёт именно на них — окно сутки в
    // трее означало остаток трафика и срок суточной давности. Запрос дешёвый:
    // `get_profiles` отдаёт уже разобранный конфиг профилей из памяти, в сеть
    // за ним не ходит (за обновление подписки отвечает таймер бэкенда).
    ['getProfiles'],
    // Опрос этих двух ждёт полный интервал (10 и 30 с), а событие фокуса при
    // показе из трея приходит не всегда.
    ['getTunState'],
    ['getSystemState'],
  ])

/**
 * Как часто перечитываем факт системного прокси в ОС.
 *
 * Не чаще: на Windows это чтение реестра, а на macOS и Linux — порождённые
 * процессы (`networksetup`, `gsettings`). Десять секунд — предел, за которым
 * кнопка ещё честна, а фоновой работы уже не видно.
 */
const SYS_PROXY_POLL_MS = 10_000

/**
 * Как часто перечитываем группы и узлы, пока окно на экране.
 *
 * Ядро само ничего не сообщает: url-test и fallback меняют узел, проверки —
 * задержки, провайдер — состав узлов. Поэтому каждое чтение отдаёт бэкенду
 * отпечаток показанного (`get_proxies_snapshot`), и снимок приходит, только
 * если в ядре другое, — иначе остаётся уже показанное. Так факт доходит до
 * всех экранов за тик, а разбор и перерисовка случаются лишь при переменах в
 * ядре. Ядро такие чтения проверками не нагружают: проб к серверам они не шлют.
 */
const PROXIES_POLL_MS = 1000

type ProxiesData = ReturnType<typeof calcuProxies> & ProxiesStamps

const readProxies = async (): Promise<ProxiesData | undefined> => {
  const shown = getCacheData<ProxiesData>(['getProxies'])
  const answer = await getProxiesSnapshot(
    shown?.stamp ?? null,
    shown?.labels.stamp ?? null,
  ).catch(() => null)
  return nextProxies(shown, answer, calcuProxies)
}

/** Экраны, где видны группы и узлы: Главная (со шторкой) и «Прокси». */
const PROXIES_SCREENS = new Set(['/', '/proxies'])

const onProxiesScreen = () =>
  PROXIES_SCREENS.has(router.state.location.pathname)

const TQ_MIHOMO = {
  refetchOnWindowFocus: false,
  refetchOnReconnect: false,
  staleTime: 1500,
  retry: 3,
  retryDelay: (attempt: number) => Math.min(200 * 2 ** attempt, 3000),
} as const

const TQ_DEFAULTS = {
  refetchOnWindowFocus: false,
  refetchOnReconnect: false,
  staleTime: 5000,
  retry: 2,
} as const

function useStableFn<T extends (...args: any[]) => any>(fn: T): T {
  const ref = useRef(fn)
  ref.current = fn
  return useCallback((...args: Parameters<T>) => ref.current(...args), []) as T
}

// Компонент глобального провайдера данных
export const AppDataProvider = ({
  children,
}: {
  children: React.ReactNode
}) => {
  const { verge } = useVerge()

  // clod: окно вернулось из трея — общие данные ядра перечитываем сразу, не
  // дожидаясь первого тика опроса: свёрнутое окно ничего не опрашивает.
  const visible = useRefreshOnReturn(refreshOnReturn)

  // Опрос — только пока группы на экране; на остальных экранах их не видно.
  const proxiesOnScreen = useSyncExternalStore(
    router.subscribe,
    onProxiesScreen,
  )
  const proxiesLive = visible && proxiesOnScreen
  const { data: proxiesData, refetch: _refetchProxy } = useQuery({
    queryKey: ['getProxies'],
    queryFn: readProxies,
    ...TQ_MIHOMO,
    // Склейка повторов короче тика: иначе каждый второй тик молча отдавал бы
    // прошлый ответ.
    staleTime: PROXIES_POLL_MS / 2,
    refetchInterval: proxiesLive ? PROXIES_POLL_MS : false,
    refetchIntervalInBackground: false,
  })

  const { data: clashConfig } = useQuery({
    queryKey: ['getClashConfig'],
    queryFn: getBaseConfig,
    ...TQ_MIHOMO,
  })

  // Правила и их провайдеры нужны одному экрану «Правила»: он и читает их при
  // открытии, а пересборка конфига вне его только сбрасывает их
  // (`use-layout-events`). Ответ бывает большим — на старте не читаем.
  const { data: ruleProviders, refetch: _refetchRuleProviders } = useQuery({
    queryKey: ['getRuleProviders'],
    queryFn: getRuleProviders,
    ...TQ_MIHOMO,
    revalidateOnMount: false,
  })

  const {
    data: rulesData,
    error: rulesError,
    refetch: _refetchRules,
  } = useQuery({
    queryKey: ['getRules'],
    queryFn: getRules,
    ...TQ_MIHOMO,
    revalidateOnMount: false,
  })

  // clod: кнопка Connect горит по ФАКТУ системного прокси в ОС, а не по флагу
  // в нашем конфиге, — и этот факт надо перечитывать. Прокси снимает не только
  // приложение: его гасит другой VPN-клиент, чистилка реестра, падение ядра.
  // Без опроса кнопка оставалась зелёной над выключенным прокси до следующего
  // события от бэкенда, то есть сколько угодно долго. Чтение локальное (реестр
  // на Windows, `networksetup`-снимок на macOS), ядро не трогает.
  const { data: sysproxy } = useQuery({
    queryKey: ['getSystemProxy'],
    queryFn: getSystemProxy,
    ...TQ_DEFAULTS,
    refetchInterval: visible ? SYS_PROXY_POLL_MS : false,
    refetchIntervalInBackground: false,
  })

  // PAC-режим читает другой ключ: там факт — это адрес автонастройки, а не
  // `server` системного прокси (см. `use-system-proxy-state`). Опрос заводим
  // здесь, в единственном экземпляре: сам хук живёт в нескольких местах сразу,
  // и интервал в нём означал бы столько же параллельных опросов.
  //
  // Фокус и сеть — как у хука: SWR отдаёт эти события только первому
  // подписавшемуся экземпляру ключа и решает по его настройкам. Окажись первым
  // этот экземпляр с выключенным фокусом — перечитывание по фокусу пропало бы
  // у всех.
  useQuery({
    queryKey: ['getAutotemProxy'],
    queryFn: getAutotemProxy,
    ...TQ_DEFAULTS,
    refetchOnWindowFocus: true,
    refetchOnReconnect: true,
    refetchInterval:
      visible && verge?.proxy_auto_config ? SYS_PROXY_POLL_MS : false,
    refetchIntervalInBackground: false,
  })

  // Состояние TUN и службы — так же: один опрос на окно вместо таймера в
  // каждом экземпляре хука. Склейка повторов — обычные 2 с, фокус и сеть — как
  // у самих хуков (см. выше про первый экземпляр).
  useQuery({
    ...TUN_STATE_QUERY,
    refetchInterval: visible ? TUN_STATE_POLL_MS : false,
    refetchIntervalInBackground: false,
    refetchOnWindowFocus: true,
    refetchOnReconnect: true,
  })
  useQuery({
    ...SYSTEM_STATE_QUERY,
    refetchInterval: visible ? SYSTEM_STATE_POLL_MS : false,
    refetchIntervalInBackground: false,
    refetchOnWindowFocus: true,
    refetchOnReconnect: true,
  })

  const refreshProxy = useStableFn(_refetchProxy)

  // Группы снова на экране — окно вернулось из трея или открыли Главную или
  // «Прокси»: перечитываем сразу, не дожидаясь первого тика опроса.
  const proxiesWereLiveRef = useRef(proxiesLive)
  useEffect(() => {
    if (proxiesLive && !proxiesWereLiveRef.current) {
      refreshProxy().catch(() => {})
    }
    proxiesWereLiveRef.current = proxiesLive
  }, [proxiesLive, refreshProxy])
  const refreshRules = useStableFn(_refetchRules)
  const refreshRuleProviders = useStableFn(_refetchRuleProviders)

  useEffect(() => {
    let lastProfileId: string | null = null
    let lastProfileUpdateTime = 0
    let lastProxyUpdateTime = 0
    const refreshThrottle = 800
    const cleanupFns: Array<() => void> = []
    // clod:listener-race — `listen()` асинхронный, а очистка эффекта — нет.
    // Размонтирование (или перезапуск эффекта — он зависит от `refreshProxy`)
    // между вызовом и его разрешением заставало массив пустым: подписка
    // доезжала уже ПОСЛЕ уборки, снять её было некому, и она жила до
    // перезагрузки окна, дёргая обновления от лица провайдера, которого больше
    // нет. У быстрой смены профиля это давало по лишней подписке за раз.
    let cancelled = false
    const keep = (unlisten: () => void) => {
      if (cancelled) unlisten()
      else cleanupFns.push(unlisten)
    }

    const handleProfileChanged = (event: { payload: string }) => {
      const newProfileId = event.payload
      const now = Date.now()
      if (
        lastProfileId === newProfileId &&
        now - lastProfileUpdateTime < refreshThrottle
      ) {
        return
      }
      lastProfileId = newProfileId
      lastProfileUpdateTime = now
      void revalidateQueries([['getProfiles']])
    }

    const handleRefreshProxy = () => {
      const now = Date.now()
      if (now - lastProxyUpdateTime <= refreshThrottle) return
      lastProxyUpdateTime = now
      refreshProxy().catch(() => {})
    }

    const handleRefreshProfiles = () => {
      void revalidateQueries([['getProfiles']])
    }

    const initializeListeners = async () => {
      try {
        const unlistenProfile = await listen<string>(
          'profile-changed',
          handleProfileChanged,
        )
        keep(unlistenProfile)
      } catch (error) {
        console.error(
          '[AppDataProvider] Не удалось подписаться на событие Profile:',
          error,
        )
      }

      try {
        const unlistenProfiles = await listen(
          'verge://refresh-profiles',
          handleRefreshProfiles,
        )
        keep(unlistenProfiles)
      } catch (error) {
        console.error(
          '[AppDataProvider] Не удалось подписаться на событие обновления Profiles:',
          error,
        )
      }

      try {
        const unlistenProxy = await listen(
          'verge://refresh-proxy-config',
          handleRefreshProxy,
        )
        keep(unlistenProxy)
      } catch (error) {
        console.warn(
          '[AppDataProvider] Не удалось установить слушатель событий Tauri:',
          error,
        )
      }
    }

    void initializeListeners()

    return () => {
      cancelled = true
      cleanupFns.forEach((fn) => {
        try {
          fn()
        } catch (error) {
          console.error('[DataProvider] Cleanup error:', error)
        }
      })
    }
  }, [refreshProxy])

  const proxiesValue = useMemo(
    () => ({
      proxies: proxiesData,
      proxyProviders: proxiesData?.providers ?? {},
    }),
    [proxiesData],
  )

  const rulesValue = useMemo(
    () => ({
      rules: rulesData?.rules ?? [],
      rulesLoaded: rulesData !== undefined,
      rulesError: rulesData === undefined ? rulesError : undefined,
      ruleProviders: ruleProviders?.providers || {},
    }),
    [rulesData, rulesError, ruleProviders],
  )

  const clashConfigValue = useMemo(() => ({ clashConfig }), [clashConfig])

  const systemValue = useMemo(() => {
    const calculateSystemProxyAddress = () => {
      if (!verge) return '-'

      const isPacMode = verge.proxy_auto_config ?? false

      if (isPacMode) {
        // Режим PAC: показываем адрес прокси, который мы ожидаем установить
        return sysproxy?.current_port
          ? `127.0.0.1:${sysproxy.current_port}`
          : '-'
      } else {
        // Режим HTTP-прокси: предпочитаем системный адрес, но если формат
        // некорректен, используем ожидаемый адрес
        const systemServer = sysproxy?.server
        if (
          systemServer &&
          systemServer !== '-' &&
          !systemServer.startsWith(':')
        ) {
          return systemServer
        } else {
          // Системный адрес недействителен, возвращаем ожидаемый адрес прокси
          return sysproxy?.current_port
            ? `${sysproxy.proxy_host}:${sysproxy.current_port}`
            : '-'
        }
      }
    }

    return {
      sysproxy,
      systemProxyAddress: calculateSystemProxyAddress(),
    }
  }, [sysproxy, verge])

  const refreshersValue = useMemo(
    () => ({
      refreshProxy,
      refreshRules,
      refreshRuleProviders,
    }),
    [refreshProxy, refreshRules, refreshRuleProviders],
  )

  return (
    <ProxiesContext value={proxiesValue}>
      <RulesContext value={rulesValue}>
        <ClashConfigContext value={clashConfigValue}>
          <SystemContext value={systemValue}>
            <RefreshersContext value={refreshersValue}>
              {children}
            </RefreshersContext>
          </SystemContext>
        </ClashConfigContext>
      </RulesContext>
    </ProxiesContext>
  )
}
