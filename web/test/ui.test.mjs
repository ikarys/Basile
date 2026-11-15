import { readFileSync } from "node:fs";
import { test } from "node:test";
import assert from "node:assert/strict";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

const app = read("../src/App.tsx");
const signIn = read("../src/SignIn.tsx");
const history = read("../src/History.tsx");
const fr = read("../src/i18n/fr.ts");
const en = read("../src/i18n/en.ts");

test("the brand reads « Basile » with a capital in the shell and on sign-in", () => {
  for (const [name, source] of [
    ["App.tsx", app],
    ["SignIn.tsx", signIn],
  ]) {
    assert.match(source, /Basile/, `${name}: brand must use a capital B`);
    assert.doesNotMatch(
      source,
      /basile/,
      `${name}: lowercase brand must be gone`,
    );
  }
});

test("the user-facing section is labelled « Bureau » in both locales", () => {
  assert.match(fr, /everyone:\s*"Bureau"/, "fr: nav label must be « Bureau »");
  assert.match(en, /everyone:\s*"Workspace"/, "en: nav label must be « Workspace »");
  assert.doesNotMatch(fr, /"Tout le monde"/, "fr: « Tout le monde » must be gone");
});

test("the sidebar shows About with the build version in the footer card", () => {
  const aside = app.indexOf('className="fixed inset-y-0 left-0');
  assert.notEqual(aside, -1, "desktop sidebar must exist");

  const userBox = app.lastIndexOf("UserButton");
  assert.ok(userBox > aside, "user box must be inside the sidebar");

  const version = app.indexOf("t.about.version", aside);
  assert.ok(
    version > -1 && version > userBox,
    "sidebar must render the build version (t.about.version with me.version) on the about line below the user row",
  );
  assert.ok(app.includes("me.version"), "version must come from me.version");
});

test("the history page offers a delete button to administrators only", () => {
  assert.match(
    history,
    /deleteCase/,
    "History.tsx: must call the deleteCase API to remove a row",
  );
  assert.match(
    history,
    /isAdmin/,
    "History.tsx: the delete button must be gated on isAdmin",
  );
});
