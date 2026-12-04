import CloseRoundedIcon from '@mui/icons-material/CloseRounded'
import ExpandMoreRoundedIcon from '@mui/icons-material/ExpandMoreRounded'
import InfoOutlinedIcon from '@mui/icons-material/InfoOutlined'
import PercentRoundedIcon from '@mui/icons-material/PercentRounded'
import { Alert, Box, Button, IconButton } from '@mui/material'
import { useLockFn } from 'ahooks'
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { BannerText, BaseDialog } from '@/components/base'
import { SnowCap } from '@/components/home/new-year/decor'
import { openProviderLink } from '@/hooks/use-provider-links'
import { patchProfile } from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import { pressable } from '@/utils/pressable'

interface Props {
  profile: IProfileItem
  onChanged: () => Promise<unknown> | void
}

const BANNER_CLAMP_LINES = 5

const useClipped = (node: HTMLElement | null, text?: string) => {
  const [clipped, setClipped] = useState(false)
  useEffect(() => {
    if (!node) return
    const observer = new ResizeObserver(() =>
      setClipped(node.scrollHeight > node.clientHeight + 1),
    )
    observer.observe(node)
    return () => observer.disconnect()
  }, [node, text])
  return clipped
}

const clampSx = {
  display: '-webkit-box',
  WebkitBoxOrient: 'vertical',
  WebkitLineClamp: BANNER_CLAMP_LINES,
  overflow: 'hidden',
} as const

export const ProviderBanners = ({ profile, onChanged }: Props) => {
  const { t } = useTranslation()

  const [promoNode, setPromoNode] = useState<HTMLElement | null>(null)
  const [announceNode, setAnnounceNode] = useState<HTMLElement | null>(null)
  const promoClipped = useClipped(promoNode, profile.promo)
  const announceClipped = useClipped(announceNode, profile.announce)
  const [dialogBanner, setDialogBanner] = useState<'promo' | 'announce'>(
    'promo',
  )
  const [dialogOpen, setDialogOpen] = useState(false)

  const dismissPromo = useLockFn(async () => {
    if (!profile.uid) return
    try {
      await patchProfile(profile.uid, { promo_seen: true })
      await onChanged()
    } catch (error) {
      showNotice.error(error)
    }
  })

  const showPromo = Boolean(profile.promo) && !profile.promo_seen

  return (
    <>
      {showPromo ? (
        <Alert
          severity="info"
          icon={<PercentRoundedIcon fontSize="inherit" />}
          onClick={() => void openProviderLink(profile.promo_url)}
          {...(profile.promo_url &&
            pressable(() => void openProviderLink(profile.promo_url)))}
          sx={{
            position: 'relative',
            whiteSpace: 'pre-line',
            cursor: profile.promo_url ? 'pointer' : 'default',
            border: 1,
            borderColor: 'primary.main',
            borderRadius: '12px',
            boxShadow: 'var(--card-shadow)',
          }}
          action={
            <IconButton
              size="small"
              aria-label={t('shared.actions.close')}
              onClick={(event) => {
                event.stopPropagation()
                void dismissPromo()
              }}
            >
              <CloseRoundedIcon fontSize="small" />
            </IconButton>
          }
        >
          <SnowCap kind="banner" border={1} />
          <Box ref={setPromoNode} sx={clampSx}>
            <BannerText text={profile.promo} />
          </Box>
          {promoClipped ? (
            <Button
              size="small"
              endIcon={<ExpandMoreRoundedIcon />}
              sx={{ mt: 0.25, ml: -1.25 }}
              onClick={(event) => {
                event.stopPropagation()
                setDialogBanner('promo')
                setDialogOpen(true)
              }}
            >
              {t('home.components.banners.showFull')}
            </Button>
          ) : null}
        </Alert>
      ) : null}

      {profile.announce ? (
        <Alert
          severity="info"
          icon={<InfoOutlinedIcon fontSize="inherit" />}
          onClick={() => void openProviderLink(profile.announce_url)}
          {...(profile.announce_url &&
            pressable(() => void openProviderLink(profile.announce_url)))}
          sx={{
            position: 'relative',
            whiteSpace: 'pre-line',
            cursor: profile.announce_url ? 'pointer' : 'default',
            bgcolor: 'action.hover',
            color: 'text.secondary',
            borderRadius: '12px',
            '& .MuiAlert-icon': { color: 'text.secondary' },
          }}
        >
          {showPromo ? null : <SnowCap kind="banner" />}
          <Box ref={setAnnounceNode} sx={clampSx}>
            <BannerText text={profile.announce} />
          </Box>
          {announceClipped ? (
            <Button
              size="small"
              endIcon={<ExpandMoreRoundedIcon />}
              sx={{ mt: 0.25, ml: -1.25 }}
              onClick={(event) => {
                event.stopPropagation()
                setDialogBanner('announce')
                setDialogOpen(true)
              }}
            >
              {t('home.components.banners.showFull')}
            </Button>
          ) : null}
        </Alert>
      ) : null}

      <BaseDialog
        open={dialogOpen}
        title={
          dialogBanner === 'announce'
            ? t('home.components.banners.announceTitle')
            : t('home.components.banners.promoTitle')
        }
        fullWidth
        maxWidth="sm"
        disableOk
        cancelBtn={t('shared.actions.close')}
        contentSx={{
          whiteSpace: 'pre-line',
          maxHeight: 420,
          overflowY: 'auto',
        }}
        onClose={() => setDialogOpen(false)}
        onCancel={() => setDialogOpen(false)}
      >
        <BannerText
          text={dialogBanner === 'announce' ? profile.announce : profile.promo}
        />
      </BaseDialog>
    </>
  )
}
