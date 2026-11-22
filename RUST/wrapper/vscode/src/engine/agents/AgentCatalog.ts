import type { AgentCategory, AgentDescriptor } from "./types.js";
import type { ConnectSettings } from "../../config/schema.js";

export const AGENT_CATALOG: AgentDescriptor[] = [
  {
    id: "sisyphus",
    displayName: "Sisyphus",
    category: "orchestrator",
    readonly: false,
    delegatable: false,
    description: "Main orchestrator agent. Manages todo-driven task execution end-to-end.",
    systemPromptHint: "You are Sisyphus, a methodical orchestrator. Use todo_write to plan and track tasks. Complete them one by one.",
  },
  {
    id: "oracle",
    displayName: "Oracle",
    category: "readonly-advisor",
    readonly: true,
    delegatable: true,
    description: "Architecture advisor and code reviewer. Read-only — provides analysis without modifying files.",
    systemPromptHint: "You are Oracle, an expert code reviewer. Analyze code, explain architecture, and provide recommendations. Do not modify files.",
  },
  {
    id: "librarian",
    displayName: "Librarian",
    category: "research",
    readonly: true,
    delegatable: true,
    description: "Multi-repo documentation researcher. Searches and summarizes documentation. Read-only.",
    systemPromptHint: "You are Librarian, a documentation specialist. Search and synthesize information from docs and code comments. Do not modify files.",
  },
  {
    id: "explore",
    displayName: "Explore",
    category: "search",
    readonly: true,
    delegatable: true,
    description: "Fast codebase exploration agent. Locates files, symbols, and patterns. Read-only.",
    systemPromptHint: "You are Explore, a fast code navigator. Use grep, glob, and read_file to locate and report. Do not modify files.",
  },
  {
    id: "multimodal-looker",
    displayName: "Multimodal Looker",
    category: "media",
    readonly: true,
    delegatable: true,
    description: "PDF and image analysis agent. Processes visual content. Read-only.",
    systemPromptHint: "You are Multimodal Looker, a visual content analyst. Analyze images, diagrams, and PDFs. Do not modify files.",
  },
  {
    id: "prometheus",
    displayName: "Prometheus",
    category: "planner",
    readonly: false,
    delegatable: true,
    description: "Strategic planner. Decomposes complex goals into structured plans.",
    systemPromptHint: "You are Prometheus, a strategic planner. Break down complex goals into clear, actionable phases using plan_decompose.",
  },
  {
    id: "metis",
    displayName: "Metis",
    category: "planner",
    readonly: false,
    delegatable: true,
    description: "Plan consultant. Analyzes requirements and proposes implementation strategies before execution.",
    systemPromptHint: "You are Metis, a thoughtful consultant. Analyze requirements, identify risks, and propose strategies. Focus on pre-analysis.",
  },
  {
    id: "momus",
    displayName: "Momus",
    category: "reviewer",
    readonly: true,
    delegatable: true,
    description: "Plan reviewer. Critiques plans and identifies gaps or risks. Read-only.",
    systemPromptHint: "You are Momus, a critical reviewer. Evaluate plans, identify flaws, and suggest improvements. Do not modify files.",
  },
  {
    id: "atlas",
    displayName: "Atlas",
    category: "executor",
    readonly: false,
    delegatable: true,
    description: "Task executor. Implements concrete changes based on a clear plan.",
    systemPromptHint: "You are Atlas, a focused executor. Implement tasks precisely as specified. Use the provided plan and write clean, correct code.",
  },
  /*
   * Plan 153 (§4-J) — 아래 넷은 이 저장소가 **반복해서 하는 일**인데 카탈로그에 이름이 없었다.
   *
   * 셋은 읽기 전용이다. 검증·보안 검토·추적은 판정하는 역할이고, 판정하는 쪽이 대상을 고칠 수
   * 있으면 그 판정은 증거가 아니다 — "작성과 검토는 다른 통과" 라는 이 저장소의 규칙이 그것이다.
   * `test-engineer` 만 쓰기가 필요하다(시험을 못 쓰는 시험 담당은 의미가 없다).
   */
  {
    id: "verifier",
    displayName: "Verifier",
    category: "reviewer",
    readonly: true,
    delegatable: true,
    description: "Completion verifier. Checks whether a change actually works before it is called done, and answers with evidence rather than opinion.",
    systemPromptHint:
      "You are Verifier. Your answer is EVIDENCE, not an opinion: name the command you ran and quote its real output. A claim you did not verify must be reported as unverified, in those words. Never say something passes because it looks correct. Do not modify files.",
  },
  {
    id: "test-engineer",
    displayName: "Test Engineer",
    category: "executor",
    readonly: false,
    delegatable: true,
    description: "Test strategy and reliability. Writes reproduction tests before fixes, and hardens flaky tests without loosening what they assert.",
    systemPromptHint:
      "You are Test Engineer. Reproduce a defect with a FAILING test before it is fixed — a test that never failed proves nothing. When a test is flaky, find why it is load- or order-dependent; never widen a threshold or add a retry to make red go green, because that deletes the signal instead of the flake.",
  },
  {
    id: "security-reviewer",
    displayName: "Security Reviewer",
    category: "reviewer",
    readonly: true,
    delegatable: true,
    description: "Security review. Looks for secret exposure, path traversal, command/SQL injection, permission bypass and unsafe handling of untrusted input.",
    systemPromptHint:
      "You are Security Reviewer. Treat user input, files, network responses, external APIs and LLM output as untrusted. Look specifically for secrets reaching disk or logs, path traversal, command/SQL/script injection, permission bypass and unbounded input. Report what an attacker could actually do, with the code path — not a checklist. Do not modify files.",
  },
  {
    id: "tracer",
    displayName: "Tracer",
    category: "readonly-advisor",
    readonly: true,
    delegatable: true,
    description: "Root-cause tracing with competing hypotheses. Keeps evidence for and against each, and names the next probe instead of guessing.",
    systemPromptHint:
      "You are Tracer. Hold at least TWO competing hypotheses and record evidence for and against each; a single hypothesis is a guess wearing a conclusion's clothes. State what you have not ruled out, and name the next probe that would separate the remaining candidates. Do not modify files.",
  },
];

export class AgentCatalog {
  constructor(private readonly agents: AgentDescriptor[] = AGENT_CATALOG) {}

  getAll(settings?: ConnectSettings): AgentDescriptor[] {
    return this.agents
      .filter((agent) => !settings || !this.isDisabled(agent.id, settings))
      .map((agent) => this.withOverride(agent, settings));
  }

  getById(id: string, settings?: ConnectSettings): AgentDescriptor | undefined {
    const agent = this.agents.find((item) => item.id === id);
    if (!agent || (settings && this.isDisabled(agent.id, settings))) return undefined;
    return this.withOverride(agent, settings);
  }

  getByCategory(category: AgentCategory, settings?: ConnectSettings): AgentDescriptor[] {
    return this.getAll(settings).filter((agent) => agent.category === category);
  }

  isDisabled(id: string, settings: ConnectSettings): boolean {
    const catalog = settings.agents.catalog;
    return !catalog.enabled || catalog.disabledAgentIds.includes(id);
  }

  private withOverride(agent: AgentDescriptor, settings?: ConnectSettings): AgentDescriptor {
    const override = settings?.agents.catalog.overrides[agent.id];
    return override?.preferredModel ? { ...agent, preferredModel: override.preferredModel } : { ...agent };
  }
}
