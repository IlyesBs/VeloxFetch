// Finding a setting: the words typed are looked for in what the Settings page shows (titles, explanations, labels, choices),
// in the user's language, so a new setting is found without being listed anywhere.

/** Text as it is compared: no capitals, no accents or Arabic vowel signs, and the Arabic letters people mix up are one. */
export function plain(text: string): string {
  return text
    .normalize("NFKD")
    .replace(/[\u0300-\u036f\u064b-\u065f\u0670\u0640]/g, "")
    .toLowerCase()
    .replace(/ı/g, "i")
    .replace(/ß/g, "ss")
    .replace(/[أإآٱ]/g, "ا")
    .replace(/ى/g, "ي")
    .replace(/ة/g, "ه")
    .replace(/\s+/g, " ")
    .trim();
}

/** Every word typed is somewhere in the text (in any order). Nothing typed: everything matches. */
export function matches(text: string, query: string): boolean {
  const words = plain(query).split(" ").filter(Boolean);
  if (words.length === 0) return true;
  const hay = plain(text);
  return words.every((w) => hay.includes(w));
}

/** What a settings card says: its text, and the labels that are not text (placeholders, names for screen readers). */
export function cardText(card: Element): string {
  const extra = [...card.querySelectorAll("[aria-label], [placeholder], [title]")].flatMap((el) => [el.getAttribute("aria-label"), el.getAttribute("placeholder"), el.getAttribute("title")]);
  // textContent runs neighbours together ("Speed" + "Limit"): a space between the pieces.
  const pieces: string[] = [];
  const walk = card.ownerDocument.createTreeWalker(card, NodeFilter.SHOW_TEXT);
  while (walk.nextNode()) pieces.push(walk.currentNode.textContent ?? "");
  return [...pieces, ...extra.filter((x): x is string => !!x)].join(" ");
}
