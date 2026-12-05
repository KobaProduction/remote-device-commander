<script setup lang="ts">
import { computed } from "vue";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ page: number; size: number; total: string; hasNext: boolean; busy: boolean }>();
const emit = defineEmits<{ previous: []; next: []; resize: [size: number] }>();
const sizes = [10, 20, 50, 100];
const pages = computed(() => {
  const size = BigInt(props.size);
  const count = (BigInt(props.total) + size - 1n) / size;
  return count > 0n ? count.toLocaleString() : "1";
});
function resize(event: Event): void {
  if (event.target instanceof HTMLSelectElement) {
    const size = Number(event.target.value);
    if (sizes.includes(size)) { emit("resize", size); }
  }
}
</script>
<template>
  <nav class="pagination" aria-label="Pagination">
    <span class="muted text-sm">Page {{ props.page }} of {{ pages }} · {{ BigInt(props.total).toLocaleString() }} total</span>
    <div class="flex flex-wrap items-center gap-2">
      <label class="flex items-center gap-2 text-sm">Rows
        <select class="rounded-md border border-border bg-background px-2 py-1" :value="props.size" :disabled="props.busy" @change="resize">
          <option v-for="size in sizes" :key="size" :value="size">{{ size }}</option>
        </select>
      </label>
      <Button type="button" variant="outline" size="sm" :disabled="props.busy || props.page <= 1" @click="emit('previous')">Previous</Button>
      <Button type="button" variant="outline" size="sm" :disabled="props.busy || !props.hasNext" @click="emit('next')">Next</Button>
    </div>
  </nav>
</template>
