import { createPinia, disposePinia } from 'pinia'
import {
  buildBotTargetOptions,
  buildGestureLegend,
  buildTriggerOptions,
  isMultiTapActive,
  useAiDispatchStore,
  type BotTarget,
  type DispatchConfig
} from './aiDispatch'
import { useSettingsStore } from './settings'
import zhCN from '../i18n/locales/zh-CN'
import enUS from '../i18n/locales/en-US'

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (err: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (err: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function makeTranslator(catalog: typeof zhCN | typeof enUS) {
  return (key: string) => {
    const [section, field] = key.split('.')
    const group = (catalog as unknown as Record<string, Record<string, unknown>>)[section]
    const value = group?.[field]
    if (typeof value !== 'string') throw new Error(`Missing locale key: ${key}`)
    return value
  }
}

function assertEqual<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message} (expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)})`)
  }
}

async function withMockTauri(
  invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>,
  run: (ctx: {
    aiDispatch: ReturnType<typeof useAiDispatchStore>
    settings: ReturnType<typeof useSettingsStore>
  }) => Promise<void>
) {
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const pinia = createPinia()
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      __TAURI_INTERNALS__: { invoke }
    }
  })
  try {
    const settings = useSettingsStore(pinia)
    settings.isLoading = false
    const aiDispatch = useAiDispatchStore(pinia)
    await run({ aiDispatch, settings })
  } finally {
    disposePinia(pinia)
    if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

export function checkMutualExclusionOptions() {
  const tZh = makeTranslator(zhCN)
  const tEn = makeTranslator(enUS)

  // Mutual exclusion depends only on trigger values, not the LLM translation master switch.
  const aiOptsZh = buildTriggerOptions('double_tap', 'input.usedByTranslation', tZh)
  assertEqual(aiOptsZh[0].disabled, true, 'double_tap should be disabled when occupied by translation')
  assertEqual(aiOptsZh[0].label, '双击热键（已用于翻译）', 'zh suffix should concatenate without extra space')
  assertEqual(aiOptsZh[1].disabled, false, 'triple_tap should remain selectable')
  assertEqual(aiOptsZh[2].disabled, false, 'off should remain selectable')

  const transOptsEn = buildTriggerOptions('triple_tap', 'input.usedByAiDispatch', tEn)
  assertEqual(transOptsEn[0].disabled, false, 'double_tap should remain selectable')
  assertEqual(transOptsEn[1].disabled, true, 'triple_tap should be disabled when occupied by AI dispatch')
  assertEqual(transOptsEn[1].label, 'Triple-tap hotkey (used by AI dispatch)', 'en suffix needs a leading space')
  assertEqual(transOptsEn[2].disabled, false, 'off should remain selectable')

  const freeOpts = buildTriggerOptions('off', 'input.usedByTranslation', tZh)
  assertEqual(freeOpts.some(opt => opt.disabled), false, 'off must not disable any option')
}

export function checkGestureLegendAndMultiTapWindow() {
  const tZh = makeTranslator(zhCN)
  const bot: BotTarget = { uuid: '00000000-0000-0000-0000-000000000001', name: 'Helper' }

  const bothOff: DispatchConfig = { aiDispatchTrigger: 'off', translationTrigger: 'off', target: null }
  assertEqual(isMultiTapActive(bothOff, true), false, 'window must be disabled when both are off')
  assertEqual(buildGestureLegend(bothOff, true, tZh).length, 2, 'only tap and hold should show')

  const noTarget: DispatchConfig = { aiDispatchTrigger: 'double_tap', translationTrigger: 'off', target: null }
  assertEqual(isMultiTapActive(noTarget, true), false, 'AI dispatch without target is ineffective')
  assertEqual(buildGestureLegend(noTarget, true, tZh).length, 2, 'AI dispatch without target must not appear in legend')

  const transDisabled: DispatchConfig = { aiDispatchTrigger: 'off', translationTrigger: 'double_tap', target: null }
  assertEqual(isMultiTapActive(transDisabled, false), false, 'translation off in LLM disables window')
  assertEqual(buildGestureLegend(transDisabled, false, tZh).length, 2, 'disabled translation must not appear in legend')

  const bothActive: DispatchConfig = { aiDispatchTrigger: 'double_tap', translationTrigger: 'triple_tap', target: bot }
  assertEqual(isMultiTapActive(bothActive, true), true, 'window must be active when triggers are effective')
  const legend = buildGestureLegend(bothActive, true, tZh)
  assertEqual(legend.map(i => `${i.gesture}:${i.action}`).join('|'), '单击:免按说话|长按:按住说话|双击:AI 派发|三击:翻译', 'legend should list double then triple')

  assertEqual(isMultiTapActive(bothActive, false), true, 'AI dispatch alone keeps window active')
  const legendNoTrans = buildGestureLegend(bothActive, false, tZh)
  assertEqual(legendNoTrans.map(i => `${i.gesture}:${i.action}`).join('|'), '单击:免按说话|长按:按住说话|双击:AI 派发', 'only AI dispatch should show when translation is off')
}

export async function checkFailedEditDoesNotLeakIntoSubsequentEdit() {
  const bot: BotTarget = { uuid: '00000000-0000-0000-0000-000000000002', name: 'Helper' }
  let persisted: DispatchConfig = {
    aiDispatchTrigger: 'off',
    translationTrigger: 'double_tap',
    target: null
  }
  let failNext = true

  await withMockTauri(
    (command, args) => {
      if (command === 'get_ai_dispatch_config') {
        return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
      }
      if (command === 'save_ai_dispatch_config') {
        if (failNext) {
          failNext = false
          return Promise.reject('write_error')
        }
        persisted = JSON.parse(JSON.stringify(args?.config))
        return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      await aiDispatch.load()

      // Selected A (aiDispatchTrigger='off'); attempt to change to B ('triple_tap') fails.
      let failed = false
      try {
        await aiDispatch.setAiDispatchTrigger('triple_tap')
      } catch {
        failed = true
      }
      assertEqual(failed, true, 'failed save must reject')
      assertEqual(aiDispatch.config.aiDispatchTrigger, 'off', 'UI must stay at confirmed value A')
      assertEqual(persisted.aiDispatchTrigger, 'off', 'file must stay at confirmed value A')

      // Unrelated edit C (set target) succeeds: neither file nor UI may contain B.
      await aiDispatch.setTarget(bot)
      assertEqual(aiDispatch.config.aiDispatchTrigger, 'off', 'UI must not contain failed edit B')
      assertEqual(aiDispatch.config.target?.uuid, bot.uuid, 'UI must reflect unrelated edit C')
      assertEqual(persisted.aiDispatchTrigger, 'off', 'file must not contain failed edit B')
      assertEqual(persisted.target?.uuid, bot.uuid, 'file must reflect unrelated edit C')
    }
  )
}

export async function checkBlockedWritesBeforeLoadAndOnLoadFailure() {
  const initialLoad = deferred<DispatchConfig>()
  let writeAttempts = 0
  let shouldFailLoad = false

  await withMockTauri(
    (command) => {
      if (command === 'get_ai_dispatch_config') {
        return shouldFailLoad ? Promise.reject('read_error') : initialLoad.promise
      }
      if (command === 'save_ai_dispatch_config') {
        writeAttempts++
        return Promise.resolve()
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      // Idle (before load): edits must not write.
      assertEqual(aiDispatch.canEdit, false, 'controls must be disabled before load')
      await aiDispatch.setTranslationTrigger('off')
      assertEqual(writeAttempts, 0, 'idle edit must not write file')

      // Loading: edits must not write.
      const pendingLoad = aiDispatch.load()
      assertEqual(aiDispatch.loadStatus, 'loading', 'status must be loading while reading')
      assertEqual(aiDispatch.canEdit, false, 'controls must be disabled while loading')
      await aiDispatch.setAiDispatchTrigger('triple_tap')
      assertEqual(writeAttempts, 0, 'loading edit must not write file')

      // Load failure: status becomes error, controls stay disabled, edits never write.
      initialLoad.reject('read_error')
      await pendingLoad
      assertEqual(aiDispatch.loadStatus, 'error', 'load failure must expose error status')
      assertEqual(aiDispatch.canEdit, false, 'controls must remain disabled after load failure')
      await aiDispatch.setTranslationTrigger('triple_tap')
      await aiDispatch.setAiDispatchTrigger('double_tap')
      await aiDispatch.setTarget({ uuid: '00000000-0000-0000-0000-000000000003', name: 'Helper' })
      assertEqual(writeAttempts, 0, 'edits after load failure must not write file')

      // Retry load that also fails still keeps error state.
      shouldFailLoad = true
      await aiDispatch.load()
      assertEqual(aiDispatch.loadStatus, 'error', 'repeated load failure keeps error status')
      assertEqual(writeAttempts, 0, 'still no file writes')
    }
  )
}

export async function checkReenterDuringSaveWaitsAndDiscardsStaleLoads() {
  const saveStarted = deferred<void>()
  const saveFinish = deferred<DispatchConfig>()
  const events: string[] = []
  let persisted: DispatchConfig = {
    aiDispatchTrigger: 'off',
    translationTrigger: 'double_tap',
    target: null
  }
  const staleLoad = deferred<DispatchConfig>()
  const freshLoad = deferred<DispatchConfig>()
  let loadCount = 0

  await withMockTauri(
    (command, args) => {
      if (command === 'get_ai_dispatch_config') {
        loadCount++
        events.push(`load:${loadCount}`)
        if (loadCount === 1) return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
        if (loadCount === 2) return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
        if (loadCount === 3) return staleLoad.promise
        return freshLoad.promise
      }
      if (command === 'save_ai_dispatch_config') {
        events.push('save:start')
        persisted = JSON.parse(JSON.stringify(args?.config))
        saveStarted.resolve()
        return saveFinish.promise
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      await aiDispatch.load()

      // Start a save; while in flight, re-enter page and trigger load().
      const savePromise = aiDispatch.setTranslationTrigger('triple_tap')
      await saveStarted.promise
      assertEqual(aiDispatch.saving, true, 'saving must be true while save is in flight')
      assertEqual(aiDispatch.canEdit, false, 'controls must be disabled while saving')

      const reenterLoad = aiDispatch.load()
      assertEqual(loadCount, 1, 're-entry load must wait for in-flight save before reading')

      saveFinish.resolve(JSON.parse(JSON.stringify(persisted)))
      await Promise.all([savePromise, reenterLoad])
      assertEqual(loadCount, 2, 're-entry load should run after save finishes')
      assertEqual(aiDispatch.config.translationTrigger, 'triple_tap', 'UI must match persisted file')

      // Two overlapping loads: earlier one arrives late and must be discarded.
      const earlier = aiDispatch.load()
      const later = aiDispatch.load()
      freshLoad.resolve({
        aiDispatchTrigger: 'double_tap',
        translationTrigger: 'triple_tap',
        target: null
      })
      await later
      assertEqual(aiDispatch.config.aiDispatchTrigger, 'double_tap', 'later load must apply')

      staleLoad.resolve({
        aiDispatchTrigger: 'off',
        translationTrigger: 'off',
        target: null
      })
      await earlier
      assertEqual(aiDispatch.config.aiDispatchTrigger, 'double_tap', 'earlier load result must be discarded')
      assertEqual(aiDispatch.config.translationTrigger, 'triple_tap', 'earlier load must not overwrite newer state')
    }
  )
}

export async function checkOfficialTranslationTriggerNeverChanges() {
  let saveSettingsCalls = 0
  let persisted: DispatchConfig = {
    aiDispatchTrigger: 'off',
    translationTrigger: 'double_tap',
    target: null
  }

  await withMockTauri(
    (command, args) => {
      if (command === 'get_ai_dispatch_config') {
        return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
      }
      if (command === 'save_ai_dispatch_config') {
        persisted = JSON.parse(JSON.stringify(args?.config))
        return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
      }
      if (command === 'save_settings') {
        saveSettingsCalls++
        return Promise.resolve({})
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch, settings }) => {
      const originalOfficial = settings.settings.translationTriggerMode
      await aiDispatch.load()
      await aiDispatch.setTranslationTrigger('triple_tap')
      await aiDispatch.setAiDispatchTrigger('double_tap')
      await aiDispatch.setTarget({ uuid: '00000000-0000-0000-0000-000000000004', name: 'Helper' })
      await aiDispatch.setTranslationTrigger('off')

      assertEqual(
        settings.settings.translationTriggerMode,
        originalOfficial,
        'official translationTriggerMode must never be modified'
      )
      assertEqual(saveSettingsCalls, 0, 'save_settings must never be called for dispatch config changes')
    }
  )
}

export async function checkOfflineOrcaShowsSavedBotName() {
  const savedTarget: BotTarget = {
    uuid: '00000000-0000-0000-0000-000000000009',
    name: 'Saved Bot'
  }
  await withMockTauri(
    (command) => {
      if (command === 'get_ai_dispatch_config') {
        return Promise.resolve({
          aiDispatchTrigger: 'double_tap',
          translationTrigger: 'triple_tap',
          target: savedTarget
        })
      }
      if (command === 'list_ai_dispatch_bots') {
        return Promise.reject('Orca unavailable')
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      await aiDispatch.load()
      await aiDispatch.refreshBots()
      assertEqual(aiDispatch.botsOffline, true, 'botsOffline must be true when Orca is unavailable')
      const options = buildBotTargetOptions(aiDispatch.bots, aiDispatch.config.target)
      assertEqual(options.length, 1, 'offline dropdown must still contain the saved target')
      assertEqual(options[0].label, 'Saved Bot', 'offline dropdown must display the saved bot name')
      assertEqual(options[0].value, savedTarget.uuid, 'offline dropdown must keep the saved bot uuid')
    }
  )
}
