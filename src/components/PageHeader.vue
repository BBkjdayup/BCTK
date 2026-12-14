<script setup lang="ts">
defineProps<{
  title: string
  subtitle?: string
}>()
</script>

<template>
  <div class="page-header">
    <div>
      <h1>{{ title }}</h1>
      <p v-if="subtitle">{{ subtitle }}</p>
    </div>
    <div class="page-header__actions">
      <slot />
    </div>
  </div>
</template>

<style scoped>
.page-header {
  min-height: 52px;
  margin-bottom: 16px;
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 18px;
}

h1 {
  margin: 0;
  color: var(--tk-ink-primary);
  font-size: var(--tk-text-lg);
  font-weight: 750;
  letter-spacing: -0.02em;
}

p {
  margin: 6px 0 0;
  color: var(--tk-ink-muted);
  font-size: var(--tk-text-sm);
}

.page-header__actions {
  display: flex;
  align-items: center;
  gap: 10px;
}
</style>
