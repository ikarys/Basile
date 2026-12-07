import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { fetchMapPending, fetchMe, fetchModel, logout, isAdmin, HttpError, type CatalogueEntry, type Me } from "./api";
import { LocaleProvider, useI18n } from "./i18n";
import SignIn from "./SignIn";
import Audit from "./Audit";
import Connections from "./Connections";
import Teams from "./Teams";
import Users from "./Users";
import Advanced from "./Advanced";
import MapPage from "./Map";
import Alerts from "./Alerts";
import Catalogue from "./Catalogue";
import McpServers from "./McpServers";
import Recipes from "./Recipes";
import SetPassword from "./SetPassword";
import Conversation from "./Conversation";
import Archives from "./Archives";
import Proposals from "./Proposals";
import History from "./History";
import About from "./About";
import ModelSettings from "./ModelSettings";
import { NotFound, OfflineNotice, useBackendOnline } from "./Offline";

type Status =
  "loading" | "unauthenticated" | "signedOut" | "noAccess" | "error" | "ready";

function BrandMark({ size = 28 }: { size?: number }) {
  return <img src="/favicon.png" alt="" width={size} height={size} className="rounded-full" />;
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

function WrenchIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path
        d="M10.5 2a3.5 3.5 0 0 0-3.3 4.7L2.5 11.4a1.4 1.4 0 0 0 2 2l4.7-4.7A3.5 3.5 0 0 0 14 5.5l-2 2-2-.5-.5-2 2-2A3.5 3.5 0 0 0 10.5 2Z"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function PeopleIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <circle cx="6" cy="5.5" r="2.5" stroke="currentColor" strokeWidth="1.25" />
      <path d="M1.5 13c.4-2.4 2.2-3.5 4.5-3.5s4.1 1.1 4.5 3.5M11 3.2a2.5 2.5 0 0 1 0 4.6M12 9.8c1.4.4 2.3 1.5 2.5 3.2" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" />
    </svg>
  );
}

function ChatIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path
        d="M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2v-7Z"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ClockIcon() {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <circle cx="8" cy="8" r="5.5" stroke="currentColor" strokeWidth="1.25" />
      <path d="M8 5v3.2l2 1.3" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" />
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
  prominent,
}: {
  me: Me;
  roleLabel: string;
  menuOpen: boolean;
  onToggle: () => void;
  onSignOut: () => void;
  buttonRef: RefObject<HTMLButtonElement | null>;
  menuRef: RefObject<HTMLDivElement | null>;
  prominent?: boolean;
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
        className={
          prominent
            ? "flex w-full items-center gap-3 rounded-t-md px-3 py-2.5 text-left hover:bg-deck-2/50"
            : "flex w-full items-center gap-3 rounded-md px-2 py-2 text-left hover:bg-deck-2"
        }
      >
        <span
          className={
            prominent
              ? "flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-deck-2 text-[13px] font-medium text-signal"
              : "flex h-7 w-7 shrink-0 items-center justify-center rounded-full bg-deck-2 text-xs font-medium text-signal"
          }
        >
          {initials}
        </span>
        <span className="hidden min-w-0 flex-1 md:block">
          <span
            className={
              prominent
                ? "block truncate text-sm font-medium text-fog"
                : "block truncate text-sm text-fog"
            }
          >
            {me.name}
          </span>
          <span
            className={
              prominent
                ? "block truncate text-xs text-drift"
                : "block truncate text-[13px] text-drift"
            }
          >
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
  noModel,
  onModelSaved,
  mapPending,
  onMapChange,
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
  noModel: boolean;
  onModelSaved: () => void;
  mapPending: number;
  onMapChange: () => void;
  userButtonRef: RefObject<HTMLButtonElement | null>;
  menuRef: RefObject<HTMLDivElement | null>;
}) {
  const { t } = useI18n();
  const [catalogueChoice, setCatalogueChoice] = useState<CatalogueEntry | null>(null);

  // The link works without a session: its holder has no account password yet.
  if (path === "/set-password") {
    return <SetPassword />;
  }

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

  const teamAdmin = me.memberships.some((m) => m.role === "team_admin");
  const workspaceItems = [
    ...(me.memberships.length > 0
      ? [
          { label: t.nav.ask, href: "/ask", icon: <ChatIcon /> },
          { label: t.nav.cases, href: "/history", icon: <ClockIcon /> },
        ]
      : []),
  ];
  const adminGroups = [
    {
      label: t.nav.adminSupervision,
      items: admin
        ? [
            { label: t.nav.auditLog, href: "/admin/audit", icon: <ListIcon /> },
            { label: t.nav.connections, href: "/admin/connections", icon: <PlugIcon /> },
          ]
        : [],
    },
    {
      label: t.nav.adminTeam,
      items: admin || teamAdmin
        ? [
            { label: t.nav.proposals, href: "/admin/proposals", icon: <ListIcon /> },
            { label: t.nav.alerts, href: "/admin/integrations", icon: <PlugIcon /> },
          ]
        : [],
    },
    {
      label: t.nav.adminConfiguration,
      items: admin
        ? [
            { label: t.nav.model, href: "/admin/model", icon: <WrenchIcon /> },
            { label: t.nav.mcpServers, href: "/admin/mcp-servers", icon: <PlugIcon /> },
            { label: t.nav.catalogue, href: "/admin/catalogue", icon: <GridIcon /> },
            { label: t.nav.map, href: "/admin/map", icon: <GridIcon />, count: mapPending },
            { label: t.nav.recipes, href: "/admin/recipes", icon: <ListIcon /> },
            { label: t.nav.advanced, href: "/admin/advanced", icon: <WrenchIcon /> },
            { label: t.nav.teams, href: "/admin/teams", icon: <PeopleIcon /> },
            { label: t.nav.users, href: "/admin/users", icon: <PeopleIcon /> },
          ]
        : [],
    },
  ].filter((group) => group.items.length > 0);
  const adminHome = adminGroups[0]?.items[0]?.href;
  // "/" is an alias, not a page: a team member lands on a new investigation, a
  // platform admin without a team (the only other user who gets this far) on the admin home.
  const current = path === "/" ? (me.memberships.length > 0 ? "/ask" : (adminHome ?? path)) : path;
  const adminMode = current.startsWith("/admin/");
  const teamId = /^\/admin\/teams\/([0-9a-f-]{36})$/i.exec(current)?.[1];

  const renderNav = (mobile: boolean) => {
    if (adminMode) {
      if (mobile) {
        return (
          <>
            {workspaceItems.length > 0 &&
              navLink({ label: t.nav.backToDesk, href: "/", icon: <span>←</span> }, true)}
            {adminGroups.flatMap((group) => group.items.map((item) => navLink(item, true)))}
          </>
        );
      }

      return (
        <>
          <p className="mb-2 rounded-md bg-signal/10 px-3 py-1.5 text-xs font-semibold uppercase tracking-wide text-signal">
            {t.nav.admin}
          </p>
          {adminGroups.map((group) => (
            <div key={group.label} className="space-y-1">
              <p className="px-3 pb-1 pt-3 text-[11px] tracking-wide text-drift/70">
                {group.label}
              </p>
              {group.items.map((item) => navLink(item, false))}
            </div>
          ))}
          {workspaceItems.length > 0 && (
            <a
              href="/"
              onClick={(event) => {
                event.preventDefault();
                onNavigate("/");
              }}
              className="mt-auto px-3 py-2 text-sm text-drift hover:text-fog"
            >
              ← {t.nav.backToDesk}
            </a>
          )}
        </>
      );
    }

    if (mobile) {
      return (
        <>
          {workspaceItems.map((item) => navLink(item, true))}
          {adminHome &&
            navLink({ label: t.nav.admin, href: adminHome, icon: <WrenchIcon /> }, true)}
        </>
      );
    }

    return (
      <>
        {workspaceItems.length > 0 && (
          <div className="space-y-1 pb-3">
            <p className="px-3 pb-1 pt-2 text-xs uppercase tracking-wide text-drift">
              {t.nav.everyone}
            </p>
            {workspaceItems.map((item) => navLink(item, false))}
          </div>
        )}
        {adminHome && (
          <a
            href={adminHome}
            onClick={(event) => {
              event.preventDefault();
              onNavigate(adminHome);
            }}
            className="mx-0 mt-auto flex items-center gap-3 rounded-lg border border-rule bg-harbor/70 px-3 py-2 text-sm font-semibold text-signal hover:bg-deck-2"
          >
            <WrenchIcon />
            <span>{t.nav.admin}</span>
            <span className="ml-auto text-drift">→</span>
          </a>
        )}
      </>
    );
  };

  const navLink = (
    item: { label: string; href: string; icon: React.ReactNode; count?: number },
    mobile: boolean,
  ) => {
      const active =
        current === item.href ||
        (item.href === "/history" && current === "/archives") ||
        (item.href === "/admin/teams" && teamId !== undefined);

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
          {item.count ? <span className="ml-auto text-xs tabular-nums text-drift">{item.count}</span> : null}
        </a>
      );
  };

  const caseId = /^\/cases\/([0-9a-f-]{36})$/i.exec(current)?.[1];
  const chat = current === "/ask" || caseId !== undefined;
  const route =
    current === "/ask" || caseId ? (
      <Conversation me={me} id={caseId ?? null} onOpen={onNavigate} />
    ) : current === "/about" ? (
      <About me={me} />
    ) : current === "/history" ? (
      <History me={me} onOpen={onNavigate} />
    ) : current === "/archives" ? (
      <Archives onOpen={onNavigate} />
    ) : current === "/admin/proposals" ? (
      <Proposals csrf={me.csrf_token} onOpen={onNavigate} />
    ) : current === "/admin/audit" ? (
      admin ? (
        <Audit me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.auditAdminOnly}
        </div>
      )
    ) : current === "/admin/connections" ? (
      admin ? (
        <Connections me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.connectionsAdminOnly}
        </div>
      )
    ) : current === "/admin/teams" || teamId ? (
      admin ? (
        <Teams me={me} teamId={teamId ?? null} onOpen={onNavigate} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.teamsAdminOnly}
        </div>
      )
    ) : current === "/admin/users" ? (
      admin ? (
        <Users me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.teamsAdminOnly}
        </div>
      )
    ) : current === "/admin/map" ? (
      admin ? (
        <MapPage me={me} onOpen={onNavigate} onChange={onMapChange} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.mapAdminOnly}
        </div>
      )
    ) : current === "/admin/advanced" ? (
      admin ? (
        <Advanced me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.advancedAdminOnly}
        </div>
      )
    ) : current === "/admin/recipes" ? (
      admin ? (
        <Recipes me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.recipesAdminOnly}
        </div>
      )
    ) : current === "/admin/catalogue" ? (
      admin ? (
        <Catalogue
          onEnable={(entry) => {
            setCatalogueChoice(entry);
            onNavigate("/admin/mcp-servers");
          }}
        />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.mcpServersAdminOnly}
        </div>
      )
    ) : current === "/admin/model" ? (
      admin ? (
        <ModelSettings me={me} welcome={noModel} onSaved={onModelSaved} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.modelAdminOnly}
        </div>
      )
    ) : current === "/admin/mcp-servers" ? (
      admin ? (
        <McpServers
          me={me}
          preset={catalogueChoice}
          onPresetUsed={() => setCatalogueChoice(null)}
          onBrowseCatalogue={() => onNavigate("/admin/catalogue")}
        />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.mcpServersAdminOnly}
        </div>
      )
    ) : current === "/admin/integrations" ? (
      admin || teamAdmin ? (
        <Alerts me={me} />
      ) : (
        <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
          {t.nav.alertsAdminOnly}
        </div>
      )
    ) : (
      <NotFound onNavigate={onNavigate} />
    );

  return (
    <div className="min-h-screen bg-harbor text-fog">
      <header className="sticky top-0 z-20 border-b border-rule bg-deck/40 md:hidden">
        <div className="flex items-center justify-between gap-3 px-4 py-3">
          <button
            onClick={() => onNavigate("/")}
            className="flex items-center gap-2"
            aria-label={`Basile ${t.nav.homeAriaLabel}`}
          >
            <BrandMark size={26} />
            <span className="hidden whitespace-nowrap font-display text-[17px] tracking-tight sm:inline">
              Basile
            </span>
          </button>

          <nav className="flex min-w-0 items-center gap-1 overflow-x-auto whitespace-nowrap">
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

      <aside
        className={`fixed inset-y-0 left-0 hidden w-56 flex-col border-r bg-deck/40 md:flex ${adminMode ? "border-signal/35" : "border-rule"}`}
      >
        <a
          href="/"
          onClick={(event) => {
            event.preventDefault();
            onNavigate("/");
          }}
          aria-label={`Basile ${t.nav.homeAriaLabel}`}
          className="flex items-center gap-3 px-4 py-5 hover:text-signal"
        >
          <BrandMark size={36} />
          <span className="font-display text-xl tracking-tight">
            Basile
          </span>
        </a>

        <nav className="flex flex-1 flex-col overflow-y-auto px-2 py-2">{renderNav(false)}</nav>

        <div className="mx-2 mb-2 rounded-md border border-rule bg-deck/50">
          <UserButton
            me={me}
            roleLabel={roleLabel}
            menuOpen={menuOpen}
            onToggle={onToggleMenu}
            onSignOut={onSignOut}
            buttonRef={userButtonRef}
            menuRef={menuRef}
            prominent
          />
          <a
            href="/about"
            onClick={(event) => {
              event.preventDefault();
              onNavigate("/about");
            }}
            className="flex items-center gap-1.5 rounded-b-md border-t border-rule px-3 py-2 text-xs font-medium text-drift underline decoration-drift/40 underline-offset-2 hover:bg-deck-2/50 hover:text-signal"
          >
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M7 17L17 7M17 7H8M17 7v9" />
            </svg>
            {t.nav.about}
            <span className="ml-auto font-normal opacity-80">
              {t.about.version(me.version)}
            </span>
          </a>
        </div>
      </aside>

      {chat ? (
        <main className="flex h-[calc(100dvh-3.5rem)] md:h-dvh md:pl-56">{route}</main>
      ) : (
        <main className="md:pl-56">
          <div className="mx-auto max-w-[1120px] px-8 py-8">
            {noModel && current !== "/admin/model" && (
              <div className="mb-6 rounded-md border border-rule bg-deck/40 px-3 py-2 text-[13px] text-fog">
                <span className="text-drift">{t.model.notice}</span>{" "}
                <a
                  href="/admin/model"
                  onClick={(event) => {
                    event.preventDefault();
                    onNavigate("/admin/model");
                  }}
                  className="underline underline-offset-2 hover:text-signal"
                >
                  {t.model.noticeLink}
                </a>
              </div>
            )}
            {route}
          </div>
        </main>
      )}
    </div>
  );
}

export default function App() {
  const [status, setStatus] = useState<Status>("loading");
  const [me, setMe] = useState<Me | null>(null);
  const [path, setPath] = useState(() => window.location.pathname);
  const [menuOpen, setMenuOpen] = useState(false);
  const [noModel, setNoModel] = useState(false);
  const [mapPending, setMapPending] = useState(0);
  const userButtonRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const online = useBackendOnline();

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

  // Only platform admins may read /api/model; everyone else never calls it.
  useEffect(() => {
    if (!me || !isAdmin(me)) {
      setNoModel(false);
      return;
    }
    const controller = new AbortController();
    fetchModel(controller.signal)
      .then((model) => {
        setNoModel(model.source === "none");
        if (model.source === "none" && window.location.pathname === "/") {
          navigate("/admin/model");
        }
      })
      .catch(() => {
        // The notice is a hint; the page itself reports a failed load.
      });
    return () => controller.abort();
  }, [me, navigate]);

  const refreshMapPending = useCallback(() => {
    if (!me || !isAdmin(me)) {
      setMapPending(0);
      return;
    }
    fetchMapPending().then(
      (pending) => setMapPending(pending.total),
      () => {
        // A hint in the nav; the Map page reports a failed load itself.
      },
    );
  }, [me]);

  useEffect(refreshMapPending, [refreshMapPending]);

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
        noModel={noModel}
        onModelSaved={() => setNoModel(false)}
        mapPending={mapPending}
        onMapChange={refreshMapPending}
        userButtonRef={userButtonRef}
        menuRef={menuRef}
      />
      {/* Before the first answer the "error" screen already says the server is down. */}
      <OfflineNotice visible={!online && status === "ready"} />
    </LocaleProvider>
  );
}
