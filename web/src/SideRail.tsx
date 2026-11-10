import { useRef, type ReactNode } from "react";
import { useI18n } from "./i18n";

export type RailTab = {
  id: string;
  label: string;
  icon: ReactNode;
  content: ReactNode;
  badge?: number;
};

export function SideRail({
  tabs,
  open,
  onOpenChange,
  children,
}: {
  tabs: RailTab[];
  open: string | null;
  onOpenChange: (id: string | null) => void;
  children: ReactNode;
}) {
  const { t } = useI18n();
  const buttons = useRef<Record<string, HTMLButtonElement | null>>({});
  const active = tabs.find((tab) => tab.id === open);

  const moveFocus = (index: number, delta: number) => {
    const next = tabs[(index + delta + tabs.length) % tabs.length];
    buttons.current[next.id]?.focus();
  };

  const close = (id: string) => {
    onOpenChange(null);
    buttons.current[id]?.focus();
  };

  return (
    <div className="relative flex min-h-0 min-w-0 flex-1">
      <div className="min-w-0 flex-1">{children}</div>
      {active && (
        <div
          role="tabpanel"
          id={`rail-panel-${active.id}`}
          aria-labelledby={`rail-tab-${active.id}`}
          onKeyDown={(e) => {
            if (e.key === "Escape") close(active.id);
          }}
          className="absolute inset-y-0 right-22 z-10 flex w-96 max-w-[calc(100%-5.5rem)] flex-col border-l border-rule bg-deck lg:static lg:max-w-none"
        >
          <div className="flex items-center gap-2 border-b border-rule px-4 py-3">
            <span aria-hidden className="text-drift">
              {active.icon}
            </span>
            <h2 className="flex-1 font-display text-sm font-semibold">
              {active.label}
            </h2>
            <button
              type="button"
              aria-label={t.rail.close}
              onClick={() => close(active.id)}
              className="rounded px-2 text-drift hover:bg-deck-2 hover:text-fog"
            >
              ×
            </button>
          </div>
          <div className="min-h-0 flex-1 overflow-y-auto p-4">
            {active.content}
          </div>
        </div>
      )}
      <div
        role="tablist"
        aria-orientation="vertical"
        className="flex w-22 shrink-0 flex-col border-l border-rule bg-deck"
      >
        {tabs.map((tab, i) => {
          const isActive = tab.id === open;
          return (
            <button
              key={tab.id}
              ref={(el) => {
                buttons.current[tab.id] = el;
              }}
              type="button"
              role="tab"
              id={`rail-tab-${tab.id}`}
              aria-selected={isActive}
              aria-controls={`rail-panel-${tab.id}`}
              onClick={() => onOpenChange(isActive ? null : tab.id)}
              onKeyDown={(e) => {
                if (e.key === "ArrowDown") {
                  e.preventDefault();
                  moveFocus(i, 1);
                } else if (e.key === "ArrowUp") {
                  e.preventDefault();
                  moveFocus(i, -1);
                }
              }}
              className={`relative flex flex-col items-center gap-1 border-l-2 px-1 py-3 text-xs ${
                isActive
                  ? "border-signal bg-signal/10 text-signal"
                  : "border-transparent text-drift hover:bg-deck-2"
              }`}
            >
              <span aria-hidden>{tab.icon}</span>
              <span className="w-full break-words text-center leading-tight">{tab.label}</span>
              {tab.badge !== undefined && tab.badge > 0 && (
                <span className="absolute right-1 top-1 rounded-full bg-signal px-1 text-[10px] font-semibold text-harbor">
                  {tab.badge}
                </span>
              )}
            </button>
          );
        })}
      </div>
    </div>
  );
}

export function RailSection({
  title,
  count,
  defaultOpen,
  children,
}: {
  title: string;
  count?: number;
  defaultOpen?: boolean;
  children: ReactNode;
}) {
  return (
    <details open={defaultOpen} className="group border-b border-rule py-2">
      <summary className="flex cursor-pointer list-none items-center gap-2 text-sm font-medium text-fog">
        <span
          aria-hidden
          className="text-drift transition-transform group-open:rotate-90"
        >
          ›
        </span>
        <span className="flex-1">{title}</span>
        {count !== undefined && (
          <span className="text-xs text-drift">{count}</span>
        )}
      </summary>
      <div className="pt-2">{children}</div>
    </details>
  );
}
