<script setup lang="ts">
import { namedReadiness } from "./probe";
const count = namedReadiness(1);
</script>

<template><p>{{ count.toUpperCase() }}</p></template>
