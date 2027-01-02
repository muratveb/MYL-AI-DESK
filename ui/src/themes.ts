import type { LookMode, ThemeMode } from "./types";

export interface ThemeMeta {
  id: ThemeMode;
  name: string;
  mode: "dark" | "light";
  swatches: [string, string, string];
}

export const THEME_CATALOG: ThemeMeta[] = [
  // Dark themes (6)
  { id: "dark", name: "Gece Mavisi", mode: "dark", swatches: ["#070b13", "#0c1220", "#38bdf8"] },
  { id: "obsidian_violet", name: "Obsidyen Mor", mode: "dark", swatches: ["#090712", "#131024", "#a78bfa"] },
  { id: "emerald_matrix", name: "Zümrüt Karbon", mode: "dark", swatches: ["#05110d", "#0b1e17", "#34d399"] },
  { id: "crimson_carbon", name: "Kızıl Karbon", mode: "dark", swatches: ["#11090c", "#1d1115", "#fb7185"] },
  { id: "amber_graphite", name: "Kehribar Grafit", mode: "dark", swatches: ["#110f0a", "#1c1810", "#fbbf24"] },
  { id: "nord_arctic", name: "Nord Buzul", mode: "dark", swatches: ["#131922", "#1c2431", "#67e8f9"] },
  // Light themes (6)
  { id: "light", name: "Saf Beyaz", mode: "light", swatches: ["#f4f7fb", "#ffffff", "#0284c7"] },
  { id: "porcelain_indigo", name: "Porselen İndigo", mode: "light", swatches: ["#f5f4fc", "#ffffff", "#4f46e5"] },
  { id: "mint_breeze", name: "Nane Esintisi", mode: "light", swatches: ["#f0f9f5", "#ffffff", "#059669"] },
  { id: "sand_latte", name: "Kum & Latte", mode: "light", swatches: ["#faf6f0", "#fffdf9", "#d97706"] },
  { id: "rose_quartz", name: "Gül Kuvars", mode: "light", swatches: ["#fdf4f6", "#ffffff", "#e11d48"] },
  { id: "slate_mist", name: "Gümüş Sis", mode: "light", swatches: ["#edf1f6", "#ffffff", "#2563eb"] },
];

export function getThemeMeta(id: string | undefined): ThemeMeta {
  return THEME_CATALOG.find((t) => t.id === id) ?? THEME_CATALOG[0];
}

export interface LookMeta {
  id: LookMode;
  name: string;
  desc: string;
}

export const LOOK_CATALOG: LookMeta[] = [
  { id: "neon", name: "Işıltılı", desc: "Canlı ambiyans ışığı ve vurgulu kenarlar" },
  { id: "classic", name: "Sade", desc: "Düz, net ve minimal yüzeyler" },
  { id: "cabin", name: "Cam (Glass)", desc: "Buzlu cam derinliği ve yumuşak katmanlar" },
];
