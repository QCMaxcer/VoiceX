import { createPinia, disposePinia } from 'pinia'
import {
  applyMultiTapWindowMs,
  buildBotTargetOptions,
  buildGestureLegend,
  buildTriggerOptions,
  isMultiTapActive,
  isReplyActionDisabled,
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

  const bothOff: DispatchConfig = { aiDispatchTrigger: 'off', translationTrigger: 'off', target: null, replyAction: 'off' }
  assertEqual(isMultiTapActive(bothOff, true, 'ready'), false, 'window must be disabled when both are off')
  assertEqual(buildGestureLegend(bothOff, true, tZh, 'ready').length, 2, 'only tap and hold should show')

  const noTarget: DispatchConfig = { aiDispatchTrigger: 'double_tap', translationTrigger: 'off', target: null, replyAction: 'off' }
  assertEqual(isMultiTapActive(noTarget, true, 'ready'), false, 'AI dispatch without target is ineffective')
  assertEqual(buildGestureLegend(noTarget, true, tZh, 'ready').length, 2, 'AI dispatch without target must not appear in legend')

  const transDisabled: DispatchConfig = { aiDispatchTrigger: 'off', translationTrigger: 'double_tap', target: null, replyAction: 'off' }
  assertEqual(isMultiTapActive(transDisabled, false, 'ready'), false, 'translation off in LLM disables window')
  assertEqual(buildGestureLegend(transDisabled, false, tZh, 'ready').length, 2, 'disabled translation must not appear in legend')

  const bothActive: DispatchConfig = { aiDispatchTrigger: 'double_tap', translationTrigger: 'triple_tap', target: bot, replyAction: 'off' }
  assertEqual(isMultiTapActive(bothActive, true, 'ready'), true, 'window must be active when triggers are effective')
  const legend = buildGestureLegend(bothActive, true, tZh, 'ready')
  assertEqual(legend.map(i => `${i.gesture}:${i.action}`).join('|'), '单击:免按说话|长按:按住说话|双击:AI 派发|三击:翻译', 'legend should list double then triple')

  assertEqual(isMultiTapActive(bothActive, false, 'ready'), true, 'AI dispatch alone keeps window active')
  const legendNoTrans = buildGestureLegend(bothActive, false, tZh, 'ready')
  assertEqual(legendNoTrans.map(i => `${i.gesture}:${i.action}`).join('|'), '单击:免按说话|长按:按住说话|双击:AI 派发', 'only AI dispatch should show when translation is off')
}

export async function checkLegendAndMultiTapWindowWhileLoadingOrFailed() {
  const tZh = makeTranslator(zhCN)
  const tEn = makeTranslator(enUS)
  const bot: BotTarget = { uuid: '00000000-0000-0000-0000-000000000001', name: 'Helper' }
  const activeConfig: DispatchConfig = {
    aiDispatchTrigger: 'double_tap',
    translationTrigger: 'triple_tap',
    target: bot,
    replyAction: 'off'
  }
  let saveSettingsCalls = 0
  const pendingLoad = deferred<DispatchConfig>()

  await withMockTauri(
    (command) => {
      if (command === 'get_ai_dispatch_config') return pendingLoad.promise
      if (command === 'save_settings') {
        saveSettingsCalls++
        return Promise.resolve({})
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch, settings }) => {
      aiDispatch.config = activeConfig
      const originalWindow = settings.settings.doubleTapWindowMs

      // Loading state: zh-CN and en-US legends show only tap and hold; window edit is blocked.
      const loadPromise = aiDispatch.load()
      assertEqual(aiDispatch.loadStatus, 'loading', 'status must be loading')
      assertEqual(
        buildGestureLegend(aiDispatch.config, true, tZh, aiDispatch.loadStatus)
          .map(i => `${i.gesture}:${i.action}`)
          .join('|'),
        '单击:免按说话|长按:按住说话',
        'zh-CN legend while loading must only show tap and hold'
      )
      assertEqual(
        buildGestureLegend(aiDispatch.config, true, tEn, aiDispatch.loadStatus)
          .map(i => `${i.gesture}:${i.action}`)
          .join('|'),
        'Tap:Hands-free|Hold:Push-to-talk',
        'en-US legend while loading must only show tap and hold'
      )
      assertEqual(
        isMultiTapActive(aiDispatch.config, true, aiDispatch.loadStatus),
        false,
        'multi-tap window must be disabled while loading'
      )
      const appliedWhileLoading = applyMultiTapWindowMs(
        aiDispatch.config,
        true,
        aiDispatch.loadStatus,
        550,
        ms => settings.updateSetting('doubleTapWindowMs', ms)
      )
      assertEqual(appliedWhileLoading, false, 'window update must be ignored while loading')
      assertEqual(settings.settings.doubleTapWindowMs, originalWindow, 'window value must not change while loading')

      // Load failure state: legends still show only tap and hold; window edit is blocked.
      pendingLoad.reject('read_error')
      await loadPromise
      assertEqual(aiDispatch.loadStatus, 'error', 'status must be error')
      assertEqual(
        buildGestureLegend(aiDispatch.config, true, tZh, aiDispatch.loadStatus)
          .map(i => `${i.gesture}:${i.action}`)
          .join('|'),
        '单击:免按说话|长按:按住说话',
        'zh-CN legend on load failure must only show tap and hold'
      )
      assertEqual(
        buildGestureLegend(aiDispatch.config, true, tEn, aiDispatch.loadStatus)
          .map(i => `${i.gesture}:${i.action}`)
          .join('|'),
        'Tap:Hands-free|Hold:Push-to-talk',
        'en-US legend on load failure must only show tap and hold'
      )
      assertEqual(
        isMultiTapActive(aiDispatch.config, true, aiDispatch.loadStatus),
        false,
        'multi-tap window must be disabled on load failure'
      )
      const appliedOnError = applyMultiTapWindowMs(
        aiDispatch.config,
        true,
        aiDispatch.loadStatus,
        600,
        ms => settings.updateSetting('doubleTapWindowMs', ms)
      )
      assertEqual(appliedOnError, false, 'window update must be ignored on load failure')
      assertEqual(settings.settings.doubleTapWindowMs, originalWindow, 'window value must not change on load failure')
      assertEqual(saveSettingsCalls, 0, 'save_settings must never be triggered while loading or failed')
    }
  )
}

export async function checkFailedEditDoesNotLeakIntoSubsequentEdit() {
  const botA: BotTarget = { uuid: '00000000-0000-0000-0000-000000000001', name: 'Bot A' }
  const botB: BotTarget = { uuid: '00000000-0000-0000-0000-000000000002', name: 'Bot B' }
  let persisted: DispatchConfig = {
    aiDispatchTrigger: 'double_tap',
    translationTrigger: 'triple_tap',
    target: botA,
    replyAction: 'off'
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

      // AI dispatch is enabled with target A; switching target A -> B fails.
      let failed = false
      try {
        await aiDispatch.setTarget(botB)
      } catch {
        failed = true
      }
      assertEqual(failed, true, 'failed target save must reject')
      assertEqual(aiDispatch.config.target?.uuid, botA.uuid, 'UI must stay at confirmed target A')
      assertEqual(persisted.target?.uuid, botA.uuid, 'file must stay at confirmed target A')

      // Subsequent edit changes translation trigger: neither file nor UI may contain target B.
      await aiDispatch.setTranslationTrigger('off')
      assertEqual(aiDispatch.config.target?.uuid, botA.uuid, 'UI must keep target A without leaking B')
      assertEqual(aiDispatch.config.translationTrigger, 'off', 'UI must apply translation trigger edit')
      assertEqual(persisted.target?.uuid, botA.uuid, 'file must keep target A without leaking B')
      assertEqual(persisted.translationTrigger, 'off', 'file must persist translation trigger edit')
    }
  )
}

export async function checkReloadDisablesEditingAndDiscardsStaleResponses() {
  const botA: BotTarget = { uuid: '00000000-0000-0000-0000-000000000001', name: 'Bot A' }
  const botB: BotTarget = { uuid: '00000000-0000-0000-0000-000000000002', name: 'Bot B' }
  const configA: DispatchConfig = {
    aiDispatchTrigger: 'double_tap',
    translationTrigger: 'triple_tap',
    target: botA,
    replyAction: 'off'
  }
  const staleConfig: DispatchConfig = {
    aiDispatchTrigger: 'off',
    translationTrigger: 'off',
    target: null,
    replyAction: 'off'
  }
  const latestConfig: DispatchConfig = {
    aiDispatchTrigger: 'triple_tap',
    translationTrigger: 'double_tap',
    target: botA,
    replyAction: 'off'
  }
  let writeAttempts = 0
  let loadCount = 0
  const secondLoad = deferred<DispatchConfig>()
  const thirdLoad = deferred<DispatchConfig>()
  const saveStarted = deferred<void>()
  const saveFinish = deferred<DispatchConfig>()
  const postSaveLoad = deferred<DispatchConfig>()
  const failingReload = deferred<DispatchConfig>()

  await withMockTauri(
    (command, args) => {
      if (command === 'get_ai_dispatch_config') {
        loadCount++
        if (loadCount === 1) return Promise.resolve(JSON.parse(JSON.stringify(configA)))
        if (loadCount === 2) return secondLoad.promise
        if (loadCount === 3) return thirdLoad.promise
        if (loadCount === 4) return postSaveLoad.promise
        return failingReload.promise
      }
      if (command === 'save_ai_dispatch_config') {
        writeAttempts++
        saveStarted.resolve()
        return saveFinish.promise.then(() => JSON.parse(JSON.stringify(args?.config)))
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      // 1. Load A succeeds.
      await aiDispatch.load()
      assertEqual(aiDispatch.canEdit, true, 'canEdit must be true after initial load')

      // 2. Suspend second load -> immediately non-editable; editing B is rejected with zero writes.
      const reload2 = aiDispatch.load()
      assertEqual(aiDispatch.loadStatus, 'loading', 're-entry load must immediately set loading')
      assertEqual(aiDispatch.canEdit, false, 'canEdit must be false during re-entry load')
      await aiDispatch.setTarget(botB)
      assertEqual(writeAttempts, 0, 'edits during suspended reload must produce zero writes')

      // 3. Start third load before second finishes; release stale second after third -> stale is discarded.
      const reload3 = aiDispatch.load()
      thirdLoad.resolve(JSON.parse(JSON.stringify(latestConfig)))
      await reload3
      assertEqual(aiDispatch.loadStatus, 'ready', 'latest load must restore ready')
      assertEqual(aiDispatch.config.aiDispatchTrigger, 'triple_tap', 'latest load must apply')

      secondLoad.resolve(JSON.parse(JSON.stringify(staleConfig)))
      await reload2
      assertEqual(aiDispatch.config.aiDispatchTrigger, 'triple_tap', 'stale response must be discarded')
      assertEqual(aiDispatch.loadStatus, 'ready', 'stale response must not alter status')

      // 4. Re-enter while save is in flight; after save finishes, re-read stays suspended -> zero extra writes.
      const savePromise = aiDispatch.setTranslationTrigger('off')
      await saveStarted.promise
      const reenterLoad = aiDispatch.load()
      assertEqual(aiDispatch.loadStatus, 'loading', 're-entry while saving must set loading immediately')
      assertEqual(aiDispatch.canEdit, false, 'canEdit must be false while waiting for save')
      assertEqual(loadCount, 3, 're-entry must wait for in-flight save before calling get_ai_dispatch_config')

      saveFinish.resolve({
        aiDispatchTrigger: 'triple_tap',
        translationTrigger: 'off',
        target: botA,
        replyAction: 'off'
      })
      await savePromise
      assertEqual(aiDispatch.loadStatus, 'loading', 'status must stay loading while post-save re-read is pending')
      assertEqual(aiDispatch.canEdit, false, 'canEdit must remain false while post-save re-read is pending')
      await aiDispatch.setTarget(botB)
      assertEqual(writeAttempts, 1, 'edit during suspended post-save re-read must produce zero writes')

      postSaveLoad.resolve({
        aiDispatchTrigger: 'triple_tap',
        translationTrigger: 'off',
        target: botA,
        replyAction: 'off'
      })
      await reenterLoad
      assertEqual(aiDispatch.loadStatus, 'ready', 'post-save re-read should finish ready')
      assertEqual(aiDispatch.config.translationTrigger, 'off', 'UI must match persisted file')

      // 5. Re-read ultimately fails -> stays disabled with zero writes.
      const failPromise = aiDispatch.load()
      assertEqual(aiDispatch.canEdit, false, 'canEdit must be false while failing reload runs')
      failingReload.reject('read_error')
      await failPromise
      assertEqual(aiDispatch.loadStatus, 'error', 'failed reload must set error status')
      assertEqual(aiDispatch.canEdit, false, 'failed reload must keep controls disabled')
      await aiDispatch.setTarget(botB)
      assertEqual(writeAttempts, 1, 'edits after failed reload must produce zero writes')
    }
  )
}

export async function checkOfficialTranslationTriggerNeverChanges() {
  let saveSettingsCalls = 0
  let persisted: DispatchConfig = {
    aiDispatchTrigger: 'off',
    translationTrigger: 'double_tap',
    target: null,
    replyAction: 'off'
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

export async function checkReplyActionDropdownAndGuards() {
  const bot: BotTarget = { uuid: '00000000-0000-0000-0000-000000000008', name: 'Helper' }
  assertEqual(
    isReplyActionDisabled({ aiDispatchTrigger: 'off', translationTrigger: 'double_tap', target: bot, replyAction: 'off' }, true),
    true,
    'reply action dropdown must be disabled when AI dispatch trigger is off'
  )
  assertEqual(
    isReplyActionDisabled({ aiDispatchTrigger: 'double_tap', translationTrigger: 'off', target: null, replyAction: 'off' }, true),
    true,
    'reply action dropdown must be disabled when target is unset'
  )
  assertEqual(
    isReplyActionDisabled({ aiDispatchTrigger: 'double_tap', translationTrigger: 'off', target: bot, replyAction: 'off' }, false),
    true,
    'reply action dropdown must be disabled while not editable'
  )
  assertEqual(
    isReplyActionDisabled({ aiDispatchTrigger: 'double_tap', translationTrigger: 'off', target: bot, replyAction: 'off' }, true),
    false,
    'reply action dropdown must be enabled when AI dispatch has a target and store is ready'
  )

  const pendingLoad = deferred<DispatchConfig>()
  let writeAttempts = 0
  let persisted: DispatchConfig = {
    aiDispatchTrigger: 'double_tap',
    translationTrigger: 'triple_tap',
    target: bot,
    replyAction: 'off'
  }
  await withMockTauri(
    (command, args) => {
      if (command === 'get_ai_dispatch_config') {
        return writeAttempts === 0 ? pendingLoad.promise : Promise.resolve({ ...persisted })
      }
      if (command === 'save_ai_dispatch_config') {
        writeAttempts++
        persisted = JSON.parse(JSON.stringify(args?.config))
        return Promise.resolve(JSON.parse(JSON.stringify(persisted)))
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      const loadPromise = aiDispatch.load()
      await aiDispatch.setReplyAction('read')
      assertEqual(writeAttempts, 0, 'reply action dropdown must not write while loading')

      pendingLoad.resolve(JSON.parse(JSON.stringify(persisted)))
      await loadPromise
      assertEqual(aiDispatch.config.replyAction, 'off', 'reply action must default to off')

      await aiDispatch.setReplyAction('read')
      assertEqual(writeAttempts, 1, 'reply action dropdown must save atomically')
      assertEqual(aiDispatch.config.replyAction, 'read', 'UI must reflect persisted replyAction')
      assertEqual(persisted.replyAction, 'read', 'file must persist replyAction')
      await aiDispatch.load()
      assertEqual(aiDispatch.config.replyAction, 'read', 'reload must preserve the persisted reading choice')
    }
  )
}

export async function checkFailedMigrationLeavesSettingsUsableAndShowsSaveError() {
  const config: DispatchConfig = {
    aiDispatchTrigger: 'double_tap',
    translationTrigger: 'triple_tap',
    target: { uuid: '00000000-0000-0000-0000-000000000001', name: 'Fixture' },
    replyAction: 'notify'
  }
  await withMockTauri(
    (command, args) => {
      if (command === 'get_ai_dispatch_config') return Promise.resolve({ ...config, migrationWriteFailed: true })
      if (command === 'save_ai_dispatch_config') {
        if (Object.prototype.hasOwnProperty.call(args?.config, 'migrationWriteFailed')) {
          throw new Error('migration metadata must not be saved')
        }
        return Promise.resolve(args?.config)
      }
      throw new Error(`Unexpected command: ${command}`)
    },
    async ({ aiDispatch }) => {
      await aiDispatch.load()
      assertEqual(aiDispatch.canEdit, true, 'a usable migrated config must still load')
      assertEqual(aiDispatch.config.replyAction, 'notify', 'show the migrated value despite failed disk write')
      assertEqual(aiDispatch.migrationWriteFailed, true, 'settings must have the save-error signal')
      await aiDispatch.setReplyAction('read')
      assertEqual(aiDispatch.migrationWriteFailed, false, 'successful save clears the migration failure')
    }
  )
}

export function checkChineseLocaleHasNoRepeatedQuestionMarks() {
  function check(messages: object, prefix = '') {
    for (const [key, value] of Object.entries(messages)) {
      const path = prefix ? `${prefix}.${key}` : key
      if (typeof value !== 'string') {
        check(value, path)
      } else if (/\?{2,}/u.test(value)) {
        throw new Error(`zh-CN:${path}: repeated question marks in a message`)
      }
    }
  }
  check(zhCN)
}
