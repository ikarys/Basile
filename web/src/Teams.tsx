import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import {
  TEAM_ROLES,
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
  type Account,
  type GroupEntry,
  type Layer,
  type McpSource,
  type Me,
  type MemberEntry,
  type Team,
  type TeamRole,
  type TeamSummary,
} from "./api";
import SourcePolicy, { Switch } from "./SourcePolicy";
import { useI18n } from "./i18n";

export const FIELD =
  "h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm focus:border-signal";
export const PRIMARY =
  "rounded-md bg-signal px-3 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50";
export const SECONDARY =
  "rounded-md border border-rule px-3 py-1.5 text-[13px] text-fog hover:bg-deck disabled:opacity-50";
export const CARD = "rounded-xl border border-rule bg-deck/40 p-5";

export function ErrorLine({ message }: { message: string | null }) {
  return message ? (
    <p role="alert" className="mt-3 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
      {message}
    </p>
  ) : null;
}

export function RoleSelect({
  value,
  onChange,
  label,
  disabled,
}: {
  value: TeamRole;
  onChange: (role: TeamRole) => void;
  label: string;
  disabled?: boolean;
}) {
  const { t } = useI18n();
  return (
    <select
      aria-label={label}
      value={value}
      onChange={(e) => onChange(e.target.value as TeamRole)}
      disabled={disabled}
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

function useRoster<T>(load: () => Promise<T[]>, save: (rows: T[]) => Promise<void>) {
  const { errorMessage } = useI18n();
  const [rows, setRows] = useState<T[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    let active = true;
    load().then(
      (list) => {
        if (active) setRows(list);
      },
      (failure) => {
        if (active) setError(errorMessage(failure));
      },
    );
    return () => {
      active = false;
    };
  }, [load, errorMessage]);

  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, []);

  const apply = async (next: T[]) => {
    setError(null);
    setSaved(false);
    if (timer.current !== null) window.clearTimeout(timer.current);
    try {
      await save(next);
      setRows(next);
      setSaved(true);
      timer.current = window.setTimeout(() => setSaved(false), 2000);
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  return { rows, error, saved, apply };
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
    <div>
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

function TeamList({
  me,
  onOpen,
}: {
  me: Me;
  onOpen: (path: string) => void;
}) {
  const { t, errorMessage } = useI18n();
  const [teams, setTeams] = useState<TeamSummary[] | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    fetchTeams().then(
      (list) => {
        setTeams(list);
        setLoadFailed(false);
      },
      () => setLoadFailed(true),
    );
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const add = async (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    try {
      await createTeam(me.csrf_token, name.trim());
      setName("");
      load();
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

      <div className="mt-6 overflow-x-auto rounded-xl border border-rule">
        <table className="w-full text-left text-sm">
          <thead>
            <tr>
              <th className="px-4 py-2 text-[13px] font-normal text-drift">{t.teams.columnTeam}</th>
              <th className="px-4 py-2 text-right text-[13px] font-normal text-drift">{t.teams.columnMembers}</th>
              <th className="px-4 py-2 text-right text-[13px] font-normal text-drift">{t.teams.columnGroups}</th>
              <th className="px-4 py-2 text-right text-[13px] font-normal text-drift">{t.teams.columnSources}</th>
            </tr>
          </thead>
          <tbody>
            {teams?.length === 0 && (
              <tr>
                <td colSpan={4} className="px-4 py-6 text-center text-drift">
                  {t.teams.noTeams}
                </td>
              </tr>
            )}
            {teams?.map((team) => (
              <tr key={team.id} className="border-t border-rule">
                <td className="px-4 py-2">
                  <a
                    href={`/admin/teams/${team.id}`}
                    onClick={(event) => {
                      event.preventDefault();
                      onOpen(`/admin/teams/${team.id}`);
                    }}
                    className="text-fog hover:text-signal"
                  >
                    {team.name}
                  </a>
                </td>
                <td className="px-4 py-2 text-right">{team.members}</td>
                <td className="px-4 py-2 text-right">{team.groups}</td>
                <td className="px-4 py-2 text-right">{team.sources}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function TeamDetail({
  me,
  teamId,
  onOpen,
}: {
  me: Me;
  teamId: string;
  onOpen: (path: string) => void;
}) {
  const { t, errorMessage } = useI18n();
  const [teams, setTeams] = useState<TeamSummary[] | null>(null);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [loadFailed, setLoadFailed] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  const loadMembers = useCallback(() => fetchMembers(teamId), [teamId]);
  const saveMembers = useCallback(
    (rows: MemberEntry[]) => putMembers(me.csrf_token, teamId, rows),
    [me.csrf_token, teamId],
  );
  const loadGroups = useCallback(() => fetchGroups(teamId), [teamId]);
  const saveGroups = useCallback(
    (rows: GroupEntry[]) => putGroups(me.csrf_token, teamId, rows),
    [me.csrf_token, teamId],
  );

  const members = useRoster<MemberEntry>(loadMembers, saveMembers);
  const groups = useRoster<GroupEntry>(loadGroups, saveGroups);

  const [addMemberId, setAddMemberId] = useState("");
  const [addMemberRole, setAddMemberRole] = useState<TeamRole>("viewer");
  const [addGroup, setAddGroup] = useState("");
  const [addGroupRole, setAddGroupRole] = useState<TeamRole>("viewer");

  useEffect(() => {
    let active = true;
    fetchTeams().then(
      (list) => {
        if (active) setTeams(list);
      },
      () => {
        if (active) setLoadFailed(true);
      },
    );
    fetchAccounts().then(
      (list) => {
        if (active) setAccounts(list);
      },
      () => {
        if (active) setLoadFailed(true);
      },
    );
    return () => {
      active = false;
    };
  }, []);

  const backLink = (
    <a
      href="/admin/teams"
      onClick={(event) => {
        event.preventDefault();
        onOpen("/admin/teams");
      }}
      className="text-[13px] text-drift hover:text-fog"
    >
      {t.teams.backToTeams}
    </a>
  );

  if (loadFailed) {
    return (
      <div>
        {backLink}
        <ErrorLine message={t.teams.loadError} />
      </div>
    );
  }

  if (teams === null) {
    return <div>{backLink}</div>;
  }

  const team = teams.find((candidate) => candidate.id === teamId);
  if (!team) {
    return (
      <div>
        {backLink}
        <p className="mt-3 text-sm text-drift">{t.teams.notFound}</p>
      </div>
    );
  }

  const deleteTeamAction = async () => {
    if (!window.confirm(t.teams.confirmDelete(team.name))) return;
    setDeleteError(null);
    try {
      await deleteTeam(me.csrf_token, team.id);
      onOpen("/admin/teams");
    } catch (failure) {
      setDeleteError(errorMessage(failure));
    }
  };

  const memberCandidates = accounts.filter(
    (account) => !members.rows?.some((member) => member.user_id === account.id),
  );
  const trimmedGroup = addGroup.trim();
  const groupAlreadyPresent = groups.rows?.some((row) => row.group.trim() === trimmedGroup) ?? false;

  return (
    <div>
      {backLink}
      <div className="mt-3 flex items-center justify-between gap-3">
        <h1 className="font-display text-2xl tracking-tight">{team.name}</h1>
        <button type="button" className={SECONDARY} onClick={() => void deleteTeamAction()}>
          {t.teams.deleteTeam}
        </button>
      </div>
      <ErrorLine message={deleteError} />

      <section className={`${CARD} mt-6`}>
        <div className="flex items-center gap-2">
          <h2 className="text-sm font-medium text-fog">{t.teams.members}</h2>
          {members.saved && <span className="text-[13px] text-up">{t.teams.saved}</span>}
        </div>

        <div className="mt-2 space-y-2">
          {members.rows?.length === 0 && (
            <p className="text-[13px] text-drift">{t.teams.noMembers}</p>
          )}
          {members.rows?.map((row) => {
            const account = accounts.find((candidate) => candidate.id === row.user_id);
            const username = account?.username ?? row.user_id;
            return (
              <div key={row.user_id} className="flex flex-wrap items-center gap-2">
                <span className="text-sm text-fog">{username}</span>
                {account?.name && <span className="text-[13px] text-drift">{account.name}</span>}
                <RoleSelect
                  label={t.teams.role}
                  value={row.role}
                  onChange={(role) =>
                    void members.apply(
                      members.rows?.map((candidate) =>
                        candidate.user_id === row.user_id ? { ...candidate, role } : candidate,
                      ) ?? [],
                    )
                  }
                />
                <button
                  type="button"
                  className={SECONDARY}
                  onClick={() => {
                    if (window.confirm(t.teams.confirmRemoveMember(username))) {
                      void members.apply(members.rows?.filter((candidate) => candidate.user_id !== row.user_id) ?? []);
                    }
                  }}
                >
                  {t.teams.remove}
                </button>
              </div>
            );
          })}
        </div>

        <div className="mt-3 flex flex-wrap items-center gap-2">
          <select
            aria-label={t.teams.account}
            value={addMemberId}
            onChange={(e) => setAddMemberId(e.target.value)}
            className="h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
          >
            <option value="" disabled>
              {t.teams.pickAccount}
            </option>
            {memberCandidates.map((account) => (
              <option key={account.id} value={account.id}>
                {account.username}
              </option>
            ))}
          </select>
          <RoleSelect label={t.teams.role} value={addMemberRole} onChange={setAddMemberRole} />
          <button
            type="button"
            className={PRIMARY}
            disabled={addMemberId === "" || members.rows === null}
            onClick={() => {
              if (addMemberId === "" || members.rows === null) return;
              void members.apply([...members.rows, { user_id: addMemberId, role: addMemberRole }]);
              setAddMemberId("");
              setAddMemberRole("viewer");
            }}
          >
            {t.teams.add}
          </button>
        </div>
        <ErrorLine message={members.error} />
      </section>

      <section className={`${CARD} mt-6`}>
        <div className="flex items-center gap-2">
          <h2 className="text-sm font-medium text-fog">{t.teams.groups}</h2>
          {groups.saved && <span className="text-[13px] text-up">{t.teams.saved}</span>}
        </div>
        <p className="mt-1 text-[13px] text-drift">{t.teams.groupsHint}</p>

        <div className="mt-2 space-y-2">
          {groups.rows?.length === 0 && (
            <p className="text-[13px] text-drift">{t.teams.noGroups}</p>
          )}
          {groups.rows?.map((row, index) => (
            <div key={index} className="flex flex-wrap items-center gap-2">
              <span className="font-mono text-sm text-fog">{row.group}</span>
              <RoleSelect
                label={t.teams.role}
                value={row.role}
                onChange={(role) =>
                  void groups.apply(
                    groups.rows?.map((candidate, candidateIndex) =>
                      candidateIndex === index ? { ...candidate, role } : candidate,
                    ) ?? [],
                  )
                }
              />
              <button
                type="button"
                className={SECONDARY}
                onClick={() => {
                  if (window.confirm(t.teams.confirmRemoveGroup(row.group))) {
                    void groups.apply(groups.rows?.filter((_, candidateIndex) => candidateIndex !== index) ?? []);
                  }
                }}
              >
                {t.teams.remove}
              </button>
            </div>
          ))}
        </div>

        <div className="mt-3 flex flex-wrap items-center gap-2">
          <input
            aria-label={t.teams.group}
            value={addGroup}
            onChange={(e) => setAddGroup(e.target.value)}
            className={`${FIELD} sm:w-64`}
          />
          <RoleSelect label={t.teams.role} value={addGroupRole} onChange={setAddGroupRole} />
          <button
            type="button"
            className={PRIMARY}
            disabled={trimmedGroup === "" || groupAlreadyPresent || groups.rows === null}
            onClick={() => {
              if (trimmedGroup === "" || groupAlreadyPresent || groups.rows === null) return;
              void groups.apply([...groups.rows, { group: trimmedGroup, role: addGroupRole }]);
              setAddGroup("");
              setAddGroupRole("viewer");
            }}
          >
            {t.teams.add}
          </button>
        </div>
        <ErrorLine message={groups.error} />
      </section>

      <section className={`${CARD} mt-6`}>
        <TeamSources me={me} team={team} />
      </section>
    </div>
  );
}

export default function Teams({
  me,
  teamId,
  onOpen,
}: {
  me: Me;
  teamId: string | null;
  onOpen: (path: string) => void;
}) {
  if (teamId === null) {
    return <TeamList me={me} onOpen={onOpen} />;
  }
  return <TeamDetail me={me} teamId={teamId} onOpen={onOpen} />;
}
