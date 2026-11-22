/**
 * One place that decides what scheme a link href is recorded under.
 *
 * `markdownImport` and `htmlImport` each carried the same three-way guess
 * inline, and both got anchors wrong the same way: anything that was not
 * `mailto:` or `http://` was written down as `https`, so `#section` was
 * persisted as an https link. The validator inspects `scheme`, not `href`, so a
 * wrong guess here is a wrong answer everywhere downstream.
 *
 * ## This is a classifier, not a gate
 *
 * It says what a href *is*; it does not decide whether the href is allowed to
 * exist. Safety happens earlier — `CoworkContentService` runs
 * `sanitizeMarkdown`/`sanitizeHtml` before either importer sees the text, and
 * `docxToCoworkDocument` calls `sanitizeHtml` itself — and again later, at the
 * editor boundary, where `parseAllowedLinkHref` re-checks every href in both
 * directions. Anything hostile has already been rewritten to `#` by the time
 * this function runs.
 *
 * The `https` fallback is still a guess, and it is deliberately kept rather than
 * widened: a href that reaches here with some other shape is one the sanitizer
 * judged safe (relative paths, `ftp://`), and calling it https keeps the mark
 * inside the contract without inventing a new meaning for it.
 */
import type { AllowedLinkScheme } from "../contracts/document.js";

export function linkSchemeOf(href: string): AllowedLinkScheme {
  if (href.startsWith("#")) return "fragment";
  if (href.startsWith("mailto:")) return "mailto";
  if (href.startsWith("http://")) return "http";
  return "https";
}
