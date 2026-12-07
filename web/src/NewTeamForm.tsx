import { useEffect, useState, type FormEvent } from "react";
import {
  createTeam,
  fetchAccounts,
  fetchAuthSources,
  fetchDiscoveries,
  fetchMcpSources,
  startDiscovery,
  type Account,
  type McpSource,
  type Me,
  type TeamRole,
} from "./api";
import { Switch } from "./SourcePolicy";
import { useI18n } from "./i18n";
import { CARD, ErrorLine, FIELD, PRIMARY, RoleSelect, SECONDARY } from "./Teams";
import { LinkNotice } from "./Users";

type Person =
  | { key: number; kind: "existing"; user_id: string; role: TeamRole }
  | { key: number; kind: "account"; username: string; name: string; role: TeamRole };

interface Created {
  id: string;
  name: string;
  links: { username: string; set_password_url: string }[];
  discoveryError: string | null;
}

// A viewer cannot ask questions, so a new person starts as an operator.
const DEFAULT_ROLE: TeamRole = "operator";

export default function NewTeamForm({
  me,
  onOpen,
  onCreated,
}: {
  me: Me;
  onOpen: (path: string) => void;
  onCreated: () => void;
}) {
  const { t, errorMessage } = useI18n();
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [sources, setSources] = useState<McpSource[] | null>(null);
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [sourcesFailed, setSourcesFailed] = useState(false);
  // Until the server answers, keep the action visible: it reports local_auth_disabled itself.
  const [localAuth, setLocalAuth] = useState(true);
  const [discover, setDiscover] = useState(false);

  const [name, setName] = useState("");
  const [people, setPeople] = useState<Person[]>([]);
  const [nextKey, setNextKey] = useState(0);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<Created | null>(null);
  const [dismissed, setDismissed] = useState<Set<string>>(new Set());

  useEffect(() => {
    const controller = new AbortController();
    fetchAccounts().then(setAccounts, () => {});
    fetchAuthSources(controller.signal).then((auth) => setLocalAuth(auth.local), () => {});
    fetchMcpSources().then(
      (list) => {
        setSources(list);
        setChosen(new Set(list.map((source) => source.id)));
      },
      () => setSourcesFailed(true),
    );
    fetchDiscoveries(controller.signal).then(
      (list) => setDiscover(list.length === 0),
      () => {},
    );
    return () => controller.abort();
  }, []);

  const addPerson = (kind: Person["kind"]) => {
    const key = nextKey;
    setNextKey(key + 1);
    setPeople((rows) => [
      ...rows,
      kind === "existing"
        ? { key, kind, user_id: "", role: DEFAULT_ROLE }
        : { key, kind, username: "", name: "", role: DEFAULT_ROLE },
    ]);
  };
  const patchPerson = (key: number, patch: Partial<Person>) =>
    setPeople((rows) => rows.map((row) => (row.key === key ? ({ ...row, ...patch } as Person) : row)));

  const toggleSource = (id: string, on: boolean) =>
    setChosen((current) => {
      const next = new Set(current);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setSending(true);
    setError(null);
    const sourceIds = [...chosen];
    try {
      const result = await createTeam(me.csrf_token, {
        name: name.trim(),
        members: people.flatMap((row) =>
          row.kind === "existing" ? [{ user_id: row.user_id, role: row.role }] : [],
        ),
        accounts: people.flatMap((row) =>
          row.kind === "account"
            ? [{ username: row.username.trim(), name: row.name.trim(), role: row.role }]
            : [],
        ),
        sources: sourceIds,
      });
      let discoveryError: string | null = null;
      if (discover && sourceIds.length > 0) {
        try {
          await startDiscovery(me.csrf_token, sourceIds);
        } catch (failure) {
          discoveryError = errorMessage(failure);
        }
      }
      onCreated();
      if (result.links.length === 0 && discoveryError === null) {
        onOpen(`/admin/teams/${result.id}`);
        return;
      }
      setCreated({ id: result.id, name: result.name, links: result.links, discoveryError });
      setName("");
      setPeople([]);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setSending(false);
    }
  };

  const picked = (row: Person) => people.flatMap((other) => (other.kind === "existing" && other !== row ? [other.user_id] : []));
  const showDiscover = chosen.size > 0;

  return (
    <form onSubmit={submit} className={`${CARD} mt-6`}>
      <h2 className="text-sm font-medium text-fog">{t.teams.newTeam}</h2>

      <div className="mt-3 sm:max-w-xs">
        <label htmlFor="team-name" className="mb-1 block text-[13px] text-drift">
          {t.teams.teamName}
        </label>
        <input id="team-name" required value={name} onChange={(e) => setName(e.target.value)} className={FIELD} />
      </div>

      <fieldset className="mt-5">
        <legend className="text-sm font-medium text-fog">{t.teams.people}</legend>
        <div className="mt-2 space-y-2">
          {people.length === 0 && <p className="text-[13px] text-drift">{t.teams.noPeopleYet}</p>}
          {people.map((row) => (
            <div key={row.key} className="flex flex-wrap items-center gap-2">
              {row.kind === "existing" ? (
                <select
                  aria-label={t.teams.account}
                  required
                  value={row.user_id}
                  onChange={(e) => patchPerson(row.key, { user_id: e.target.value })}
                  className="h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
                >
                  <option value="" disabled>
                    {t.teams.pickAccount}
                  </option>
                  {accounts
                    .filter((account) => account.id === row.user_id || !picked(row).includes(account.id))
                    .map((account) => (
                      <option key={account.id} value={account.id}>
                        {account.username}
                      </option>
                    ))}
                </select>
              ) : (
                <>
                  <input
                    aria-label={t.teams.username}
                    placeholder={t.teams.username}
                    required
                    value={row.username}
                    onChange={(e) => patchPerson(row.key, { username: e.target.value })}
                    className={`${FIELD} sm:w-44`}
                  />
                  <input
                    aria-label={t.teams.displayName}
                    placeholder={t.teams.displayName}
                    required
                    value={row.name}
                    onChange={(e) => patchPerson(row.key, { name: e.target.value })}
                    className={`${FIELD} sm:w-52`}
                  />
                </>
              )}
              <RoleSelect label={t.teams.role} value={row.role} onChange={(role) => patchPerson(row.key, { role })} />
              <button
                type="button"
                className={SECONDARY}
                onClick={() => setPeople((rows) => rows.filter((other) => other.key !== row.key))}
              >
                {t.teams.remove}
              </button>
            </div>
          ))}
        </div>
        <div className="mt-3 flex flex-wrap gap-2">
          <button type="button" className={SECONDARY} disabled={accounts.length === 0} onClick={() => addPerson("existing")}>
            {t.teams.addExistingPerson}
          </button>
          {localAuth && (
            <button type="button" className={SECONDARY} onClick={() => addPerson("account")}>
              {t.teams.addNewAccount}
            </button>
          )}
        </div>
        {people.some((row) => row.kind === "account") && (
          <p className="mt-2 text-[13px] text-drift">{t.teams.usernameHint}</p>
        )}
      </fieldset>

      <fieldset className="mt-5">
        <legend className="text-sm font-medium text-fog">{t.teams.sources}</legend>
        {sourcesFailed ? (
          <ErrorLine message={t.teams.loadError} />
        ) : sources === null ? (
          <p className="mt-1 text-[13px] text-drift">{t.nav.loading}</p>
        ) : sources.length === 0 ? (
          <p className="mt-1 text-[13px] text-drift">{t.teams.noSources}</p>
        ) : (
          <>
            <p className="text-[13px] text-drift">{t.teams.newSourcesHint}</p>
            <div className="mt-2 space-y-2">
              {sources.map((source) => (
                <label key={source.id} className="flex items-center gap-2 text-sm text-fog">
                  <Switch
                    checked={chosen.has(source.id)}
                    label={`${t.teams.sources}: ${source.name}`}
                    onChange={(on) => toggleSource(source.id, on)}
                  />
                  {source.name}
                </label>
              ))}
            </div>
          </>
        )}
      </fieldset>

      {showDiscover && (
        <label className="mt-5 flex items-center gap-2 text-sm text-fog">
          <Switch checked={discover} label={t.teams.launchDiscovery} onChange={setDiscover} />
          {t.teams.launchDiscovery}
        </label>
      )}

      <ErrorLine message={error} />
      <button type="submit" className={`${PRIMARY} mt-5`} disabled={sending || name.trim() === ""}>
        {sending ? t.teams.creating : t.teams.create}
      </button>

      {created && (
        <div className="mt-5" aria-live="polite">
          <p className="text-sm text-fog">{t.teams.created(created.name)}</p>
          <ErrorLine message={created.discoveryError && t.teams.discoveryFailed(created.discoveryError)} />
          {created.links
            .filter((link) => !dismissed.has(link.username))
            .map((link) => (
              <LinkNotice
                key={link.username}
                username={link.username}
                url={link.set_password_url}
                onDismiss={() => setDismissed((current) => new Set(current).add(link.username))}
              />
            ))}
          <button
            type="button"
            className={`${PRIMARY} mt-4`}
            onClick={() => onOpen(`/admin/teams/${created.id}`)}
          >
            {t.teams.openTeam}
          </button>
        </div>
      )}
    </form>
  );
}
