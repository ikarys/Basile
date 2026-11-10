import { useEffect, useState, type FormEvent } from "react";
import { fetchAuthSources, localLogin, type AuthSources } from "./api";
import { useI18n } from "./i18n";

interface SignInProps {
  noAccess?: boolean;
  signedOut?: boolean;
  name?: string;
}

function BrandMark() {
  return (
    <svg
      width="28"
      height="28"
      viewBox="0 0 28 28"
      fill="none"
      aria-hidden="true"
    >
      <rect
        x="1"
        y="1"
        width="26"
        height="26"
        rx="6"
        fill="#13232b"
        stroke="#2b434e"
        strokeWidth="1.5"
      />
      <polyline
        points="4,14 9,14 12,8 16,20 19,14 24,14"
        stroke="#f4b54a"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

const FIELD =
  "h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm focus:border-signal";

function LocalForm() {
  const { t, errorMessage } = useI18n();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await localLogin(username, password);
      window.location.assign("/");
    } catch (failure) {
      setError(errorMessage(failure));
      setBusy(false);
    }
  };

  return (
    <form onSubmit={submit} className="mt-6 space-y-3">
      <div>
        <label htmlFor="login-username" className="mb-1 block text-[13px] text-drift">
          {t.signIn.username}
        </label>
        <input
          id="login-username"
          value={username}
          onChange={(e) => setUsername(e.target.value)}
          autoComplete="username"
          required
          className={FIELD}
        />
      </div>
      <div>
        <label htmlFor="login-password" className="mb-1 block text-[13px] text-drift">
          {t.signIn.password}
        </label>
        <input
          id="login-password"
          type="password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          autoComplete="current-password"
          required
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
        {busy ? t.signIn.signingIn : t.signIn.signInLocal}
      </button>
    </form>
  );
}

export default function SignIn({ noAccess, signedOut }: SignInProps) {
  const { t } = useI18n();
  // Until the server answers, show the SSO button alone: it is the layout this page always had.
  const [sources, setSources] = useState<AuthSources>({ oidc: true, local: false });

  useEffect(() => {
    const controller = new AbortController();
    fetchAuthSources(controller.signal).then(setSources, () => {});
    return () => controller.abort();
  }, []);

  const heading = signedOut
    ? t.signIn.signedOutTitle
    : noAccess
      ? t.signIn.noAccessTitle
      : t.signIn.defaultTitle;

  const paragraph = signedOut
    ? t.signIn.signedOutBody
    : noAccess
      ? t.signIn.noAccessBody
      : t.signIn.defaultBody;

  const buttonText = signedOut || noAccess ? t.signIn.signInAgain : t.signIn.signIn;

  const buttonClasses = noAccess
    ? "rounded-md border border-rule px-4 py-2 font-medium text-fog hover:bg-deck"
    : "rounded-md bg-signal px-4 py-2 font-medium text-harbor hover:brightness-110";

  return (
    <div className="relative flex min-h-screen items-center justify-center overflow-hidden bg-harbor px-6">
      <div
        className="pointer-events-none absolute inset-x-0 bottom-[14%]"
        aria-hidden="true"
      >
        <svg
          width="100%"
          height="120"
          viewBox="0 0 1440 120"
          preserveAspectRatio="none"
          fill="none"
        >
          <polyline
            points="0,60 820,60 860,14 910,106 950,60 1440,60"
            stroke="#2b434e"
            strokeWidth="1.5"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </svg>
      </div>

      <div className="relative w-full max-w-[440px]">
        <div className="flex items-center gap-2">
          <BrandMark />
          <span className="font-display text-[15px] tracking-tight text-fog">
            alert-sleuth
          </span>
        </div>

        <h1 className="mt-6 text-balance font-display text-3xl tracking-tight text-fog">
          {heading}
        </h1>

        <p className="mt-3 text-sm text-drift">{paragraph}</p>

        {sources.oidc && (
          <a href="/auth/login" className={`mt-6 inline-flex ${buttonClasses}`}>
            {sources.local && !signedOut && !noAccess ? t.signIn.signInWithSso : buttonText}
          </a>
        )}

        {sources.oidc && sources.local && (
          <p className="mt-6 text-[13px] text-drift">{t.signIn.orSeparator}</p>
        )}

        {sources.local && <LocalForm />}
      </div>
    </div>
  );
}
