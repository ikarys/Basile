import type { Me } from "./api";
import { useI18n } from "./i18n";

export default function About({ me }: { me: Me }) {
  const { t } = useI18n();
  return (
    <section className="flex flex-col items-center py-12 text-center">
      <img src="/basile.png" alt="" width={256} height={256} className="h-64 w-64 rounded-xl" />
      <h1 className="mt-6 font-display text-3xl">Basile</h1>
      <p className="mt-2 max-w-md text-sm text-drift">{t.about.tagline}</p>
      <p className="mt-6 text-[13px] text-drift">{t.about.version(me.version)}</p>
    </section>
  );
}
