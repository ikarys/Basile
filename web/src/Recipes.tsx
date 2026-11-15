import { useCallback, useEffect, useState } from "react";
import { createRecipe, deleteRecipe, fetchRecipes, HttpError, updateRecipe, type Me, type RecipeView } from "./api";
import { useI18n } from "./i18n";

const ALERT = "rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog";
const BUTTON = "rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck disabled:opacity-50";
const PRIMARY = "rounded-md bg-signal px-4 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50";
const BADGE = "rounded-full border border-rule px-2 py-0.5 text-[11px] text-drift";
const BADGE_DOWN = "rounded-full border border-down/40 bg-down/10 px-2 py-0.5 text-[11px] text-down";
const TEXTAREA = "mt-2 w-full rounded-md border border-rule bg-harbor px-3 py-2 font-mono text-sm text-fog focus:border-signal";

type EditorState = { mode: "add" } | { mode: "edit"; recipe: RecipeView };

function RecipeRow({
  recipe,
  busy,
  onToggle,
  onEdit,
  onReset,
  onDelete,
}: {
  recipe: RecipeView;
  busy: boolean;
  onToggle: () => void;
  onEdit: () => void;
  onReset: () => void;
  onDelete: () => void;
}) {
  const { t } = useI18n();
  const a = t.recipes;
  const kind = recipe.kind === "metrics" ? a.metrics : recipe.kind === "logs" ? a.logs : a.invalid;

  return (
    <li className="flex flex-wrap items-center gap-3 border-t border-rule py-4 first:border-t-0">
      <span className="font-mono text-sm text-fog">{recipe.id}</span>
      <span className="flex flex-wrap gap-1">
        <span className={recipe.kind ? BADGE : BADGE_DOWN}>{kind}</span>
        {recipe.builtin && <span className={BADGE}>{a.builtin}</span>}
        {recipe.builtin && recipe.edited && <span className={BADGE}>{a.edited}</span>}
        {!recipe.enabled && <span className={BADGE}>{a.disabled}</span>}
      </span>
      <span className="ml-auto flex flex-wrap gap-2">
        <button type="button" disabled={busy} onClick={onToggle} className={BUTTON}>
          {recipe.enabled ? a.disable : a.enable}
        </button>
        <button type="button" disabled={busy} onClick={onEdit} className={BUTTON}>
          {a.edit}
        </button>
        {recipe.builtin && recipe.edited && (
          <button type="button" disabled={busy} onClick={onReset} className={BUTTON}>
            {a.reset}
          </button>
        )}
        {!recipe.builtin && (
          <button type="button" disabled={busy} onClick={onDelete} className={BUTTON}>
            {a.delete}
          </button>
        )}
      </span>
    </li>
  );
}

export default function Recipes({ me }: { me: Me }) {
  const { t, errorMessage } = useI18n();
  const a = t.recipes;
  const [recipes, setRecipes] = useState<RecipeView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reason, setReason] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [yaml, setYaml] = useState("");
  const [enabled, setEnabled] = useState(true);

  const load = useCallback(
    (signal?: AbortSignal) =>
      fetchRecipes(signal).then(
        (next) => {
          setRecipes(next);
          setError(null);
          setReason(null);
        },
        (failure) => {
          if (!signal?.aborted) {
            setError(`${a.loadError} ${errorMessage(failure)}`);
            setReason(null);
          }
        },
      ),
    // The strings change with the locale only; refetching then would be noise.
    [],
  );

  useEffect(() => {
    const controller = new AbortController();
    void load(controller.signal);
    return () => controller.abort();
  }, [load]);

  const openAdd = () => {
    setEditor({ mode: "add" });
    setYaml("");
    setEnabled(true);
    setError(null);
    setReason(null);
  };

  const openEdit = (recipe: RecipeView) => {
    setEditor({ mode: "edit", recipe });
    setYaml(recipe.yaml);
    setEnabled(recipe.enabled);
    setError(null);
    setReason(null);
  };

  const closeEditor = () => {
    setEditor(null);
    setError(null);
    setReason(null);
  };

  const fail = (failure: unknown) => {
    setError(errorMessage(failure));
    setReason(failure instanceof HttpError && failure.reason ? failure.reason : null);
  };

  const save = async () => {
    if (!editor) return;
    setBusy(true);
    setError(null);
    setReason(null);
    try {
      if (editor.mode === "add") {
        await createRecipe(me.csrf_token, yaml, enabled);
      } else {
        const { recipe } = editor;
        const untouched = recipe.builtin && !recipe.edited && yaml === recipe.yaml;
        await updateRecipe(me.csrf_token, recipe.id, untouched ? null : yaml, enabled);
      }
      await load();
      setEditor(null);
    } catch (failure) {
      fail(failure);
    } finally {
      setBusy(false);
    }
  };

  const toggle = async (recipe: RecipeView) => {
    setBusy(true);
    setError(null);
    setReason(null);
    try {
      await updateRecipe(me.csrf_token, recipe.id, recipe.builtin && !recipe.edited ? null : recipe.yaml, !recipe.enabled);
      await load();
    } catch (failure) {
      fail(failure);
    } finally {
      setBusy(false);
    }
  };

  const reset = async (recipe: RecipeView) => {
    if (!window.confirm(a.resetConfirm)) return;
    setBusy(true);
    setError(null);
    setReason(null);
    try {
      await updateRecipe(me.csrf_token, recipe.id, null, recipe.enabled);
      await load();
    } catch (failure) {
      fail(failure);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (recipe: RecipeView) => {
    if (!window.confirm(a.deleteConfirm)) return;
    setBusy(true);
    setError(null);
    setReason(null);
    try {
      await deleteRecipe(me.csrf_token, recipe.id);
      await load();
    } catch (failure) {
      fail(failure);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="font-display text-2xl tracking-tight">{a.title}</h1>
          <p className="mt-1 text-sm text-drift">{a.description}</p>
        </div>
        <button type="button" disabled={busy} onClick={openAdd} className={PRIMARY}>
          {a.add}
        </button>
      </div>

      {error && (
        <div role="alert" className={`mt-4 ${ALERT}`}>
          <p>{error}</p>
          {reason && (
            <pre className="mt-2 overflow-x-auto whitespace-pre-wrap rounded bg-harbor p-2 font-mono text-[12px] text-fog">
              {reason}
            </pre>
          )}
        </div>
      )}

      {editor && (
        <section className="mt-4 rounded-xl border border-rule bg-deck/40 p-5">
          <h2 className="font-display text-lg tracking-tight">
            {editor.mode === "add" ? a.add : a.edit}
          </h2>
          <label htmlFor="recipe-yaml" className="mt-3 block text-sm text-fog">
            {a.yaml}
          </label>
          <textarea
            id="recipe-yaml"
            rows={20}
            value={yaml}
            onChange={(e) => setYaml(e.target.value)}
            placeholder={a.yamlPlaceholder}
            spellCheck={false}
            className={TEXTAREA}
          />
          <label className="mt-3 flex items-center gap-2 text-sm text-fog">
            <input
              type="checkbox"
              checked={enabled}
              onChange={(e) => setEnabled(e.target.checked)}
              className="h-4 w-4 rounded border-rule bg-harbor text-signal"
            />
            {a.enabled}
          </label>
          <div className="mt-4 flex gap-2">
            <button type="button" disabled={busy} onClick={() => void save()} className={PRIMARY}>
              {a.save}
            </button>
            <button type="button" disabled={busy} onClick={closeEditor} className={BUTTON}>
              {a.cancel}
            </button>
          </div>
        </section>
      )}

      {recipes && recipes.length > 0 && (
        <ul className="mt-6 rounded-xl border border-rule bg-deck/40 px-5">
          {recipes.map((recipe) => (
            <RecipeRow
              key={recipe.id}
              recipe={recipe}
              busy={busy}
              onToggle={() => void toggle(recipe)}
              onEdit={() => openEdit(recipe)}
              onReset={() => void reset(recipe)}
              onDelete={() => void remove(recipe)}
            />
          ))}
        </ul>
      )}
    </div>
  );
}
