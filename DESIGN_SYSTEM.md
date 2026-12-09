# Leonardo PreCut — Design System (`leonardo-dark`)

Dieses Dokument definiert das zentrale, wiederverwendbare Farbschema und die UI-Konventionen von **Leonardo PreCut** auf Basis von **Tailwind CSS v4** und **daisyUI v5**.

Die technische Quelle aller Design-Tokens liegt in [`src/assets/main.css`](src/assets/main.css) als benutzerdefiniertes daisyUI-Theme `leonardo-dark` (`default: true`, `prefersdark: true`).

---

## 1. Farbpalette (abgeleitet vom Leonardo-PreCut-Logo)

| daisyUI-Token | OKLCH-Wert | Annäherung (Hex) | Verwendung |
| :--- | :--- | :--- | :--- |
| `base-100` | `oklch(17% 0.018 255)` | `#0d131f` | Seitenhintergrund |
| `base-200` | `oklch(21% 0.02 255)` | `#151d2e` | Karten (`card bg-base-200`), Navbar, Tab-Leiste |
| `base-300` | `oklch(27% 0.022 255)` | `#222d42` | Rahmen, Trennlinien, Hover-Flächen |
| `base-content` | `oklch(93% 0.01 250)` | `#e6ebf2` | Standard-Text; Sekundärtext via `text-base-content/70` |
| `primary` | `oklch(72% 0.14 195)` | `#1cc4bf` | Haupt-Markenfarbe (Teal/Cyan): primäre CTAs, Haupt-Toggles, aktive Zähler |
| `secondary` | `oklch(68% 0.12 225)` | `#4ba3d9` | Sekundäre Aktionen (z. B. *Schnittplan berechnen*, Info-Akzente) |
| `accent` | `oklch(78% 0.16 78)` | `#f2b238` | Goldener-Schnitt-Akzent (Amber/Gold): Favoriten, Schutz-/Detail-Toggles |
| `info` | `oklch(72% 0.14 235)` | `#4ca8eb` | Hinweise & Fortschritt |
| `success` | `oklch(72% 0.16 155)` | `#2ec986` | Erfolgreiche Aktionen, vollständig analysierte Clips |
| `warning` | `oklch(80% 0.16 82)` | `#f5be3b` | Warnungen, ungespeicherte Änderungen, Validierung |
| `error` | `oklch(65% 0.21 25)` | `#ef5350` | Fehler, Abbrechen, Aussortiert-Status |

---

## 2. Verbindliche Komponenten-Regeln

1. **Nur semantische daisyUI-Tokens verwenden:**
   - Keine hartcodierten Tailwind-Farben (`text-gray-400`, `bg-slate-900`) und kein `dark:`-Präfix verwenden — alle Farben sollen über `base-*`, `primary`, `secondary`, `accent`, `info`, `success`, `warning`, `error` laufen.
2. **Toggles (`<input type="checkbox" class="toggle ...">`) farblich codieren:**
   - **Haupt-Feature-Schalter** (schalten einen ganzen Funktionsblock oder Modus ein/aus, z. B. *Audio-Trimming aktiv*, *O-Ton-Normalisierung aktiv*, *Unbegrenzte Cliplänge*): `toggle toggle-primary` (bzw. `toggle-sm toggle-primary`).
   - **Schutz- & Detail-Optionen** (Feinjustierung innerhalb eines Bereichs, z. B. *Sprache schützen*, *End-Klicks entfernen*): `toggle toggle-accent`.
3. **Buttons:**
   - Genau **eine** primäre Hauptaktion pro Karte/Bereich (`btn btn-primary`).
   - Sekundäre Berechnungs-/Vorbereitungsaktionen: `btn btn-secondary` oder `btn btn-outline`.
   - Zurücksetzen/Abbrechen ohne Destruktivität: `btn btn-ghost`.
4. **Fieldsets & Hilfetexte (kein Überlauf!):**
   - In daisyUI v5 besitzt `.label` standardmäßig `white-space: nowrap`.
   - Mehrwörtige Hilfetexte unter Eingabefeldern/Selects **immer** als `<p class="text-xs leading-relaxed text-base-content/70">` schreiben und `<fieldset class="fieldset min-w-0">` nutzen, damit lange Texte sauber umbrechen und Eingabefelder nicht über ihre Karte hinauswachsen.
5. **Formen & Abstände:**
   - Einheitliche Radien über Theme-Tokens (`--radius-box: 0.75rem`, `--radius-field: 0.5rem`, `--radius-selector: 1rem`) und `card card-border bg-base-200` für alle Inhaltsblöcke.
6. **Workflow-Steps & Aura:**
   - Die Hauptnavigation nutzt daisyUI `steps` (`steps-horizontal`): erledigte Schritte in `step-primary` (`data-content="✓"`), aktiver Schritt in `step-accent`, offene Schritte neutral — alle Schritte bleiben direkt anklickbar.
   - Sobald ein Schritt bereit für den Übergang ist, wird genau **ein** „Weiter“-Button pro Ansicht mit `<div class="aura aura-dual aura-sm text-primary bg-accent">` umschlossen (nie mehrere Auren gleichzeitig auf derselben Seite).
