/** Intl locale tag matching the site's locale code. */
function intlLocale(locale: string): string {
  return locale === "ja" ? "ja-JP" : "en-US";
}

interface LocaleDateFormatters {
  date: Intl.DateTimeFormat;
  dateTime: Intl.DateTimeFormat;
}

const dateFormatters = new Map<string, LocaleDateFormatters>();

function formattersFor(locale: string): LocaleDateFormatters {
  const tag = intlLocale(locale);
  let cached = dateFormatters.get(tag);
  if (!cached) {
    cached = {
      date: new Intl.DateTimeFormat(tag, { dateStyle: "medium" }),
      dateTime: new Intl.DateTimeFormat(tag, {
        dateStyle: "medium",
        timeStyle: "short",
      }),
    };
    dateFormatters.set(tag, cached);
  }
  return cached;
}

function format(
  value: string | number,
  locale: string,
  pick: (formatters: LocaleDateFormatters) => Intl.DateTimeFormat,
): string {
  const date = new Date(value);
  return Number.isNaN(date.getTime())
    ? "—"
    : pick(formattersFor(locale)).format(date);
}

/** Format a timestamp as a medium-length date in the given site locale. */
export function formatDate(value: string | number, locale: string): string {
  return format(value, locale, (formatters) => formatters.date);
}

/** Format a timestamp as a medium-length date and short time. */
export function formatDateTime(value: string | number, locale: string): string {
  return format(value, locale, (formatters) => formatters.dateTime);
}
