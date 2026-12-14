<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { Check } from '@element-plus/icons-vue'
import { useLifecycleGuard } from '../composables/useLifecycleGuard'
import { backend, isDesktopRuntime } from '../services/backend'
import { errorMessage } from '../services/errors'
import type { AppSettings } from '../types/domain'

type AutomaticBackupFields = Pick<
  AppSettings,
  'automaticBackupEnabled' | 'automaticBackupIntervalDays' | 'automaticBackupRetentionCount'
>

const props = withDefaults(defineProps<{ embedded?: boolean }>(), { embedded: false })
const lifecycle = useLifecycleGuard()
const desktopAvailable = isDesktopRuntime()
const loading = ref(false)
const saving = ref(false)
const savedSnapshot = ref('')

const form = reactive<AutomaticBackupFields>({
  automaticBackupEnabled: true,
  automaticBackupIntervalDays: 7,
  automaticBackupRetentionCount: 5,
})

const dirty = computed(() => !!savedSnapshot.value && JSON.stringify(form) !== savedSnapshot.value)

function applyBackupFields(source: AutomaticBackupFields) {
  form.automaticBackupEnabled = source.automaticBackupEnabled
  form.automaticBackupIntervalDays = source.automaticBackupIntervalDays
  form.automaticBackupRetentionCount = source.automaticBackupRetentionCount
}

async function loadSettings() {
  loading.value = true
  try {
    const settings = await backend.getSettings()
    if (!lifecycle.isActive()) return
    applyBackupFields(settings)
    savedSnapshot.value = JSON.stringify(form)
  } catch (reason) {
    if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '设置加载失败'))
  } finally {
    loading.value = false
  }
}

async function canLeave() {
  if (saving.value) return false
  if (!savedSnapshot.value || !dirty.value) return true
  try {
    await ElMessageBox.confirm('有未保存的设置，离开将放弃这些修改。', '未保存的修改', {
      confirmButtonText: '放弃修改',
      cancelButtonText: '继续编辑',
      type: 'warning',
    })
    return true
  } catch {
    return false
  }
}

async function saveSettings() {
  if (
    typeof form.automaticBackupIntervalDays !== 'number'
    || !Number.isInteger(form.automaticBackupIntervalDays)
    || form.automaticBackupIntervalDays < 1
    || form.automaticBackupIntervalDays > 365
  ) {
    ElMessage.warning('自动备份间隔必须是 1 到 365 之间的整数天')
    return
  }
  if (
    typeof form.automaticBackupRetentionCount !== 'number'
    || !Number.isInteger(form.automaticBackupRetentionCount)
    || form.automaticBackupRetentionCount < 1
    || form.automaticBackupRetentionCount > 50
  ) {
    ElMessage.warning('自动备份保留数量必须是 1 到 50 之间的整数份')
    return
  }

  saving.value = true
  try {
    const latest = await backend.getSettings()
    if (!lifecycle.isActive()) return
    const saved = await backend.saveSettings({
      ...latest,
      automaticBackupEnabled: form.automaticBackupEnabled,
      automaticBackupIntervalDays: form.automaticBackupIntervalDays,
      automaticBackupRetentionCount: form.automaticBackupRetentionCount,
    })
    if (!lifecycle.isActive()) return
    applyBackupFields(saved)
    savedSnapshot.value = JSON.stringify(form)
    ElMessage.success(desktopAvailable ? '设置已保存' : '演示设置已保存到浏览器缓存，不会修改电脑中的桌面版设置')
  } catch (reason) {
    if (lifecycle.isActive()) ElMessage.error(errorMessage(reason, '设置保存失败'))
  } finally {
    saving.value = false
  }
}

function restoreSavedSettings() {
  if (!savedSnapshot.value) return
  applyBackupFields(JSON.parse(savedSnapshot.value) as AutomaticBackupFields)
  ElMessage.info('已恢复为上次保存的设置')
}

onMounted(() => {
  void loadSettings()
})

defineExpose({ canLeave })
</script>

<template>
  <div class="settings-pane" :class="{ 'settings-pane--embedded': props.embedded }">
    <main class="page-main settings-page" v-loading="loading">
      <div class="settings-content">
        <section class="surface settings-card">
          <div class="setting-row">
            <div class="setting-label">自动备份<small>启动软件时，按设定间隔创建备份</small></div>
            <el-switch v-model="form.automaticBackupEnabled" aria-label="启用自动备份" />
          </div>
          <div class="setting-row">
            <span class="setting-label">备份间隔</span>
            <div class="number-control">
              <el-input-number
                v-model="form.automaticBackupIntervalDays"
                :min="1"
                :max="365"
                :precision="0"
                :step-strictly="true"
                :value-on-clear="7"
                :disabled="!form.automaticBackupEnabled"
                controls-position="right"
                aria-label="自动备份间隔天数"
              />
              <span>天</span>
            </div>
          </div>
          <div class="setting-row">
            <span class="setting-label">保留最近</span>
            <div class="number-control">
              <el-input-number
                v-model="form.automaticBackupRetentionCount"
                :min="1"
                :max="50"
                :precision="0"
                :step-strictly="true"
                :value-on-clear="5"
                :disabled="!form.automaticBackupEnabled"
                controls-position="right"
                aria-label="自动备份保留数量"
              />
              <span>份</span>
            </div>
          </div>
          <div class="card-footnote">仅轮换自动备份，手动备份和恢复前备份会保留。</div>
        </section>
      </div>
      <footer class="surface settings-savebar" :class="{ 'is-dirty': dirty }">
        <span class="save-state">{{ dirty ? '有未保存的修改' : '自动备份配置已保存' }}</span>
        <div class="setting-inline">
          <el-button v-if="dirty" :disabled="saving" @click="restoreSavedSettings">撤销修改</el-button>
          <el-button
            type="primary"
            :icon="Check"
            :loading="saving"
            :disabled="loading || !savedSnapshot || !dirty"
            @click="saveSettings"
          >保存设置</el-button>
        </div>
      </footer>
    </main>
  </div>
</template>

<style scoped>
.settings-pane { display: flex; min-width: 0; min-height: 0; flex: 1; }
.settings-pane--embedded { height: 100%; }
.settings-pane--embedded .settings-page { padding: 0; }
.settings-pane--embedded .setting-label small { max-width: 240px; }
.settings-pane--embedded .settings-savebar { border-radius: 0; box-shadow: none; }

.settings-page { display: flex; flex-direction: column; gap: 16px; }
.settings-content { display: grid; gap: 16px; align-content: start; max-width: 980px; }
.settings-card { overflow: hidden; }
.setting-row { min-height: 76px; margin: 0 24px; padding: 16px 0; display: flex; align-items: center; justify-content: space-between; gap: 32px; }
.setting-row + .setting-row { border-top: 1px solid var(--tk-border-subtle); }
.setting-label { flex-shrink: 0; color: var(--tk-ink-primary); font-size: var(--tk-text-base); font-weight: 500; }
.setting-label small { display: block; margin-top: 5px; color: var(--tk-ink-muted); font-size: var(--tk-text-xs); font-weight: 400; }
.number-control { display: flex; align-items: center; gap: 12px; color: var(--tk-ink-muted); font-size: var(--tk-text-sm); }
.number-control :deep(.el-input-number) { width: 140px; }
.number-control > span { width: 32px; }
.setting-inline { display: flex; align-items: center; gap: 10px; }
.setting-inline :deep(.el-button + .el-button) { margin-left: 0; }
.card-footnote { padding: 14px 24px; border-top: 1px solid var(--tk-border-subtle); background: var(--tk-bg-sidebar); color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.settings-savebar { position: sticky; bottom: 0; margin-top: 4px; max-width: 980px; padding: 12px 20px; display: flex; align-items: center; justify-content: space-between; gap: 16px; flex-shrink: 0; transition: border-color var(--tk-dur-fast) ease, box-shadow var(--tk-dur-fast) ease; }
.settings-savebar.is-dirty { border-color: var(--tk-brand-300); box-shadow: var(--tk-shadow-md); }
.save-state { color: var(--tk-ink-muted); font-size: var(--tk-text-xs); }
.settings-savebar.is-dirty .save-state { color: var(--tk-brand-600); font-weight: 600; }
@media (max-width: 1000px) {
  .setting-row { gap: 20px; margin: 0 18px; flex-wrap: wrap; }
  .setting-label small { max-width: 240px; }
}
</style>
