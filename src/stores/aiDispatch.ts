import { computed, ref } from 'vue'
import { acceptHMRUpdate, defineStore } from 'pinia'
import { invoke } from '@tauri-apps/api/core'

export type TapTrigger = 'double_tap' | 'triple_tap' | 'off'
export type ReplyAction = 'off' | 'notify' | 'read'
export type DispatchLoadStatus = 'idle' | 'loading' | 'ready' | 'error'

export interface BotTarget {
  uuid: string
  name: string
}

export interface DispatchConfig {
  aiDispatchTrigger: TapTrigger
  translationTrigger: TapTrigger
  target: BotTarget | null
  replyAction: ReplyAction
}

export type TriggerOption = {
  label: string
  value: TapTrigger
  disabled?: boolean
}

export type BotTargetOption = {
  label: string
  value: string
}

export interface GestureLegendItem {
  gesture: string
  action: string
}

export function defaultDispatchConfig(): DispatchConfig {
  return {
    aiDispatchTrigger: 'off',
    translationTrigger: 'double_tap',
    target: null,
    replyAction: 'off'
  }
}

function cloneConfig(config: DispatchConfig): DispatchConfig {
  return {
    aiDispatchTrigger: config.aiDispatchTrigger,
    translationTrigger: config.translationTrigger,
    target: config.target ? { uuid: config.target.uuid, name: config.target.name } : null,
    replyAction: config.replyAction
  }
}

function appendTriggerSuffix(label: string, suffix: string): string {
  return suffix.startsWith('（') ? `${label}${suffix}` : `${label} ${suffix}`
}

export function buildTriggerOptions(
  otherTrigger: TapTrigger,
  usedSuffixKey: 'input.usedByTranslation' | 'input.usedByAiDispatch',
  t: (key: string) => string
): TriggerOption[] {
  const usedSuffix = t(usedSuffixKey)
  const items: Array<{ value: TapTrigger; labelKey: string }> = [
    { value: 'double_tap', labelKey: 'input.translationTriggerDoubleTap' },
    { value: 'triple_tap', labelKey: 'input.tripleTap' },
    { value: 'off', labelKey: 'input.translationTriggerOff' }
  ]
  return items.map(({ value, labelKey }) => {
    const baseLabel = t(labelKey)
    const occupied = value !== 'off' && otherTrigger === value
    return {
      label: occupied ? appendTriggerSuffix(baseLabel, usedSuffix) : baseLabel,
      value,
      disabled: occupied
    }
  })
}

export function buildBotTargetOptions(
  bots: BotTarget[],
  savedTarget: BotTarget | null
): BotTargetOption[] {
  const options = bots.map(bot => ({ label: bot.name, value: bot.uuid }))
  if (savedTarget && !bots.some(bot => bot.uuid === savedTarget.uuid)) {
    options.push({ label: savedTarget.name, value: savedTarget.uuid })
  }
  return options
}

export function isReplyActionDisabled(
  config: DispatchConfig,
  canEdit: boolean
): boolean {
  return !canEdit || config.aiDispatchTrigger === 'off' || config.target === null
}

export function isMultiTapActive(
  config: DispatchConfig,
  translationEnabled: boolean,
  loadStatus: DispatchLoadStatus = 'ready'
): boolean {
  if (loadStatus !== 'ready') return false
  const translationActive = translationEnabled && config.translationTrigger !== 'off'
  const aiDispatchActive = config.target !== null && config.aiDispatchTrigger !== 'off'
  return translationActive || aiDispatchActive
}

export function applyMultiTapWindowMs(
  config: DispatchConfig,
  translationEnabled: boolean,
  loadStatus: DispatchLoadStatus,
  value: number | null,
  write: (ms: number) => void
): boolean {
  if (!isMultiTapActive(config, translationEnabled, loadStatus)) return false
  const clamped = Math.round(Math.max(250, Math.min(700, Number(value ?? 400))))
  write(clamped)
  return true
}

export function buildGestureLegend(
  config: DispatchConfig,
  translationEnabled: boolean,
  t: (key: string) => string,
  loadStatus: DispatchLoadStatus = 'ready'
): GestureLegendItem[] {
  const items: GestureLegendItem[] = [
    { gesture: t('input.gestureTap'), action: t('input.actionHandsFree') },
    { gesture: t('input.gestureHold'), action: t('input.actionPushToTalk') }
  ]
  if (loadStatus !== 'ready') return items
  const effectiveTranslation: TapTrigger = translationEnabled ? config.translationTrigger : 'off'
  const effectiveAiDispatch: TapTrigger = config.target !== null ? config.aiDispatchTrigger : 'off'

  if (effectiveAiDispatch === 'double_tap') {
    items.push({ gesture: t('input.gestureDoubleTap'), action: t('input.actionAiDispatch') })
  } else if (effectiveTranslation === 'double_tap') {
    items.push({ gesture: t('input.gestureDoubleTap'), action: t('input.actionTranslate') })
  }

  if (effectiveAiDispatch === 'triple_tap') {
    items.push({ gesture: t('input.gestureTripleTap'), action: t('input.actionAiDispatch') })
  } else if (effectiveTranslation === 'triple_tap') {
    items.push({ gesture: t('input.gestureTripleTap'), action: t('input.actionTranslate') })
  }

  return items
}

export const useAiDispatchStore = defineStore('aiDispatch', () => {
  const config = ref<DispatchConfig>(defaultDispatchConfig())
  const bots = ref<BotTarget[]>([])
  const botsLoading = ref(false)
  const botsOffline = ref(false)
  const loadStatus = ref<DispatchLoadStatus>('idle')
  const saving = ref(false)
  const migrationWriteFailed = ref(false)

  const canEdit = computed(() => loadStatus.value === 'ready' && !saving.value)

  let loadRequestId = 0
  let botsRequestId = 0
  let inFlightSave: Promise<void> | null = null

  async function load(): Promise<void> {
    const requestId = ++loadRequestId
    loadStatus.value = 'loading'
    if (inFlightSave) {
      await inFlightSave.catch(() => {})
      if (requestId !== loadRequestId) return
    }
    try {
      const remote = await invoke<DispatchConfig & { migrationWriteFailed?: boolean }>('get_ai_dispatch_config')
      if (requestId !== loadRequestId) return
      config.value = cloneConfig(remote)
      migrationWriteFailed.value = remote.migrationWriteFailed === true
      loadStatus.value = 'ready'
    } catch {
      if (requestId !== loadRequestId) return
      loadStatus.value = 'error'
    }
  }

  async function refreshBots(): Promise<void> {
    const requestId = ++botsRequestId
    botsLoading.value = true
    try {
      const list = await invoke<BotTarget[]>('list_ai_dispatch_bots')
      if (requestId !== botsRequestId) return
      bots.value = list
      botsOffline.value = false
    } catch {
      if (requestId !== botsRequestId) return
      bots.value = []
      botsOffline.value = true
    } finally {
      if (requestId === botsRequestId) {
        botsLoading.value = false
      }
    }
  }

  function save(next: DispatchConfig): Promise<void> {
    if (loadStatus.value !== 'ready' || saving.value) {
      return Promise.resolve()
    }
    const payload = cloneConfig(next)
    saving.value = true
    const run = (async () => {
      try {
        const persisted = await invoke<DispatchConfig>('save_ai_dispatch_config', { config: payload })
        config.value = cloneConfig(persisted)
        migrationWriteFailed.value = false
      } finally {
        saving.value = false
        inFlightSave = null
      }
    })()
    inFlightSave = run
    return run
  }

  function setTranslationTrigger(trigger: TapTrigger): Promise<void> {
    if (!canEdit.value) return Promise.resolve()
    return save({ ...cloneConfig(config.value), translationTrigger: trigger })
  }

  function setAiDispatchTrigger(trigger: TapTrigger): Promise<void> {
    if (!canEdit.value) return Promise.resolve()
    return save({ ...cloneConfig(config.value), aiDispatchTrigger: trigger })
  }

  function setTarget(target: BotTarget | null): Promise<void> {
    if (!canEdit.value) return Promise.resolve()
    return save({ ...cloneConfig(config.value), target })
  }

  function setReplyAction(value: ReplyAction): Promise<void> {
    if (isReplyActionDisabled(config.value, canEdit.value)) return Promise.resolve()
    return save({ ...cloneConfig(config.value), replyAction: value })
  }

  return {
    config,
    bots,
    botsLoading,
    botsOffline,
    loadStatus,
    saving,
    migrationWriteFailed,
    canEdit,
    load,
    refreshBots,
    save,
    setTranslationTrigger,
    setAiDispatchTrigger,
    setTarget,
    setReplyAction
  }
})

if (import.meta.hot) {
  import.meta.hot.accept(acceptHMRUpdate(useAiDispatchStore, import.meta.hot))
}
