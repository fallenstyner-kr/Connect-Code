# In-process PPTX/XLSX export (2026-08-05)

Implements GUI_Plan 40 with the routing inverted: the plan delegated Office
export to managed MCP sidecars, and this brings the work into the codebase
instead, per the instruction to pull the MCP functionality inside as far as
possible.

## Why the routing changed

GUI_Plan 40 §0 forbade advertising PPTX/XLSX until a chain of conditions could
be guaranteed: a packaged sidecar, a matching SHA-256, user activation, a
Windows/Office/interactive-session preflight, a zone attestation, and a
`tools/list` inventory check. Every link is a way for "내보내기" to do nothing,
and the chain was never built — `BuiltinMcpCatalog` named `connect-mcp-ppt` and
`connect-mcp-excel`, commands no packaging step produces, so resolving one would
have run whatever answered to that name on `PATH`.

PPTX and XLSX are ZIP containers of XML parts. Writing them directly removes
the entire chain rather than implementing it:

| GUI_Plan 40 requirement | Status after this change |
| --- | --- |
| §4 sidecar packaging / supply chain | not needed — nothing to package |
| §5 install, activation, preflight | not needed — nothing to install |
| §6 process broker, Job Object, no-network attestation | not needed — no child process |
| §7.3 PowerPoint COM, Protected View, `RPC_E_CALL_REJECTED` | not needed — no COM |
| §8.1 Excel session binding, add-in exclusion | not needed — no Excel |
| §7.4 / §8.4 output validation before commit | implemented (`ooxmlValidator.ts`) |
| §8.3 external-link / connection detection | implemented, and the writers cannot emit one |
| §9 destination handling, atomic commit, no path to renderer | inherited from the existing agent export path |

## What was added

| File | Role |
| --- | --- |
| `src/cowork/office/ooxmlZip.ts` | ZIP writer: CRC-32, local + central headers, deflate or store |
| `src/cowork/office/ooxmlValidator.ts` | Post-write check: PK magic, required parts, forbidden parts, external relationships |
| `src/cowork/document/export/pptxExport.ts` | `CoworkDocumentV1` → slides, with the master/layout/theme PowerPoint requires |
| `src/cowork/document/export/xlsxExport.ts` | tables → worksheets, narrative blocks → a leading sheet |

No dependency was added. A ZIP is a documented format and `node:zlib` supplies
DEFLATE; pulling in an archive or an OOXML library would have re-introduced the
supply chain the in-process route exists to remove.

### Host neutrality

The first draft used Node `Buffer` and failed the root typecheck. `src/` is
deliberately host-neutral: `src/types/node-shim.d.ts` shims Node globals down to
a narrow surface so engine code cannot quietly depend on a Node-only API. The
writer was rewritten on `Uint8Array` + `DataView` + `TextEncoder`, and the shim
gained a two-function `node:zlib` declaration (`deflateRawSync`,
`inflateRawSync`) — consistent with the existing `node:crypto` and `node:fs`
entries, and available in every host that runs this code.

## Document mapping

**PPTX** — a level-1 or level-2 heading starts a slide and becomes its title;
the blocks under it become body lines. Deeper headings stay in the body, or a
document with h4 subsections would produce a deck of near-empty slides. Tables
and images are named rather than rendered (`[표 3행]`, `[이미지: …]`) so the deck
does not silently misrepresent the document.

**XLSX** — each table becomes a worksheet with its header row frozen;
everything else becomes rows on a leading "문서" sheet, so a document with no
tables still exports something meaningful.

### Cells are never formulas

Every cell is written as an inline string, and a value starting with `=`, `+`,
`-` or `@` additionally gets a leading apostrophe. The inline-string type alone
is not enough: the moment the cell is copied, or the file passes through a
converter that infers types, a leading `=` becomes a formula. Model-authored
text evaluated by the reader's spreadsheet is a CSV-injection vector aimed at
whoever opens the file.

## What was removed

- `ppt-mcp` / `excel-mcp` from `BUILTIN_MCP_CATALOG` and
  `BUILTIN_MCP_CAPABILITIES`. A capability manifest declares
  `executableRequired` and `healthCheckRequired`; leaving them would tell the
  router that PPTX/XLSX depend on an installed sidecar and a passing health
  check, making an always-available feature look conditional.
- `MCP_RENDERED_EXPORT_FORMATS` is now empty. The constant stays as the routing
  seam so a future delegated format cannot be added by editing a condition
  somewhere in the agent.
- The `exportCoworkArtifact` Office branch. PPTX/XLSX take the same path as
  md/html/docx and inherit its overwrite, deadline and cancellation behaviour.

`src/cowork/business/McpOfficeExportService.ts` was left in place at the time,
unreachable from the export path. It was **deleted on 2026-08-06**: nothing
imported it, and it carried the `selectOfficeExportTool` name heuristic that
Plan 40 §3.3 required removed from the release. Keeping a module whose whole
behaviour is "run whichever tool on PATH happens to match one of these names"
costs more in the risk of it being rewired than it returns as reference.

## Verification

| Check | Result |
| --- | --- |
| `npm run typecheck` (root) | pass |
| `npm run cowork:typecheck` | pass |
| `npm run desktop:typecheck` | pass |
| root `npm test` | 1224 pass / 0 fail |
| desktop unit / component / contract / security | 564 / 77 / 20 / 5 pass |

`test/cowork-office-export.test.ts` (17) reads the finished packages with an
independent ZIP reader rather than calling back into the writer — a test that
parsed the archive with the code that produced it would pass for any
self-consistent byte layout, including a wrong one. CRC-32 is pinned against
the published check value for `"123456789"` (`0xCBF43926`).

### Two tests were too weak to keep

Falsification found both:

- **The external-relationship check could not fail.** It scanned the packaged
  bytes for `TargetMode="External"`, but relationship parts are deflated, so
  the string is never present whether or not the relationship is. The validator
  now inflates each `.rels` part and reads it.
- **The slide-relationship test passed under a real collision.** It matched
  `Id="rIdN"[^>]*Target="slides/…"` against the raw XML; with duplicated ids
  both entries remain in the string, so the regex found the slide one and
  ignored that the same id also pointed at the slide master. It now parses the
  relationship table into a map and asserts id uniqueness.

## Not done

- **No file was opened in PowerPoint or Excel.** The packages are validated
  structurally and read back part by part; that they render as intended in the
  real applications is unverified.
- Images are named, not embedded. Embedding needs a picture part plus a
  `drawing` relationship per slide.
- Text marks (bold/italic/link) are flattened to plain runs.
- GUI_Plan 40 §9.1's move of the exporter into a main-process host service was
  not made: with no sidecar to own, the agent path already satisfies the
  ownership rule that motivated it.
