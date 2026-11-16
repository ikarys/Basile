import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  TEAM_ROLES,
  createAccount,
  deleteAccount,
  createTeam,
  deleteTeam,
  fetchAccounts,
  fetchGroups,
  fetchMembers,
  fetchMcpPolicy,
  fetchMcpSources,
  fetchTeams,
  putGroups,
  putMcpPolicy,
  putMembers,
  resetLink,
  type Account,
  type GroupEntry,
  type Layer,
  type McpSource,
  type Me,
  type MemberEntry,
  type Team,
  type TeamRole,
} from "./api";
import SourcePolicy, { Switch } from "./SourcePolicy";
import { useI18n } from "./i18n";

const FIELD =
  "h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm focus:border-signal";
const PRIMARY =
  "rounded-md bg-signal px-3 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50";
const SECONDARY =
  "rounded-md border border-rule px-3 py-1.5 text-[13px] text-fog hover:bg-deck disabled:opacity-50";
const CARD = "rounded-xl border border-rule bg-deck/40 p-5";

function ErrorLine({ message }: { message: string | null }) {
  return message ? (
    <p role="alert" className="mt-3 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
      {message}
    </p>
  ) : null;
}

function RoleSelect({
  value,
  onChange,
  label,
}: {
  value: TeamRole;
  onChange: (role: TeamRole) => void;
  label: string;
}) {
  const { t } = useI18n();
  return (
    <select
      aria-label={label}
      value={value}
      onChange={(e) => onChange(e.target.value as TeamRole)}
      className="h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
    >
      {TEAM_ROLES.map((role) => (
        <option key={role} value={role}>
          {t.teams.roles[role]}
        </option>
      ))}
    </select>
  );
}

/** Edits one team's roster; `load` and `save` are the group or member endpoints. */
function RosterEditor<T extends GroupEntry | MemberEntry>({
  title,
  hint,
  addLabel,
  load,
  save,
  blank,
  renderKey,
}: {
  title: string;
  hint?: string;
  addLabel: string;
  load: () => Promise<T[]>;
  save: (rows: T[]) => Promise<void>;
  blank: T | null;
  renderKey: (row: T, update: (row: T) => void) => React.ReactNode;
}) {
  const { t, errorMessage } = useI18n();
  const [rows, setRows] = useState<T[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    load().then(setRows, (failure) => setError(errorMessage(failure)));
    // errorMessage changes with the locale only; reloading then would drop unsaved edits.
  }, [load]);

  const edit = (index: number, row: T) =>
    setRows((current) => current?.map((r, i) => (i === index ? row : r)) ?? null);

  const submit = async () => {
    if (!rows) return;
    setBusy(true);
    setMessage(null);
    setError(null);
    try {
      await save(rows);
      setMessage(t.teams.saved);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mt-5">
      <h3 className="text-sm font-medium text-fog">{title}</h3>
      {hint && <p className="text-[13px] text-drift">{hint}</p>}
      <div className="mt-2 space-y-2">
        {rows?.map((row, index) => (
          <div key={index} className="flex flex-wrap items-center gap-2">
            {renderKey(row, (next) => edit(index, next))}
            <button
              type="button"
              className={SECONDARY}
              onClick={() => setRows(rows.filter((_, i) => i !== index))}
            >
              {t.teams.remove}
            </button>
          </div>
        ))}
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        {blank && (
          <button type="button" className={SECONDARY} onClick={() => setRows([...(rows ?? []), blank])}>
            {addLabel}
          </button>
        )}
        <button type="button" className={PRIMARY} disabled={busy || !rows} onClick={submit}>
          {busy ? t.teams.saving : t.teams.save}
        </button>
        {message && <span className="text-[13px] text-up">{message}</span>}
      </div>
      <ErrorLine message={error} />
    </div>
  );
}

function TeamSources({
  me,
  team,
}: {
  me: Me;
  team: Team;
}) {
  const { t, errorMessage } = useI18n();
  const [sources, setSources] = useState<McpSource[] | null>(null);
  const [layers, setLayers] = useState<Record<string, Layer | null>>({});
  const [openSource, setOpenSource] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const list = await fetchMcpSources();
      const fetched = await Promise.all(
        list.map((source) =>
          fetchMcpPolicy(source.id, team.id).then((layer) => [source.id, layer] as const),
        ),
      );
      // Set together: a source without its layer yet would render as shared.
      setLayers(Object.fromEntries(fetched));
      setSources(list);
      setError(null);
    } catch (failure) {
      setError(errorMessage(failure));
    }
  }, [team.id, errorMessage]);

  useEffect(() => {
    void load();
  }, [load]);

  const setShared = async (source: McpSource, on: boolean) => {
    setError(null);
    try {
      await putMcpPolicy(me.csrf_token, source.id, {
        team_id: team.id,
        switches: on ? { read: true, write: false, destructive: false } : null,
        overrides: {},
      });
      const layer = await fetchMcpPolicy(source.id, team.id);
      setLayers((current) => ({ ...current, [source.id]: layer }));
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  if (sources === null) {
    return <ErrorLine message={error} />;
  }

  return (
    <div className="mt-5">
      <h3 className="text-sm font-medium text-fog">{t.teams.sources}</h3>
      <p className="text-[13px] text-drift">{t.teams.sourcesHint}</p>
      <ErrorLine message={error} />
      {sources.length === 0 ? (
        <p className="mt-2 text-[13px] text-drift">{t.teams.noSources}</p>
      ) : (
        <div className="mt-2 space-y-2">
          {sources.map((source) => {
            const shared = layers[source.id] !== null;
            return (
              <div key={source.id} className="rounded-md border border-rule p-3">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm text-fog">{source.name}</span>
                  {shared && (
                    <button
                      type="button"
                      className="text-[13px] text-drift hover:text-fog"
                      onClick={() => setOpenSource(openSource === source.id ? null : source.id)}
                    >
                      {t.teams.sourceDetails}
                    </button>
                  )}
                  <span className="ml-auto">
                    <Switch
                      checked={shared}
                      label={`${t.teams.sources}: ${source.name}`}
                      onChange={(on) => void setShared(source, on)}
                    />
                  </span>
                </div>
                {shared && openSource === source.id && (
                  <div className="mt-3">
                    <SourcePolicy me={me} source={source.id} team={team.id} />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

function TeamCard({
  team,
  csrf,
  me,
  accounts,
  onDelete,
}: {
  team: Team;
  csrf: string;
  me: Me;
  accounts: Account[];
  onDelete: () => void;
}) {
  const { t } = useI18n();
  const loadGroups = useCallback(() => fetchGroups(team.id), [team.id]);
  const loadMembers = useCallback(() => fetchMembers(team.id), [team.id]);
  const saveGroups = useCallback(
    (rows: GroupEntry[]) =>
      putGroups(csrf, team.id, rows.filter((r) => r.group.trim() !== "")),
    [csrf, team.id],
  );
  const saveMembers = useCallback(
    (rows: MemberEntry[]) => putMembers(csrf, team.id, rows),
    [csrf, team.id],
  );
  const firstAccount = accounts[0];

  return (
    <section className={CARD}>
      <div className="flex items-center justify-between gap-3">
        <h2 className="font-display text-lg">{team.name}</h2>
        <button
          type="button"
          className={SECONDARY}
          onClick={() => {
            if (window.confirm(t.teams.confirmDelete(team.name))) onDelete();
          }}
        >
          {t.teams.deleteTeam}
        </button>
      </div>

      <RosterEditor<GroupEntry>
        title={t.teams.groups}
        hint={t.teams.groupsHint}
        addLabel={t.teams.addGroup}
        load={loadGroups}
        save={saveGroups}
        blank={{ group: "", role: "viewer" }}
        renderKey={(row, update) => (
          <>
            <input
              aria-label={t.teams.group}
              value={row.group}
              onChange={(e) => update({ ...row, group: e.target.value })}
              className={`${FIELD} sm:w-64`}
            />
            <RoleSelect label={t.teams.role} value={row.role} onChange={(role) => update({ ...row, role })} />
          </>
        )}
      />

      <RosterEditor<MemberEntry>
        title={t.teams.members}
        addLabel={t.teams.addMember}
        load={loadMembers}
        save={saveMembers}
        blank={firstAccount ? { user_id: firstAccount.id, role: "viewer" } : null}
        renderKey={(row, update) => (
          <>
            <select
              aria-label={t.teams.account}
              value={row.user_id}
              onChange={(e) => update({ ...row, user_id: e.target.value })}
              className="h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
            >
              {accounts.map((account) => (
                <option key={account.id} value={account.id}>
                  {account.username}
                </option>
              ))}
            </select>
            <RoleSelect label={t.teams.role} value={row.role} onChange={(role) => update({ ...row, role })} />
          </>
        )}
      />

      <TeamSources me={me} team={team} />
    </section>
  );
}

function LinkNotice({ username, url, onDismiss }: { username: string; url: string; onDismiss: () => void }) {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);

  return (
    <div className="mt-4 rounded-md border border-signal/40 bg-signal/10 p-4">
      <p className="text-sm font-medium text-fog">{t.teams.linkTitle(username)}</p>
      <p className="mt-1 text-[13px] text-drift">{t.teams.linkShownOnce}</p>
      <code className="mt-2 block break-all rounded-md bg-harbor/60 p-2 text-[13px]">{url}</code>
      <div className="mt-3 flex gap-2">
        <button
          type="button"
          className={PRIMARY}
          onClick={() => {
            void navigator.clipboard.writeText(url).then(() => setCopied(true));
          }}
        >
          {copied ? t.teams.copied : t.teams.copy}
        </button>
        <button type="button" className={SECONDARY} onClick={onDismiss}>
          {t.teams.dismiss}
        </button>
      </div>
    </div>
  );
}

function Accounts({
  csrf,
  self,
  accounts,
  onChanged,
}: {
  csrf: string;
  self: string;
  accounts: Account[];
  onChanged: () => void;
}) {
  const { t, errorMessage } = useI18n();
  const [username, setUsername] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [link, setLink] = useState<{ username: string; url: string } | null>(null);

  const create = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const created = await createAccount(csrf, {
        username: username.trim(),
        name: name.trim(),
        email: email.trim() === "" ? null : email.trim(),
      });
      setLink({ username: username.trim(), url: created.set_password_url });
      setUsername("");
      setName("");
      setEmail("");
      onChanged();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  const reset = async (account: Account) => {
    setError(null);
    try {
      const issued = await resetLink(csrf, account.id);
      setLink({ username: account.username, url: issued.set_password_url });
      onChanged();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const remove = async (account: Account) => {
    if (!window.confirm(t.teams.confirmDeleteAccount(account.username))) return;
    setError(null);
    try {
      await deleteAccount(csrf, account.id);
      onChanged();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  return (
    <section className="mt-10">
      <h2 className="mb-1 font-display text-lg">{t.teams.accounts}</h2>
      <p className="text-[13px] text-drift">{t.teams.accountsDescription}</p>

      <form onSubmit={create} className={`${CARD} mt-4`}>
        <div className="grid gap-3 sm:grid-cols-3">
          <div>
            <label htmlFor="acct-username" className="mb-1 block text-[13px] text-drift">
              {t.teams.username}
            </label>
            <input id="acct-username" required value={username} onChange={(e) => setUsername(e.target.value)} className={FIELD} />
          </div>
          <div>
            <label htmlFor="acct-name" className="mb-1 block text-[13px] text-drift">
              {t.teams.displayName}
            </label>
            <input id="acct-name" required value={name} onChange={(e) => setName(e.target.value)} className={FIELD} />
          </div>
          <div>
            <label htmlFor="acct-email" className="mb-1 block text-[13px] text-drift">
              {t.teams.email}
            </label>
            <input id="acct-email" type="email" value={email} onChange={(e) => setEmail(e.target.value)} className={FIELD} />
          </div>
        </div>
        <p className="mt-2 text-[13px] text-drift">{t.teams.usernameHint}</p>
        <button type="submit" disabled={busy} className={`${PRIMARY} mt-3`}>
          {t.teams.createAccount}
        </button>
        <ErrorLine message={error} />
        {link && <LinkNotice username={link.username} url={link.url} onDismiss={() => setLink(null)} />}
      </form>

      <div className="mt-4 overflow-x-auto rounded-xl border border-rule">
        <table className="w-full text-left text-sm">
          <tbody>
            {accounts.length === 0 && (
              <tr>
                <td className="px-4 py-6 text-center text-drift">{t.teams.noAccounts}</td>
              </tr>
            )}
            {accounts.map((account) => (
              <tr key={account.id} className="border-t border-rule first:border-t-0">
                <td className="px-4 py-2">
                  <span className="text-fog">{account.username}</span>
                  <span className="ml-2 text-[13px] text-drift">{account.name}</span>
                </td>
                <td className="px-4 py-2 text-[13px]">
                  {account.platform_admin && <span className="mr-2 text-signal">{t.teams.platformAdmin}</span>}
                  <span className={account.has_password ? "text-up" : "text-drift"}>
                    {account.has_password ? t.teams.passwordSet : t.teams.awaitingPassword}
                  </span>
                </td>
                <td className="px-4 py-2 text-right">
                  <button type="button" className={SECONDARY} onClick={() => void reset(account)}>
                    {t.teams.resetLink}
                  </button>
                  {self !== `local:${account.username}` && (
                    <button
                      type="button"
                      className={`${SECONDARY} ml-2 border-down/50 text-down`}
                      onClick={() => void remove(account)}
                    >
                      {t.teams.deleteAccount}
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

export default function Teams({ me }: { me: Me }) {
  const { t, errorMessage } = useI18n();
  const [teams, setTeams] = useState<Team[] | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [name, setName] = useState("");
  const [loadFailed, setLoadFailed] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadAccounts = useCallback(() => {
    fetchAccounts().then(setAccounts, () => setLoadFailed(true));
  }, []);

  const loadTeams = useCallback(() => {
    fetchTeams().then(setTeams, () => setLoadFailed(true));
  }, []);

  useEffect(() => {
    loadTeams();
    loadAccounts();
  }, [loadTeams, loadAccounts]);

  const add = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    try {
      await createTeam(me.csrf_token, name.trim());
      setName("");
      loadTeams();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const remove = async (team: Team) => {
    setError(null);
    try {
      await deleteTeam(me.csrf_token, team.id);
      loadTeams();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  return (
    <div>
      <h1 className="font-display text-2xl tracking-tight">{t.teams.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.teams.description}</p>

      {loadFailed && <ErrorLine message={t.teams.loadError} />}

      <form onSubmit={add} className="mt-6 flex flex-wrap items-end gap-2">
        <div className="min-w-0 flex-1 sm:max-w-xs">
          <label htmlFor="team-name" className="mb-1 block text-[13px] text-drift">
            {t.teams.teamName}
          </label>
          <input id="team-name" required value={name} onChange={(e) => setName(e.target.value)} className={FIELD} />
        </div>
        <button type="submit" className={PRIMARY}>
          {t.teams.create}
        </button>
      </form>
      <ErrorLine message={error} />

      <div className="mt-6 space-y-4">
        {teams?.length === 0 && <p className="text-sm text-drift">{t.teams.noTeams}</p>}
        {teams?.map((team) => (
          <TeamCard
            key={team.id}
            team={team}
            me={me}
            csrf={me.csrf_token}
            accounts={accounts}
            onDelete={() => void remove(team)}
          />
        ))}
      </div>

      <Accounts csrf={me.csrf_token} self={me.subject} accounts={accounts} onChanged={loadAccounts} />
    </div>
  );
}
