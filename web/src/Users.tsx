import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  createAccount,
  deleteAccount,
  fetchAccounts,
  fetchMembers,
  fetchTeams,
  putMembers,
  resetLink,
  type Account,
  type MemberEntry,
  type Me,
  type TeamRole,
  type TeamSummary,
} from "./api";
import { useI18n } from "./i18n";
import { CARD, ErrorLine, FIELD, PRIMARY, RoleSelect, SECONDARY } from "./Teams";

export function LinkNotice({
  username,
  url,
  onDismiss,
}: {
  username: string;
  url: string;
  onDismiss: () => void;
}) {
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

export default function Users({ me }: { me: Me }) {
  const { t, errorMessage } = useI18n();
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [teams, setTeams] = useState<TeamSummary[] | null>(null);
  const [members, setMembers] = useState<Record<string, MemberEntry[]>>({});
  const [loadFailed, setLoadFailed] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [addingFor, setAddingFor] = useState<string | null>(null);
  const [addTeamId, setAddTeamId] = useState("");
  const [addRole, setAddRole] = useState<TeamRole>("viewer");

  const [username, setUsername] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [teamId, setTeamId] = useState("");
  const [role, setRole] = useState<TeamRole>("viewer");
  const [link, setLink] = useState<{ username: string; url: string } | null>(null);

  const load = useCallback(async () => {
    try {
      const [accountList, teamList] = await Promise.all([fetchAccounts(), fetchTeams()]);
      // ponytail: one members request per team; a per-user endpoint if teams grow past a few dozen.
      const memberLists = await Promise.all(teamList.map((team) => fetchMembers(team.id)));
      const byTeam: Record<string, MemberEntry[]> = {};
      teamList.forEach((team, index) => {
        byTeam[team.id] = memberLists[index];
      });
      setAccounts(accountList);
      setTeams(teamList);
      setMembers(byTeam);
      setLoadFailed(false);
    } catch {
      setLoadFailed(true);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const create = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    try {
      const created = await createAccount(me.csrf_token, {
        username: username.trim(),
        name: name.trim(),
        email: email.trim() === "" ? null : email.trim(),
      });
      if (teamId) {
        const current = members[teamId] ?? [];
        await putMembers(me.csrf_token, teamId, [...current, { user_id: created.id, role }]);
      }
      setLink({ username: username.trim(), url: created.set_password_url });
      setUsername("");
      setName("");
      setEmail("");
      setTeamId("");
      setRole("viewer");
      await load();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const reset = async (account: Account) => {
    setError(null);
    try {
      const issued = await resetLink(me.csrf_token, account.id);
      setLink({ username: account.username, url: issued.set_password_url });
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const remove = async (account: Account) => {
    if (!window.confirm(t.teams.confirmDeleteAccount(account.username))) return;
    setError(null);
    try {
      await deleteAccount(me.csrf_token, account.id);
      if (addingFor === account.id) setAddingFor(null);
      await load();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const removeFromTeam = async (account: Account, team: TeamSummary) => {
    if (!window.confirm(t.users.confirmRemoveFromTeam(account.username, team.name))) return;
    setError(null);
    const next = (members[team.id] ?? []).filter((member) => member.user_id !== account.id);
    try {
      await putMembers(me.csrf_token, team.id, next);
      setMembers((current) => ({ ...current, [team.id]: next }));
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const addFromRow = async (account: Account) => {
    if (addTeamId === "") return;
    setError(null);
    const next = [...(members[addTeamId] ?? []), { user_id: account.id, role: addRole }];
    try {
      await putMembers(me.csrf_token, addTeamId, next);
      setMembers((current) => ({ ...current, [addTeamId]: next }));
      setAddingFor(null);
      setAddTeamId("");
      setAddRole("viewer");
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const accountTeams = (account: Account) => {
    if (!teams) return [];
    return teams.filter((team) => (members[team.id] ?? []).some((member) => member.user_id === account.id));
  };

  const availableTeams = (account: Account) => {
    if (!teams) return [];
    const inTeams = new Set(accountTeams(account).map((team) => team.id));
    return teams.filter((team) => !inTeams.has(team.id));
  };

  return (
    <div>
      <h1 className="font-display text-2xl tracking-tight">{t.users.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.users.description}</p>

      <form onSubmit={create} className={`${CARD} mt-6`}>
        <div className="grid gap-3 sm:grid-cols-3">
          <div>
            <label htmlFor="user-username" className="mb-1 block text-[13px] text-drift">
              {t.teams.username}
            </label>
            <input
              id="user-username"
              required
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              className={FIELD}
            />
          </div>
          <div>
            <label htmlFor="user-name" className="mb-1 block text-[13px] text-drift">
              {t.teams.displayName}
            </label>
            <input
              id="user-name"
              required
              value={name}
              onChange={(e) => setName(e.target.value)}
              className={FIELD}
            />
          </div>
          <div>
            <label htmlFor="user-email" className="mb-1 block text-[13px] text-drift">
              {t.teams.email}
            </label>
            <input
              id="user-email"
              type="email"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              className={FIELD}
            />
          </div>
          <div>
            <label htmlFor="user-team" className="mb-1 block text-[13px] text-drift">
              {t.users.team}
            </label>
            <select
              id="user-team"
              value={teamId}
              onChange={(e) => setTeamId(e.target.value)}
              className="h-9 w-full rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
            >
              <option value="">{t.users.withoutTeam}</option>
              {teams?.map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name}
                </option>
              ))}
            </select>
          </div>
          <div>
            <p aria-hidden="true" className="mb-1 text-[13px] text-drift">
              {t.teams.role}
            </p>
            <RoleSelect label={t.teams.role} value={role} onChange={setRole} disabled={teamId === ""} />
          </div>
        </div>
        <p className="mt-2 text-[13px] text-drift">{t.teams.usernameHint}</p>
        <button type="submit" className={`${PRIMARY} mt-3`}>
          {t.teams.createAccount}
        </button>
        {link && <LinkNotice username={link.username} url={link.url} onDismiss={() => setLink(null)} />}
      </form>

      <ErrorLine message={loadFailed ? t.users.loadError : error} />

      <div className="mt-4 overflow-x-auto rounded-xl border border-rule">
        <table className="w-full text-left text-sm">
          <tbody>
            {accounts?.length === 0 && (
              <tr>
                <td colSpan={4} className="px-4 py-6 text-center text-drift">
                  {t.teams.noAccounts}
                </td>
              </tr>
            )}
            {accounts?.map((account) => {
              const accountTeamList = accountTeams(account);
              return (
                <tr key={account.id} className="border-t border-rule first:border-t-0">
                  <td className="px-4 py-2">
                    <span className="text-fog">{account.username}</span>
                    <span className="ml-2 text-[13px] text-drift">{account.name}</span>
                  </td>
                  <td className="px-4 py-2">
                    {accountTeamList.length === 0 ? (
                      <span className="text-[13px] text-drift">{t.users.noTeam}</span>
                    ) : (
                      <div className="flex flex-wrap gap-2">
                        {accountTeamList.map((team) => {
                          const entry = (members[team.id] ?? []).find(
                            (member) => member.user_id === account.id,
                          );
                          if (!entry) return null;
                          return (
                            <span
                              key={team.id}
                              className="inline-flex items-center gap-1 rounded-full border border-rule px-2 py-0.5 text-[13px]"
                            >
                              {team.name} · {t.teams.roles[entry.role]}
                              <button
                                type="button"
                                aria-label={t.users.removeFromTeam(team.name)}
                                className="text-drift hover:text-fog"
                                onClick={() => void removeFromTeam(account, team)}
                              >
                                ×
                              </button>
                            </span>
                          );
                        })}
                      </div>
                    )}
                  </td>
                  <td className="px-4 py-2 text-[13px]">
                    {account.platform_admin && (
                      <span className="mr-2 text-signal">{t.teams.platformAdmin}</span>
                    )}
                    <span className={account.has_password ? "text-up" : "text-drift"}>
                      {account.has_password ? t.teams.passwordSet : t.teams.awaitingPassword}
                    </span>
                  </td>
                  <td className="px-4 py-2 text-right">
                    {addingFor === account.id ? (
                      <form
                        onSubmit={(event) => {
                          event.preventDefault();
                          void addFromRow(account);
                        }}
                        className="flex flex-wrap items-center justify-end gap-2"
                      >
                        <select
                          aria-label={t.users.team}
                          value={addTeamId}
                          onChange={(e) => setAddTeamId(e.target.value)}
                          className="h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
                        >
                          <option value="" disabled>
                            {t.users.pickTeam}
                          </option>
                          {availableTeams(account).map((team) => (
                            <option key={team.id} value={team.id}>
                              {team.name}
                            </option>
                          ))}
                        </select>
                        <RoleSelect label={t.teams.role} value={addRole} onChange={setAddRole} />
                        <button type="submit" disabled={addTeamId === ""} className={PRIMARY}>
                          {t.users.add}
                        </button>
                        <button
                          type="button"
                          className={SECONDARY}
                          onClick={() => {
                            setAddingFor(null);
                            setAddTeamId("");
                            setAddRole("viewer");
                          }}
                        >
                          {t.users.cancel}
                        </button>
                      </form>
                    ) : (
                      <button
                        type="button"
                        className={SECONDARY}
                        onClick={() => {
                          setAddingFor(account.id);
                          setAddTeamId("");
                          setAddRole("viewer");
                        }}
                      >
                        {t.users.addToTeam}
                      </button>
                    )}
                    <button type="button" className={`${SECONDARY} ml-2`} onClick={() => void reset(account)}>
                      {t.teams.resetLink}
                    </button>
                    {me.subject !== `local:${account.username}` && (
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
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
