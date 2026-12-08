import {
  computed,
  inject,
  provide,
  ref,
  watch,
  type ComputedRef,
  type InjectionKey,
  type Ref,
} from "vue";
import { useRoute } from "vue-router";
import { copy, siteMeta, type Dictionary, type Locale } from "./content";

const pages = [
  "home",
  "login",
  "account",
  "new-repo",
  "new-organization",
  "device",
  "organization",
] as const;

type Page = (typeof pages)[number];

export interface I18n {
  locale: Ref<Locale>;
  t: ComputedRef<Dictionary>;
  setLocale: (next: Locale) => void;
  toggleLocale: () => void;
}

const i18nKey: InjectionKey<I18n> = Symbol("sekai-i18n");
const storageKey = "sekai-locale";

function storedLocale(): Locale | null {
  try {
    const value = window.localStorage.getItem(storageKey);
    return value === "ja" || value === "en" ? value : null;
  } catch {
    return null;
  }
}

function applyDocumentLocale(
  locale: Locale,
  page: Page,
  organization: string,
): void {
  const dict = copy[locale];
  const meta =
    page === "login"
      ? dict.auth.meta.login
      : page === "account"
        ? dict.auth.meta.account
        : page === "device"
          ? dict.auth.meta.device
          : page === "new-repo"
            ? dict.newRepo.meta
            : page === "new-organization"
              ? dict.newOrg.meta
              : page === "organization"
                ? dict.organization.meta(organization)
                : siteMeta[locale];
  document.documentElement.lang = locale;
  document.title = meta.title;
  document
    .querySelector('meta[name="description"]')
    ?.setAttribute("content", meta.description);
  document
    .querySelector('meta[property="og:title"]')
    ?.setAttribute("content", meta.title);
  document
    .querySelector('meta[property="og:description"]')
    ?.setAttribute("content", meta.description);
}

export function createI18n(): I18n {
  const route = useRoute();
  const page = computed<Page>(() => {
    const name = route.name;
    return name === "login" ||
      name === "account" ||
      name === "new-repo" ||
      name === "new-organization" ||
      name === "device" ||
      name === "organization"
      ? name
      : "home";
  });
  const organization = computed(() => {
    const value = route.params.org;
    return typeof value === "string" ? value : "";
  });
  const initial = storedLocale() ?? "ja";
  const locale = ref<Locale>(initial);
  const t = computed<Dictionary>(() => copy[locale.value]);

  watch(
    [locale, page, organization],
    ([nextLocale, nextPage, nextOrganization]) =>
      applyDocumentLocale(nextLocale, nextPage, nextOrganization),
    { immediate: true },
  );

  function setLocale(next: Locale): void {
    locale.value = next;
    try {
      window.localStorage.setItem(storageKey, next);
    } catch {
      // Language still switches when storage is unavailable.
    }
  }

  const i18n: I18n = {
    locale,
    t,
    setLocale,
    toggleLocale: () => setLocale(locale.value === "ja" ? "en" : "ja"),
  };

  provide(i18nKey, i18n);
  return i18n;
}

export function useI18n(): I18n {
  const i18n = inject(i18nKey);
  if (!i18n) {
    throw new Error("i18n context is missing");
  }
  return i18n;
}
