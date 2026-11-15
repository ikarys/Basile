import { useEffect, useState } from "react";
import { decideProposal, fetchProposals, type Proposal, type ProposalStatus } from "./api";
import { useI18n } from "./i18n";

const BUTTON = "rounded-md border border-rule px-2 py-0.5 text-[13px] text-fog hover:bg-deck-2 disabled:opacity-50";

export default function Proposals({ csrf, onOpen }: { csrf: string; onOpen: (path: string) => void }) {
  const { t, formatDate, errorMessage } = useI18n();
  const [status, setStatus] = useState<ProposalStatus>("pending");
  const [proposals, setProposals] = useState<Proposal[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    const controller = new AbortController();
    setProposals(null);
    setError(null);
    fetchProposals({ status }, controller.signal).then(
      (items) => {
        setProposals(items);
      },
      (failure) => {
        if (!controller.signal.aborted) {
          setError(`${t.proposals.loadError} ${errorMessage(failure)}`);
        }
      },
    );
    return () => controller.abort();
    // errorMessage changes with the locale only; refetching then would be noise.
  }, [status, reload]);

  const decide = async (id: string, decision: "approve" | "reject") => {
    if (busyId) return;
    if (decision === "reject" && !window.confirm(t.proposals.rejectConfirm)) return;
    setBusyId(id);
    setError(null);
    try {
      await decideProposal(csrf, id, decision);
      setReload((count) => count + 1);
    } catch (failure) {
      setError(`${t.proposals.decideError} ${errorMessage(failure)}`);
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div>
      <h1 className="font-display text-2xl">{t.proposals.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.proposals.description}</p>
      {error && (
        <p role="alert" className="mt-4 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
          {error}
        </p>
      )}
      <div className="mt-4 flex items-center gap-2">
        <label htmlFor="proposal-status" className="text-sm text-drift">
          {t.proposals.status}
        </label>
        <select
          id="proposal-status"
          value={status}
          onChange={(event) => setStatus(event.target.value as ProposalStatus)}
          className="rounded-md border border-rule bg-deck px-2 py-1 text-sm text-fog"
        >
          <option value="pending">{t.proposals.statusPending}</option>
          <option value="approved">{t.proposals.statusApproved}</option>
          <option value="rejected">{t.proposals.statusRejected}</option>
        </select>
      </div>
      <p className="mt-4 text-sm text-drift">{t.proposals.applyNote}</p>
      {proposals?.length === 0 && <p className="mt-6 text-sm text-drift">{t.proposals.empty}</p>}
      {proposals && proposals.length > 0 && (
        <div className="mt-6 overflow-x-auto rounded-xl border border-rule bg-deck/40">
          <table className="w-full text-left text-sm">
            <thead className="text-[13px] text-drift">
              <tr>
                <th className="px-4 py-2 font-normal">{t.proposals.suggestion}</th>
                <th className="px-4 py-2 font-normal">{t.proposals.reason}</th>
                <th className="px-4 py-2 font-normal">{t.proposals.team}</th>
                <th className="px-4 py-2 font-normal">{t.proposals.case}</th>
                <th className="px-4 py-2 font-normal">{t.proposals.date}</th>
                <th className="px-4 py-2 font-normal">{t.proposals.decidedBy}</th>
              </tr>
            </thead>
            <tbody>
              {proposals.map((proposal) => (
                <tr key={proposal.id} className="border-t border-rule hover:bg-deck-2">
                  <td className="px-4 py-2">
                    {proposal.kind === "label_suggestion" ? (
                      <>
                        <div>
                          <code className="rounded bg-deck-2 px-1 py-0.5 text-[12px] text-fog">
                            {proposal.payload.key}={proposal.payload.value}
                          </code>{" "}
                          {t.proposals.on} {proposal.payload.target}
                        </div>
                        <div className="text-drift">{proposal.payload.source}</div>
                      </>
                    ) : proposal.kind === "setting_change" ? (
                      <>
                        <div>
                          {t.advanced.settings[proposal.payload.key as keyof typeof t.advanced.settings]?.label ??
                            proposal.payload.key}
                        </div>
                        <div className="text-drift">
                          {t.proposals.settingChange(proposal.payload.current, proposal.payload.value)}
                        </div>
                      </>
                    ) : proposal.kind === "superintendent" ? (
                      <>
                        <div>
                          {t.proposals.aliasActions[proposal.payload.action]}: {proposal.payload.entity}
                        </div>
                        <div className="text-drift">
                          {proposal.payload.source}{" "}
                          <code className="rounded bg-deck-2 px-1 py-0.5 text-[12px] text-fog">
                            {proposal.payload.selector}
                          </code>
                        </div>
                      </>
                    ) : (
                      <>
                        <div>{proposal.payload.suggestion}</div>
                        <div className="text-drift">
                          {t.proposals.rule}{" "}
                          <code className="rounded bg-deck-2 px-1 py-0.5 text-[12px] text-fog">
                            {proposal.payload.alertname}
                          </code>{" "}
                          · {t.proposals.changes[proposal.payload.change]}
                        </div>
                      </>
                    )}
                  </td>
                  <td className="px-4 py-2 text-drift">
                    {proposal.kind === "superintendent"
                      ? t.proposals.aliasFigures(proposal.payload.hits, proposal.payload.misses_in_a_row)
                      : proposal.payload.reason}
                  </td>
                  <td className="px-4 py-2 text-drift">
                    {proposal.team_id === null ? t.proposals.platform : proposal.team_name ?? "—"}
                  </td>
                  <td className="px-4 py-2">
                    {proposal.case_id ? (
                      <a
                        href={`/cases/${proposal.case_id}`}
                        onClick={(event) => {
                          event.preventDefault();
                          onOpen(`/cases/${encodeURIComponent(proposal.case_id ?? "")}`);
                        }}
                        className="text-fog hover:text-signal"
                      >
                        {t.proposals.openCase}
                      </a>
                    ) : null}
                  </td>
                  <td className="whitespace-nowrap px-4 py-2 text-drift">
                    {formatDate(
                      proposal.status === "pending" ? proposal.created_at : proposal.decided_at ?? proposal.created_at,
                    )}
                  </td>
                  <td className="px-4 py-2">
                    {proposal.status === "pending" ? (
                      <div className="flex gap-2">
                        <button
                          type="button"
                          className={BUTTON}
                          disabled={busyId === proposal.id}
                          onClick={() => decide(proposal.id, "approve")}
                        >
                          {t.proposals.approve}
                        </button>
                        <button
                          type="button"
                          className={BUTTON}
                          disabled={busyId === proposal.id}
                          onClick={() => decide(proposal.id, "reject")}
                        >
                          {t.proposals.reject}
                        </button>
                      </div>
                    ) : (
                      <span className="text-drift">{proposal.decided_by ?? "—"}</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
