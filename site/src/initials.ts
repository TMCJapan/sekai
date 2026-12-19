/** First character of a display name, or `?` when it is blank. */
export function initialOf(value: string): string {
  const first = Array.from(value.trim())[0];
  return first ? first.toUpperCase() : "?";
}
