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
import { routeParam } from "./route-params";

const pages = [
  "home",
  "login",
  "account",
  "admin",
  "new-repo",
  "new-organization",
  "device",
  "organization",
  "organization-followers",
  "repository",
  "repository-commits",
  "repository-stargazers",
  "organization-settings",
  "user",
  "user-follows",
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

function pageMeta(
  locale: Locale,
  page: Page,
  organization: string,
  repository: string,
  revision: string,
): { title: string; description: string } {
  const dict = copy[locale];
  switch (page) {
    case "login":
      return dict.auth.meta.login;
    case "account":
      return dict.auth.meta.account;
    case "admin":
      return dict.admin.meta;
    case "device":
      return dict.auth.meta.device;
    case "new-repo":
      return dict.newRepo.meta;
    case "new-organization":
      return dict.newOrg.meta;
    case "organization":
      return dict.organization.meta(organization);
    case "organization-followers":
      return dict.organizationFollowers.meta(organization);
    case "repository":
      return dict.repository.meta(organization, repository);
    case "repository-commits":
      return dict.repositoryCommits.meta(organization, repository, revision);
    case "repository-stargazers":
      return dict.repositoryStargazers.meta(organization, repository);
    case "organization-settings":
      return dict.organizationSettings.meta(organization);
    case "user":
      return dict.user.meta;
    case "user-follows":
      return dict.userFollows.meta;
    default:
      return siteMeta[locale];
  }
}

function applyDocumentLocale(
  locale: Locale,
  page: Page,
  organization: string,
  repository: string,
  revision: string,
): void {
  const meta = pageMeta(locale, page, organization, repository, revision);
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
    if (
      name === "organization-settings" ||
      name === "organization-settings-members"
    ) {
      return "organization-settings";
    }
    if (
      name === "user-following" ||
      name === "user-followers" ||
      name === "user-following-organizations"
    ) {
      return "user-follows";
    }
    return name === "login" ||
      name === "account" ||
      name === "admin" ||
      name === "new-repo" ||
      name === "new-organization" ||
      name === "device" ||
      name === "organization" ||
      name === "organization-followers" ||
      name === "repository" ||
      name === "repository-commits" ||
      name === "repository-stargazers" ||
      name === "user"
      ? name
      : "home";
  });
  const organization = computed(() => routeParam(route.params.org));
  const repository = computed(() => routeParam(route.params.repo));
  const revision = computed(() => routeParam(route.params.revision));
  const initial = storedLocale() ?? "ja";
  const locale = ref<Locale>(initial);
  const t = computed<Dictionary>(() => copy[locale.value]);

  watch(
    [locale, page, organization, repository, revision],
    ([nextLocale, nextPage, nextOrganization, nextRepository, nextRevision]) =>
      applyDocumentLocale(
        nextLocale,
        nextPage,
        nextOrganization,
        nextRepository,
        nextRevision,
      ),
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
