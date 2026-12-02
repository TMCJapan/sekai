<script setup lang="ts">
import { createI18n } from "./i18n";
import { createAuth } from "./auth";
import { currentRoute } from "./route";
import SiteHeader from "./components/SiteHeader.vue";
import HeroSection from "./components/HeroSection.vue";
import ThesisBand from "./components/ThesisBand.vue";
import FeatureSection from "./components/FeatureSection.vue";
import InstallSection from "./components/InstallSection.vue";
import SiteFooter from "./components/SiteFooter.vue";
import LoginPage from "./components/LoginPage.vue";
import AccountPage from "./components/AccountPage.vue";

const route = currentRoute();

createI18n();
createAuth();
</script>

<template>
  <SiteHeader />
  <main id="main" tabindex="-1">
    <LoginPage v-if="route === 'login'" />
    <AccountPage v-else-if="route === 'account'" />
    <template v-else>
      <HeroSection />
      <ThesisBand />
      <FeatureSection />
      <InstallSection />
    </template>
  </main>
  <SiteFooter />
</template>
