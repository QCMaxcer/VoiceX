<script setup lang="ts">
import { computed, onMounted, watch } from 'vue'
import { NSelect, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import SettingRow from './SettingRow.vue'
import {
  buildBotTargetOptions,
  buildTriggerOptions,
  isReplyActionDisabled,
  useAiDispatchStore,
  type ReplyAction,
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
const replyActionDisabled = computed(() =>
  isReplyActionDisabled(aiDispatchStore.config, aiDispatchStore.canEdit)
)
const replyActionOptions = computed(() => [
  { value: 'off', label: t('input.replyActionOff') },
  { value: 'notify', label: t('input.replyActionNotify') },
  { value: 'read', label: t('input.replyActionRead') }
])

const selectedTargetUuid = computed(() => aiDispatchStore.config.target?.uuid ?? null)

const botTargetOptions = computed(() =>
  buildBotTargetOptions(aiDispatchStore.bots, aiDispatchStore.config.target)
)

function showSaveFailure() {
  message.error(t('postEdit.saveFailed', { reason: t('input.aiDispatchWriteError') }))
}

watch(() => aiDispatchStore.migrationWriteFailed, failed => {
  if (failed) showSaveFailure()
}, { immediate: true })

async function onAiDispatchTriggerChange(value: TapTrigger) {
  try {
    await aiDispatchStore.setAiDispatchTrigger(value)
  } catch {
    showSaveFailure()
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
    showSaveFailure()
  }
}

async function onReplyActionChange(value: ReplyAction) {
  try {
    await aiDispatchStore.setReplyAction(value)
  } catch {
    showSaveFailure()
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

  <SettingRow :label="t('input.aiDispatchReplyAction')" :disabled="replyActionDisabled">
    <NSelect
      :value="aiDispatchStore.config.replyAction"
      :options="replyActionOptions"
      :disabled="replyActionDisabled"
      size="small"
      @update:value="onReplyActionChange"
    />
  </SettingRow>
</template>
