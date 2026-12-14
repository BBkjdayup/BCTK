<script setup>
defineProps({
  name: { type: String, required: true },
  size: { type: Number, default: 18 },
})

// Static paths keep the standalone console independent of the desktop UI bundle.
const paths = {
  users: 'M2 21v-2a5 5 0 0 1 5-5h4a5 5 0 0 1 5 5v2 M5 7a4 4 0 1 0 8 0 4 4 0 1 0-8 0 M17 3.5a4 4 0 0 1 0 7.3 M18 14.4a5 5 0 0 1 4 5V21',
  plans: 'M12 2 3 7v10l9 5 9-5V7z M3 7l9 5 9-5 M12 12v10 M7.5 4.5l9 5',
  support: 'M3 15v-4a9 9 0 0 1 18 0v6a4 4 0 0 1-4 4h-4 M3 12h4v6H5a2 2 0 0 1-2-2z M21 12h-4v6h3',
  audit: 'M3 10a9 9 0 1 1 1.5 7 M3 4v6h6 M12 7v5l3 2',
  logout: 'M10 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h5 M9 12h12 M16 7l5 5-5 5',
  account: 'M12 2c3 2 6 3 9 3v7c0 4-3 7-9 10-6-3-9-6-9-10V5c3 0 6-1 9-3z M8 12l3 3 5-6',
  search: 'M3 10.5a7.5 7.5 0 1 0 15 0 7.5 7.5 0 1 0-15 0 M16 16l5 5',
  close: 'M6 6l12 12 M6 18 18 6',
  info: 'M2 12a10 10 0 1 0 20 0 10 10 0 1 0-20 0 M12 11v5 M12 7.5v.1',
  previous: 'M15 6l-6 6 6 6',
  next: 'M9 6l6 6-6 6',
  sort: 'M7 20V4 M3 8l4-4 4 4 M17 4v16 M13 16l4 4 4-4',
  ascending: 'M12 20V4 M6 10l6-6 6 6',
  descending: 'M12 4v16 M6 14l6 6 6-6',
}
</script>

<template>
  <svg :width="size" :height="size" viewBox="0 0 24 24" stroke="currentColor" fill="none" stroke-width="1.8"
    stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path :d="paths[name]" /></svg>
</template>
