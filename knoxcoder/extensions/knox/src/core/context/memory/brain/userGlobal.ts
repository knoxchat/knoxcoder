/**
 * Categories that follow the user across projects (relevance, not access).
 * In a module of its own so the store can read it without importing
 * `projectScope.ts`, which imports the store.
 */
export const USER_GLOBAL_CATEGORY_NAMES = ["preference", "workflow"] as const;

export function isUserGlobalCategory(category: string | null | undefined): boolean {
  return category === "preference" || category === "workflow";
}
