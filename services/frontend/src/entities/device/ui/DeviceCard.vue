<script setup lang="ts">
import { computed, ref } from "vue";
import { localDateTime } from "@/shared/lib/time/index.ts";
import { Button } from "@/shared/ui/button/index.ts";
import { Card, CardContent } from "@/shared/ui/card/index.ts";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger } from "@/shared/ui/dialog/index.ts";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/shared/ui/tabs/index.ts";
import type { Device } from "../model/device.ts";
import DeviceCapabilities from "./DeviceCapabilities.vue";

const props = defineProps<{ device: Device }>();
const opened = ref(false);
const activeTab = ref("overview");
const status = computed(() => {
  if (props.device.approval !== "approved") {
    return props.device.approval;
  }
  return props.device.online ? "Online" : "Offline";
});
const version = computed(() => props.device.clientVersion ? `v${props.device.clientVersion}` : "Version unknown");
</script>

<template>
  <Card class="h-full min-w-0 border-0 bg-muted/40 shadow-none">
    <CardContent class="flex h-full flex-col gap-3 p-3.5">
      <div class="min-w-0">
        <h2 class="break-words text-sm font-semibold leading-snug">{{ device.label }}</h2>
        <p class="mt-1 text-xs text-muted-foreground">{{ device.platform }}</p>
        <p class="mt-0.5 text-xs text-muted-foreground">{{ version }}<span v-if="device.releaseChannel"> · {{ device.releaseChannel }}</span></p>
      </div>
      <div class="mt-auto grid grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)_minmax(0,0.85fr)] items-center gap-1.5">
        <span class="inline-flex h-8 min-w-0 items-center justify-center gap-1.5 rounded-md border border-input bg-background px-1.5 text-xs font-medium text-foreground" role="status">
          <span class="size-1.5 rounded-full" :class="device.online && device.approval === 'approved' ? 'bg-primary' : 'bg-muted-foreground'" aria-hidden="true" />
          {{ status }}
        </span>
        <div class="contents">
          <slot name="control" />
        <Dialog v-model:open="opened">
          <DialogTrigger as-child>
            <Button type="button" variant="outline" size="sm" class="w-full min-w-0 px-1.5 text-xs" :aria-label="`Details for ${device.label}`">Details</Button>
          </DialogTrigger>
          <DialogContent class="max-h-[88dvh] w-[calc(100vw-2rem)] overflow-y-auto" :class="activeTab === 'activity' ? 'max-w-5xl' : 'max-w-2xl'">
            <DialogHeader>
              <DialogTitle class="break-words">{{ device.label }}</DialogTitle>
              <DialogDescription>{{ device.platform }} · {{ status }}</DialogDescription>
            </DialogHeader>
            <Tabs v-if="opened" v-model="activeTab" class="min-w-0">
              <TabsList class="grid w-full grid-cols-3">
                <TabsTrigger value="overview">Overview</TabsTrigger>
                <TabsTrigger value="settings">Settings</TabsTrigger>
                <TabsTrigger value="activity">Activity</TabsTrigger>
              </TabsList>
              <TabsContent value="overview" class="space-y-3 pt-2">
                <dl class="grid grid-cols-[minmax(0,7rem)_minmax(0,1fr)] gap-x-3 gap-y-2 text-sm [&_dd]:min-w-0 [&_dd]:break-words [&_dt]:text-muted-foreground">
                  <dt>Device ID</dt><dd class="break-all">{{ device.id }}</dd>
                  <dt>Enrollment</dt><dd>{{ device.approval }}</dd>
                  <dt>Client version</dt><dd>{{ device.clientVersion ?? "Unknown" }}</dd>
                  <dt>Release channel</dt><dd>{{ device.releaseChannel ?? "Unknown" }}</dd>
                  <dt>Last seen</dt><dd><time v-if="device.lastSeen" :datetime="device.lastSeen">{{ localDateTime(device.lastSeen) }}</time><span v-else>Never observed</span></dd>
                </dl>
                <DeviceCapabilities :capabilities="device.capabilities" />
              </TabsContent>
              <TabsContent value="settings" class="space-y-3 pt-2">
                <slot name="settings" />
                <div class="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-border pt-3">
                  <div class="min-w-0">
                    <p class="text-sm font-medium">Account access</p>
                    <p class="text-xs text-muted-foreground">Revoke this account’s access to the device.</p>
                  </div>
                  <slot name="remove" />
                </div>
              </TabsContent>
              <TabsContent value="activity" class="min-w-0 pt-2">
                <slot name="activity" />
              </TabsContent>
            </Tabs>
          </DialogContent>
        </Dialog>
        </div>
      </div>
    </CardContent>
  </Card>
</template>
