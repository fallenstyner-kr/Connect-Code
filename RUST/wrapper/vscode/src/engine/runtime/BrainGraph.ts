import type { BrainNote } from "./OkfVaultStore.js";

/**
 * Plan 13 extension, extended by Plan 90 — Second Brain graphify.
 *
 * Builds a knowledge graph from vault notes: nodes are notes, edges come from TWO link forms that
 * both resolve to the same OKF concept-id addressing —
 *   - `[[wiki-links]]` (Obsidian-native, resolved by title), and
 *   - OKF bundle-relative markdown links `[text](/concepts/id)` (resolved by id, falling back to the
 *     link text matching a title) — so the graph is complete even in a vault where
 *     `obsidian.emitWikilinks` is off and only the OKF link form was written.
 * Optionally augmented with `semantic` edges (notes whose embedding vectors are highly similar even
 * without an explicit link). Pure/in-memory and dependency-free; renderers emit text, Mermaid (renders
 * as a diagram in the VSIX webview and most markdown viewers), or Graphviz DOT.
 */

export interface BrainGraphNode {
  id: string;
  title: string;
  tags: string[];
  /** Undirected degree (link + semantic edges incident on this node). */
  degree: number;
}

export interface BrainGraphEdge {
  from: string;
  to: string;
  kind: "link" | "semantic";
}

export interface BrainGraph {
  nodes: BrainGraphNode[];
  edges: BrainGraphEdge[];
}

export interface BrainGraphMetrics {
  nodeCount: number;
  edgeCount: number;
  linkEdges: number;
  semanticEdges: number;
  /** Most-connected notes, highest degree first. */
  hubs: Array<{ title: string; degree: number }>;
  /** Titles of notes with no edges. */
  orphans: string[];
  /** Number of connected components (undirected). */
  components: number;
}

const WIKILINK_RE = /\[\[([^\]]+)\]\]/g;
// OKF bundle-relative or relative markdown links: `[text](/concepts/id)` or `[text](path/to/id.md)`.
// Restricted to hrefs starting with `/` or ending in `.md`, and excluded when preceded by `!` (image
// embed syntax), so ordinary external/image links (`[foo](https://example.com)`, `![alt](/img.png)`)
// are never mistaken for a concept cross-link.
const OKF_LINK_RE = /(?<!!)\[([^\]]+)\]\((\/[^)\s]+|(?!https?:\/\/)[^)\s]+\.md)\)/g;

/** Extract `[[wiki-link]]` targets from a note body, supporting `[[Title|alias]]` (target = before `|`). */
export function extractWikiLinks(body: string): string[] {
  const links: string[] = [];
  for (const match of body.matchAll(WIKILINK_RE)) {
    const target = match[1].split("|")[0].trim();
    if (target) links.push(target);
  }
  return links;
}

/** Extract OKF bundle-relative markdown links from a note body as `{ text, href }`, where `href` is
 * normalized to concept-id form (leading `/` and trailing `.md` stripped). */
export function extractOkfLinks(body: string): Array<{ text: string; href: string }> {
  const links: Array<{ text: string; href: string }> = [];
  for (const match of body.matchAll(OKF_LINK_RE)) {
    const href = match[2].replace(/^\//, "").replace(/\.md$/, "");
    if (href) links.push({ text: match[1].trim(), href });
  }
  return links;
}

/**
 * Build the knowledge graph. Edges connect a note to each existing note it links to, resolved two
 * ways: `[[wiki-links]]` by title (case-insensitive), and OKF markdown links by concept id first,
 * falling back to the link text matching a title. Dangling links (no matching note) and self-links
 * are dropped. Directed edges are deduped; degree is counted undirected.
 */
export function buildBrainGraph(notes: BrainNote[]): BrainGraph {
  const byTitle = new Map<string, BrainNote>();
  const byId = new Map<string, BrainNote>();
  for (const note of notes) {
    byTitle.set(note.title.toLowerCase(), note);
    byId.set(note.id, note);
  }
  const nodes = new Map<string, BrainGraphNode>();
  for (const note of notes) nodes.set(note.id, { id: note.id, title: note.title, tags: note.tags, degree: 0 });
  const edges: BrainGraphEdge[] = [];
  const seen = new Set<string>();
  const addEdge = (from: string, to: BrainNote | undefined): void => {
    if (!to || to.id === from) return;
    const key = `${from}->${to.id}`;
    if (seen.has(key)) return;
    seen.add(key);
    edges.push({ from, to: to.id, kind: "link" });
  };
  for (const note of notes) {
    for (const link of extractWikiLinks(note.body)) addEdge(note.id, byTitle.get(link.toLowerCase()));
    for (const link of extractOkfLinks(note.body)) addEdge(note.id, byId.get(link.href) ?? byTitle.get(link.text.toLowerCase()));
  }
  applyDegrees(nodes, edges);
  return { nodes: [...nodes.values()].sort((a, b) => a.title.localeCompare(b.title)), edges };
}

/** Recompute every node's undirected degree from the edge list. */
export function applyDegrees(nodes: Map<string, BrainGraphNode>, edges: BrainGraphEdge[]): void {
  for (const node of nodes.values()) node.degree = 0;
  for (const edge of edges) {
    const a = nodes.get(edge.from);
    const b = nodes.get(edge.to);
    if (a) a.degree += 1;
    if (b) b.degree += 1;
  }
}

export function graphMetrics(graph: BrainGraph, hubLimit = 5): BrainGraphMetrics {
  // Union-find over the undirected graph for connected-component count.
  const parent = new Map<string, string>();
  for (const node of graph.nodes) parent.set(node.id, node.id);
  const find = (x: string): string => {
    let root = x;
    while (parent.get(root) !== root) root = parent.get(root)!;
    // Path compression.
    let cur = x;
    while (parent.get(cur) !== root) {
      const next = parent.get(cur)!;
      parent.set(cur, root);
      cur = next;
    }
    return root;
  };
  for (const edge of graph.edges) {
    const ra = find(edge.from);
    const rb = find(edge.to);
    if (ra !== rb) parent.set(ra, rb);
  }
  const roots = new Set<string>();
  for (const node of graph.nodes) roots.add(find(node.id));

  const hubs = [...graph.nodes]
    .filter((n) => n.degree > 0)
    .sort((a, b) => b.degree - a.degree || a.title.localeCompare(b.title))
    .slice(0, hubLimit)
    .map((n) => ({ title: n.title, degree: n.degree }));
  const orphans = graph.nodes.filter((n) => n.degree === 0).map((n) => n.title);

  return {
    nodeCount: graph.nodes.length,
    edgeCount: graph.edges.length,
    linkEdges: graph.edges.filter((e) => e.kind === "link").length,
    semanticEdges: graph.edges.filter((e) => e.kind === "semantic").length,
    hubs,
    orphans,
    components: roots.size,
  };
}

/** Human-readable summary for CLI/VSIX text output. */
export function renderGraphSummary(graph: BrainGraph): string {
  if (graph.nodes.length === 0) return "No brain notes to graph.";
  const m = graphMetrics(graph);
  const lines = [
    `Notes: ${m.nodeCount} | Edges: ${m.edgeCount} (link ${m.linkEdges}, semantic ${m.semanticEdges}) | Clusters: ${m.components}`,
  ];
  if (m.hubs.length > 0) {
    lines.push("Hubs:");
    for (const hub of m.hubs) lines.push(`  - ${hub.title} (${hub.degree})`);
  }
  if (m.orphans.length > 0) {
    lines.push(`Orphans (${m.orphans.length}): ${m.orphans.slice(0, 10).join(", ")}${m.orphans.length > 10 ? ", …" : ""}`);
  }
  return lines.join("\n");
}

/** Escape a label for a Mermaid quoted node string. */
function mermaidLabel(title: string): string {
  return title.replace(/["`]/g, "'").replace(/[\n\r]/g, " ");
}

/**
 * Render the graph as a Mermaid `graph TD` block. Link edges use `-->`, semantic edges use the dashed
 * `-.->`. Note ids are mapped to stable short ids (n0, n1, …) since titles aren't valid Mermaid ids.
 */
export function renderMermaid(graph: BrainGraph): string {
  if (graph.nodes.length === 0) return "```mermaid\ngraph TD\n```";
  const idMap = new Map<string, string>();
  graph.nodes.forEach((node, i) => idMap.set(node.id, `n${i}`));
  const lines = ["```mermaid", "graph TD"];
  for (const node of graph.nodes) lines.push(`  ${idMap.get(node.id)}["${mermaidLabel(node.title)}"]`);
  const sortedEdges = [...graph.edges].sort((a, b) => (idMap.get(a.from)! + a.to).localeCompare(idMap.get(b.from)! + b.to));
  for (const edge of sortedEdges) {
    const arrow = edge.kind === "semantic" ? "-.->" : "-->";
    const from = idMap.get(edge.from);
    const to = idMap.get(edge.to);
    if (from && to) lines.push(`  ${from} ${arrow} ${to}`);
  }
  lines.push("```");
  return lines.join("\n");
}

/** Escape a label for a Graphviz DOT quoted string. */
function dotLabel(title: string): string {
  return title.replace(/["\\]/g, "\\$&").replace(/[\n\r]/g, " ");
}

/** Render the graph as Graphviz DOT. Semantic edges are dashed. */
export function renderDot(graph: BrainGraph): string {
  const lines = ["digraph brain {", "  rankdir=LR;", '  node [shape=box];'];
  for (const node of graph.nodes) lines.push(`  "${dotLabel(node.title)}";`);
  const byId = new Map(graph.nodes.map((n) => [n.id, n.title]));
  for (const edge of graph.edges) {
    const from = byId.get(edge.from);
    const to = byId.get(edge.to);
    if (!from || !to) continue;
    const style = edge.kind === "semantic" ? " [style=dashed]" : "";
    lines.push(`  "${dotLabel(from)}" -> "${dotLabel(to)}"${style};`);
  }
  lines.push("}");
  return lines.join("\n");
}
