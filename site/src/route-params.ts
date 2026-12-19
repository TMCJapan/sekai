/** Coerce a vue-router param to a string, or `""` when it is absent. */
export function routeParam(value: unknown): string {
  return typeof value === "string" ? value : "";
}
