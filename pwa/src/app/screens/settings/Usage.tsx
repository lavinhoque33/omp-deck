// Usage: provider quota cards (remaining bars, reset times, the tightest remaining), a refresh,
// and the 53-week activity heatmap (scrolls sideways on a phone, newest week in view).

import { type ReactNode, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { api } from '../../../remote/index.ts';
import { useNav } from '../../nav.ts';
import { useClientState } from '../../ui/hooks.ts';
import { age, dollars, tokens } from '../../ui/format.ts';
import { useClient, useFeed, useNow, useOnline } from '../../ui/hooks.ts';
import { Card, Empty, NeedsS4 } from '../../ui/kit.tsx';
import { Bar, SectionScreen, SettingIcon, ask } from './common.tsx';
import { ACTIVITY_DAYS, type HeatCell, type Heatmap, buildHeatmap, localDay, paceText, percent, remainingTone, untilText } from './logic.ts';

export function UsageSection(): ReactNode {
  return (
    <SectionScreen title="Usage">
      <NeedsS4 what="Usage">
        <UsageBody />
      </NeedsS4>
    </SectionScreen>
  );
}

function remainingFraction(limit: api.UsageLimitView): number | null {
  return limit.remaining_fraction ?? (limit.used_fraction === null ? null : 1 - limit.used_fraction);
}

function UsageBody(): ReactNode {
  const nav = useNav();
  const recovery = useClientState(s => s.welcome?.features.includes(api.FEATURE_RECOVERY));
  const client = useClient();
  const online = useOnline();
  const now = useNow();
  const feed = useFeed({ feed: 'usage' }, 'usage');
  const [days, setDays] = useState<api.DayCount[] | null>(null);
  const [loading, setLoading] = useState(false);

  const loadActivity = useCallback(async () => {
    setLoading(true);
    const reply = await ask(client, { op: 'usage_activity', days: ACTIVITY_DAYS }, 'Activity');
    setLoading(false);
    if (reply?.type === 'activity') setDays(reply.days);
  }, [client]);
  useEffect(() => {
    if (online && days === null) void loadActivity();
  }, [online, days, loadActivity]);

  const refresh = () => {
    void ask(client, { op: 'usage_refresh' }, 'Refresh');
    void loadActivity();
  };
  const usage = feed?.usage ?? null;
  const fetching = feed?.fetching === true || loading;
  const tightest = usage?.tightest_remaining ?? null;
  const provider = tightest === null ? null : usage?.reports.find(report => report.limits.some(limit => remainingFraction(limit) === tightest));
  const limiting = provider?.limits.find(limit => remainingFraction(limit) === tightest);
  const fetched = feed?.fetched_unix_ms != null ? age(feed.fetched_unix_ms, now) : null;

  return (
    <>
      {recovery && <button className="button" onClick={() => nav.push({ kind: 'settings', section: 'accounts' })}>Accounts</button>}
      <section className="usage-hero card">
        <div className="card-body">
          <div className="line spread">
            <strong className={`hero-number ${remainingTone(tightest)}`}>
              {tightest === null ? '—' : percent(tightest)} <small>left</small>
            </strong>
            <button type="button" className="refresh-usage" disabled={!online || fetching} onClick={refresh}>
              {fetching ? <span className="busy" /> : <SettingIcon name="sync" size={16} />} Refresh
            </button>
          </div>
          <p className="muted small note">Lowest remaining quota{provider && limiting && ` · ${provider.provider} ${limiting.label}`}</p>
          <small className="muted">{fetching ? 'Refreshing…' : fetched ? `Updated ${fetched}${fetched === 'now' ? '' : ' ago'}` : 'Not fetched yet'}
            {usage && ` · ${usage.reports.length} provider${usage.reports.length === 1 ? '' : 's'}`}</small>
        </div>
      </section>
      {feed?.error != null && (
        <div className="banner danger" role="alert">
          <span className="grow">{feed.error}</span>
        </div>
      )}
      {usage !== null && usage.unavailable.length > 0 && (
        <div className="banner warn" role="note">
          <span className="grow">No usage data from {usage.unavailable.join(', ')}.</span>
        </div>
      )}
      {usage === null && feed?.error == null && <Empty title={fetching ? 'Fetching usage…' : 'No usage yet'}>Refresh asks every provider again.</Empty>}
      {usage?.reports.map((report) => <ReportCard key={`${report.provider}:${report.account ?? ''}`} report={report} now={now} />)}
      <ActivityCard days={days} loading={loading} />
    </>
  );
}

function ReportCard({ report, now }: { report: api.UsageReportView; now: number }): ReactNode {
  return (
    <details className="card provider-card" open>
      <summary>
        <b>{report.provider}</b>
        {report.plan && <span className="chip accent">{report.plan}</span>}
        {report.account && <span className="muted">{report.account}</span>}
      </summary>
      {report.limits.length === 0 && <p className="muted small">No limits reported.</p>}
      <div className="quota-list">
        {report.limits.map((limit) => (
          <Quota key={limit.id} limit={limit} fetched={report.fetched_unix_ms} now={now} />
        ))}
      </div>
      {report.notes.map(note => <p key={note} className="muted small note">{note}</p>)}
    </details>
  );
}

function Quota({ limit, fetched, now }: { limit: api.UsageLimitView; fetched: number | null; now: number }): ReactNode {
  const remaining = remainingFraction(limit);
  const pace = paceText(limit, fetched, now);
  const tone = remainingTone(remaining);
  const amount =
    limit.used !== null && limit.limit !== null
      ? `${fmtAmount(limit.used)} / ${fmtAmount(limit.limit)} ${limit.unit}`
      : limit.remaining !== null
        ? limit.remaining < 0 && limit.unit === 'usd'
          ? `${fmtAmount(-limit.remaining)} usd debt`
          : `${fmtAmount(limit.remaining)} ${limit.unit} left`
        : null;
  return (
    <div className="quota">
      <div className="line spread">
        <b className="grow">{limit.label}</b>
        {limit.resets_unix_ms !== null && <small className="muted" title={new Date(limit.resets_unix_ms).toLocaleString()}>
          Resets {untilText(limit.resets_unix_ms, now)}
        </small>}
        <span className={`quota-left ${tone}`}>{remaining === null ? '—' : `${percent(remaining)} left`}</span>
      </div>
      {remaining !== null && <Bar fraction={remaining} tone={tone} />}
      {pace !== null && <p className={`quota-pace ${pace.tone}`}>{pace.text}</p>}
      <div className="quota-meta">
        {limit.window !== null && <span className="chip">{limit.window}</span>}
        {amount !== null && <span className="muted">{amount}</span>}
        {limit.status !== 'ok' && limit.status.length > 0 && <span className={`chip ${tone === 'ok' ? 'warn' : tone}`}>{limit.status}</span>}
      </div>
    </div>
  );
}

function fmtAmount(value: number): string {
  return Number.isInteger(value) ? tokens(value) : value.toFixed(2);
}

const ROW_LABELS = ['Mon', '', 'Wed', '', 'Fri', '', ''];

function ActivityCard({ days, loading }: { days: api.DayCount[] | null; loading: boolean }): ReactNode {
  const today = localDay(new Date());
  const map = useMemo(() => (days === null ? null : buildHeatmap(days, today)), [days, today]);
  const [picked, setPicked] = useState<HeatCell | null>(null);
  return (
    <Card title="Activity" aside={<span className="count">53 weeks</span>}>
      {map === null ? (
        <Empty title={loading ? 'Loading activity…' : 'No activity loaded'} />
      ) : (
        <>
          <HeatGrid map={map} picked={picked} onPick={setPicked} />
          <div className="heat-foot">
            <span className="muted small">{map.byCost ? 'By cost' : 'By requests'}</span>
            <span className="heat-legend" aria-hidden="true">
              less
              {[0, 1, 2, 3, 4].map((level) => (
                <i key={level} className={`l${level}`} />
              ))}
              more
            </span>
          </div>
          <ActivityStats map={map} />
          {picked !== null && (
            <div className="heat-pick" role="status">
              <b>{new Date(`${picked.day}T12:00:00`).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short', year: 'numeric' })}</b>
              <span className="chip">{picked.requests} requests</span>
              <span className="chip">{tokens(picked.tokens)} tok</span>
              {picked.cost > 0 && <span className="chip accent">{dollars(picked.cost)}</span>}
            </div>
          )}
        </>
      )}
    </Card>
  );
}

function ActivityStats({ map }: { map: Heatmap }): ReactNode {
  const busiest = map.busiest;
  return (
    <>
      <div className="stat-tiles">
        <div className="stat-tile">Requests<b>{map.totalRequests.toLocaleString()}</b></div>
        <div className="stat-tile">Tokens<b>{tokens(map.totalTokens)}</b></div>
        <div className="stat-tile">Cost<b>{map.byCost ? dollars(map.totalCost) : '—'}</b></div>
      </div>
      <p className="muted small note">{map.activeDays} active days · Longest streak {map.longestStreak}d</p>
      {busiest && <small className="muted">Busiest: {new Date(`${busiest.day}T12:00:00`).toLocaleDateString()} · {map.byCost ? dollars(busiest.cost) : `${busiest.requests} requests`}</small>}
    </>
  );
}

function HeatGrid({ map, picked, onPick }: { map: Heatmap; picked: HeatCell | null; onPick: (cell: HeatCell) => void }): ReactNode {
  const scroller = useRef<HTMLDivElement>(null);
  // Start at the newest week (the right end).
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element !== null) element.scrollLeft = element.scrollWidth;
  }, [map]);
  return (
    <div className="heat">
      <div className="heat-rows" aria-hidden="true">
        <span />
        {ROW_LABELS.map((label, row) => (
          <span key={row}>{label}</span>
        ))}
      </div>
      <div className="heat-scroll" ref={scroller}>
        <div className="heat-grid" style={{ gridTemplateColumns: `repeat(${map.weeks.length}, var(--cell))` }}>
          {map.months.map((month, week) => (
            <span key={`m${week}`} className="heat-month" style={{ gridColumn: week + 1, gridRow: 1 }}>
              {month ?? ''}
            </span>
          ))}
          {map.weeks.map((column, week) =>
            column.map((cell, row) =>
              cell === null ? null : (
                <button
                  key={cell.day}
                  type="button"
                  className={`heat-cell l${cell.level}`}
                  style={{ gridColumn: week + 1, gridRow: row + 2 }}
                  aria-pressed={picked?.day === cell.day}
                  aria-label={`${cell.day}: ${cell.requests} requests`}
                  onClick={() => onPick(cell)}
                />
              ),
            ),
          )}
        </div>
      </div>
    </div>
  );
}
