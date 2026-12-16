<script setup lang="ts">
import { computed, onMounted } from 'vue'
import { NSelect, NSwitch, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import SettingRow from './SettingRow.vue'
import {
  buildBotTargetOptions,
  buildTriggerOptions,
  isReplyNotifyDisabled,
  useAiDispatchStore,
  type TapTrigger
} from '../../stores/aiDispatch'

const { t } = useI18n()
const message = useMessage()
const aiDispatchStore = useAiDispatchStore()

const aiDispatchTriggerOptions = computed(() =>
  buildTriggerOptions(aiDispatchStore.config.translationTrigger, 'input.usedByTranslation', t)
)

const triggerDisabled = computed(() => !aiDispatchStore.canEdit)
const targetDisabled = computed(
  () => !aiDispatchStore.canEdit || aiDispatchStore.config.aiDispatchTrigger === 'off'
)
const replyNotifyDisabled = computed(() =>
  isReplyNotifyDisabled(aiDispatchStore.config, aiDispatchStore.canEdit)
)

const selectedTargetUuid = computed(() => aiDispatchStore.config.target?.uuid ?? null)

const botTargetOptions = computed(() =>
  buildBotTargetOptions(aiDispatchStore.bots, aiDispatchStore.config.target)
)

async function onAiDispatchTriggerChange(value: TapTrigger) {
  try {
    await aiDispatchStore.setAiDispatchTrigger(value)
  } catch {
    message.error(t('postEdit.saveFailed', { reason: t('input.aiDispatchWriteError') }))
  }
}

async function onTargetChange(uuid: string | null) {
  const nextTarget = uuid
    ? aiDispatchStore.bots.find(bot => bot.uuid === uuid) ??
      (aiDispatchStore.config.target?.uuid === uuid ? aiDispatchStore.config.target : null)
    : null
  try {
    await aiDispatchStore.setTarget(nextTarget ? { uuid: nextTarget.uuid, name: nextTarget.name } : null)
  } catch {
    message.error(t('postEdit.saveFailed', { reason: t('input.aiDispatchWriteError') }))
  }
}

async function onReplyNotifyChange(value: boolean) {
  try {
    await aiDispatchStore.setReplyNotification(value)
  } catch {
    message.error(t('postEdit.saveFailed', { reason: t('input.aiDispatchWriteError') }))
  }
}

onMounted(() => {
  void aiDispatchStore.refreshBots()
})
</script>

<template>
  <SettingRow :label="t('input.aiDispatchTrigger')" :disabled="triggerDisabled">
    <template v-if="aiDispatchStore.loadStatus === 'error'" #status>
      <span class="is-error">{{ t('input.aiDispatchLoadFailed') }}</span>
    </template>
    <NSelect
      :value="aiDispatchStore.config.aiDispatchTrigger"
      :options="aiDispatchTriggerOptions"
      :disabled="triggerDisabled"
      size="small"
      @update:value="onAiDispatchTriggerChange"
    />
  </SettingRow>

  <SettingRow :label="t('input.aiDispatchTarget')" :disabled="targetDisabled">
    <template v-if="aiDispatchStore.botsOffline" #status>
      <span class="is-error">{{ t('input.targetOffline') }}</span>
    </template>
    <NSelect
      :value="selectedTargetUuid"
      :options="botTargetOptions"
      :loading="aiDispatchStore.botsLoading"
      :disabled="targetDisabled"
      placeholder=""
      size="small"
      @update:value="onTargetChange"
    />
  </SettingRow>

  <SettingRow :label="t('input.aiDispatchReplyNotify')" :disabled="replyNotifyDisabled">
    <NSwitch
      :value="aiDispatchStore.config.replyNotification"
      :disabled="replyNotifyDisabled"
      @update:value="onReplyNotifyChange"
    />
  </SettingRow>
</template>
