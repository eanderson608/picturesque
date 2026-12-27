<script lang="ts">
  import { t } from "../i18n";

  interface Props {
    /** What is filtered, for the labels. */
    label: string;
    /** Test id suffix. */
    name: string;
    /** The range, 0–1; the full range means no filter. */
    min: number;
    max: number;
    onchange: (min: number, max: number) => void;
  }

  let { label, name, min, max, onchange }: Props = $props();

  // Percentages while a thumb is dragged; the filter changes on release.
  let low = $derived(Math.round(min * 100));
  let high = $derived(Math.round(max * 100));
</script>

<div class="range">
  <div class="head">
    <span>{label}</span>
    <span class="value" data-testid={`range-${name}`}
      >{low === 0 && high === 100
        ? t("filter.any")
        : t("filter.between", { min: low, max: high })}</span
    >
  </div>
  <div class="track">
    <div
      class="filled"
      style:left={`${low}%`}
      style:right={`${100 - high}%`}
    ></div>
    <input
      type="range"
      min="0"
      max="100"
      value={low}
      aria-label={t("filter.minScore", { score: label })}
      data-testid={`min-${name}`}
      oninput={(e) => {
        low = Math.min(e.currentTarget.valueAsNumber, high);
        e.currentTarget.valueAsNumber = low;
      }}
      onchange={() => onchange(low / 100, high / 100)}
      class:front={low > 50}
    />
    <input
      type="range"
      min="0"
      max="100"
      value={high}
      aria-label={t("filter.maxScore", { score: label })}
      data-testid={`max-${name}`}
      oninput={(e) => {
        high = Math.max(e.currentTarget.valueAsNumber, low);
        e.currentTarget.valueAsNumber = high;
      }}
      onchange={() => onchange(low / 100, high / 100)}
    />
  </div>
</div>

<style>
  .range {
    display: flex;
    flex-direction: column;
    gap: 0.2rem;
    margin-bottom: 0.4rem;
    font-size: 0.85rem;
  }

  .head {
    display: flex;
    justify-content: space-between;
  }

  .value {
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  /* Two range inputs on top of each other; only their thumbs take clicks. */
  .track {
    position: relative;
    height: 1.2rem;
  }

  .track::before,
  .filled {
    content: "";
    position: absolute;
    top: calc(50% - 2px);
    height: 4px;
    border-radius: 2px;
  }

  .track::before {
    left: 0;
    right: 0;
    background: var(--border);
  }

  .filled {
    background: var(--fg);
  }

  input {
    position: absolute;
    inset: 0;
    width: 100%;
    margin: 0;
    padding: 0;
    border: none;
    background: none;
    appearance: none;
    pointer-events: none;
  }

  /* The lower thumb goes on top at the right end, so it can be dragged back. */
  .front {
    z-index: 1;
  }

  input::-webkit-slider-thumb {
    appearance: none;
    width: 14px;
    height: 14px;
    border: 2px solid var(--fg);
    border-radius: 50%;
    background: var(--bg);
    pointer-events: auto;
    cursor: pointer;
  }

  input::-moz-range-thumb {
    width: 10px;
    height: 10px;
    border: 2px solid var(--fg);
    border-radius: 50%;
    background: var(--bg);
    pointer-events: auto;
    cursor: pointer;
  }
</style>
