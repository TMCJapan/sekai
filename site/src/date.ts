/** Intl locale tag matching the site's locale code. */
function intlLocale(locale: string): string {
  return locale === "ja" ? "ja-JP" : "en-US";
}

/** Format a timestamp as a medium-length date in the given site locale. */
export function formatDate(value: string | number, locale: string): string {
  return new Intl.DateTimeFormat(intlLocale(locale), {
    dateStyle: "medium",
  }).format(new Date(value));
}

/** Format a timestamp as a medium-length date and short time. */
export function formatDateTime(value: string | number, locale: string): string {
  return new Intl.DateTimeFormat(intlLocale(locale), {
    dateStyle: "medium",
    timeStyle: "short",
  }).format(new Date(value));
}
