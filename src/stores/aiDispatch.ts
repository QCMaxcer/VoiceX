import { ref } from 'vue'
import { acceptHMRUpdate, defineStore } from 'pinia'
import { invoke } from '@tauri-apps/api/core'
import { useSettingsStore } from './settings'

export type TapTrigger = 'double_tap' | 'triple_tap' | 'off'

export interface BotTarget {
  uuid: string
  name: string
}

export interface DispatchConfig {
  aiDispatchTrigger: TapTrigger
  translationTrigger: TapTrigger
  target: BotTarget | null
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
    target: null
  }
}

function cloneConfig(config: DispatchConfig): DispatchConfig {
  return {
    aiDispatchTrigger: config.aiDispatchTrigger,
    translationTrigger: config.translationTrigger,
    target: config.target ? { uuid: config.target.uuid, name: config.target.name } : null
  }
}

export function toOfficialTranslationTrigger(trigger: TapTrigger): 'double_tap' | 'off' {
  return trigger === 'off' ? 'off' : 'double_tap'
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

export function isMultiTapActive(config: DispatchConfig, translationEnabled: boolean): boolean {
  const translationActive = translationEnabled && config.translationTrigger !== 'off'
  const aiDispatchActive = config.target !== null && config.aiDispatchTrigger !== 'off'
  return translationActive || aiDispatchActive
}

export function buildGestureLegend(
  config: DispatchConfig,
  translationEnabled: boolean,
  t: (key: string) => string
): GestureLegendItem[] {
  const items: GestureLegendItem[] = [
    { gesture: t('input.gestureTap'), action: t('input.actionHandsFree') },
    { gesture: t('input.gestureHold'), action: t('input.actionPushToTalk') }
  ]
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
  const loaded = ref(false)

  let savedConfig: DispatchConfig = defaultDispatchConfig()
  let revision = 0
  let saveQueue: Promise<void> = Promise.resolve()
  let botsRequest = 0

  async function load() {
    const startRevision = revision
    const remote = await invoke<DispatchConfig>('get_ai_dispatch_config')
    if (revision !== startRevision) return
    savedConfig = cloneConfig(remote)
    config.value = cloneConfig(remote)
    loaded.value = true
  }

  async function refreshBots() {
    const request = ++botsRequest
    botsLoading.value = true
    try {
      const list = await invoke<BotTarget[]>('list_ai_dispatch_bots')
      if (request !== botsRequest) return
      bots.value = list
      botsOffline.value = false
    } catch {
      if (request !== botsRequest) return
      bots.value = []
      botsOffline.value = true
    } finally {
      if (request === botsRequest) {
        botsLoading.value = false
      }
    }
  }

  function save(next: DispatchConfig): Promise<void> {
    const draft = cloneConfig(next)
    config.value = cloneConfig(draft)
    const myRevision = ++revision

    const settingsStore = useSettingsStore()
    const task = saveQueue.then(async () => {
      const previous = cloneConfig(savedConfig)
      const previousOfficial = toOfficialTranslationTrigger(previous.translationTrigger)
      const nextOfficial = toOfficialTranslationTrigger(draft.translationTrigger)
      const needOfficialWrite =
        draft.translationTrigger !== previous.translationTrigger ||
        settingsStore.settings.translationTriggerMode !== nextOfficial

      let forkWritten = false
      try {
        await invoke('save_ai_dispatch_config', { config: draft })
        forkWritten = true
        if (needOfficialWrite) {
          settingsStore.updateSetting('translationTriggerMode', nextOfficial)
          await settingsStore.forceSaveSettings()
        }
        savedConfig = cloneConfig(draft)
      } catch (error) {
        if (forkWritten) {
          await invoke('save_ai_dispatch_config', { config: previous }).catch(() => {})
        }
        if (myRevision === revision) {
          config.value = cloneConfig(savedConfig)
          if (settingsStore.settings.translationTriggerMode !== previousOfficial) {
            settingsStore.updateSetting('translationTriggerMode', previousOfficial)
          }
        }
        throw error
      }
    })
    saveQueue = task.catch(() => {})
    return task
  }

  function setTranslationTrigger(trigger: TapTrigger): Promise<void> {
    return save({ ...cloneConfig(config.value), translationTrigger: trigger })
  }

  function setAiDispatchTrigger(trigger: TapTrigger): Promise<void> {
    return save({ ...cloneConfig(config.value), aiDispatchTrigger: trigger })
  }

  function setTarget(target: BotTarget | null): Promise<void> {
    return save({ ...cloneConfig(config.value), target })
  }

  return {
    config,
    bots,
    botsLoading,
    botsOffline,
    loaded,
    load,
    refreshBots,
    save,
    setTranslationTrigger,
    setAiDispatchTrigger,
    setTarget
  }
})

if (import.meta.hot) {
  import.meta.hot.accept(acceptHMRUpdate(useAiDispatchStore, import.meta.hot))
}
