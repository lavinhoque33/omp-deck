// Chooses one model, role or free pattern for a task agent. Every provider the desktop has is one
// row with its count; one opens at a time, so all of them stay in reach of a list of any length.

import { type ReactNode, type Ref, useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import { useClientState } from '../../ui/hooks.ts';
import { type ModelIndex, type PickerSection, customPattern, pickerSections } from './agentModels.ts';
import { SettingIcon } from './common.tsx';

/** Rows a section shows before "Show all": a provider can list over a thousand models. */
const PAGE = 100;

export function ModelPicker({
  index,
  current,
  refreshing,
  error,
  onRefresh,
  onPick,
}: {
  index: ModelIndex;
  /** The entry being replaced, without its effort; null when one is added. */
  current: string | null;
  refreshing: boolean;
  error: string | null;
  onRefresh: () => void;
  onPick: (base: string) => void;
}): ReactNode {
  const list = useClientState((state) => state.models);
  const [query, setQuery] = useState('');
  const search = useDeferredValue(query);
  const [open, setOpen] = useState<string | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const opened = useRef<HTMLElement>(null);
  const sections = useMemo(
    () => pickerSections(list?.models ?? [], list?.favorites ?? [], index, search),
    [list, index, search],
  );
  const searching = search.trim().length > 0;
  const custom = customPattern(search, index);
  // What closed above moved the header that was tapped: bring it back to the top.
  useEffect(() => {
    if (open !== null) scroller.current?.scrollTo(0, opened.current?.offsetTop ?? 0);
  }, [open]);
  useEffect(() => {
    scroller.current?.scrollTo(0, 0);
  }, [search]);

  return (
    <div className="model-picker">
      <div className="picker-search">
        <input
          type="search"
          className="input grow"
          aria-label="Search models"
          placeholder="Search all models"
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          enterKeyHint="search"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter') event.currentTarget.blur();
          }}
        />
        <button type="button" className="icon-btn" aria-label="Refresh models" disabled={refreshing} onClick={onRefresh}>
          {refreshing ? <span className="busy" /> : <SettingIcon name="sync" />}
        </button>
      </div>
      {error !== null && (
        <p className="warn picker-note" role="alert">
          {list === null ? 'Could not load the models' : 'Could not refresh the models'}: {error}
        </p>
      )}
      {list?.truncated === true && (
        <p className="warn picker-note">The desktop has more models than it can send. For one that is missing, type it as provider/model.</p>
      )}
      <div className="model-picker-list" ref={scroller} aria-busy={refreshing}>
        {sections.map((section) => {
          const expanded = searching || open === section.key || sections.length === 1;
          return (
            <Section
              key={section.key}
              section={section}
              expanded={expanded}
              current={current}
              onToggle={searching || sections.length === 1 ? null : () => setOpen(expanded ? null : section.key)}
              header={open === section.key ? opened : null}
              onPick={onPick}
            />
          );
        })}
        {list === null && error === null && <p className="muted picker-note">Loading models…</p>}
        {searching && sections.length === 0 && list !== null && <p className="muted picker-note">No listed model matches.</p>}
        {custom !== null && (
          <button type="button" className="picker-row custom" onClick={() => onPick(custom)}>
            <span className="grow">
              Use “{custom}”<small>As typed, for a pattern or a model that is not listed</small>
            </span>
          </button>
        )}
      </div>
    </div>
  );
}

function Section({
  section,
  expanded,
  current,
  onToggle,
  header,
  onPick,
}: {
  section: PickerSection;
  expanded: boolean;
  current: string | null;
  /** Null while a search (or being the only section) keeps it open. */
  onToggle: (() => void) | null;
  header: Ref<HTMLElement> | null;
  onPick: (base: string) => void;
}): ReactNode {
  const [all, showAll] = useState(false);
  const { rows, title } = section;
  const shown = all ? rows : rows.slice(0, PAGE);
  const heading = (
    <>
      <span className="grow">{title}</span>
      {!expanded && current !== null && rows.some((row) => row.value === current) && <span className="chip accent">Current</span>}
      <span className="count">{rows.length.toLocaleString()}</span>
    </>
  );
  return (
    <section ref={header} aria-label={title}>
      {onToggle === null ? (
        <h4 className="picker-head">{heading}</h4>
      ) : (
        <h4 className="picker-head">
          <button type="button" aria-expanded={expanded} onClick={onToggle}>
            {heading}
            <SettingIcon name="next" size={15} />
          </button>
        </h4>
      )}
      {expanded &&
        shown.map((row) => (
          <button
            type="button"
            className="picker-row"
            key={row.value}
            disabled={!row.available}
            aria-pressed={row.value === current}
            onClick={() => onPick(row.value)}
          >
            <span className="grow">
              {row.title}
              {row.detail.length > 0 && <small>{row.detail}</small>}
            </span>
            {row.value === current && <SettingIcon name="check" size={17} />}
          </button>
        ))}
      {expanded && shown.length < rows.length && (
        <button type="button" className="picker-more" onClick={() => showAll(true)}>
          Show all {rows.length.toLocaleString()} in {title}
        </button>
      )}
    </section>
  );
}
