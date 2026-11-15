import { useEffect, useState } from "react";
import { useI18n } from "./i18n";

/** Whether the backend answers `/healthz`; checked every 15 s while the tab is visible. */
export function useBackendOnline(): boolean {
  const [online, setOnline] = useState(true);

  useEffect(() => {
    let latest: AbortController | undefined;

    const check = () => {
      if (document.visibilityState !== "visible") return;
      latest?.abort();
      const controller = new AbortController();
      latest = controller;
      const timer = window.setTimeout(() => controller.abort(), 5000);
      // A dev proxy answers 502/504 when the backend is down, so any non-2xx counts as offline.
      fetch("/healthz", { cache: "no-store", signal: controller.signal })
        .then((response) => response.ok, () => false)
        .then((ok) => {
          if (latest === controller) setOnline(ok);
        })
        .finally(() => window.clearTimeout(timer));
    };

    check();
    const interval = window.setInterval(check, 15000);
    window.addEventListener("online", check);
    window.addEventListener("offline", check);
    document.addEventListener("visibilitychange", check);

    return () => {
      window.clearInterval(interval);
      window.removeEventListener("online", check);
      window.removeEventListener("offline", check);
      document.removeEventListener("visibilitychange", check);
      latest?.abort();
      latest = undefined;
    };
  }, []);

  return online;
}

/** Full-window notice while the backend is down. Keep it mounted: hidden, it still loads its image before the server that serves it goes away. */
export function OfflineNotice({ visible }: { visible: boolean }) {
  const { t } = useI18n();

  return (
    <div
      className={`fixed inset-0 z-50 items-center justify-center bg-harbor/85 backdrop-blur-sm ${
        visible ? "flex" : "hidden"
      }`}
      role="alertdialog"
      aria-live="assertive"
      aria-labelledby="offline-title"
    >
      <div className="flex max-w-md flex-col items-center gap-4 rounded-xl border border-rule bg-deck p-8 text-center">
        <img src="/basile.png" alt="" className="h-32 w-32 rounded-full opacity-80 grayscale" />
        <h2 id="offline-title" className="text-lg font-semibold text-fog">
          {t.offline.title}
        </h2>
        <p className="text-sm text-drift">{t.offline.body}</p>
        <p className="text-xs text-drift">{t.offline.retrying}</p>
        <button
          type="button"
          onClick={() => window.location.reload()}
          className="rounded-md bg-signal px-4 py-2 font-medium text-harbor hover:brightness-110"
        >
          {t.nav.reload}
        </button>
      </div>
    </div>
  );
}

/** Renders a 404 panel with a button to navigate home. */
export function NotFound({ onNavigate }: { onNavigate: (to: string) => void }) {
  const { t } = useI18n();

  return (
    <div className="rounded-xl border border-rule bg-deck/40 p-8 text-center">
      <div className="font-mono text-5xl font-bold text-signal">404</div>
      <h1 className="mt-4 text-lg font-semibold text-fog">{t.notFound.title}</h1>
      <p className="mt-2 text-sm text-drift">{t.notFound.body}</p>
      <button
        type="button"
        onClick={() => onNavigate("/")}
        className="mt-6 rounded-md bg-signal px-4 py-2 font-medium text-harbor hover:brightness-110"
      >
        {t.notFound.home}
      </button>
    </div>
  );
}
