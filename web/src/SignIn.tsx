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

export default function SignIn({ noAccess, signedOut }: SignInProps) {
  const heading = signedOut
    ? "You are signed out"
    : noAccess
      ? "Your account has no access yet"
      : "Your team's ops tools, in one place";

  const paragraph = signedOut
    ? "Sign in again when you need the portal."
    : noAccess
      ? "You are signed in, but your account is not in a group that grants access. Ask your platform administrator to add you, then sign in again."
      : "Incident analysis, alert hygiene and ticket triage for on-call engineers. Sign in with your company account to continue.";

  const buttonText = signedOut || noAccess ? "Sign in again" : "Sign in";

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

        <a href="/auth/login" className={`mt-6 inline-flex ${buttonClasses}`}>
          {buttonText}
        </a>
      </div>
    </div>
  );
}
