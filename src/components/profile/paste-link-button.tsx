import { ContentPasteRounded } from '@mui/icons-material'
import { IconButton, InputAdornment } from '@mui/material'
import { readText } from '@tauri-apps/plugin-clipboard-manager'
import { useLockFn } from 'ahooks'
import { useTranslation } from 'react-i18next'

import { showNotice } from '@/services/notice-service'
import { firstLine } from '@/utils/first-line'

/** Кнопка в конце поля ссылки: вставляет из буфера первую непустую строку. */
export const PasteLinkAdornment = ({
  disabled,
  onPaste,
}: {
  disabled?: boolean
  onPaste: (link: string) => void
}) => {
  const { t } = useTranslation()
  const paste = useLockFn(async () => {
    // Без текста в буфере плагин отвечает ошибкой, а не пустой строкой.
    const text = firstLine(await readText().catch(() => ''))
    if (text) onPaste(text)
    else showNotice.info('profiles.modals.profileForm.feedback.clipboardEmpty')
  })
  const label = t('profiles.modals.profileForm.actions.pasteLink')

  return (
    <InputAdornment position="end">
      <IconButton
        size="small"
        edge="end"
        disabled={disabled}
        title={label}
        aria-label={label}
        onClick={() => void paste()}
      >
        <ContentPasteRounded fontSize="small" />
      </IconButton>
    </InputAdornment>
  )
}
