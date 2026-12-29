/**
 * Desk translations (Frappe `__()`): the dict for the signed-in user's
 * language is loaded at boot from `frappe.translate.get_translation_dict`
 * (Translation rows, incl. `.po` imports with contexts/plurals) and
 * resolved by `__()`. Context lookups use the `source:context` dict keys
 * the backend emits, falling back to the plain source string. Plural
 * selection is not implemented client-side (singular forms only).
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

export function __(text: string, context?: string): string {
  if (context) {
    const contextual = dict[`${text}:${context}`]
    if (contextual !== undefined) return contextual
  }
  return dict[text] ?? text
}
