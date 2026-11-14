import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { useI18n } from "./i18n";

const PROSE =
  "space-y-3 text-sm leading-relaxed [&_code]:rounded [&_code]:bg-deck-2 [&_code]:px-1 [&_ol]:list-decimal [&_ol]:pl-5 [&_pre]:overflow-x-auto [&_pre]:rounded [&_pre]:bg-deck-2 [&_pre]:p-3 [&_table]:block [&_table]:overflow-x-auto [&_td]:border [&_td]:border-rule [&_td]:px-2 [&_td]:py-1 [&_th]:border [&_th]:border-rule [&_th]:px-2 [&_th]:py-1 [&_th]:text-left [&_ul]:list-disc [&_ul]:pl-5";

type SectionKey =
  | "summary"
  | "timeline"
  | "rootCause"
  | "retainedLead"
  | "rejectedLeads"
  | "limits"
  | "question"
  | "suggestions"
  | "commands";

const SECTION_KEYS: Record<string, SectionKey> = {
  summary: "summary",
  timeline: "timeline",
  "root cause": "rootCause",
  "retained lead": "retainedLead",
  "rejected leads": "rejectedLeads",
  limits: "limits",
  "question for you": "question",
  suggestions: "suggestions",
  "commands for a human to run": "commands",
};

// Model output: a heading like "constructor" must not reach the object prototype.
const sectionKey = (heading: string): SectionKey | undefined => {
  const name = heading.trim().toLowerCase();
  return Object.hasOwn(SECTION_KEYS, name) ? SECTION_KEYS[name] : undefined;
};

const TIMELINE =
  "[&_ul]:list-none [&_ul]:pl-0 [&_ul]:border-l [&_ul]:border-rule [&_ul]:ml-1.5 [&_li]:relative [&_li]:pl-5 [&_li]:pb-3 [&_li]:before:absolute [&_li]:before:-left-[5px] [&_li]:before:top-1.5 [&_li]:before:h-2.5 [&_li]:before:w-2.5 [&_li]:before:rounded-full [&_li]:before:bg-signal [&_li]:before:content-[''] [&_li>strong]:block [&_li>strong]:text-xs [&_li>strong]:text-drift [&_li>strong]:font-normal";

const STYLE: Record<SectionKey, { wrapper?: string; body?: string }> = {
  summary: { body: "text-[15px] text-fog" },
  timeline: { body: TIMELINE },
  rootCause: { wrapper: "rounded-lg border border-signal/40 bg-signal/10 px-4 py-3" },
  retainedLead: { wrapper: "rounded-lg border border-up/40 bg-up/10 px-4 py-3" },
  rejectedLeads: { body: "text-drift" },
  limits: { body: "text-drift" },
  question: { wrapper: "rounded-lg border-2 border-signal bg-signal/15 px-4 py-3 text-fog" },
  suggestions: { wrapper: "rounded-lg border border-rule bg-deck-2/60 px-4 py-3" },
  commands: {},
};

function Body({
  markdown,
  className,
  onCite,
}: {
  markdown: string;
  className?: string;
  onCite: (evidenceId: number) => void;
}) {
  const { t: i18n } = useI18n();

  return (
    <div className={className ? `${PROSE} ${className}` : PROSE}>
      <Markdown
        remarkPlugins={[remarkGfm]}
        skipHtml
        disallowedElements={["img"]}
        components={{
          a: ({ href, children }) => {
            if (href?.startsWith("#unsupported-")) {
              return (
                <span
                  title={i18n.answer.unsupported}
                  aria-label={i18n.answer.unsupported}
                  className="mx-0.5 text-xs font-semibold text-down"
                >
                  {children}
                </span>
              );
            }
            if (href?.startsWith("#E-")) {
              const match = /^#E-(\d+)$/.exec(href);
              if (!match) return <span>{children}</span>;
              const id = Number(match[1]);
              const label = String(children);
              return (
                <button
                  type="button"
                  aria-label={/^\d+$/.test(label) ? i18n.answer.source(Number(label)) : undefined}
                  onClick={() => onCite(id)}
                  className="mx-0.5 rounded bg-signal/15 px-1 text-xs font-semibold text-signal hover:bg-signal/25"
                >
                  {children}
                </button>
              );
            }
            return (
              <a
                href={href}
                target="_blank"
                rel="noopener noreferrer"
                className="text-signal underline"
              >
                {children}
              </a>
            );
          },
        }}
      >
        {markdown}
      </Markdown>
    </div>
  );
}

export function Answer({
  text,
  sourceNumber,
  unsupported,
  onCite,
}: {
  text: string;
  sourceNumber: (evidenceId: number) => number | undefined;
  unsupported: number[];
  onCite: (evidenceId: number) => void;
}) {
  const { t: i18n } = useI18n();
  const linked = text.replace(/\[E-(\d+)\]/g, (_, raw: string) => {
    const id = Number(raw);
    const n = sourceNumber(id);
    return unsupported.includes(id) || n === undefined
      ? `[⚠E-${id}](#unsupported-E-${id})`
      : `[${n}](#E-${id})`;
  });

  const parts = linked.split(/^## +(.+?)\s*$/m);
  const hasKnown = parts.some((part, index) => index % 2 === 1 && sectionKey(part) !== undefined);

  if (!hasKnown) {
    return <Body markdown={linked} onCite={onCite} />;
  }

  const sections: { key?: SectionKey; title?: string; content: string }[] = [];
  const leading = parts[0] ?? "";

  if (leading.trim()) {
    sections.push({ content: leading });
  }

  for (let i = 1; i < parts.length; i += 2) {
    const heading = (parts[i] ?? "").trim();
    const content = parts[i + 1] ?? "";
    const key = sectionKey(heading);

    sections.push({
      key,
      title: key ? i18n.answer.sections[key] : heading,
      content,
    });
  }

  return (
    <div className="space-y-5">
      {sections.map((section, index) => {
        const style = section.key ? STYLE[section.key] : {};
        return (
          <section key={index} className={style.wrapper}>
            {section.title ? (
              <h3 className="mb-2 text-xs font-semibold uppercase tracking-wide text-drift">
                {section.title}
              </h3>
            ) : null}
            <Body markdown={section.content} className={style.body} onCite={onCite} />
          </section>
        );
      })}
    </div>
  );
}