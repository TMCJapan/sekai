<script setup lang="ts">
import { createI18n } from "./i18n";
import SiteHeader from "./components/SiteHeader.vue";
import HeroSection from "./components/HeroSection.vue";
import ThesisBand from "./components/ThesisBand.vue";
import FeatureSection from "./components/FeatureSection.vue";
import InstallSection from "./components/InstallSection.vue";
import SiteFooter from "./components/SiteFooter.vue";

createI18n();
</script>

<template>
  <SiteHeader />
  <main id="main" tabindex="-1">
    <HeroSection />
    <ThesisBand />
    <FeatureSection />
    <InstallSection />
  </main>
  <SiteFooter />
</template>
