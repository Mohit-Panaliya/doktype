/**
 * Desk translations (Frappe `__()`): the dict for the signed-in user's
 * language is loaded at boot from `frappe.translate.get_translation_dict`
 * and resolved by `__()`. v1 covers exact-string lookup (no plural forms,
 * context keys or .po import/export) and is adopted by the UI incrementally.
 */
import { reactive } from 'vue'

const dict = reactive<Record<string, string>>({})
let language = 'en'

export function setTranslations(lang: string, entries: Record<string, string>): void {
  language = lang
  for (const key of Object.keys(dict)) delete dict[key]
  Object.assign(dict, entries)
}

export function getLanguage(): string {
  return language
}

export function __(text: string): string {
  return dict[text] ?? text
}
