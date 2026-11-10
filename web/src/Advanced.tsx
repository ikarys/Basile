import { useCallback, useEffect, useState } from "react";
import { getSettings, putSetting, type Me, type Setting } from "./api";
import { useI18n } from "./i18n";

const INPUT = "h-9 w-32 rounded-md border border-rule bg-harbor px-3 text-sm text-fog focus:border-signal";
const ALERT = "rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog";
const BUTTON = "rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck disabled:opacity-50";
const PRIMARY = "rounded-md bg-signal px-4 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50";

function SettingRow({
  setting,
  busy,
  onSave,
}: {
  setting: Setting;
  busy: boolean;
  onSave: (value: number | null) => Promise<boolean>;
}) {
  const { t } = useI18n();
  const a = t.advanced;
  const text = Object.hasOwn(a.settings, setting.key)
    ? a.settings[setting.key as keyof typeof a.settings]
    : { label: setting.key, help: "" };
  const [draft, setDraft] = useState(String(setting.value));
  useEffect(() => setDraft(String(setting.value)), [setting.value]);

  const parsed = /^\d+$/.test(draft) ? Number(draft) : NaN;
  const valid = Number.isSafeInteger(parsed) && parsed >= setting.min && parsed <= setting.max;
  const id = `setting-${setting.key}`;

  return (
    <li className="border-t border-rule py-4 first:border-t-0">
      <label htmlFor={id} className="block text-sm text-fog">
        {text.label}
      </label>
      <p className="mt-0.5 text-[13px] text-drift">{text.help}</p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <input
          id={id}
          type="number"
          min={setting.min}
          max={setting.max}
          step={1}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          aria-invalid={!valid}
          className={INPUT}
        />
        <button
          type="button"
          disabled={busy || !valid || parsed === setting.value}
          onClick={() => void onSave(parsed)}
          className={PRIMARY}
        >
          {a.save}
        </button>
        <button
          type="button"
          disabled={busy || setting.value === setting.default}
          onClick={() => void onSave(null)}
          className={BUTTON}
        >
          {a.reset}
        </button>
        <span className="text-[13px] text-drift">
          {a.range(setting.default, setting.min, setting.max)}
        </span>
      </div>
      {!valid && <p className="mt-1 text-[13px] text-down">{a.invalid(setting.min, setting.max)}</p>}
    </li>
  );
}

export default function Advanced({ me }: { me: Me }) {
  const { t, errorMessage } = useI18n();
  const a = t.advanced;
  const [settings, setSettings] = useState<Setting[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(
    (signal?: AbortSignal) =>
      getSettings(signal).then(
        (next) => {
          setSettings(next);
          setError(null);
        },
        (failure) => {
          if (!signal?.aborted) setError(`${a.loadError} ${errorMessage(failure)}`);
        },
      ),
    // errorMessage and the strings change with the locale only; refetching then would be noise.
    [],
  );

  useEffect(() => {
    const controller = new AbortController();
    void load(controller.signal);
    return () => controller.abort();
  }, [load]);

  const save = async (key: string, value: number | null): Promise<boolean> => {
    setBusy(true);
    try {
      await putSetting(me.csrf_token, key, value);
      await load();
      return true;
    } catch (failure) {
      setError(errorMessage(failure));
      return false;
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <h1 className="font-display text-2xl tracking-tight">{a.title}</h1>
      <p className="mt-1 text-sm text-drift">{a.description}</p>

      {error && (
        <p role="alert" className={`mt-4 ${ALERT}`}>
          {error}
        </p>
      )}

      {settings && (
        <ul className="mt-6 rounded-xl border border-rule bg-deck/40 px-5">
          {settings.map((setting) => (
            <SettingRow
              key={setting.key}
              setting={setting}
              busy={busy}
              onSave={(value) => save(setting.key, value)}
            />
          ))}
        </ul>
      )}
    </div>
  );
}
