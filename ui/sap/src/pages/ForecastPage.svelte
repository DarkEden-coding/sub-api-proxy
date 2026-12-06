<script lang="ts">
  import { fetchForecast } from "../api/client.ts";
  import type { ForecastPoint, UsageForecast } from "../api/types.ts";
  import ForecastChart from "../components/ForecastChart.svelte";
  import { outlook, weeklyWaste } from "../model/forecast.ts";
  import { compact, remaining, weekdayTime, when, windowName } from "../model/format.ts";
  import { planName } from "../model/plans.ts";
  import { store } from "../store.svelte.ts";

  const WEEKLY = "#c9c0b1", FIVE_HOUR = "#cf8a66";
  let data = $state<UsageForecast | null>(null);
  let message = $state("");

  // The server recomputes at most every two minutes.
  $effect(() => {
    const load = () => fetchForecast().then((d) => ((data = d), (message = "")), (e: Error) => (message = e.message));
    void load();
    const timer = setInterval(load, 120_000);
    return () => clearInterval(timer);
  });

  const accounts = $derived(store.snapshot?.accounts ?? []);
  const now = $derived(data ? Date.parse(data.now) : 0);
  const start = $derived(now - 72 * 3_600_000);
  const end = $derived(now + (data?.horizon_hours ?? 168) * 3_600_000);
  const demandMax = $derived(data ? Math.max(1, ...data.demand_history.map((p) => p.value), ...data.demand.map((p) => p.value)) : 1);
  const waste = $derived(data ? weeklyWaste(data, accounts) : []);
  const cards = $derived(
    data
      ? data.accounts
          .map((f) => ({ forecast: f, account: accounts.find((a) => a.id === f.account) }))
          .filter((c) => c.account && c.forecast.windows.length)
          .sort((a, b) => a.account!.label.localeCompare(b.account!.label))
      : [],
  );
  const pct = (v: number) => `${Math.round(v)}%`;
  // Five-hour windows restart all week; past a day their projection is noise.
  const nextDay = (points: ForecastPoint[]) => points.filter((p) => Date.parse(p.t) <= now + 24 * 3_600_000);
  // Charts show what is left, like the account rows: it drains toward 0 and refills at a reset.
  const left = (points: ForecastPoint[]) => points.map((p) => ({ t: p.t, value: remaining(p.value) }));
</script>

<div class="page">
  <div class="head">
    <h2>Forecast</h2>
    <div class="lede">the next seven days: demand across all accounts, split by each account's share of traffic</div>
  </div>

  {#if message}<p class="err">{message}</p>{/if}
  {#if !data}
    {#if !message}<p class="empty">Loading forecast…</p>{/if}
  {:else}
    {#if data.unserved_from}
      <p class="warnline"><span class="dot bad"></span>Every account is projected to be blocked {when(data.unserved_from, data.now)}.</p>
    {/if}

    <section class="card">
      <h3>Demand</h3>
      <div class="lede">all accounts, million weighted tokens per hour (output counts 5×, cache reads 0.05×)</div>
      <ForecastChart
        label="Pool demand over the last three days and the next week"
        lines={[{ label: "demand", color: WEEKLY, history: data.demand_history, forecast: data.demand }]}
        {start} {end} {now} yMax={demandMax} height={150} format={compact}
      />
    </section>

    {#if waste.length}
      <section class="card">
        <h3>Left at the weekly reset</h3>
        <div class="lede">allowance projected to go unused, largest plan-weighted loss first</div>
        <table class="table">
          <thead><tr><th>Account</th><th>Plan</th><th>Now</th><th>At reset</th><th>Unused</th><th>Resets</th></tr></thead>
          <tbody>
            {#each waste as w}
              <tr>
                <td>{w.account.label}</td>
                <td class="faint">{planName(w.account.plan)}</td>
                <td>{pct(w.window.used_percent)}</td>
                <td>{pct(w.window.used_at_reset ?? 0)}</td>
                <td class:bad={w.unused >= 20}>{pct(w.unused)}</td>
                <td class="faint">{when(w.window.reset_at, data.now)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/if}

    <div class="grid">
      {#each cards as { forecast, account }}
        {@const weekly = forecast.windows.find((w) => w.kind === "weekly")}
        {@const five = forecast.windows.find((w) => w.kind === "five_hour")}
        <section class="card">
          <div class="card-head">
            <h3>{account!.label}</h3>
            <span class="faint">{planName(account!.plan)} · share {pct(forecast.share_now * 100)} now, {pct(forecast.share_typical * 100)} typical</span>
          </div>
          <dl class="kv">
            {#each forecast.windows as w}
              <dt>{windowName(w.kind)}</dt>
              <dd>{pct(w.used_percent)} now · {outlook(w, data.now)}{w.source === "own" ? " (own pace)" : ""}</dd>
            {/each}
            {#if forecast.drain_from}
              <dt>drain</dt>
              <dd>{Date.parse(forecast.drain_from) <= now ? "taking every new thread until its weekly reset" : `takes every new thread from ${weekdayTime(forecast.drain_from)}`}</dd>
            {/if}
          </dl>
          <ForecastChart
            label="{account!.label}: percent left over the last three days and the next week"
            lines={[
              ...(weekly ? [{ label: "weekly left", color: WEEKLY, history: left(weekly.history), forecast: left(weekly.points) }] : []),
              ...(five ? [{ label: "5-hour left", color: FIVE_HOUR, history: left(five.history), forecast: left(nextDay(five.points)) }] : []),
            ]}
            {start} {end} {now} yMax={100} format={pct}
          />
          <div class="legend">
            {#if weekly}<span style:color={WEEKLY}>weekly left</span>{/if}
            {#if five}<span style:color={FIVE_HOUR}>5-hour left</span>{/if}
            <span class="faint dashed">projected</span>
          </div>
        </section>
      {/each}
    </div>
  {/if}
</div>

<style>
  .head { margin-bottom: 4px; }
  .card { background: var(--panel); border: 1px solid var(--rule-soft); border-radius: 10px; padding: 18px 20px 16px; margin-bottom: 14px; }
  .card h3 { font-size: 18px; }
  .card .lede { margin-bottom: 12px; }
  .card-head { display: flex; justify-content: space-between; align-items: baseline; gap: 16px; margin-bottom: 10px; }
  .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 14px; }
  .grid .card { margin-bottom: 0; }
  .kv { margin-bottom: 10px; grid-template-columns: 70px 1fr; }
  .bad { color: var(--bad); }
  .warnline { color: var(--ink-2); font-size: 12.5px; }
  .legend { display: flex; gap: 16px; color: var(--faint); font-size: 11.5px; margin-top: 6px; }
  .legend span::before { content: ""; display: inline-block; width: 14px; height: 0; border-top: 2px solid currentColor; margin-right: 6px; vertical-align: 3px; }
  .legend span.dashed::before { border-top-style: dashed; }
</style>
