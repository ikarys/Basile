import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { HttpError, putLocale } from "../api";
import { en, type Messages } from "./en";
import { fr } from "./fr";

export type Locale = "en" | "fr";

export const LOCALES: readonly Locale[] = ["en", "fr"];

export function resolveLocale(
  preference: string | null | undefined,
  languages: readonly string[],
): Locale {
  if (preference === "en" || preference === "fr") return preference;

  for (const language of languages) {
    const primary = language.split("-")[0]?.toLowerCase();
    if (primary === "en" || primary === "fr") return primary;
  }

  return "en";
}

type I18nContextValue = {
  t: Messages;
  locale: Locale;
  setLocale: (locale: Locale) => Promise<void>;
  formatDate: (date: Date | string, options?: Intl.DateTimeFormatOptions) => string;
  formatNumber: (value: number, options?: Intl.NumberFormatOptions) => string;
  errorMessage: (error: unknown) => string;
};

const I18nContext = createContext<I18nContextValue | null>(null);

export function LocaleProvider({
  preference,
  csrf,
  children,
}: {
  preference: string | null;
  csrf: string | null;
  children: ReactNode;
}) {
  const [locale, setLocaleState] = useState<Locale>(() =>
    resolveLocale(preference, navigator.languages ?? []),
  );

  useEffect(() => {
    setLocaleState(resolveLocale(preference, navigator.languages ?? []));
  }, [preference]);

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const setLocale = useCallback(
    async (nextLocale: Locale) => {
      if (csrf !== null) {
        try {
          await putLocale(csrf, nextLocale);
        } catch {
          // Keep the UI usable if the server cannot store the preference.
        }
      }

      setLocaleState(nextLocale);
    },
    [csrf],
  );

  const value = useMemo<I18nContextValue>(() => {
    const t = locale === "en" ? en : fr;

    return {
      t,
      locale,
      setLocale,
      formatDate: (date, options) =>
        new Intl.DateTimeFormat(
          locale,
          options ?? { dateStyle: "medium", timeStyle: "short" },
        ).format(date instanceof Date ? date : new Date(date)),
      formatNumber: (value, options) => new Intl.NumberFormat(locale, options).format(value),
      errorMessage: (error) => {
        if (
          error instanceof HttpError &&
          error.code !== undefined &&
          Object.hasOwn(t.errors, error.code)
        ) {
          return t.errors[error.code as keyof typeof t.errors];
        }

        return t.errors.unknown;
      },
    };
  }, [locale, setLocale]);

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  const context = useContext(I18nContext);

  if (!context) {
    throw new Error("useI18n must be used within a LocaleProvider");
  }

  return context;
}
