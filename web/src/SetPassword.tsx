import { useLayoutEffect, useState, type FormEvent } from "react";
import { setPassword } from "./api";
import { useI18n } from "./i18n";

// Mirrors the server's password length rule (12..=256 characters); the server stays the authority.
const MIN_CHARS = 12;
const MAX_CHARS = 256;

const FIELD =
  "h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm focus:border-signal";

export default function SetPassword() {
  const { t, errorMessage } = useI18n();
  // null until read. The token lives in the URL fragment so it never reaches a server log; it is
  // taken out of the URL at once, and a later link opened in this tab replaces it.
  const [token, setToken] = useState<string | null>(null);
  const [password, setPasswordValue] = useState("");
  const [confirm, setConfirm] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useLayoutEffect(() => {
    const take = () => {
      const fragment = window.location.hash.slice(1);
      if (fragment === "") return;
      window.history.replaceState(null, "", window.location.pathname);
      // The link is `#token=<value>`; a fragment without that key yields an empty token, which the
      // server rejects as invalid.
      setToken(new URLSearchParams(fragment).get("token") ?? "");
      setDone(false);
      setError(null);
    };
    take();
    // A StrictMode remount finds the fragment already cleared and keeps the stored token.
    setToken((current) => current ?? "");
    window.addEventListener("hashchange", take);
    return () => window.removeEventListener("hashchange", take);
  }, []);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const length = Array.from(password).length;
    if (length < MIN_CHARS) return setError(t.setPassword.tooShort);
    if (length > MAX_CHARS) return setError(t.setPassword.tooLong);
    if (password !== confirm) return setError(t.setPassword.mismatch);

    setBusy(true);
    setError(null);
    try {
      await setPassword(token ?? "", password);
      setToken("");
      setDone(true);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex min-h-screen items-center justify-center bg-harbor px-6 text-fog">
      <div className="w-full max-w-[440px]">
        <h1 className="font-display text-3xl tracking-tight">{t.setPassword.title}</h1>

        {done ? (
          <>
            <p className="mt-3 text-sm text-up">{t.setPassword.done}</p>
            <a
              href="/"
              className="mt-6 inline-flex rounded-md bg-signal px-4 py-2 font-medium text-harbor hover:brightness-110"
            >
              {t.setPassword.goToSignIn}
            </a>
          </>
        ) : token === null ? null : token === "" ? (
          <p className="mt-3 text-sm text-drift">{t.setPassword.missingLink}</p>
        ) : (
          <form onSubmit={submit} className="mt-3 space-y-3">
            <p className="text-sm text-drift">{t.setPassword.body}</p>
            <div>
              <label htmlFor="new-password" className="mb-1 block text-[13px] text-drift">
                {t.setPassword.newPassword}
              </label>
              <input
                id="new-password"
                type="password"
                autoComplete="new-password"
                value={password}
                onChange={(e) => setPasswordValue(e.target.value)}
                className={FIELD}
              />
            </div>
            <div>
              <label htmlFor="confirm-password" className="mb-1 block text-[13px] text-drift">
                {t.setPassword.confirmPassword}
              </label>
              <input
                id="confirm-password"
                type="password"
                autoComplete="new-password"
                value={confirm}
                onChange={(e) => setConfirm(e.target.value)}
                className={FIELD}
              />
            </div>
            {error && (
              <p role="alert" className="rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
                {error}
              </p>
            )}
            <button
              type="submit"
              disabled={busy}
              className="rounded-md bg-signal px-4 py-2 font-medium text-harbor hover:brightness-110 disabled:opacity-50"
            >
              {busy ? t.setPassword.saving : t.setPassword.submit}
            </button>
          </form>
        )}
      </div>
    </div>
  );
}
