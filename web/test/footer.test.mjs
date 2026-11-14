import { readFileSync } from "node:fs";
import { test } from "node:test";
import assert from "node:assert/strict";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

const app = read("../src/App.tsx");

const aside = app.match(/<aside\b[\s\S]*?<\/aside>/)?.[0] ?? "";
const header = app.match(/<header\b[\s\S]*?<\/header>/)?.[0] ?? "";

// A leaf div is a div that contains no nested div; the footer card and the
// old about card are both leaves in App.tsx.
const leafDivs = [
  ...aside.matchAll(/<div\b[^>]*>(?:(?<!<\/div>)[\s\S])*?<\/div>/g),
].map((m) => m[0]);

const standaloneAboutCard = leafDivs.some(
  (div) =>
    /rounded/.test(div) &&
    /border/.test(div) &&
    /nav\.about/.test(div) &&
    !/<UserButton/.test(div),
);

test("the sidebar footer is one card: user row on top, about line below", () => {
  assert.ok(aside, "the sidebar <aside> must exist");
  assert.match(aside, /<UserButton/, "the sidebar must keep the user row");
  assert.match(aside, /nav\.about/, "the sidebar must keep the about line");
  assert.ok(
    !standaloneAboutCard,
    "the about line must not live in a card of its own; it belongs to the user card",
  );
  assert.ok(
    aside.lastIndexOf("nav.about") > aside.lastIndexOf("<UserButton"),
    "the about line must sit below the user row in the sidebar footer",
  );
});

test("the about line reads as a link to the page, not as plain text", () => {
  const link = [...aside.matchAll(/<a\b[^>]*>[\s\S]*?nav\.about[\s\S]*?<\/a>/g)]
    .map((m) => m[0])
    .join("\n");
  assert.ok(link, "the about line must be a real <a> element in the sidebar footer");
  assert.match(
    link,
    /underline/,
    "the about line must be underlined so it reads as a link",
  );
  assert.match(link, /<svg/, "the about link must carry a visual indicator");
  assert.match(
    link,
    /hover:/,
    "the about link must have a distinct hover state",
  );
  assert.match(
    link,
    /about\.version/,
    "the version must sit on the about line",
  );
});

test("the footer card does not clip the user menu", () => {
  const footer = aside.slice(aside.lastIndexOf("<UserButton")) ?? "";
  assert.doesNotMatch(
    footer,
    /overflow-hidden/,
    "the footer card must not use overflow-hidden: the menu opens above it",
  );
});

test("the user menu keeps its toggle and sign-out wiring", () => {
  assert.match(
    aside,
    /<UserButton\b[\s\S]*?menuOpen[\s\S]*?onSignOut[\s\S]*?\/>/,
    "the sidebar must keep the user menu wiring",
  );
});

test("the mobile header gains no about line", () => {
  assert.ok(header, "the <header> must exist");
  assert.doesNotMatch(
    header,
    /nav\.about/,
    "the about line must stay in the sidebar only",
  );
});
