import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { fetchMe, logout, isAdmin, HttpError, type Me } from "./api";
import { LocaleProvider, useI18n } from "./i18n";
import SignIn from "./SignIn";
import Home from "./Home";
import Audit from "./Audit";
import Connections from "./Connections";

type Status =
  "loading" | "unauthenticated" | "signedOut" | "noAccess" | "error" | "ready";

function BrandMark({ size = 28 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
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

function GridIcon() {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <rect x="2" y="2" width="5" height="5" rx="1" stroke="currentColor" />
      <rect x="9" y="2" width="5" height="5" rx="1" stroke="currentColor" />
      <rect x="2" y="9" width="5" height="5" rx="1" stroke="currentColor" />
      <rect x="9" y="9" width="5" height="5" rx="1" stroke="currentColor" />
    </svg>
  );
}

function PlugIcon() {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M6 2v3M10 2v3M4.5 5h7v2.5a3.5 3.5 0 0 1-7 0V5ZM8 11v3"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ListIcon() {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M3 4h10M3 8h10M3 12h10"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
    </svg>
  );
}

function UserButton({
  me,
  roleLabel,
  menuOpen,
  onToggle,
  onSignOut,
  buttonRef,
  menuRef,
}: {
  me: Me;
  roleLabel: string;
  menuOpen: boolean;
  onToggle: () => void;
  onSignOut: () => void;
  buttonRef: RefObject<HTMLButtonElement | null>;
  menuRef: RefObject<HTMLDivElement | null>;
}) {
  const { t, locale, setLocale } = useI18n();
  const parts = me.name.trim().split(/\s+/).filter(Boolean);
  // Use code points so CJK and non-BMP names are not split by UTF-16 units.
  const initials =
    (parts.length >= 2
      ? [
          Array.from(parts[0] ?? "")[0] ?? "",
          Array.from(parts[1] ?? "")[0] ?? "",
        ].join("")
      : parts.length === 1
        ? Array.from(parts[0] ?? "").slice(0, 2).join("")
        : ""
    ).toLocaleUpperCase() || "?";

  return (
    <div className="relative">
      <button
        ref={buttonRef}
        onClick={onToggle}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        className="flex w-full items-center gap-3 rounded-md px-2 py-2 text-left hover:bg-deck-2"
      >
        <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-deck-2 text-xs font-medium text-signal">
          {initials}
        </span>
        <span className="hidden min-w-0 flex-1 md:block">
          <span className="block truncate text-sm text-fog">{me.name}</span>
          <span className="block truncate text-[13px] text-drift">
            {roleLabel}
          </span>
        </span>
      </button>

      {menuOpen && (
        <div
          ref={menuRef}
          role="menu"
          className="absolute right-0 top-full mt-2 w-56 rounded-md border border-rule bg-deck p-2 md:left-0 md:right-0 md:top-auto md:bottom-full md:mb-2 md:w-auto"
        >
          {me.email && (
            <p className="truncate px-2 pb-2 text-[13px] text-drift">
              {me.email}
            </p>
          )}
          <div
            className="px-2 pb-2"
            role="group"
            aria-label={t.common.languageLabel}
          >
            <span className="block text-[13px] text-drift">
              {t.common.languageLabel}
            </span>
            <div className="mt-1 flex gap-1">
              <button
                type="button"
                lang="en"
                aria-pressed={locale === "en"}
                onClick={() => {
                  void setLocale("en");
                }}
                className="flex-1 rounded-md px-2 py-1 text-left text-[13px] text-fog hover:bg-deck-2 aria-pressed:bg-deck-2 aria-pressed:text-signal"
              >
                English
              </button>
              <button
                type="button"
                lang="fr"
                aria-pressed={locale === "fr"}
                onClick={() => {
                  void setLocale("fr");
                }}
                className="flex-1 rounded-md px-2 py-1 text-left text-[13px] text-fog hover:bg-deck-2 aria-pressed:bg-deck-2 aria-pressed:text-signal"
              >
                Français
              </button>
            </div>
          </div>
          <button
            role="menuitem"
            onClick={onSignOut}
            className="w-full rounded-md px-2 py-1.5 text-left text-sm text-fog hover:bg-deck-2"
          >
            {t.nav.signOut}
          </button>
        </div>
      )}
    </div>
  );
}

function Shell({
  status,
  me,
  path,
  menuOpen,
  onToggleMenu,
  onSignOut,
  onNavigate,
  userButtonRef,
  menuRef,
}: {
  status: Status;
  me: Me | null;
  path: string;
  menuOpen: boolean;
  onToggleMenu: () => void;
  onSignOut: () => void;
  onNavigate: (to: string) => void;
  userButtonRef: RefObject<HTMLButtonElement | null>;
  menuRef: RefObject<HTMLDivElement | null>;
}) {
  const { t } = useI18n();

  if (status === "loading") {
    return (
      <div className="flex min-h-screen items-center justify-center bg-harbor text-fog">
        <p className="text-sm text-drift">{t.nav.loading}</p>
      </div>
    );
  }

  if (status === "unauthenticated") {
    return <SignIn />;
  }

  if (status === "signedOut") {
    return <SignIn signedOut />;
  }

  if (status === "noAccess") {
    return <SignIn noAccess name={me?.name} />;
  }

  if (status === "error") {
    return (
      <div className="flex min-h-screen items-center justify-center bg-harbor px-6 text-fog">
        <div className="text-center">
          <p className="text-sm">{t.nav.serverDidNotAnswer}</p>
          <button
            onClick={() => window.location.reload()}
            className="mt-4 rounded-md bg-signal px-4 py-2 font-medium text-harbor hover:brightness-110"
          >
            {t.nav.reload}
          </button>
        </div>
      </div>
    );
  }

  if (!me) {
    return null;
  }

  const admin = isAdmin(me);
  const roleLabel = admin
    ? t.nav.administrator
    : me.memberships.some((m) => m.role !== "viewer")
      ? t.nav.operator
      : t.nav.viewer;

  const navItems = [
    { label: t.nav.tools, href: "/", icon: <GridIcon /> },
    ...(admin
      ? [
          { label: t.nav.auditLog, href: "/audit", icon: <ListIcon /> },
          { label: t.nav.connections, href: "/connections", icon: <PlugIcon /> },
        ]
      : []),
  ];

  const renderNav = (mobile: boolean) =>
    navItems.map((item) => {
      const active = path === item.href;

      const baseClasses = mobile
        ? "flex items-center gap-2 rounded-md px-2 py-1.5 text-[13px] transition-colors before:absolute before:left-0 before:top-0 before:bottom-0 before:w-0.5 before:bg-signal before:opacity-0 before:content-['']"
        : "relative flex items-center gap-3 rounded-md px-3 py-2 text-sm transition-colors before:absolute before:left-0 before:top-0 before:bottom-0 before:w-0.5 before:bg-signal before:opacity-0 before:content-['']";

      const activeClasses = "bg-deck-2 text-fog before:opacity-100";
      const inactiveClasses = "text-drift hover:text-fog";

      return (
        <a
          key={item.href}
          href={item.href}
          aria-current={active ? "page" : undefined}
          onClick={(event) => {
            event.preventDefault();
            onNavigate(item.href);
          }}
          className={`${baseClasses} ${active ? activeClasses : inactiveClasses}`}
        >
          {item.icon}
          <span>{item.label}</span>
        </a>
      );
    });

  const route =
    path === "/audit" ? (
      admin ? (
        <Audit me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.auditAdminOnly}
        </div>
      )
    ) : path === "/connections" ? (
      admin ? (
        <Connections me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.connectionsAdminOnly}
        </div>
      )
    ) : (
      <Home me={me} />
    );

  return (
    <div className="min-h-screen bg-harbor text-fog">
      <header className="sticky top-0 z-20 border-b border-rule bg-deck/40 md:hidden">
        <div className="flex items-center justify-between gap-3 px-4 py-3">
          <button
            onClick={() => onNavigate("/")}
            className="flex items-center gap-2"
            aria-label={`alert-sleuth ${t.nav.homeAriaLabel}`}
          >
            <BrandMark size={24} />
            <span className="hidden whitespace-nowrap font-display text-[15px] tracking-tight sm:inline">
              alert-sleuth
            </span>
          </button>

          <nav className="flex items-center gap-1 whitespace-nowrap">
            {renderNav(true)}
          </nav>

          <UserButton
            me={me}
            roleLabel={roleLabel}
            menuOpen={menuOpen}
            onToggle={onToggleMenu}
            onSignOut={onSignOut}
            buttonRef={userButtonRef}
            menuRef={menuRef}
          />
        </div>
      </header>

      <aside className="fixed inset-y-0 left-0 hidden w-56 flex-col border-r border-rule bg-deck/40 md:flex">
        <div className="flex items-center gap-2 px-4 py-5">
          <BrandMark />
          <span className="font-display text-[15px] tracking-tight">
            alert-sleuth
          </span>
        </div>

        <nav className="flex-1 space-y-1 px-2 py-2">{renderNav(false)}</nav>

        <div className="px-2 pb-4">
          <UserButton
            me={me}
            roleLabel={roleLabel}
            menuOpen={menuOpen}
            onToggle={onToggleMenu}
            onSignOut={onSignOut}
            buttonRef={userButtonRef}
            menuRef={menuRef}
          />
        </div>
      </aside>

      <main className="md:pl-56">
        <div className="mx-auto max-w-[1120px] px-8 py-8">{route}</div>
      </main>
    </div>
  );
}

export default function App() {
  const [status, setStatus] = useState<Status>("loading");
  const [me, setMe] = useState<Me | null>(null);
  const [path, setPath] = useState(() => window.location.pathname);
  const [menuOpen, setMenuOpen] = useState(false);
  const userButtonRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const loadMe = useCallback(async () => {
    setStatus("loading");

    try {
      const data = await fetchMe();
      setMe(data);
      setStatus("ready");
    } catch (error) {
      if (error instanceof HttpError) {
        if (error.status === 401) {
          setStatus("unauthenticated");
          return;
        }

        if (error.status === 403) {
          setStatus("noAccess");
          return;
        }
      }

      setStatus("error");
    }
  }, []);

  useEffect(() => {
    loadMe();
  }, [loadMe]);

  const navigate = useCallback((to: string) => {
    window.history.pushState(null, "", to);
    setPath(to);
  }, []);

  useEffect(() => {
    const onPopState = () => {
      setPath(window.location.pathname);
    };

    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  const handleSignOut = useCallback(async () => {
    if (!me) return;

    setMenuOpen(false);

    try {
      await logout(me.csrf_token);
    } catch {
      // The UI can still move to the signed-out state.
    }

    setMe(null);
    setStatus("signedOut");
  }, [me]);

  useEffect(() => {
    if (!menuOpen) return;

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setMenuOpen(false);
        userButtonRef.current?.focus();
      }
    };

    const onMouseDown = (event: MouseEvent) => {
      const target = event.target as Node;

      if (
        menuRef.current &&
        !menuRef.current.contains(target) &&
        userButtonRef.current &&
        !userButtonRef.current.contains(target)
      ) {
        setMenuOpen(false);
        userButtonRef.current.focus();
      }
    };

    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("mousedown", onMouseDown);

    return () => {
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("mousedown", onMouseDown);
    };
  }, [menuOpen]);

  return (
    <LocaleProvider preference={me?.locale ?? null} csrf={me?.csrf_token ?? null}>
      <Shell
        status={status}
        me={me}
        path={path}
        menuOpen={menuOpen}
        onToggleMenu={() => setMenuOpen((open) => !open)}
        onSignOut={handleSignOut}
        onNavigate={navigate}
        userButtonRef={userButtonRef}
        menuRef={menuRef}
      />
    </LocaleProvider>
  );
}
