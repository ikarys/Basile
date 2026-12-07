import { useI18n } from "./i18n";

/** What stops a team from being usable yet, each with where to fix it. Null means not known yet. */
export default function TeamSetupNotice({
  noPeople,
  noSource,
  noMap,
  onOpen,
}: {
  noPeople: boolean | null;
  noSource: boolean | null;
  noMap: boolean | null;
  onOpen: (path: string) => void;
}) {
  const { t } = useI18n();
  const items = [
    noPeople && t.teams.missingPeople,
    noSource && t.teams.missingSource,
    noMap && t.teams.missingMap,
  ].filter(Boolean);
  if (items.length === 0) return null;

  return (
    <div className="mt-4 rounded-md border border-rule bg-deck/40 px-3 py-2 text-[13px] text-fog">
      <p className="text-drift">{t.teams.missingTitle}</p>
      <ul className="mt-1 list-disc space-y-0.5 pl-5">
        {items.map((item) => (
          <li key={String(item)}>{item}</li>
        ))}
      </ul>
      {noMap && (
        <a
          href="/admin/map"
          onClick={(event) => {
            event.preventDefault();
            onOpen("/admin/map");
          }}
          className="mt-1 inline-block text-drift hover:text-fog"
        >
          {t.teams.missingMapLink}
        </a>
      )}
    </div>
  );
}
