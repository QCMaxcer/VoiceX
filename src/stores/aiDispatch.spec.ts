import { createPinia, disposePinia } from 'pinia'
import {
  buildBotTargetOptions,
  buildGestureLegend,
  buildTriggerOptions,
  isMultiTapActive,
  toOfficialTranslationTrigger,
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
  const timers = new Map<number, ReturnType<typeof setTimeout>>()
  let nextTimerId = 1
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      __TAURI_INTERNALS__: { invoke },
      setTimeout: (fn: () => void, ms: number) => {
        const id = nextTimerId++
        timers.set(id, setTimeout(fn, ms))
        return id
      },
      clearTimeout: (id: number) => {
        const handle = timers.get(id)
        if (handle) {
          clearTimeout(handle)
          timers.delete(id)
        }
      }
    }
  })
  try {
    const settings = useSettingsStore(pinia)
    settings.isLoading = false
    const aiDispatch = useAiDispatchStore(pinia)
    await run({ aiDispatch, settings })
  } finally {
    for (const handle of timers.values()) clearTimeout(handle)
    disposePinia(pinia)
    if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

export function checkMutualExclusionOptions() {
  const tZh = makeTranslator(zhCN)
  const tEn = makeTranslator(enUS)

  // Translation uses double_tap; AI dispatch must disable double_tap even if translationEnabled is off.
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

  // Off never disables any option on the other control.
  const freeOpts = buildTriggerOptions('off', 'input.usedByTranslation', tZh)
  assertEqual(freeOpts.some(opt => opt.disabled), false, 'off must not disable any option')
}

export function checkGestureLegendAndMultiTapWindow() {
  const tZh = makeTranslator(zhCN)
  const bot: BotTarget = { uuid: '00000000-0000-0000-0000-000000000001', name: 'Helper' }

  // Both off -> only tap + hold, multi-tap window disabled.
  const bothOff: DispatchConfig = { aiDispatchTrigger: 'off', translationTrigger: 'off', target: null }
  assertEqual(isMultiTapActive(bothOff, true), false, 'window must be disabled when both are off')
  assertEqual(buildGestureLegend(bothOff, true, tZh).length, 2, 'only tap and hold should show')

  // AI dispatch set to double_tap WITHOUT target -> ineffective, window disabled.
  const noTarget: DispatchConfig = { aiDispatchTrigger: 'double_tap', translationTrigger: 'off', target: null }
  assertEqual(isMultiTapActive(noTarget, true), false, 'AI dispatch without target is ineffective')
  assertEqual(buildGestureLegend(noTarget, true, tZh).length, 2, 'AI dispatch without target must not appear in legend')

  // Translation set to double_tap with translationEnabled=false -> ineffective, window disabled.
  const transDisabled: DispatchConfig = { aiDispatchTrigger: 'off', translationTrigger: 'double_tap', target: null }
  assertEqual(isMultiTapActive(transDisabled, false), false, 'translation off in LLM disables window')
  assertEqual(buildGestureLegend(transDisabled, false, tZh).length, 2, 'disabled translation must not appear in legend')

  // Double-tap = AI dispatch (with target), Triple-tap = translation (enabled).
  const bothActive: DispatchConfig = { aiDispatchTrigger: 'double_tap', translationTrigger: 'triple_tap', target: bot }
  assertEqual(isMultiTapActive(bothActive, true), true, 'window must be active when triggers are effective')
  const legend = buildGestureLegend(bothActive, true, tZh)
  assertEqual(legend.map(i => `${i.gesture}:${i.action}`).join('|'), '单击:免按说话|长按:按住说话|双击:AI 派发|三击:翻译', 'legend should list double then triple')

  // Same config with translation master switch off -> double-tap AI dispatch stays active, triple-tap translation hidden.
  assertEqual(isMultiTapActive(bothActive, false), true, 'AI dispatch alone keeps window active')
  const legendNoTrans = buildGestureLegend(bothActive, false, tZh)
  assertEqual(legendNoTrans.map(i => `${i.gesture}:${i.action}`).join('|'), '单击:免按说话|长按:按住说话|双击:AI 派发', 'only AI dispatch should show when translation is off')
}

export function checkOfficialTranslationTriggerMapping() {
  assertEqual(toOfficialTranslationTrigger('off'), 'off', 'off maps to off')
  assertEqual(toOfficialTranslationTrigger('double_tap'), 'double_tap', 'double_tap maps to double_tap')
  assertEqual(toOfficialTranslationTrigger('triple_tap'), 'double_tap', 'triple_tap must map to official double_tap')
}

export async function checkSerializedSaveAndNoStaleOverwrite() {
  const forkWrites: DispatchConfig[] = []
  const officialWrites: string[] = []
  const firstForkStarted = deferred<void>()
  const firstFork = deferred<void>()
  const firstOfficialStarted = deferred<void>()
  const firstOfficial = deferred<Record<string, unknown>>()
  let firstKnowledgeBase: Record<string, unknown> = {}
  let forkCall = 0
  let settingsCall = 0

  await withMockTauri(
    (command, args) => {
      if (command === 'save_ai_dispatch_config') {
        forkCall++
        forkWrites.push(JSON.parse(JSON.stringify(args?.config)))
        if (forkCall === 1) {
          firstForkStarted.resolve()
          return firstFork.promise
        }
        return Promise.resolve()
      }
      if (command === 'save_settings') {
        settingsCall++
        const s = args?.settings as Record<string, unknown>
        officialWrites.push(String(s.translationTriggerMode))
        const kb = (args?.knowledgeBase as Record<string, unknown>) ?? {}
        if (settingsCall === 1) {
          firstKnowledgeBase = kb
          firstOfficialStarted.resolve()
          return firstOfficial.promise
        }
        return Promise.resolve(kb)
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch, settings }) => {
      // Simulate another setting triggering a debounced save right before rapid trigger switches.
      settings.updateSetting('doubleTapWindowMs', 520)

      // Rapid switches: translation double_tap -> triple_tap -> off.
      const p1 = aiDispatch.setTranslationTrigger('triple_tap')
      const p2 = aiDispatch.setTranslationTrigger('off')

      await firstForkStarted.promise
      assertEqual(forkWrites.length, 1, 'second fork write must wait for first to finish')

      firstFork.resolve()
      await firstOfficialStarted.promise
      assertEqual(officialWrites.length, 1, 'first official write should run after first fork write')
      assertEqual(officialWrites[0], 'double_tap', 'triple_tap must write official double_tap')

      firstOfficial.resolve(firstKnowledgeBase)
      await Promise.all([p1, p2])

      assertEqual(forkWrites.length, 2, 'both fork writes should have completed in order')
      assertEqual(forkWrites[1].translationTrigger, 'off', 'final fork config must be off')
      assertEqual(officialWrites[officialWrites.length - 1], 'off', 'final official field must be off')
      assertEqual(settings.settings.translationTriggerMode, 'off', 'settings store must hold final official value')
      for (const written of officialWrites) {
        if (written !== 'double_tap' && written !== 'off') {
          throw new Error(`Invalid official translationTriggerMode written: ${written}`)
        }
      }
    }
  )
}

export async function checkWriteFailureRestoresSavedValues() {
  const originalError = console.error
  console.error = () => {}
  try {
    // Case 1: Fork write fails -> UI restores to previously saved config.
    await withMockTauri(
      (command) => {
        if (command === 'get_ai_dispatch_config') {
          return Promise.resolve({ aiDispatchTrigger: 'off', translationTrigger: 'double_tap', target: null })
        }
        if (command === 'save_ai_dispatch_config') {
          return Promise.reject(new Error('disk full'))
        }
        throw new Error(`Unexpected command: ${command}`)
      },
      async ({ aiDispatch }) => {
        await aiDispatch.load()
        let failed = false
        try {
          await aiDispatch.setTranslationTrigger('triple_tap')
        } catch {
          failed = true
        }
        assertEqual(failed, true, 'fork write failure must reject')
        assertEqual(aiDispatch.config.translationTrigger, 'double_tap', 'UI must restore saved translationTrigger')
      }
    )

    // Case 2: Fork write succeeds, official save_settings fails -> fork is rolled back & UI restored.
    const forkHistory: DispatchConfig[] = []
    await withMockTauri(
      (command, args) => {
        if (command === 'get_ai_dispatch_config') {
          return Promise.resolve({ aiDispatchTrigger: 'off', translationTrigger: 'double_tap', target: null })
        }
        if (command === 'save_ai_dispatch_config') {
          forkHistory.push(JSON.parse(JSON.stringify(args?.config)))
          return Promise.resolve()
        }
        if (command === 'save_settings') {
          return Promise.reject(new Error('db locked'))
        }
        throw new Error(`Unexpected command: ${command}`)
      },
      async ({ aiDispatch, settings }) => {
        await aiDispatch.load()
        let failed = false
        try {
          await aiDispatch.setTranslationTrigger('off')
        } catch {
          failed = true
        }
        assertEqual(failed, true, 'official write failure must reject')
        assertEqual(aiDispatch.config.translationTrigger, 'double_tap', 'UI must restore saved config after official failure')
        assertEqual(settings.settings.translationTriggerMode, 'double_tap', 'official store field must restore')
        assertEqual(forkHistory.length, 2, 'fork config must be rolled back on official failure')
        assertEqual(forkHistory[1].translationTrigger, 'double_tap', 'rolled-back fork config must match previous value')
      }
    )
  } finally {
    console.error = originalError
  }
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
        return Promise.reject(new Error('Orca unavailable'))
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
