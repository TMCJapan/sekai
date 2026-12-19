/** First character of a display name, or `?` when it is blank. */
export function initialOf(value: string): string {
  const trimmed = value.trim();
  return trimmed ? trimmed.slice(0, 1).toUpperCase() : "?";
}
