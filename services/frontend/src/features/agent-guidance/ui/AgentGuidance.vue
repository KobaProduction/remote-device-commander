<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { type components, createManagementClient } from "@/shared/api/index.ts";
import { Button } from "@/shared/ui/button/index.ts";

const props = defineProps<{ csrfToken: string }>();
const client = createManagementClient(globalThis.location.origin);
const profile = ref<components["schemas"]["GuidanceProfile"]>();
const busy = ref(false);
const message = ref("");
const conflict = ref(false);
const encoder = new TextEncoder();
const invalid = computed(() => profile.value?.user.entries.some(entry => !entry.text.trim() || encoder.encode(entry.text).length > 1024));
async function load(): Promise<void> {
  busy.value = true;
  try {
    const { data } = await client.GET("/api/v1/guidance", { cache: "no-store" });
    if (!data) { throw new Error("Missing preferences"); }
    profile.value = data;
    conflict.value = false;
    message.value = "";
  } catch {
    message.value = "Could not load preferences. Check your session and try again.";
  } finally {
    busy.value = false;
  }
}
function add(): void {
  profile.value?.user.entries.push({ tool: "", text: "", enabled: true });
}
async function save(): Promise<void> {
  if (!profile.value || invalid.value || busy.value || conflict.value) { return; }
  busy.value = true;
  try {
    const result = await client.PUT("/api/v1/guidance", {
      params: { header: { "x-rdc-csrf": props.csrfToken } },
      body: profile.value.user,
    });
    if (result.response.status === 409) {
      conflict.value = true;
      message.value = "Updated in another session. Copy your edits before reloading.";
    } else if (result.data) {
      profile.value = result.data;
      message.value = "Preferences saved.";
    } else {
      message.value = "Unable to save. Check your session and preferences.";
    }
  } catch {
    message.value = "Could not reach the server. Your edits are still here.";
  } finally {
    busy.value = false;
  }
}
onMounted(load);
</script>

<template>
  <section class="grid gap-4" aria-labelledby="guidance-heading">
    <h2 id="guidance-heading">Agent instructions</h2>
    <template v-if="profile">
      <details class="rounded-lg border p-4">
        <summary class="cursor-pointer font-medium">Developer guide · Read only</summary>
        <p class="my-3 break-words">{{ profile.instructions }}</p>
        <p class="whitespace-pre-wrap break-words">{{ profile.guide }}</p>
        <a class="mt-3 inline-block underline" href="https://github.com/KobaProduction/remote-device-commander/blob/main/docs/installation.md" target="_blank" rel="noopener noreferrer">Install or remove the client ↗</a>
      </details>
      <form class="grid gap-3" @submit.prevent="save" @input="message = conflict ? message : ''">
        <h3 class="font-medium">My preferences</h3>
        <p class="muted">Agents can read enabled preferences. Account instructions come first, followed by tool instructions. Never include secrets.</p>
        <fieldset v-for="(entry, index) in profile.user.entries" :key="index" class="grid gap-3 rounded-lg border p-4" :disabled="busy">
          <legend>Preference {{ index + 1 }}</legend>
          <div class="flex flex-wrap items-center gap-3">
            <label>Applies to
              <select v-model="entry.tool" class="rounded border bg-background p-2">
                <option value="">All tools</option>
                <option v-for="tool in profile.tools" :key="tool" :value="tool">{{ tool }}</option>
              </select>
            </label>
            <label><input v-model="entry.enabled" type="checkbox" /> Enabled</label>
            <Button type="button" variant="ghost" size="sm" @click="profile.user.entries.splice(index, 1); message = ''">Remove</Button>
          </div>
          <label>Instruction
            <textarea v-model="entry.text" required rows="3" class="block w-full rounded border bg-background p-2" placeholder="For example, ask before installing a system service." />
          </label>
          <span class="muted">{{ encoder.encode(entry.text).length }} / 1024 bytes</span>
        </fieldset>
        <div class="flex flex-wrap gap-2">
          <Button data-add type="button" variant="outline" :disabled="busy || profile.user.entries.length >= 8" @click="add(); message = ''">Add preference</Button>
          <Button type="submit" :disabled="busy || invalid || conflict">Save preferences</Button>
        </div>
      </form>
    </template>
    <p role="status">{{ busy ? "Please wait…" : message }}</p>
    <Button v-if="!busy && (!profile || conflict)" type="button" variant="outline" @click="load">Reload preferences</Button>
  </section>
</template>
