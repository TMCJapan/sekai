<script setup lang="ts">
import { RouterView } from "vue-router";
import { createI18n } from "./i18n";
import { createAuth } from "./auth";
import SiteHeader from "./components/SiteHeader.vue";
import SiteFooter from "./components/SiteFooter.vue";

createI18n();
createAuth();
</script>

<template>
  <SiteHeader />
  <main id="main" tabindex="-1">
    <RouterView />
  </main>
  <SiteFooter />
</template>
