import { ExpandMoreRounded } from '@mui/icons-material'
import {
  Accordion,
  AccordionDetails,
  AccordionSummary,
  Box,
  Button,
  FormControl,
  InputAdornment,
  InputLabel,
  LinearProgress,
  MenuItem,
  Select,
  styled,
  TextField,
  Typography,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import type { Ref } from 'react'
import {
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from 'react'
import { Controller, useForm, useFormState } from 'react-hook-form'
import { useTranslation } from 'react-i18next'

import { BaseDialog, Switch } from '@/components/base'
import { addStageText, useAddStage } from '@/hooks/use-add-stage'
import { useProfiles } from '@/hooks/use-profiles'
import {
  createProfile,
  getProfiles,
  patchProfile,
  setSecureChannel,
} from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import { setCacheData } from '@/services/query-client'
import type { TranslationKey } from '@/types/generated/i18n-keys'
import { chanFingerprint } from '@/utils/chan-fingerprint'
import { profileDate } from '@/utils/date-text'
import {
  errorReason,
  explainErrorKey,
  subscriptionFault,
  trimRawError,
} from '@/utils/error-explanation'
import parseTraffic from '@/utils/parse-traffic'
import { profileEditPatch } from '@/utils/profile-edit'
import { profileDisplayName } from '@/utils/profile-name'
import { clockSkew } from '@/utils/subscription-status'
import { version } from '@root/package.json'

import { FileInput } from './file-input'
import { PasteLinkAdornment } from './paste-link-button'

interface Props {
  onChange: (isActivating?: boolean) => void
}

export interface ProfileViewerRef {
  create: () => void
  edit: (item: IProfileItem) => void
}

/** clod:Э9-05 — нижний порог интервала автообновления, в минутах. */
const MIN_UPDATE_INTERVAL_MINUTES = 60

/** clod: «создать новую группу» как отдельный пункт списка. */
const NEW_GROUP = '__clod_new_group__'

const FAULT_TITLES = {
  save: 'profiles.modals.profileForm.feedback.saveFailed',
  link: 'profiles.modals.profileForm.feedback.failed',
  network: 'profiles.modals.profileForm.feedback.unreachable',
  other: 'profiles.modals.profileForm.feedback.addFailed',
} as const satisfies Record<string, TranslationKey>

/** clod: строк несколько, берём случайную — ожидание в пару секунд. */
const LOADING_LINES = [
  'profiles.modals.profileForm.feedback.loading1',
  'profiles.modals.profileForm.feedback.loading2',
  'profiles.modals.profileForm.feedback.loading3',
  'profiles.modals.profileForm.feedback.loading4',
  'profiles.modals.profileForm.feedback.loading5',
] as const

// create or edit the profile
// remote / local
type ProfileViewerProps = Props & { ref?: Ref<ProfileViewerRef> }

/**
 * clod: раньше это была одна форма на десять полей — тип Remote/Local, имя,
 * описание, ссылка, User-Agent, таймаут, интервал и четыре тумблера, — причём
 * одинаковая и для добавления подписки, и для правки существующей. Человеку,
 * который просто купил подписку, нужно ровно одно поле.
 *
 * Теперь добавление идёт в два шага: сначала ссылка (всё прочее свёрнуто в
 * «Дополнительно»), затем — что нашлось по ней, чтобы было видно, ту ли
 * подписку добавил. Правка существующей осталась обычной формой с раскрытыми
 * полями: сюда заходят именно за ними.
 */
export function ProfileViewer({ onChange, ref }: ProfileViewerProps) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [openType, setOpenType] = useState<'new' | 'edit'>('new')
  const [loading, setLoading] = useState(false)
  const [loadingLine, setLoadingLine] = useState<
    (typeof LOADING_LINES)[number]
  >(LOADING_LINES[0])
  const [formError, setFormError] = useState<{
    title: TranslationKey
    text: string
    url: boolean
  }>()
  const [intervalError, setIntervalError] = useState<string>()
  const [added, setAdded] = useState<IProfileItem>()
  const [newGroup, setNewGroup] = useState('')
  const { profiles, mutateProfiles } = useProfiles()
  const { stage: addStage, reset: resetAddStage } = useAddStage()
  // Подписка, у которой идёт проба канала: занятость принадлежит ей, а не
  // окну — переоткрытое окно той же подписки видит пробу, другой — нет.
  const [chanBusyFor, setChanBusyFor] = useState<string>()
  const [chanError, setChanError] = useState<string>()
  const [chanOffAsked, setChanOffAsked] = useState(false)

  // file input
  const fileDataRef = useRef<string | null>(null)
  const [fileName, setFileName] = useState<string>()
  const openedRef = useRef<IProfileItem | undefined>(undefined)
  const sessionRef = useRef(0)

  const { control, watch, setValue, reset, handleSubmit, getValues } =
    useForm<IProfileItem>({
      defaultValues: {
        type: 'remote',
        name: '',
        custom_name: '',
        desc: '',
        url: '',
        group: '',
        option: {
          with_proxy: false,
          self_proxy: false,
          // Бэкенд без значения ставит «да» — окно показывает то, что сохранится.
          allow_auto_update: true,
        },
      },
    })
  const { isDirty } = useFormState({ control })

  // Уже существующие группы — список для выбора.
  const groups = useMemo(() => {
    const seen = new Set<string>()
    for (const item of profiles?.items ?? []) {
      const group = item.group?.trim()
      if (group) seen.add(group)
    }
    return [...seen].sort((a, b) => a.localeCompare(b))
  }, [profiles?.items])

  const resetState = () => {
    setAdded(undefined)
    setFormError(undefined)
    setIntervalError(undefined)
    setNewGroup('')
    setChanError(undefined)
    setChanOffAsked(false)
    setFileName(undefined)
    resetAddStage()
  }

  useImperativeHandle(ref, () => ({
    create: () => {
      sessionRef.current += 1
      reset()
      resetState()
      openedRef.current = undefined
      setOpenType('new')
      setOpen(true)
    },
    edit: (item: IProfileItem) => {
      sessionRef.current += 1
      reset()
      resetState()
      openedRef.current = item
      if (item) {
        Object.entries(item).forEach(([key, value]) => {
          setValue(key as any, value)
        })
      }
      setOpenType('edit')
      setOpen(true)
    },
  }))

  // clod:Э9-05 — у профиля, заведённого раньше с более частым расписанием, поле не
  // должно светиться ошибкой и обещать порог: сохранить его как есть мы разрешаем.
  const openedWith = openedRef.current?.option?.update_interval
  const intervalFloor =
    typeof openedWith === 'number' && openedWith > 0
      ? Math.min(MIN_UPDATE_INTERVAL_MINUTES, openedWith)
      : MIN_UPDATE_INTERVAL_MINUTES

  // clod:chan — защищённый канал у добавленной подписки: живое состояние из
  // реестра, а не поле формы — переключатель действует сразу, без «Сохранить».
  const editedUid = watch('uid')
  const chanBusy = chanBusyFor !== undefined && chanBusyFor === editedUid
  const secureOn =
    openType === 'edit' &&
    profiles?.items?.some(
      (item) => item.uid === editedUid && item.option?.secure === true,
    ) === true

  // Окно закрыли посреди пробы — её итог уже записан бэкендом за той
  // подпиской; ошибка показывается только в окне, где пробу запускали.
  const switchChannel = useLockFn(async (on: boolean) => {
    if (!editedUid) return
    const session = sessionRef.current
    setChanBusyFor(editedUid)
    setChanError(undefined)
    try {
      await setSecureChannel(editedUid, on)
      await mutateProfiles()
    } catch (err) {
      if (session !== sessionRef.current) return
      setChanError(errorReason(err, t))
    } finally {
      setChanBusyFor(undefined)
    }
  })

  // clod:chan — отпечаток закреплённого ключа прослойки. Нужен ровно для
  // одного: сверить голосом с тем, что показывает админка провайдера, если
  // возникло подозрение на подмену, — поэтому в том же виде, что у неё.
  const chanPin = profiles?.items?.find((item) => item.uid === editedUid)
    ?.option?.chan_pin
  const [chanPrint, setChanPrint] = useState<{ pin: string; text?: string }>()
  useEffect(() => {
    if (!chanPin) return
    let actual = true
    void chanFingerprint(chanPin)
      .catch(() => undefined)
      .then((text) => {
        if (actual) setChanPrint({ pin: chanPin, text })
      })
    return () => {
      actual = false
    }
  }, [chanPin])
  const chanFingerprintText =
    chanPrint?.pin === chanPin ? chanPrint?.text : undefined

  const selfProxy = watch('option.self_proxy')
  const withProxy = watch('option.with_proxy')

  useEffect(() => {
    if (selfProxy) setValue('option.with_proxy', false)
  }, [selfProxy, setValue])

  useEffect(() => {
    if (withProxy) setValue('option.self_proxy', false)
  }, [setValue, withProxy])

  const handleOk = useLockFn(
    handleSubmit(async (form) => {
      // Второй шаг: подписка уже добавлена, кнопка просто закрывает окно.
      if (added) {
        handleClose()
        return
      }

      const session = sessionRef.current
      resetAddStage()
      setLoading(true)
      setLoadingLine(
        LOADING_LINES[Math.floor(Math.random() * LOADING_LINES.length)],
      )
      setFormError(undefined)
      setIntervalError(undefined)
      const isUpdate = openType === 'edit'
      try {
        if (form.type === 'remote' && !form.url) {
          setFormError({
            title: 'profiles.modals.profileForm.feedback.failed',
            text: t('profiles.modals.profileForm.errors.urlRequired'),
            url: true,
          })
          return
        }

        // Обработка данных формы
        const option = form.option ? { ...form.option } : undefined
        if (option?.timeout_seconds) {
          option.timeout_seconds = +option.timeout_seconds
        } else if (option) {
          option.timeout_seconds = undefined
        }
        if (option?.update_interval) {
          option.update_interval = +option.update_interval
        } else if (option) {
          option.update_interval = undefined
        }
        if (option?.user_agent === '') {
          option.user_agent = undefined
        }

        const isRemote = form.type === 'remote'

        // clod:Э9-05 — ниже часа ходить к панели незачем: заголовок
        // `profile-update-interval` и так задаётся в часах, а более частое
        // расписание только множит запросы. Говорим об этом вслух, а не поднимаем
        // значение молча: настройка пользовательская, и подменять её за спиной
        // человека нельзя. Спрашиваем только с введённого сейчас значения — иначе
        // профиль со старым частым интервалом нельзя было бы даже переименовать.
        if (
          isRemote &&
          option?.update_interval &&
          option.update_interval < MIN_UPDATE_INTERVAL_MINUTES &&
          option.update_interval !== openedRef.current?.option?.update_interval
        ) {
          setIntervalError(
            t('profiles.modals.profileForm.errors.intervalTooShort', {
              minutes: MIN_UPDATE_INTERVAL_MINUTES,
            }),
          )
          return
        }
        // clod:panel-name — у подписки `name` всегда даёт панель, а поле формы
        // пишет в `custom_name`: пустое — значит «как назовёт панель». Локальному
        // конфигу заголовков ждать неоткуда, там подстановка остаётся.
        const name = isRemote
          ? undefined
          : form.name?.trim() ||
            fileName ||
            openedRef.current?.name ||
            t('profiles.components.profileItem.localFile')
        const group =
          form.group === NEW_GROUP ? newGroup.trim() : form.group?.trim()
        // При правке «Без группы» — пустая строка: незаданное поле правка пропускает.
        const item = {
          ...form,
          name,
          group: isUpdate ? (group ?? '') : group || undefined,
          option,
        }

        // Проверяем, является ли конфиг текущим активным
        const isActivating = isUpdate && form.uid === (profiles?.current ?? '')

        let changed = true
        let alreadyAdded = false
        if (isUpdate) {
          if (!form.uid || !openedRef.current)
            throw new Error(
              t('profiles.modals.profileForm.errors.profileMissing'),
            )
          const latest = (await getProfiles()).items?.find(
            (p) => p.uid === form.uid,
          )
          const patch = profileEditPatch(
            openedRef.current,
            item,
            latest?.option,
          )
          changed = Object.keys(patch).length > 0
          if (changed) await patchProfile(form.uid, patch)
        } else {
          // Подписку бэкенд сам качает по всем маршрутам (напрямую, через ядро,
          // через системный прокси) со своим потолком времени.
          alreadyAdded = !(await createProfile(item, fileDataRef.current))
        }

        // Список перечитываем здесь, одним запросом: по нему же ищется
        // только что добавленная подписка. Не прочитался — прежний не берём.
        const fresh = await getProfiles().catch(() => undefined)
        if (fresh) setCacheData(['getProfiles'], fresh)
        else void mutateProfiles()
        onChange(isActivating && changed)
        if (session !== sessionRef.current) return
        fileDataRef.current = null

        // clod: при добавлении окно не закрывается — показываем второй шаг с
        // тем, что нашлось по ссылке. При правке закрываем как раньше; уже
        // добавленную подписку второй раз не добавляем — тоже закрываем.
        if (alreadyAdded) {
          setOpen(false)
          showNotice.info(
            'shared.feedback.notifications.importSubscriptionExists',
          )
        } else if (openType === 'new') {
          const items = fresh?.items ?? []
          const match =
            [...items]
              .reverse()
              .find((profile) =>
                isRemote ? profile.url === form.url : profile.name === name,
              ) ?? items[items.length - 1]
          setAdded(
            match ??
              ({ name, custom_name: form.custom_name?.trim() } as IProfileItem),
          )
        } else {
          setOpen(false)
        }
      } catch (err) {
        // clod: ошибка живёт в окне, а не улетает тостом — введённое не теряется.
        if (session !== sessionRef.current) return
        // Причина — через словарь объяснений, как в уведомлениях: «Сервер
        // провайдера не отвечает» вместо метки бэкенда.
        const raw = err instanceof Error ? err.message : String(err)
        const explained = explainErrorKey(raw)
        const fault = isUpdate ? 'save' : subscriptionFault(explained)
        setFormError({
          title: FAULT_TITLES[fault],
          text: explained ? t(explained) : trimRawError(raw),
          url: fault === 'link',
        })
      } finally {
        setLoading(false)
      }
    }),
  )

  const handleClose = () => {
    // Идущую загрузку остановить нечем: закрытое окно не отменило бы её, и
    // подписка появилась бы позже сама. Окно ждёт — у загрузки свой потолок.
    if (loading) return
    sessionRef.current += 1
    setOpen(false)
    fileDataRef.current = null
  }

  const text = {
    fullWidth: true,
    size: 'small',
    margin: 'normal',
    variant: 'outlined',
    autoComplete: 'off',
    autoCorrect: 'off',
  } as const

  const formType = watch('type')
  const groupValue = watch('group')
  // clod: `interval_locked` поднимает бэкенд, когда интервал пришёл из
  // заголовка `profile-update-interval`, а пользователь своего не задавал.
  const intervalLocked = Boolean(watch('interval_locked'))
  const isRemote = formType === 'remote'
  const isLocal = formType === 'local'
  const isNew = openType === 'new'
  const needFile = isLocal && isNew && !added && !fileName

  const title = added
    ? t('profiles.modals.profileForm.title.added')
    : isNew
      ? isLocal
        ? t('profiles.modals.profileForm.title.createLocal')
        : t('profiles.modals.profileForm.title.create')
      : t('profiles.modals.profileForm.title.edit')

  const okBtn = added
    ? t('shared.actions.done')
    : isNew
      ? t('shared.actions.add')
      : t('shared.actions.save')

  /* clod:chan — защищённый канал добавленной подписки. При добавлении
     переключателя нет: канал пробуется сам, а нет его у провайдера — подписка
     идёт обычным путём. Здесь его можно включить (сначала проба) и выключить
     (сначала предупреждение). */
  const secureField = (
    <>
      <StyledBox>
        <InputLabel>
          {t('profiles.modals.profileForm.fields.secureChannel')}
        </InputLabel>
        <Switch
          checked={secureOn}
          disabled={chanBusy}
          onChange={(_, on) => {
            if (on) void switchChannel(true)
            else setChanOffAsked(true)
          }}
          color="primary"
        />
      </StyledBox>

      <Box sx={{ mt: -0.5, mb: 1, px: 0.5 }}>
        <Typography variant="caption" color="text.secondary">
          {t('profiles.modals.profileForm.hints.secureSupport')}
        </Typography>
      </Box>

      {chanBusy && (
        <Box sx={{ mt: -0.5, mb: 1, px: 0.5 }}>
          <LinearProgress />
          <Typography
            variant="caption"
            color="text.secondary"
            sx={{ display: 'block', mt: 0.5 }}
          >
            {t('profiles.modals.profileForm.stages.checking')}
          </Typography>
        </Box>
      )}

      {chanError && !chanBusy && (
        <Box sx={{ mt: -0.5, mb: 1, px: 0.5 }}>
          <Typography variant="caption" sx={{ color: 'error.main' }}>
            {chanError}
          </Typography>
        </Box>
      )}

      {!secureOn && !chanBusy && !chanError && (
        <Box sx={{ mt: -0.5, mb: 1, px: 0.5 }}>
          <Typography variant="caption" color="text.secondary">
            {t('profiles.modals.profileForm.hints.secureChannel')}
          </Typography>
        </Box>
      )}

      {secureOn && chanFingerprintText && (
        <Box sx={{ mt: -0.5, mb: 1, px: 0.5 }}>
          <Typography variant="caption" color="text.secondary">
            {t('profiles.modals.profileForm.fields.secureKey')}
            {': '}
            <Box component="span" sx={{ fontFamily: 'monospace' }}>
              {chanFingerprintText}
            </Box>
          </Typography>
        </Box>
      )}
    </>
  )

  const panelName =
    isRemote && !isNew && watch('name_from_panel') ? watch('name') : undefined

  const advanced = (
    <>
      <Controller
        key={isRemote ? 'custom_name' : 'name'}
        name={isRemote ? 'custom_name' : 'name'}
        control={control}
        render={({ field }) => (
          <TextField
            {...text}
            {...field}
            placeholder={panelName}
            slotProps={panelName ? { inputLabel: { shrink: true } } : undefined}
            label={t('profiles.modals.profileForm.fields.displayName')}
          />
        )}
      />

      <Controller
        name="group"
        control={control}
        render={({ field }) => (
          <FormControl size="small" fullWidth sx={{ mt: 1, mb: 1 }}>
            <InputLabel>
              {t('profiles.modals.profileForm.fields.group')}
            </InputLabel>
            <Select
              {...field}
              value={field.value ?? ''}
              label={t('profiles.modals.profileForm.fields.group')}
            >
              <MenuItem value="">
                {t('profiles.modals.profileForm.fields.noGroup')}
              </MenuItem>
              {groups.map((group) => (
                <MenuItem key={group} value={group}>
                  {group}
                </MenuItem>
              ))}
              <MenuItem value={NEW_GROUP}>
                {t('profiles.modals.profileForm.fields.newGroup')}
              </MenuItem>
            </Select>
          </FormControl>
        )}
      />

      {groupValue === NEW_GROUP && (
        <TextField
          {...text}
          autoFocus
          value={newGroup}
          onChange={(event) => setNewGroup(event.target.value)}
          label={t('profiles.modals.profileForm.fields.newGroupName')}
        />
      )}

      <Controller
        name="desc"
        control={control}
        render={({ field }) => (
          <TextField
            {...text}
            {...field}
            label={t('profiles.modals.profileForm.fields.description')}
          />
        )}
      />

      {isRemote && (
        <>
          {/* clod: интервал, заданный провайдером через
              `profile-update-interval`, менять нельзя — иначе обещание
              «задан провайдером» остаётся только в документации. Поле
              выключено и объясняет почему. */}
          <Controller
            name="option.update_interval"
            control={control}
            render={({ field }) => (
              <TextField
                {...text}
                {...field}
                type="number"
                disabled={intervalLocked}
                error={Boolean(intervalError)}
                label={t('profiles.modals.profileForm.fields.updateInterval')}
                helperText={
                  intervalLocked
                    ? t('profiles.modals.profileForm.hints.intervalLocked')
                    : intervalError
                      ? intervalError
                      : intervalFloor < MIN_UPDATE_INTERVAL_MINUTES
                        ? undefined
                        : t('profiles.modals.profileForm.hints.intervalFloor', {
                            minutes: MIN_UPDATE_INTERVAL_MINUTES,
                          })
                }
                slotProps={{
                  htmlInput: { min: intervalFloor },
                  input: {
                    endAdornment: (
                      <InputAdornment position="end">
                        {t('shared.units.minutes')}
                      </InputAdornment>
                    ),
                  },
                }}
              />
            )}
          />

          <Controller
            name="option.timeout_seconds"
            control={control}
            render={({ field }) => (
              <TextField
                {...text}
                {...field}
                type="number"
                placeholder="20"
                label={t('profiles.modals.profileForm.fields.httpTimeout')}
                slotProps={{
                  input: {
                    endAdornment: (
                      <InputAdornment position="end">
                        {t('shared.units.seconds')}
                      </InputAdornment>
                    ),
                  },
                }}
              />
            )}
          />

          <Controller
            name="option.user_agent"
            control={control}
            render={({ field }) => (
              <TextField
                {...text}
                {...field}
                placeholder={`ClodClash/${version}`}
                label="User Agent"
              />
            )}
          />

          <Controller
            name="option.allow_auto_update"
            control={control}
            render={({ field }) => (
              <StyledBox>
                <InputLabel>
                  {t('profiles.modals.profileForm.fields.allowAutoUpdate')}
                </InputLabel>
                <Switch checked={field.value} {...field} color="primary" />
              </StyledBox>
            )}
          />

          {!isNew && secureField}

          <Controller
            name="option.self_proxy"
            control={control}
            render={({ field }) => (
              <StyledBox>
                <InputLabel>
                  {t('profiles.modals.profileForm.fields.useClashProxy')}
                </InputLabel>
                <Switch checked={field.value} {...field} color="primary" />
              </StyledBox>
            )}
          />

          <Controller
            name="option.with_proxy"
            control={control}
            render={({ field }) => (
              <StyledBox>
                <InputLabel>
                  {t('profiles.modals.profileForm.fields.useSystemProxy')}
                </InputLabel>
                <Switch checked={field.value} {...field} color="primary" />
              </StyledBox>
            )}
          />

          <Controller
            name="option.danger_accept_invalid_certs"
            control={control}
            render={({ field }) => (
              <StyledBox>
                <InputLabel>
                  {t('profiles.modals.profileForm.fields.acceptInvalidCerts')}
                </InputLabel>
                <Switch checked={field.value} {...field} color="primary" />
              </StyledBox>
            )}
          />
        </>
      )}
    </>
  )

  return (
    <BaseDialog
      open={open}
      title={title}
      contentSx={{ width: 375, pb: 0, maxHeight: '80%' }}
      okBtn={okBtn}
      cancelBtn={t('shared.actions.cancel')}
      disableCancel={Boolean(added) || loading}
      onClose={handleClose}
      onCancel={handleClose}
      onOk={handleOk}
      loading={loading || chanBusy}
      // Свой файл без файла добавлять нечего.
      changes={needFile ? 0 : undefined}
      dirty={!added && (isDirty || Boolean(fileName))}
      footerStart={
        needFile
          ? t('profiles.modals.profileForm.errors.fileRequired')
          : undefined
      }
    >
      {/* Шаг 2: что нашлось по ссылке. */}
      {added ? (
        <Box sx={{ pt: 1 }}>
          <Box
            sx={{
              border: (theme) => `1px solid ${theme.palette.divider}`,
              borderRadius: '12px',
              p: 1.5,
            }}
          >
            <Typography sx={{ fontSize: 16, fontWeight: 600 }} noWrap>
              {profileDisplayName(added)}
            </Typography>
            {added.extra ? (
              <>
                <Typography
                  variant="caption"
                  color="text.secondary"
                  sx={{ display: 'block', mt: 0.5 }}
                >
                  {parseTraffic(
                    (added.extra.upload ?? 0) + (added.extra.download ?? 0),
                  )}
                  {' / '}
                  {added.extra.total
                    ? parseTraffic(added.extra.total)
                    : t('profiles.components.profileItem.labels.unlimited')}
                </Typography>
                <Typography
                  variant="caption"
                  color="text.secondary"
                  sx={{ display: 'block' }}
                >
                  {added.extra.expire
                    ? profileDate(added.extra.expire - (clockSkew(added) ?? 0))
                    : t('profiles.components.profileItem.labels.neverExpires')}
                </Typography>
              </>
            ) : (
              <Typography
                variant="caption"
                color="text.secondary"
                sx={{ display: 'block', mt: 0.5, overflowWrap: 'anywhere' }}
              >
                {added.url}
              </Typography>
            )}
          </Box>
          <Typography sx={{ mt: 1.5, color: 'success.main', fontWeight: 500 }}>
            {t(
              added.type === 'local'
                ? 'profiles.modals.profileForm.feedback.fileAdded'
                : 'profiles.modals.profileForm.feedback.added',
            )}
          </Typography>
          {added.type === 'remote' && (
            <Typography
              variant="caption"
              color="text.secondary"
              sx={{ display: 'block', mt: 0.5, mb: 1 }}
            >
              {t(
                added.option?.secure
                  ? 'profiles.modals.profileForm.feedback.channelOn'
                  : 'profiles.modals.profileForm.feedback.channelOff',
              )}
            </Typography>
          )}
        </Box>
      ) : (
        <>
          {isRemote && (
            <Controller
              name="url"
              control={control}
              render={({ field }) => (
                <TextField
                  {...text}
                  {...field}
                  autoFocus={isNew}
                  multiline
                  error={Boolean(formError?.url)}
                  // Адрес — одна строка: Enter, как на приветствии, — «Добавить».
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' && !event.shiftKey) {
                      event.preventDefault()
                      void handleOk()
                    }
                  }}
                  label={t(
                    'profiles.modals.profileForm.fields.subscriptionUrl',
                  )}
                  slotProps={
                    isNew
                      ? {
                          input: {
                            endAdornment: (
                              <PasteLinkAdornment
                                disabled={loading}
                                onPaste={field.onChange}
                              />
                            ),
                          },
                        }
                      : undefined
                  }
                />
              )}
            />
          )}

          {isLocal && isNew && (
            <FileInput
              onChange={(file, val) => {
                setValue('name', getValues('name') || file.name)
                setFileName(file.name)
                fileDataRef.current = val
              }}
            />
          )}

          {loading && (
            <Box sx={{ mt: 1 }}>
              <LinearProgress />
              <Typography
                variant="caption"
                color="text.secondary"
                sx={{ display: 'block', mt: 0.75 }}
              >
                {addStage ? t(...addStageText(addStage)) : t(loadingLine)}
              </Typography>
            </Box>
          )}

          {formError && (
            <Box sx={{ mt: 1 }}>
              <Typography variant="caption" sx={{ color: 'error.main' }}>
                {t(formError.title)}
              </Typography>
              <Typography
                variant="caption"
                color="text.secondary"
                sx={{ display: 'block', mt: 0.5, wordBreak: 'break-word' }}
              >
                {formError.text}
              </Typography>
            </Box>
          )}

          {isNew && isRemote && !loading && !formError && (
            <Typography
              variant="caption"
              color="text.secondary"
              sx={{ display: 'block', mt: 0.5 }}
            >
              {t('profiles.modals.profileForm.feedback.hint')}
            </Typography>
          )}

          {isNew ? (
            <Accordion
              disableGutters
              elevation={0}
              sx={{
                mt: 1.5,
                background: 'transparent',
                '&:before': { display: 'none' },
              }}
            >
              <AccordionSummary
                expandIcon={<ExpandMoreRounded />}
                sx={{ px: 0, minHeight: 36 }}
              >
                <Typography sx={{ fontSize: 13, color: 'primary.main' }}>
                  {t('profiles.modals.profileForm.fields.advanced')}
                </Typography>
              </AccordionSummary>
              <AccordionDetails sx={{ px: 0, pt: 0 }}>
                {advanced}
              </AccordionDetails>
            </Accordion>
          ) : (
            advanced
          )}

          {isNew && (
            <Box sx={{ mt: 1, mb: 1 }}>
              <Button
                size="small"
                sx={{ ml: -1.25 }}
                onClick={() => {
                  setValue('type', isLocal ? 'remote' : 'local')
                  setFormError(undefined)
                }}
              >
                {isLocal
                  ? t('profiles.modals.profileForm.actions.useLink')
                  : t('profiles.modals.profileForm.actions.useFile')}
              </Button>
            </Box>
          )}
        </>
      )}
      <BaseDialog
        open={chanOffAsked}
        title={t('profiles.modals.profileForm.secureOff.title')}
        okBtn={t('profiles.modals.profileForm.secureOff.confirm')}
        cancelBtn={t('shared.actions.cancel')}
        contentSx={{ width: { xs: 320, sm: 400 } }}
        onCancel={() => setChanOffAsked(false)}
        onClose={() => setChanOffAsked(false)}
        onOk={() => {
          setChanOffAsked(false)
          void switchChannel(false)
        }}
      >
        <Typography variant="body2">
          {t('profiles.modals.profileForm.secureOff.body')}
        </Typography>
      </BaseDialog>
    </BaseDialog>
  )
}

const StyledBox = styled(Box)(() => ({
  margin: '8px 0 8px 8px',
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
}))
