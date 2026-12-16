<script setup lang="ts">
import { computed, onMounted } from 'vue'
import { NSelect, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import SettingRow from './SettingRow.vue'
import {
  buildBotTargetOptions,
  buildTriggerOptions,
  useAiDispatchStore,
  type TapTrigger
} from '../../stores/aiDispatch'

const { t } = useI18n()
const message = useMessage()
const aiDispatchStore = useAiDispatchStore()

const aiDispatchTriggerOptions = computed(() =>
  buildTriggerOptions(aiDispatchStore.config.translationTrigger, 'input.usedByTranslation', t)
)

const targetDisabled = computed(() => aiDispatchStore.config.aiDispatchTrigger === 'off')

const selectedTargetUuid = computed(() => aiDispatchStore.config.target?.uuid ?? null)

const botTargetOptions = computed(() =>
  buildBotTargetOptions(aiDispatchStore.bots, aiDispatchStore.config.target)
)

async function onAiDispatchTriggerChange(value: TapTrigger) {
  try {
    await aiDispatchStore.setAiDispatchTrigger(value)
  } catch (error) {
    message.error(t('postEdit.saveFailed', { reason: String(error) }))
  }
}

async function onTargetChange(uuid: string | null) {
  const nextTarget = uuid
    ? aiDispatchStore.bots.find(bot => bot.uuid === uuid) ??
      (aiDispatchStore.config.target?.uuid === uuid ? aiDispatchStore.config.target : null)
    : null
  try {
    await aiDispatchStore.setTarget(nextTarget ? { uuid: nextTarget.uuid, name: nextTarget.name } : null)
  } catch (error) {
    message.error(t('postEdit.saveFailed', { reason: String(error) }))
  }
}

onMounted(() => {
  void aiDispatchStore.refreshBots()
})
</script>

<template>
  <SettingRow :label="t('input.aiDispatchTrigger')">
    <NSelect
      :value="aiDispatchStore.config.aiDispatchTrigger"
      :options="aiDispatchTriggerOptions"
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
</template>
