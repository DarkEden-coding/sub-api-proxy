<script lang="ts">
  import type { ForecastPoint } from "../api/types.ts";
  import { dayTicks, linePath, nearest } from "../model/forecast.ts";
  import { weekdayTime } from "../model/format.ts";

  export interface Line {
    label: string;
    color: string;
    /** Readings, drawn solid. */
    history: ForecastPoint[];
    /** Projection, drawn dashed. */
    forecast: ForecastPoint[];
  }

  let { lines, start, end, now, yMax, height = 140, format, label }: {
    lines: Line[];
    start: number;
    end: number;
    now: number;
    yMax: number;
    height?: number;
    format: (v: number) => string;
    label: string;
  } = $props();

  const PAD_TOP = 14, PAD_BOTTOM = 18;
  let width = $state(400);
  let hover = $state<number | null>(null);

  const scale = $derived({
    x: (t: number) => ((t - start) / (end - start)) * width,
    y: (v: number) => PAD_TOP + (1 - Math.min(v, yMax) / yMax) * (height - PAD_TOP - PAD_BOTTOM),
  });
  const grid = $derived([0, 0.5, 1].map((f) => ({ y: scale.y(f * yMax), label: format(f * yMax) })));
  const ticks = $derived(dayTicks(start, end));
  const rows = $derived(
    hover === null
      ? []
      : lines.flatMap((l) => {
          const p = nearest([...l.history, ...l.forecast], hover!, 45 * 60_000);
          return p ? [{ line: l, value: p.value, projected: Date.parse(p.t) > now }] : [];
        }),
  );

  function move(e: PointerEvent) {
    const box = (e.currentTarget as Element).getBoundingClientRect();
    hover = start + ((e.clientX - box.left) / box.width) * (end - start);
  }
</script>

<div class="plot" bind:clientWidth={width}>
  <svg {width} {height} viewBox="0 0 {width} {height}" role="img" aria-label={label} onpointermove={move} onpointerleave={() => (hover = null)}>
    {#each grid as g}
      <line x1="0" x2={width} y1={g.y} y2={g.y} stroke="#2a2520" />
      <text x="0" y={g.y - 3} class="tick">{g.label}</text>
    {/each}
    {#each ticks as t}
      <text x={scale.x(t) + 3} y={height - 4} class="tick">{new Date(t).toLocaleDateString("en-GB", { weekday: "short" })}</text>
      <line x1={scale.x(t)} x2={scale.x(t)} y1={height - PAD_BOTTOM} y2={height - PAD_BOTTOM + 4} stroke="#37312a" />
    {/each}
    <line x1={scale.x(now)} x2={scale.x(now)} y1={PAD_TOP} y2={height - PAD_BOTTOM} stroke="#6c645a" stroke-dasharray="2 3" />
    {#each lines as l}
      <path d={linePath(l.history, scale)} stroke={l.color} stroke-width="1.5" fill="none" stroke-linejoin="round" />
      <path d={linePath(l.forecast, scale)} stroke={l.color} stroke-width="1.5" fill="none" stroke-dasharray="5 4" stroke-linejoin="round" />
    {/each}
    {#if hover !== null && rows.length}
      <line x1={scale.x(hover)} x2={scale.x(hover)} y1={PAD_TOP} y2={height - PAD_BOTTOM} stroke="#37312a" />
    {/if}
  </svg>
  {#if hover !== null && rows.length}
    {@const x = scale.x(hover)}
    <div class="tip" class:left={x > width / 2} style:left="{x}px">
      <div class="when">{weekdayTime(new Date(hover).toISOString())}{rows[0].projected ? " · projected" : ""}</div>
      {#each rows as r}<div><span class="k" style:color={r.line.color}>{r.line.label}</span> {format(r.value)}</div>{/each}
    </div>
  {/if}
</div>

<style>
  .plot { position: relative; }
  svg { display: block; touch-action: none; }
  .tick { fill: var(--faint); font-size: 10px; font-variant-numeric: tabular-nums; pointer-events: none; }
  .tip { position: absolute; top: 4px; transform: translateX(10px); pointer-events: none; background: var(--panel-2); border: 1px solid var(--rule); border-radius: 5px; padding: 6px 9px; font-size: 11.5px; color: var(--ink-2); white-space: nowrap; font-variant-numeric: tabular-nums; z-index: 1; }
  .tip.left { transform: translateX(calc(-100% - 10px)); }
  .when { font-family: var(--serif); font-style: italic; color: var(--muted); margin-bottom: 2px; }
  .k { margin-right: 4px; }
</style>
