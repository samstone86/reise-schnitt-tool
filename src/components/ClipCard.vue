<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { toThumbnailUrl } from '@/services/tauri';
import type { Clip, ClipDecision, RejectionReason } from '@/types/project';

const props = defineProps<{
  clip: Clip;
  disabled?: boolean;
}>();

const emit = defineEmits<{
  decide: [clipId: string, decision: ClipDecision];
}>();

interface RejectionReasonInfo {
  label: string;
  tooltip: string;
}

const REJECTION_REASON_INFO: Record<RejectionReason, RejectionReasonInfo> = {
  tooShort: {
    label: 'Zu kurz',
    tooltip: 'Clip ist kürzer als die zulässige Mindestdauer.',
  },
  tooBlurry: {
    label: 'Unscharf',
    tooltip: 'Erkannte Bewegungs- oder Fokusunschärfe im Bild.',
  },
  tooShaky: {
    label: 'Verwackelt',
    tooltip: 'Starke Kamerabewegung bzw. Verwacklung erkannt.',
  },
  underexposed: {
    label: 'Unterbelichtet',
    tooltip: 'Bild ist überwiegend zu dunkel belichtet.',
  },
  overexposed: {
    label: 'Überbelichtet',
    tooltip: 'Bild enthält stark ausgebrannte, zu helle Bereiche.',
  },
  mostlyBlack: {
    label: 'Meist schwarz',
    tooltip: 'Clip besteht überwiegend aus schwarzen Bildern.',
  },
  mostlyFrozen: {
    label: 'Standbild',
    tooltip: 'Nahezu keine Bildänderung (Standbild oder eingefrorenes Video).',
  },
  lowOverallQuality: {
    label: 'Geringe Qualität',
    tooltip: 'Gesamtbewertung der Bild- und Tonanalyse liegt unter dem Schwellenwert.',
  },
  probeFailed: {
    label: 'Metadaten-Fehler',
    tooltip: 'Technische Metadaten konnten mit FFprobe nicht gelesen werden.',
  },
};

const dateFormatter = new Intl.DateTimeFormat('de-DE', {
  dateStyle: 'medium',
  timeStyle: 'short',
});

const activeThumbIndex = ref(0);

const thumbUrls = computed(() =>
  props.clip.thumbnails.map((path) => toThumbnailUrl(path)).filter((url) => url.length > 0),
);

watch(
  () => props.clip.thumbnails.length,
  () => {
    activeThumbIndex.value = 0;
  },
);

const currentThumbUrl = computed(() => {
  const urls = thumbUrls.value;
  if (urls.length === 0) {
    return '';
  }
  const safeIndex = Math.min(activeThumbIndex.value, urls.length - 1);
  return urls[safeIndex] ?? '';
});

const fileName = computed(() => {
  const parts = props.clip.sourcePath.split(/[/\\]/);
  return parts[parts.length - 1] || props.clip.sourcePath;
});

const durationLabel = computed(() => {
  let secs: number | null = null;
  if (props.clip.metadata && Number.isFinite(props.clip.metadata.durationSecs)) {
    secs = props.clip.metadata.durationSecs;
  } else if (props.clip.sourceBounds) {
    const span = props.clip.sourceBounds.endSecs - props.clip.sourceBounds.startSecs;
    if (Number.isFinite(span) && span >= 0) {
      secs = span;
    }
  }
  if (secs === null) {
    return null;
  }
  const totalSeconds = Math.max(0, Math.round(secs));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${String(minutes).padStart(2, '0')}:${String(seconds).padStart(2, '0')}`;
});

const resolutionFpsLabel = computed(() => {
  const meta = props.clip.metadata;
  if (!meta) {
    return null;
  }
  const longEdge = Math.max(meta.width, meta.height);
  let resLabel: string;
  if (longEdge >= 3840) {
    resLabel = '4K';
  } else if (longEdge >= 2560) {
    resLabel = '2.7K';
  } else if (longEdge >= 1920) {
    resLabel = '1080p';
  } else if (longEdge >= 1280) {
    resLabel = '720p';
  } else if (meta.width > 0 && meta.height > 0) {
    resLabel = `${meta.width}×${meta.height}`;
  } else {
    resLabel = 'Unbekannt';
  }

  if (meta.fpsDen > 0 && meta.fpsNum > 0) {
    const fps = Math.round((meta.fpsNum / meta.fpsDen) * 100) / 100;
    return `${resLabel} · ${fps} fps`;
  }
  return resLabel;
});

const isPortrait = computed(() => props.clip.metadata?.orientation === 'portrait');
const isHdr = computed(() => props.clip.metadata?.isHdr === true);
const hasSpeech = computed(
  () => props.clip.analysis?.windows.some((window) => window.speechActivity) ?? false,
);
const hasEndClick = computed(
  () => props.clip.analysis?.windows.some((window) => window.endClickDetected) ?? false,
);

const scoreInfo = computed(() => {
  if (!props.clip.analysis) {
    return null;
  }
  const pct = Math.round(props.clip.analysis.overallScore * 100);
  let colorClass = 'badge-error';
  if (pct >= 70) {
    colorClass = 'badge-success';
  } else if (pct >= 40) {
    colorClass = 'badge-warning';
  }
  return {
    label: `Score ${pct}`,
    tooltip: `Qualitätsbewertung der Analyse (${pct} von 100 Punkten)`,
    colorClass,
  };
});

const formattedCreationTime = computed(() => {
  const raw = props.clip.metadata?.creationTime;
  if (!raw) {
    return null;
  }
  const parsed = new Date(raw);
  if (Number.isNaN(parsed.getTime())) {
    return raw;
  }
  return dateFormatter.format(parsed);
});

const metadataLine = computed(() => {
  const parts: string[] = [];
  if (formattedCreationTime.value) {
    parts.push(formattedCreationTime.value);
  }
  if (props.clip.metadata?.cameraModel) {
    parts.push(props.clip.metadata.cameraModel);
  }
  return parts.join(' · ');
});

const rejectionBadges = computed(() =>
  props.clip.rejectionReasons.map((reason) => {
    const info = REJECTION_REASON_INFO[reason];
    return {
      reason,
      label: info?.label ?? reason,
      tooltip: info?.tooltip ?? reason,
    };
  }),
);

const cardStateClass = computed(() => {
  if (props.clip.decision === 'favorite') {
    return 'border-warning/50';
  }
  if (props.clip.decision === 'rejected') {
    return 'border-error/40';
  }
  return '';
});

function handleThumbnailMouseMove(event: MouseEvent): void {
  const count = thumbUrls.value.length;
  if (count <= 1) {
    return;
  }
  const target = event.currentTarget as HTMLElement | null;
  if (!target) {
    return;
  }
  const rect = target.getBoundingClientRect();
  if (rect.width <= 0) {
    return;
  }
  const ratio = Math.min(0.9999, Math.max(0, (event.clientX - rect.left) / rect.width));
  activeThumbIndex.value = Math.floor(ratio * count);
}

function handleThumbnailMouseLeave(): void {
  activeThumbIndex.value = 0;
}

function decide(decision: ClipDecision): void {
  emit('decide', props.clip.id, decision);
}
</script>

<template>
  <article
    class="card card-border bg-base-200 overflow-hidden transition-colors"
    :class="cardStateClass"
  >
    <!-- Hover-Scrubbing Thumbnail -->
    <figure
      class="relative aspect-video w-full overflow-hidden bg-base-300 select-none"
      :class="{ 'opacity-65': clip.decision === 'rejected' }"
      @mousemove="handleThumbnailMouseMove"
      @mouseleave="handleThumbnailMouseLeave"
    >
      <img
        v-if="currentThumbUrl"
        :src="currentThumbUrl"
        :alt="`Vorschau für ${fileName}`"
        class="h-full w-full"
        :class="isPortrait ? 'object-contain bg-neutral' : 'object-cover'"
        loading="lazy"
        draggable="false"
      />
      <div
        v-else
        class="flex h-full w-full flex-col items-center justify-center gap-1 px-4 text-center text-xs text-base-content/70"
      >
        <span class="font-medium">
          {{
            clip.probeError
              ? 'Vorschau nicht verfügbar'
              : clip.thumbnails.length > 0
                ? 'Vorschau nur in Desktop-App'
                : 'Keine Vorschau geladen'
          }}
        </span>
      </div>

      <!-- Status-Badge (Favorit / Aussortiert) -->
      <div class="pointer-events-none absolute top-2 left-2 flex flex-wrap gap-1">
        <span v-if="clip.decision === 'favorite'" class="badge badge-warning badge-xs font-medium">
          Favorit
        </span>
        <span
          v-else-if="clip.decision === 'rejected'"
          class="badge badge-error badge-xs font-medium"
        >
          Aussortiert
        </span>
      </div>

      <!-- Score-Badge -->
      <div v-if="scoreInfo" class="absolute top-2 right-2">
        <span
          class="badge badge-xs font-medium"
          :class="scoreInfo.colorClass"
          :title="scoreInfo.tooltip"
        >
          {{ scoreInfo.label }}
        </span>
      </div>

      <!-- Dauer-Badge -->
      <div
        v-if="durationLabel"
        class="pointer-events-none absolute right-2"
        :class="thumbUrls.length > 1 ? 'bottom-3.5' : 'bottom-2'"
      >
        <span class="badge badge-neutral badge-xs font-mono">{{ durationLabel }}</span>
      </div>

      <!-- Scrub-Indikatorleiste -->
      <div
        v-if="thumbUrls.length > 1"
        class="pointer-events-none absolute inset-x-0 bottom-0 flex gap-1 bg-gradient-to-t from-base-300/80 to-transparent px-2 pt-3 pb-1.5"
        aria-hidden="true"
      >
        <span
          v-for="(_, idx) in thumbUrls"
          :key="idx"
          class="h-1 flex-1 rounded-full transition-colors"
          :class="idx === activeThumbIndex ? 'bg-primary' : 'bg-base-content/35'"
        ></span>
      </div>
    </figure>

    <!-- Karteninhalt -->
    <div class="card-body gap-2.5 p-4">
      <!-- Dateiname & Metadatenzeile -->
      <div class="min-w-0 space-y-0.5">
        <h3 class="truncate text-sm font-semibold" :title="clip.sourcePath">
          {{ fileName }}
        </h3>
        <p v-if="metadataLine" class="truncate text-xs text-base-content/70" :title="metadataLine">
          {{ metadataLine }}
        </p>
        <p v-else class="text-xs text-base-content/70">Keine Aufnahmedaten vorhanden</p>
      </div>

      <!-- Technische Badges -->
      <div class="flex flex-wrap items-center gap-1.5">
        <span v-if="resolutionFpsLabel" class="badge badge-soft badge-xs">
          {{ resolutionFpsLabel }}
        </span>
        <span
          v-if="isHdr"
          class="badge badge-soft badge-accent badge-xs"
          title="High Dynamic Range – erweiterter Kontrast- und Farbumfang"
        >
          HDR
        </span>
        <span
          v-if="isPortrait"
          class="badge badge-soft badge-warning badge-xs"
          title="Hochformat-Clip (9:16) – wird im 16:9-Schnitt gemäß der Hochformat-Regel eingepasst"
        >
          Hochformat 9:16
        </span>
        <span
          v-if="hasSpeech"
          class="badge badge-soft badge-info badge-xs"
          title="Erkannter Originalton bzw. Sprache – wird beim Schnitt bevorzugt erhalten"
        >
          O-Ton / Sprache
        </span>
        <span
          v-if="hasEndClick"
          class="badge badge-soft badge-warning badge-xs"
          title="Auffälliges Klick- oder Bediengeräusch am Clipende erkannt (wird ggf. gekürzt)"
        >
          End-Klick
        </span>
      </div>

      <!-- Ablehnungsgründe & Probe-Fehler -->
      <div
        v-if="rejectionBadges.length > 0 || clip.probeError"
        class="flex flex-wrap items-center gap-1.5"
      >
        <span
          v-for="(badge, idx) in rejectionBadges"
          :key="`${badge.reason}-${idx}`"
          class="badge badge-soft badge-error badge-xs"
          :title="badge.tooltip"
        >
          {{ badge.label }}
        </span>
        <span
          v-if="clip.probeError"
          class="badge badge-outline badge-error badge-xs max-w-full truncate"
          :title="clip.probeError"
        >
          {{ clip.probeError }}
        </span>
      </div>

      <!-- Aktionen -->
      <div class="card-actions mt-auto justify-end gap-1.5 pt-1">
        <button
          type="button"
          class="btn btn-xs"
          :class="clip.decision === 'favorite' ? 'btn-warning' : 'btn-soft'"
          :disabled="disabled || clip.decision === 'favorite'"
          @click="decide('favorite')"
        >
          Favorit
        </button>
        <button
          type="button"
          class="btn btn-xs"
          :class="clip.decision === 'keep' ? 'btn-success' : 'btn-soft'"
          :disabled="disabled || clip.decision === 'keep'"
          @click="decide('keep')"
        >
          {{ clip.decision === 'rejected' ? 'Wieder aufnehmen' : 'Behalten' }}
        </button>
        <button
          type="button"
          class="btn btn-xs"
          :class="clip.decision === 'rejected' ? 'btn-error' : 'btn-soft'"
          :disabled="disabled || clip.decision === 'rejected'"
          @click="decide('rejected')"
        >
          Aussortieren
        </button>
      </div>
    </div>
  </article>
</template>
